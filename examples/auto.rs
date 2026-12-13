use ocr_rs::{
    Assets, Control,
    inference::{Device, Engine, Mode},
};
fn main() -> anyhow::Result<()> {
    let c = Control::new(|s| eprintln!("{s}"));
    let mut e = Engine::new(&Assets::new(None)?, Device::Gpu, Mode::Auto, 2048, &c)?;
    for file in std::env::args().skip(1) {
        let img = image::open(&file)?.to_rgb8();
        let page = e.recognize(&img, 1, &c)?;
        println!("{file}\n{}", page.markdown());
        eprintln!("warnings {:?}", page.warnings);
        std::fs::write(format!("{file}.json"), serde_json::to_string_pretty(&page)?)?;
    }
    Ok(())
}
