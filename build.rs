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
    if let Ok(output) = Command::new("xcode-select").arg("-p").output() {
        let developer = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let swift = Path::new(&developer).join("usr/lib/swift/macosx");
        if output.status.success() && swift.is_dir() {
            println!("cargo:rustc-link-search=native={}", swift.display());
        }
    }
}
