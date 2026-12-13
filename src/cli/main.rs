mod mcp;
mod ocr;
use anyhow::Result;
use clap::{Parser, Subcommand};
use ocr_rs::{Assets, Control};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ocr-rs-cli",
    version,
    about = "로컬 문서 인식 · PaddleOCR-VL 1.8 + PP-DocLayoutV4"
)]
struct Args {
    /// 모델 및 네이티브 라이브러리 저장 경로 (기본값 %LOCALAPPDATA%\ocr-rs)
    #[arg(long, global = true)]
    model_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// MCP 표준 입출력 서버
    Mcp {
        /// 접근할 수 있는 폴더 제한 (반복 가능)
        #[arg(long = "allow-root")]
        roots: Vec<PathBuf>,
    },
    /// 문서 인식. 한 파일은 기본적으로 Markdown을 표준 출력에 표시합니다.
    Ocr(ocr::Ocr),
    /// 여러 문서를 순서대로 인식해 파일별로 저장
    Batch(ocr::Ocr),
    /// 모델 설치 및 확인
    Models {
        #[command(subcommand)]
        action: ModelAction,
    },
}

#[derive(Subcommand)]
enum ModelAction {
    Status,
    Download,
    Verify,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let assets = Assets::new(args.model_dir)?;
    let quiet = matches!(&args.command,Command::Ocr(r)|Command::Batch(r) if r.quiet);
    let control = Control::new(move |m| {
        if !quiet {
            eprintln!("{m}")
        }
    });
    let stop = control.clone();
    if !matches!(&args.command, Command::Mcp { .. }) {
        ctrlc::set_handler(move || stop.cancel())?;
    }
    match args.command {
        Command::Mcp { roots } => mcp::serve(assets, roots)?,
        Command::Ocr(options) => options.run(&assets, &control, false)?,
        Command::Batch(options) => options.run(&assets, &control, true)?,
        Command::Models { action } => {
            match action {
                ModelAction::Download => assets.install(&control)?,
                ModelAction::Verify => assets.verify(&control)?,
                ModelAction::Status => {}
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "directory":assets.root, "ready":assets.ready(), "files":assets.status()
                }))?
            );
        }
    }
    Ok(())
}
