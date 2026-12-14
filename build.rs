use image::{
    ExtendedColorType,
    codecs::ico::{IcoEncoder, IcoFrame},
    imageops::FilterType,
};
use std::{
    fs::{self, File},
    path::PathBuf,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=app.png");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    if std::env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let icon = image::open("app.png")?;
    let mut frames = Vec::new();
    for size in [16, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
        let pixels = icon
            .resize_exact(size, size, FilterType::Lanczos3)
            .to_rgba8();
        frames.push(IcoFrame::as_png(
            &pixels,
            size,
            size,
            ExtendedColorType::Rgba8,
        )?);
    }
    let ico = out.join("ocr-rs.ico");
    IcoEncoder::new(File::create(&ico)?).encode_images(&frames)?;
    // Windows file properties (Details tab) mirror the Cargo package version.
    let version = env!("CARGO_PKG_VERSION");
    let mut numbers = [0u32; 4];
    for (slot, part) in numbers.iter_mut().zip(version.split(['.', '-', '+'])) {
        *slot = part.parse().unwrap_or(0);
    }
    let [major, minor, patch, build] = numbers;
    let packed = format!("{major},{minor},{patch},{build}");
    // The Windows GPUI backend loads the class icon from RT_GROUP_ICON #1.
    let rc = out.join("ocr-rs.rc");
    fs::write(
        &rc,
        format!(
            r#"#pragma code_page(65001)
1 ICON "{}"
1 VERSIONINFO
FILEVERSION {packed}
PRODUCTVERSION {packed}
FILEOS 0x40004
FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904B0"
  BEGIN
   VALUE "FileDescription", "ocr-rs"
   VALUE "ProductName", "ocr-rs"
   VALUE "FileVersion", "{version}"
   VALUE "ProductVersion", "{version}"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x409, 1200
 END
END
"#,
            ico.display().to_string().replace('\\', "/")
        ),
    )?;
    embed_resource::compile_for(&rc, ["ocr-rs", "ocr-rs-cli"], embed_resource::NONE)
        .manifest_required()
        .expect("Windows icon resource");
    Ok(())
}
