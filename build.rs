fn main() {
    println!("cargo:rerun-if-changed=assets/icon.png");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var_os("CARGO_FEATURE_DESKTOP").is_some()
    {
        windows_icon().expect("Could not embed assets/icon.png as the Windows application icon");
    }
}

#[cfg(windows)]
fn windows_icon() -> Result<(), Box<dyn std::error::Error>> {
    use image::{
        ExtendedColorType,
        codecs::ico::{IcoEncoder, IcoFrame},
        imageops::FilterType,
    };
    use std::{
        fs::{self, File},
        path::PathBuf,
    };

    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    let icon = image::open("assets/icon.png")?;
    let square = icon.width().max(icon.height());
    let mut base = image::RgbaImage::new(square, square);
    image::imageops::overlay(
        &mut base,
        &icon.to_rgba8(),
        ((square - icon.width()) / 2).into(),
        ((square - icon.height()) / 2).into(),
    );
    let frames = [16, 24, 32, 40, 48, 64, 128, 256]
        .into_iter()
        .map(|size| {
            let rgba = image::imageops::resize(&base, size, size, FilterType::Lanczos3);
            IcoFrame::as_png(rgba.as_raw(), size, size, ExtendedColorType::Rgba8)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let ico = out.join("app.ico");
    IcoEncoder::new(File::create(&ico)?).encode_images(&frames)?;

    // GPUI's Win32 backend looks up executable icon resource ID 1.
    let resource = out.join("app-icon.rc");
    let ico_path = ico.to_string_lossy().replace('\\', "/");
    fs::write(
        &resource,
        format!("#pragma code_page(65001)\n1 ICON \"{ico_path}\"\n"),
    )?;
    embed_resource::compile_for(&resource, ["codex-session-manager"], embed_resource::NONE)
        .manifest_optional()?;
    Ok(())
}
