mod mcp;
mod ocr;
use anyhow::Result;
use clap::{Parser, Subcommand};
use ocr_rs::{Assets, Control, locale::Language};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ocr-rs-cli",
    version,
    about = "Local document OCR · PaddleOCR-VL 1.8 + PP-DocLayoutV4"
)]
struct Args {
    /// Directory for models and native libraries (default: %LOCALAPPDATA%\ocr-rs)
    #[arg(long, global = true)]
    model_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// MCP server over standard input/output
    Mcp {
        /// Restrict accessible folders (repeatable)
        #[arg(long = "allow-root")]
        roots: Vec<PathBuf>,
    },
    /// Recognize a document. A single file prints Markdown to standard output by default.
    Ocr(ocr::Ocr),
    /// Recognize multiple documents in order and save one file per input
    Batch(ocr::Ocr),
    /// Install and verify models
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
    ocr_rs::batch::cleanup_stale();
    let outcome = run();
    ocr_rs::batch::cleanup();
    outcome
}

fn run() -> Result<()> {
    // All CLI output is English, including shared progress, warnings and errors.
    Language::En.activate();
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
