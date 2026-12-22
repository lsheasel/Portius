//! Embeds the program icon in all three programs and bundles the app,
//! uninstaller and updater from `PORTIUS_PAYLOAD_DIR` into the setup (see
//! tools/build-setup.ps1). Without the variable you get a setup without the app.

#[path = "../app/src/logo_raster.rs"]
mod logo_raster;
#[path = "../app/src/winres.rs"]
mod winres;

use std::path::PathBuf;

/// Files in the package: name in the build folder, name in OUT_DIR.
const PAYLOAD: [(&str, &str); 3] = [
    ("portius.exe", "app.bin"),
    ("uninstall.exe", "uninstall.bin"),
    ("updater.exe", "updater.bin"),
];

fn main() {
    println!("cargo:rerun-if-changed=../app/src/logo_raster.rs");
    println!("cargo:rerun-if-changed=../app/src/winres.rs");
    println!("cargo:rerun-if-env-changed=PORTIUS_PAYLOAD_DIR");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));

    let source = std::env::var_os("PORTIUS_PAYLOAD_DIR").map(PathBuf::from);
    for (file, bin) in PAYLOAD {
        let bytes = match &source {
            Some(dir) => {
                let p = dir.join(file);
                println!("cargo:rerun-if-changed={}", p.display());
                std::fs::read(&p).unwrap_or_else(|e| panic!("{} is missing: {e}", p.display()))
            }
            None => Vec::new(),
        };
        std::fs::write(out.join(bin), bytes).expect("write package");
    }

    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "msvc" {
        return;
    }
    let sizes = [16, 20, 24, 32, 40, 48, 64, 256];
    let images: Vec<(usize, Vec<u8>)> = sizes
        .iter()
        .map(|&s| {
            (
                s,
                logo_raster::render(s, logo_raster::CHOSEN, logo_raster::Progress::DONE),
            )
        })
        .collect();
    let res = out.join("setup-icon.res");
    std::fs::write(&res, winres::icon_res(&images)).expect("write resource");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}
