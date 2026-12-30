fn main() {
    println!("cargo:rustc-check-cfg=cfg(evdi_legacy_connect)");
    // Only link libevdi when the optional `evdi` feature is enabled.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
        && std::env::var_os("CARGO_FEATURE_EVDI").is_some()
    {
        println!("cargo:rerun-if-env-changed=WBEAM_EVDI_LIB_DIR");
        if let Some(lib_dir) = evdi_lib_dir() {
            println!("cargo:rustc-link-search=native={}", lib_dir.display());
            println!("cargo:rustc-link-arg=-Wl,-rpath,{}", lib_dir.display());
            let library = lib_dir.join("libevdi.so");
            println!("cargo:rerun-if-changed={}", library.display());
            if lacks_connect2(&library) {
                println!("cargo:rustc-cfg=evdi_legacy_connect");
            }
        } else {
            println!("cargo:warning=EVDI feature requires the unversioned linker library libevdi.so. Install an appropriate development/DisplayLink package or set WBEAM_EVDI_LIB_DIR to its directory. A runtime-only libevdi.so.1 cannot satisfy -levdi.");
        }
        println!("cargo:rustc-link-lib=evdi");
    }
}

/// libevdi 1.12 (Debian 12) exposes the five-argument connect call as
/// `evdi_connect`; newer releases moved it to `evdi_connect2`.
fn lacks_connect2(library: &std::path::Path) -> bool {
    const SYMBOL: &[u8] = b"evdi_connect2\0";
    std::fs::read(library)
        .map(|bytes| !bytes.windows(SYMBOL.len()).any(|window| window == SYMBOL))
        .unwrap_or(false)
}

fn evdi_lib_dir() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("WBEAM_EVDI_LIB_DIR") {
        let path = std::path::PathBuf::from(path);
        if path.join("libevdi.so").exists() {
            return Some(path);
        }
    }

    [
        "/usr/libexec/displaylink",
        "/usr/lib64",
        "/usr/lib",
        "/usr/local/lib64",
        "/usr/local/lib",
    ]
    .into_iter()
    .map(std::path::PathBuf::from)
    .find(|path| path.join("libevdi.so").exists())
}
