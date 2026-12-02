use std::{env, fs, path::PathBuf};

fn main() {
    // windows-gnu: GCC also links MinGW's default manifest (`default-manifest.o`), a second
    // manifest with the same id and language as Tauri's (ld: ".rsrc merge failure: multiple
    // non-default manifests"); which one Windows reads is then down to their order. An empty
    // object of that name found first (`-B`) leaves Tauri's alone, as in MSVC builds: it asks
    // for Common Controls 6, which message dialogs need.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
    {
        let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
        let machine: u16 = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => 0xAA64,
            Ok("x86") => 0x014C,
            _ => 0x8664,
        };
        // COFF header only: no section, no symbol.
        let mut obj = machine.to_le_bytes().to_vec();
        obj.extend([0u8; 18]);
        fs::write(out.join("default-manifest.o"), obj).expect("write default-manifest.o");
        println!("cargo:rustc-link-arg-bins=-B{}/", out.display());
    }
    tauri_build::build()
}
