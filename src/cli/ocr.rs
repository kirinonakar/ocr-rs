use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use ocr_rs::{
    Assets, Control, Format,
    batch::{self, Job, Settings},
    export,
    inference::{Device, Mode},
    source::DEFAULT_DPI,
    translate::{Session, Target},
};
use std::{io::Write, path::PathBuf};

#[derive(Args)]
pub struct Ocr {
    /// PDF, image, or folder (multiple allowed)
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// Inference device
    #[arg(long, value_enum, default_value = "auto")]
    device: Device,
    /// auto segments the page with PP-DocLayoutV4. Other modes apply to the whole page.
    #[arg(long, value_enum, default_value = "auto")]
    mode: Mode,
    /// Correct page rotation, skew and perspective in auto mode
    #[arg(long, alias = "use_layout_deform")]
    use_layout_deform: bool,
    /// PDF rendering resolution
    #[arg(long, default_value_t=DEFAULT_DPI,value_parser=clap::value_parser!(u32).range(72..=600))]
    dpi: u32,
    /// Exclude existing PDF text (including invisible OCR layers) from OCR
    #[arg(long)]
    skip_pdf_text: bool,
    /// Page selection, e.g. 1,3-5,8-
    #[arg(long)]
    pages: Option<String>,
    /// Maximum output tokens per region
    #[arg(long, default_value_t = 4096)]
    max_tokens: usize,
    /// Target language in natural language, e.g. Korean or japanese
    #[arg(long, value_name = "LANGUAGE", num_args = 0..=1, default_missing_value = "Korean")]
    translate: Option<Target>,
    /// Output formats, comma-separated (e.g. md,html,pdf)
    #[arg(short = 'f', long = "format", value_enum, value_delimiter = ',')]
    formats: Vec<Format>,
    /// Output path for a single file (format chosen by extension)
    #[arg(short, long, conflicts_with = "output_dir")]
    output: Option<PathBuf>,
    /// Output directory, one file per input
    #[arg(short = 'd', long, alias = "out-dir")]
    output_dir: Option<PathBuf>,
    /// Include subfolders
    #[arg(short, long)]
    recursive: bool,
    /// Also copy Markdown to the clipboard
    #[arg(long)]
    clipboard: bool,
    /// Install missing OCR assets, plus the translation model for --translate
    #[arg(long)]
    download: bool,
    /// Replace existing result files
    #[arg(long)]
    overwrite: bool,
    /// Suppress progress messages
    #[arg(short, long)]
    pub quiet: bool,
}

#[test]
fn layout_deform_is_opt_in() {
    use clap::Parser;
    for (flag, expected) in [
        (None, false),
        (Some("--use-layout-deform"), true),
        (Some("--use_layout_deform"), true),
    ] {
        let args =
            super::Args::try_parse_from(["ocr-rs-cli", "ocr", "scan.png"].into_iter().chain(flag))
                .unwrap();
        let super::Command::Ocr(ocr) = args.command else {
            unreachable!()
        };
        assert_eq!(ocr.use_layout_deform, expected);
    }
}

impl Ocr {
    pub fn run(self, assets: &Assets, control: &Control, batch_mode: bool) -> Result<()> {
        let files = batch::collect(&self.inputs, self.recursive)?;
        let mut formats = self.formats;
        if formats.is_empty() {
            formats.push(match &self.output {
                Some(path) => Format::from_path(path)
                    .context("Specify the format by output extension or with -f")?,
                None => Format::Md,
            });
        }
        let stdout = !batch_mode
            && self.output.is_none()
            && self.output_dir.is_none()
            && files.len() == 1
            && formats.len() == 1
            && matches!(formats[0], Format::Md | Format::Json | Format::Txt);
        let jobs = if let Some(path) = self.output {
            ensure!(
                files.len() == 1 && formats.len() == 1,
                "-o accepts one file and one output format. Use -d for batches"
            );
            ensure!(
                self.overwrite || !path.try_exists()?,
                "File already exists · {}",
                path.display()
            );
            vec![Job {
                path: files[0].clone(),
                targets: vec![(formats[0], path)],
                overwrite: self.overwrite,
            }]
        } else {
            batch::plan(
                &files,
                if stdout { &[] } else { &formats },
                self.output_dir.as_deref(),
                self.overwrite,
            )?
        };
        if self.download {
            if self.translate.is_some() {
                assets.install(control)?;
            } else {
                assets.install_ocr(control)?;
            }
        }
        let settings = Settings {
            device: self.device,
            mode: self.mode,
            dpi: self.dpi,
            use_layout_deform: self.use_layout_deform,
            skip_pdf_text: self.skip_pdf_text,
            max_tokens: self.max_tokens,
            pages: self.pages,
            translate: self.translate,
        };
        let mut engine = batch::RecoveringEngine::load(assets, &settings, control)?;
        let mut translation = settings
            .translate
            .as_ref()
            .map(|_| Session::new(assets, self.device));
        let mut failures = 0;
        let mut clipboard = Vec::new();
        let mut out = std::io::stdout().lock();
        for (index, job) in jobs.iter().enumerate() {
            control.check()?;
            control.status(format!(
                "[{}/{}] {}",
                index + 1,
                jobs.len(),
                job.path.display()
            ));
            let outcome = match job.run_recovering(
                &mut engine,
                &settings,
                translation.as_mut(),
                control,
                |_| {},
            ) {
                Ok(outcome) => outcome,
                Err(e) => {
                    eprintln!("{} · {e:#}", job.path.display());
                    control.check()?;
                    failures += 1;
                    continue;
                }
            };
            let doc = &outcome.doc;
            // Translation can add warnings after the per-page OCR callback.
            // These diagnostics matter even with --quiet.
            for page in &doc.pages {
                for warning in &page.warnings {
                    eprintln!("Warning · page {} · {warning}", page.number);
                }
            }
            if outcome.partial() {
                failures += 1;
            }
            for failure in &outcome.export_errors {
                eprintln!(
                    "Save failed · {} · {} · {}",
                    failure.format.ext(),
                    failure.path.display(),
                    failure.error
                );
            }
            if outcome.document_partial() {
                eprintln!(
                    "Partial result · {} · {} pages processed",
                    job.path.display(),
                    doc.pages.len()
                );
                for failure in &outcome.failed_pages {
                    eprintln!(
                        "Warning · skipped page {} · {}",
                        failure.page, failure.error
                    );
                }
                if let Some(error) = &outcome.translation_error {
                    eprintln!("Warning · translation failed, kept original OCR · {error}");
                } else if settings.translate.is_some() && doc.translated.is_none() {
                    eprintln!("Warning · translation skipped, kept original OCR");
                }
            } else if self.clipboard {
                clipboard.push(doc.markdown());
            }
            if stdout {
                match formats[0] {
                    Format::Txt => writeln!(out, "{}", doc.text())?,
                    Format::Md => writeln!(out, "{}", doc.markdown())?,
                    Format::Json => {
                        serde_json::to_writer_pretty(&mut out, &outcome)?;
                        writeln!(out)?;
                    }
                    _ => unreachable!(),
                }
            } else {
                for path in &outcome.outputs {
                    writeln!(out, "{}", path.display())?;
                }
            }
            // Flush completed pages and paths before reporting cancellation.
            out.flush()?;
            control.check()?;
        }
        if !clipboard.is_empty() {
            export::copy_text(&clipboard.join("\n\n---\n\n"))?;
        }
        if failures > 0 {
            bail!("{} of {} failed or incomplete", failures, jobs.len());
        }
        Ok(())
    }
}
