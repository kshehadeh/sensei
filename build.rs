use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=macos/Info.plist");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!(
        "cargo:rustc-link-arg-bin=sensei=-Wl,-sectcreate,__TEXT,__info_plist,{root}/macos/Info.plist"
    );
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
