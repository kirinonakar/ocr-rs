use anyhow::Result;
use ort::session::Session;
fn main() -> Result<()> {
    let assets = ocr_rs::Assets::new(None)?;
    assets.verify(&ocr_rs::Control::default())?;
    let env = ort::init_from(assets.runtime().join("onnxruntime.dll"))?
        .with_telemetry(false)
        .build()?;
    let mut b = Session::builder(&env)?;
    let s = b.commit_from_file(assets.root.join(ocr_rs::assets::LAYOUT))?;
    for i in s.inputs().iter().chain(s.outputs()) {
        eprintln!("{}: {:?}", i.name(), i.dtype());
    }
    Ok(())
}
