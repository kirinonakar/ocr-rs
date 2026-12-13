use clap::ValueEnum;
use ocr_rs::{
    Assets, Control,
    inference::{Device, Mode, Recognizer},
};
fn main() -> anyhow::Result<()> {
    let mut it = std::env::args().skip(1);
    let device = Device::from_str(&it.next().unwrap(), true).unwrap();
    let mode = Mode::from_str(&it.next().unwrap(), true).unwrap();
    let control = Control::new(|m| eprintln!("{m}"));
    let mut ocr = Recognizer::new(
        &Assets::new(None)?,
        device,
        mode == Mode::Spotting,
        &control,
    )?;
    for file in it {
        let start = std::time::Instant::now();
        let data = image::open(file)?.to_rgb8();
        let text = ocr.generate(&data, mode, 1200, &control)?;
        eprintln!("elapsed {:?} warnings {:?}", start.elapsed(), text.warning);
        println!("{}", text.text);
    }
    Ok(())
}
