use std::{
    cmp::Ordering,
    collections::HashMap,
    env, fs,
    io::{self, BufReader},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use fs4::FileExt;
use semver::Version;
use serde::Deserialize;
use tempfile::NamedTempFile;
use ureq::tls::TlsConfig;

use crate::cli::VERSION;

const LATEST_RELEASE: &str = "https://api.github.com/repos/kshehadeh/sensei/releases/latest";
const GITHUB_REPO: &str = "https://github.com/kshehadeh/sensei";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

pub fn run(check_only: bool) -> Result<()> {
    // Use the TLS provider supported by our Zig and MinGW release builds.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .https_only(true)
        .user_agent("sensei")
        .tls_config(
            TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(provider))
                .build(),
        )
        .build()
        .new_agent();

    let mut response = match agent
        .get(LATEST_RELEASE)
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Err(ureq::Error::StatusCode(404)) => {
            println!("No stable Sensei release found on GitHub.");
            return Ok(());
        }
        response => response.context("could not check GitHub for the latest Sensei release")?,
    };
    let release: Release = serde_json::from_reader(
        response
            .body_mut()
            .with_config()
            .limit(1024 * 1024)
            .reader(),
    )
    .context("could not read the latest Sensei release from GitHub")?;

    let latest =
        stable_version(&release.tag_name).context("GitHub returned an invalid release version")?;
    let Some(installed) = stable_version(VERSION) else {
        // Git describe versions can look like prereleases even when they
        // were built from commits made after the corresponding release.
        println!(
            "Running {VERSION}. Latest stable release: {}.\n{}",
            release.tag_name, release.html_url
        );
        return Ok(());
    };
    match installed.cmp_precedence(&latest) {
        Ordering::Equal => {
            println!("Sensei is up to date ({VERSION}).");
            return Ok(());
        }
        Ordering::Greater => {
            println!(
                "Sensei {VERSION} is newer than the latest stable release ({}).",
                release.tag_name
            );
            return Ok(());
        }
        Ordering::Less => println!(
            "Update available: {} (running {VERSION}).\n{}",
            release.tag_name, release.html_url
        ),
    }
    if check_only {
        return Ok(());
    }

    let executable = env::current_exe()
        .and_then(fs::canonicalize)
        .context("could not locate the installed Sensei executable")?;
    match detect_installation(&executable)? {
        Installation::Homebrew { brew, kind } => {
            println!("Updating Sensei with Homebrew...");
            install_with_homebrew(&brew, kind, &latest)?;
        }
        Installation::Cargo(root) => {
            println!("Updating Sensei with Cargo...");
            install_with_cargo(&root, &release.tag_name)?;
        }
        Installation::Standalone => {
            install_archive(&agent, &release, &latest, &executable)?;
        }
    }
    Ok(())
}

fn stable_version(version: &str) -> Option<Version> {
    Version::parse(version.strip_prefix('v').unwrap_or(version))
        .ok()
        .filter(|version| version.pre.is_empty())
}

#[derive(Debug, PartialEq, Eq)]
enum Installation {
    Homebrew { brew: PathBuf, kind: &'static str },
    Cargo(PathBuf),
    Standalone,
}

#[derive(Deserialize)]
struct CargoInstalls {
    installs: HashMap<String, CargoInstall>,
}

#[derive(Deserialize)]
struct CargoInstall {
    bins: Vec<String>,
}

fn detect_installation(executable: &Path) -> Result<Installation> {
    // Homebrew links its public bin directory to a caskroom or cellar keg.
    for package in executable
        .ancestors()
        .filter(|path| path.ends_with("sensei"))
    {
        let Some(store) = package.parent() else {
            continue;
        };
        let kind = match store.file_name().and_then(|name| name.to_str()) {
            Some("Caskroom") => "--cask",
            Some("Cellar") => "--formula",
            _ => continue,
        };
        if let Some(prefix) = store.parent() {
            return Ok(Installation::Homebrew {
                brew: prefix.join("bin").join("brew"),
                kind,
            });
        }
    }

    let Some(root) = executable
        .parent()
        .filter(|dir| dir.ends_with("bin"))
        .and_then(Path::parent)
        .filter(|_| executable.file_stem().is_some_and(|name| name == "sensei"))
    else {
        return Ok(Installation::Standalone);
    };
    let metadata = root.join(".crates2.json");
    let file = match fs::File::open(&metadata) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Installation::Standalone);
        }
        Err(error) => {
            return Err(error).with_context(|| format!("could not open {}", metadata.display()));
        }
    };
    let installed: CargoInstalls = serde_json::from_reader(BufReader::new(file))
        .with_context(|| format!("could not read {}", metadata.display()))?;
    if installed.installs.iter().any(|(id, install)| {
        id.starts_with("sensei ")
            && install
                .bins
                .iter()
                .any(|bin| bin == "sensei" || bin == "sensei.exe")
    }) {
        return Ok(Installation::Cargo(root.to_path_buf()));
    }
    Ok(Installation::Standalone)
}

