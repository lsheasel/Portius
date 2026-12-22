//! Embeds the logo as the program icon in the exe (Explorer, Start menu,
//! shortcuts). Windows with MSVC only, no extra package.

#[path = "src/logo_raster.rs"]
mod logo_raster;
#[path = "src/winres.rs"]
mod winres;

fn main() {
    println!("cargo:rerun-if-changed=src/logo_raster.rs");
    println!("cargo:rerun-if-changed=src/winres.rs");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "msvc" {
        return;
    }
    let sizes = [16, 20, 24, 32, 40, 48, 64, 256];
    let images: Vec<(usize, Vec<u8>)> = sizes
        .iter()
        .map(|&s| {
            let rgba = logo_raster::render(s, logo_raster::CHOSEN, logo_raster::Progress::DONE);
            (s, rgba)
        })
        .collect();
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let res = out.join("portius.res");
    std::fs::write(&res, winres::icon_res(&images)).expect("write resource");
    // Only into the program, not into test binaries
    println!("cargo:rustc-link-arg-bins={}", res.display());
}
