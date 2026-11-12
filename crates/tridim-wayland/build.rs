//! Make the headless build work on systems that ship the xkbcommon runtime
//! library but not the `-devel` symlink. A normal desktop has
//! `/usr/lib*/libxkbcommon.so`; minimal containers often only have `.so.0`.
//! We create a private linkable symlink in OUT_DIR and add it to the link
//! search path. If no xkbcommon is present, the linker will report it, which
//! is the correct dependency error.
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let dirs = ["/usr/lib64", "/usr/lib", "/lib64", "/lib", "/usr/local/lib"];
    for dir in dirs {
        let direct = PathBuf::from(dir).join("libxkbcommon.so");
        if direct.exists() {
            println!("cargo:rustc-link-search=native={dir}");
            return;
        }
        let versioned = PathBuf::from(dir).join("libxkbcommon.so.0");
        if versioned.exists() {
            let link = out.join("libxkbcommon.so");
            let _ = std::fs::remove_file(&link);
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(&versioned, &link);
            println!("cargo:rustc-link-search=native={}", out.display());
            return;
        }
    }
    println!("cargo:warning=libxkbcommon not found; Wayland keyboard support may fail to link");
}
