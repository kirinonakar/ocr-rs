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
    // The Windows GPUI backend loads the class icon from RT_GROUP_ICON #1.
    let rc = out.join("ocr-rs.rc");
    fs::write(
        &rc,
        format!(
            r#"#pragma code_page(65001)
1 ICON "{}"
103 DIALOGEX 0, 0, 382, 231
STYLE 0x80C808C0
CAPTION "ocr-rs"
FONT 10, "Malgun Gothic"
BEGIN
 EDITTEXT 101, 9, 9, 364, 187, 0x50A110C4
 DEFPUSHBUTTON "Apply", 1, 242, 203, 62, 19
 PUSHBUTTON "Cancel", 2, 311, 203, 62, 19
END
1 VERSIONINFO
FILEVERSION 0,1,0,0
PRODUCTVERSION 0,1,0,0
FILEOS 0x40004
FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904B0"
  BEGIN
   VALUE "FileDescription", "ocr-rs"
   VALUE "ProductName", "ocr-rs"
   VALUE "FileVersion", "{}"
   VALUE "ProductVersion", "{}"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x409, 1200
 END
END
"#,
            ico.display().to_string().replace('\\', "/"),
            env!("CARGO_PKG_VERSION"),
            env!("CARGO_PKG_VERSION")
        ),
    )?;
    embed_resource::compile_for(&rc, ["ocr-rs", "ocr-rs-cli"], embed_resource::NONE)
        .manifest_required()
        .expect("Windows icon resource");
    Ok(())
}
