use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=macos/Info.plist");
    println!("cargo:rerun-if-changed=macos/Transcription.swift");
    println!("cargo:rustc-check-cfg=cfg(macos_transcription)");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!(
        "cargo:rustc-link-arg-bin=sensei=-Wl,-sectcreate,__TEXT,__info_plist,{root}/macos/Info.plist"
    );
    build_transcription();
    // screencapturekit only searches the full-Xcode toolchain layout; Command Line Tools
    // keep the Swift compatibility libraries under <developer dir>/usr/lib/swift/macosx.
    // Only add it when full Xcode is absent: the linker stops at the first matching
    // library, and CLT copies can lack the x86_64 slice that Xcode's copies have.
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    if let Ok(output) = Command::new("xcode-select").arg("-p").output() {
        let developer = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let developer = Path::new(&developer);
        let xcode = developer.join("Toolchains/XcodeDefault.xctoolchain/usr/lib/swift/macosx");
        let swift = developer.join("usr/lib/swift/macosx");
        if output.status.success() && !xcode.is_dir() && swift.is_dir() {
            println!("cargo:rustc-link-search=native={}", swift.display());
        }
    }
}

fn build_transcription() {
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    println!("cargo:rerun-if-env-changed=SDKROOT");
    let sdk = |flag: &str| {
        let output = Command::new("xcrun")
            .args(["--sdk", "macosx", flag])
            .output()
            .expect("Cannot run xcrun");
        assert!(output.status.success(), "xcrun {flag} failed");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    if sdk("--show-sdk-version")
        .split('.')
        .next()
        .and_then(|major| major.parse::<u32>().ok())
        .is_none_or(|major| major < 26)
    {
        println!("cargo:warning=Transcription requires the macOS 26 SDK or newer");
        return;
    }
    let output = std::env::var("OUT_DIR").unwrap();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let arch = if arch == "aarch64" { "arm64" } else { &arch };
    let minimum = std::env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "15.0".into());
    let status = Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-emit-library",
            "-static",
            "-O",
            "-target",
            &format!("{arch}-apple-macosx{minimum}"),
            "-sdk",
            &sdk("--show-sdk-path"),
            "-module-name",
            "SenseiTranscription",
            "macos/Transcription.swift",
            "-o",
            &format!("{output}/libSenseiTranscription.a"),
        ])
        .status()
        .expect("Cannot run swiftc");
    assert!(
        status.success(),
        "Cannot build the macOS transcription bridge"
    );
    println!("cargo:rustc-cfg=macos_transcription");
    println!("cargo:rustc-link-search=native={output}");
    println!("cargo:rustc-link-lib=static=SenseiTranscription");
    println!("cargo:rustc-link-lib=framework=Speech");
}
