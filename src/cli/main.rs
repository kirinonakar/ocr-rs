use anyhow::Result;
use clap::{Parser, Subcommand};
use ocr_rs::{Assets, Control};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "ocr-rs-cli", version, about = "로컬 문서 인식 · PaddleOCR-VL 1.8 + PP-DocLayoutV4")]
struct Args {
    /// 모델 및 네이티브 라이브러리 저장 경로 (기본값 %LOCALAPPDATA%\ocr-rs)
    #[arg(long, global=true)]
    model_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 모델 설치 및 확인
    Models {
        #[command(subcommand)]
        action: ModelAction,
    },
}

#[derive(Subcommand)]
enum ModelAction { Status, Download, Verify }

fn main() -> Result<()> {
    let args=Args::parse();
    let assets=Assets::new(args.model_dir)?;
    let control=Control::new(|m| eprintln!("{m}"));
    let stop=control.clone();
    ctrlc::set_handler(move || stop.cancel())?;
    match args.command {
        Command::Models {action} => {
            match action {
                ModelAction::Download => assets.install(&control)?,
                ModelAction::Verify => assets.verify(&control)?,
                ModelAction::Status => {}
            }
            println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                "directory":assets.root, "ready":assets.ready(), "files":assets.status()
            }))?);
        }
    }
    Ok(())
}