fn run_installer(command: &mut Command, installer: &str) -> Result<()> {
    let status = command
        .status()
        .with_context(|| format!("could not start {installer}"))?;
    ensure!(status.success(), "{installer} update failed ({status})");
    Ok(())
}

fn install_with_homebrew(brew: &Path, kind: &str, latest: &Version) -> Result<()> {
    // Homebrew can skip its automatic refresh when its local tap is still stale.
    run_installer(
        Command::new(brew).arg("update"),
        "Homebrew metadata refresh",
    )?;
    run_installer(
        Command::new(brew).args(["upgrade", kind, "sensei"]),
        "Homebrew",
    )?;

    // An upgrade that has nothing to install can still exit successfully.
    let output = Command::new(brew.with_file_name("sensei"))
        .arg("--version")
        .output()
        .context("could not run the Homebrew-installed Sensei to verify the update")?;
    ensure!(
        output.status.success(),
        "could not verify the Homebrew-installed Sensei version ({})",
        output.status
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let installed = stdout
        .trim()
        .strip_prefix("sensei ")
        .and_then(stable_version)
        .context("could not read the Homebrew-installed Sensei version")?;
    ensure!(
        installed.cmp_precedence(latest) != Ordering::Less,
        "Homebrew still has Sensei v{installed} installed; GitHub has v{latest}. Try again once Homebrew offers v{latest}."
    );
    Ok(())
}

#[cfg(unix)]
fn install_with_cargo(root: &Path, tag: &str) -> Result<()> {
    run_installer(
        Command::new("cargo")
            .args([
                "install",
                "--locked",
                "--force",
                "--git",
                GITHUB_REPO,
                "--tag",
                tag,
            ])
            .arg("--root")
            .arg(root)
            .arg("sensei")
            .env("SENSEI_VERSION", tag),
        "Cargo",
    )
}

#[cfg(windows)]
fn install_with_cargo(root: &Path, tag: &str) -> Result<()> {
    // Cargo replaces the binary by renaming over it, which Windows denies
    // while Sensei is running. Start Cargo after this process exits.
    let powershell = PathBuf::from(env::var_os("SystemRoot").context("SystemRoot is not set")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
                $ErrorActionPreference = 'Stop'
                Wait-Process -Id $env:SENSEI_UPDATE_PARENT -ErrorAction SilentlyContinue
                & cargo.exe install --locked --force --git $env:SENSEI_UPDATE_REPO --tag $env:SENSEI_VERSION --root $env:SENSEI_UPDATE_ROOT sensei
                exit $LASTEXITCODE
            "#,
        ])
        .env("SENSEI_UPDATE_PARENT", std::process::id().to_string())
        .env("SENSEI_UPDATE_REPO", GITHUB_REPO)
        .env("SENSEI_UPDATE_ROOT", root)
        .env("SENSEI_VERSION", tag)
        .spawn()
        .context("could not start the Cargo updater")?;
    println!("Cargo will finish the update after Sensei exits.");
    Ok(())
}

fn install_archive(
    agent: &ureq::Agent,
    release: &Release,
    version: &Version,
    executable: &Path,
) -> Result<()> {
    let platform = match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => "darwin_arm64.tar.gz",
        ("macos", "x86_64") => "darwin_amd64.tar.gz",
        ("linux", "aarch64") => "linux_arm64.tar.gz",
        ("linux", "x86_64") => "linux_amd64.tar.gz",
        ("windows", "x86_64") => "windows_amd64.zip",
        _ => bail!(
            "no standalone Sensei release for {} {}",
            env::consts::OS,
            env::consts::ARCH
        ),
    };
    let name = format!("sensei_{version}_{platform}");
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == name)
        .with_context(|| {
            format!(
                "GitHub release {} does not contain {name}",
                release.tag_name
            )
        })?;
    let digest = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .with_context(|| format!("GitHub did not publish a SHA-256 digest for {name}"))?;

    let directory = executable
        .parent()
        .context("Sensei executable has no parent folder")?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".sensei-update.lock"))
        .with_context(|| format!("could not create an update lock in {}", directory.display()))?;
    FileExt::try_lock(&lock).context("could not acquire the Sensei update lock")?;

    println!("Downloading {name}...");
    let url = format!(
        "{GITHUB_REPO}/releases/download/{}/{name}",
        release.tag_name
    );
    let archive = agent
        .get(&url)
        .config()
        .timeout_global(Some(Duration::from_secs(90)))
        .build()
        .call()
        .with_context(|| format!("could not download {name}"))?
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_vec()
        .with_context(|| format!("could not read {name}"))?;
    let actual = ring::digest::digest(&ring::digest::SHA256, &archive);
    let actual: String = actual
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ensure!(
        actual.eq_ignore_ascii_case(digest),
        "SHA-256 verification failed for {name}"
    );

    let mut replacement = NamedTempFile::new_in(directory)?;
    extract_executable(&archive, replacement.as_file_mut())
        .context("could not extract the Sensei executable")?;
    replacement
        .as_file()
        .set_permissions(executable.metadata()?.permissions())?;
    replacement.as_file().sync_all()?;
    replace_executable(replacement, executable)
        .with_context(|| format!("could not replace {}", executable.display()))?;
    println!(
        "Updated Sensei to {} at {}.",
        release.tag_name,
        executable.display()
    );
    Ok(())
}

#[cfg(unix)]
fn extract_executable(archive: &[u8], destination: &mut fs::File) -> Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()? == Path::new("sensei") && entry.header().entry_type().is_file() {
            io::copy(&mut entry, destination)?;
            return Ok(());
        }
    }
    bail!("the archive does not contain the sensei binary");
}

#[cfg(windows)]
fn extract_executable(archive: &[u8], destination: &mut fs::File) -> Result<()> {
    let mut archive = zip::ZipArchive::new(io::Cursor::new(archive))?;
    let mut entry = archive.by_name("sensei.exe")?;
    ensure!(
        entry.is_file() && !entry.is_symlink(),
        "sensei.exe is not a regular file"
    );
    io::copy(&mut entry, destination)?;
    Ok(())
}

#[cfg(unix)]
fn replace_executable(replacement: NamedTempFile, executable: &Path) -> Result<()> {
    replacement.persist(executable)?;
    Ok(())
}

#[cfg(windows)]
fn replace_executable(replacement: NamedTempFile, executable: &Path) -> Result<()> {
    // Windows lets us rename a running executable but keeps it open until
    // exit. Keep one previous binary here and restore it if publishing fails.
    let previous = executable.with_extension("sensei-previous.exe");
    match fs::remove_file(&previous) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    fs::rename(executable, &previous)?;
    if let Err(error) = replacement.persist(executable) {
        if let Err(restore_error) = fs::rename(&previous, executable) {
            bail!(
                "{error}; could not restore the previous executable from {}: {restore_error}",
                previous.display()
            );
        }
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_versions_sort_numerically_and_exclude_development_builds() {
        assert!(stable_version("v0.1.10") > stable_version("0.1.9"));
        assert!(stable_version("v0.1.0-3-g123abc").is_none());
        assert!(stable_version("123abc").is_none());
    }

    #[test]
    fn detects_homebrew_from_the_resolved_executable_path() {
        let prefix = Path::new("brew-prefix");
        for (store, kind) in [("Caskroom", "--cask"), ("Cellar", "--formula")] {
            let executable = prefix
                .join(store)
                .join("sensei")
                .join("0.1.0")
                .join("sensei");
            assert_eq!(
                detect_installation(&executable).unwrap(),
                Installation::Homebrew {
                    brew: prefix.join("bin").join("brew"),
                    kind,
                }
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn homebrew_update_refreshes_first_and_rejects_a_successful_no_op() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let brew = dir.path().join("brew");
        let sensei = dir.path().join("sensei");
        fs::write(
            &brew,
            r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
case "$*" in
    'update') touch refreshed ;;
    'upgrade --cask sensei') test -f refreshed ;;
    *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        fs::write(&sensei, "#!/bin/sh\necho sensei v0.2.0\n").unwrap();
        for path in [&brew, &sensei] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let latest = Version::new(0, 2, 1);
        let error = install_with_homebrew(&brew, "--cask", &latest).unwrap_err();
        assert!(error.to_string().contains("still has Sensei v0.2.0"));

        fs::write(sensei, "#!/bin/sh\necho sensei v0.2.1\n").unwrap();
        install_with_homebrew(&brew, "--cask", &latest).unwrap();
    }

    #[test]
    fn requires_cargo_tracking_for_the_binary_in_the_install_root() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("bin").join("sensei");
        let metadata = root.path().join(".crates2.json");
        fs::write(
            &metadata,
            r#"{"installs":{"another 0.1.0 (path+file:///somewhere)":{"bins":["another"]}}}"#,
        )
        .unwrap();
        assert_eq!(
            detect_installation(&executable).unwrap(),
            Installation::Standalone
        );
        fs::write(
            &metadata,
            r#"{"installs":{"sensei 0.1.0 (path+file:///somewhere)":{"bins":["sensei"]}}}"#,
        )
        .unwrap();
        assert_eq!(
            detect_installation(&executable).unwrap(),
            Installation::Cargo(root.path().to_path_buf())
        );
    }
}
