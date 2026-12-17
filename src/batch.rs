use crate::locale::tr;
use crate::message;
use crate::{
    Assets, Control, Document, Format, Page, Source, export,
    inference::{Device, Engine, Mode},
    source::{self, DEFAULT_DPI},
    translate::{Session, Target},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;
use zip::ZipArchive;

/// Recover a Rust unwind, not an abort or a native crash. Callers isolate
/// mutable model state and publish only completed results.
pub fn protect<T>(run: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|payload| {
        let detail = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown panic");
        bail!("Rust panic: {detail:.512}")
    })
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub device: Device,
    pub mode: Mode,
    pub use_layout_deform: bool,
    pub skip_pdf_text: bool,
    pub dpi: u32,
    pub max_tokens: usize,
    pub pages: Option<String>,
    /// Translate the recognized text into this language. The translation
    /// model is loaded only when this option is used.
    pub translate: Option<Target>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: Device::Auto,
            mode: Mode::Auto,
            use_layout_deform: false,
            skip_pdf_text: false,
            dpi: DEFAULT_DPI,
            max_tokens: 4096,
            pages: None,
            translate: None,
        }
    }
}

impl Settings {
    /// Check before loading OCR weights, including when MCP reuses a hot engine.
    pub fn check_translator(&self, assets: &Assets) -> Result<()> {
        ensure!(
            self.translate.is_none() || assets.translator_ready(),
            message!(
                "{} 누락. 모델 다운로드를 실행하세요 (ocr-rs-cli models download)",
                "{} is missing. Download models with ocr-rs-cli models download.",
                crate::assets::TRANSLATOR
            )
        );
        Ok(())
    }

    pub fn load(&self, assets: &Assets, control: &Control) -> Result<Engine> {
        ensure!(
            (72..=600).contains(&self.dpi),
            tr("DPI 범위는 72–600입니다", "DPI must be between 72 and 600")
        );
        self.check_translator(assets)?;
        let mut engine = Engine::new(assets, self.device, self.mode, self.max_tokens, control)?;
        engine.set_use_layout_deform(self.use_layout_deform);
        Ok(engine)
    }
}

/// Owns the model across pages, unlike the strict API which borrows an Engine.
/// Keep the original load mode: MCP loads Auto once for all later modes.
pub struct RecoveringEngine {
    assets: Assets,
    device: Device,
    load_mode: Mode,
    model: Option<Engine>,
}

impl RecoveringEngine {
    pub fn load(assets: &Assets, options: &Settings, control: &Control) -> Result<Self> {
        Ok(Self {
            assets: assets.clone(),
            device: options.device,
            load_mode: options.mode,
            model: Some(protect(|| options.load(assets, control))?),
        })
    }

    pub fn with_engine<T>(
        &mut self,
        options: &Settings,
        control: &Control,
        run: impl FnOnce(&mut Engine) -> Result<T>,
    ) -> Result<T> {
        with_model(
            &mut self.model,
            || {
                Engine::new(
                    &self.assets,
                    self.device,
                    self.load_mode,
                    options.max_tokens,
                    control,
                )
            },
            |model| {
                model.set_mode(options.mode)?;
                model.set_use_layout_deform(options.use_layout_deform);
                model.set_limit(options.max_tokens)?;
                run(model)
            },
        )
    }
}

// A normal Err is recoverable. During an unwind, drop the potentially
// half-mutated model before the next page loads a fresh one.
fn with_model<M, T>(
    slot: &mut Option<M>,
    load: impl FnOnce() -> Result<M>,
    run: impl FnOnce(&mut M) -> Result<T>,
) -> Result<T> {
    let mut model = match slot.take() {
        Some(model) => model,
        None => load()?,
    };
    let result = run(&mut model);
    *slot = Some(model);
    result
}

#[derive(Debug, Clone)]
pub struct Job {
    pub path: PathBuf,
    pub targets: Vec<(Format, PathBuf)>,
    pub overwrite: bool,
}

#[derive(Debug, Serialize)]
pub struct PageFailure {
    pub page: usize,
    pub error: String,
}

#[derive(Debug, Serialize)]
pub struct ExportFailure {
    pub format: Format,
    pub path: PathBuf,
    pub error: String,
}

/// Unsuccessful jobs can still have usable pages. Keep failures separate from
/// Document so exports never overlay a placeholder onto a failed PDF page.
#[derive(Debug, Serialize)]
pub struct Outcome {
    #[serde(flatten)]
    pub doc: Document,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed_pages: Vec<PageFailure>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation_error: Option<String>,
    // Export diagnostics, like paths, belong to the job report, not the
    // document JSON (which may be written before other formats are tried).
    #[serde(skip)]
    pub export_errors: Vec<ExportFailure>,
    #[serde(skip)]
    pub outputs: Vec<PathBuf>,
}

impl Outcome {
    pub fn partial(&self) -> bool {
        self.document_partial() || !self.export_errors.is_empty()
    }

    /// A failed format does not make later copies of complete OCR partial.
    pub fn document_partial(&self) -> bool {
        self.cancelled || !self.failed_pages.is_empty() || self.translation_error.is_some()
    }

    fn recognize(
        mut doc: Document,
        numbers: Vec<usize>,
        control: &Control,
        mut recognize: impl FnMut(usize) -> Result<Page>,
        on_page: impl Fn(&Page),
    ) -> Result<Self> {
        let mut failed_pages = Vec::new();
        for number in numbers {
            if control.cancelled() {
                break;
            }
            match protect(|| {
                let page = recognize(number)?;
                on_page(&page);
                Ok(page)
            }) {
                Ok(page) => doc.pages.push(page),
                Err(_) if control.cancelled() => break,
                Err(error) => failed_pages.push(PageFailure {
                    page: number,
                    error: format!("{error:#}"),
                }),
            }
        }
        // Never create an empty file on cancellation or total failure.
        if doc.pages.is_empty() {
            control.check()?;
            if let Some(first) = failed_pages.first() {
                bail!(message!(
                    "모든 페이지 인식 실패 · {}쪽 · {}",
                    "All pages failed · page {} · {}",
                    first.page,
                    first.error
                ));
            }
            bail!(tr("선택한 페이지가 없습니다", "No pages selected"));
        }
        Ok(Self {
            doc,
            failed_pages,
            cancelled: control.cancelled(),
            translation_error: None,
            export_errors: Vec::new(),
            outputs: Vec::new(),
        })
    }

    fn translate(
        &mut self,
        control: &Control,
        translate: impl FnOnce(&mut Document) -> Result<()>,
    ) {
        if !control.cancelled() {
            // The translator edits blocks in place. Publish its copy only on
            // success; a failure must not leak a half-translated document.
            let mut translated = self.doc.clone();
            match protect(|| translate(&mut translated)) {
                Ok(()) => self.doc = translated,
                Err(e) => self.translation_error = Some(format!("{e:#}")),
            }
        }
        self.cancelled = control.cancelled();
    }
}

impl Job {
    /// CLI/MCP policy. The GUI and strict library API keep their existing
    /// fail-fast behavior and per-page callback semantics.
    /// If any page was recovered, inspect [`Outcome::partial`] and
    /// [`Outcome::export_errors`] even when no output files were saved.
    pub fn run_recovering(
        &self,
        engine: &mut RecoveringEngine,
        options: &Settings,
        mut translation: Option<&mut Session>,
        control: &Control,
        on_page: impl Fn(&Page),
    ) -> Result<Outcome> {
        control.check()?;
        let (source, numbers, doc) = protect(|| {
            let source = Source::open(&self.path)?;
            let numbers = source::select_pages(options.pages.as_deref(), source.count())?;
            let doc = engine.with_engine(options, control, |model| {
                Ok(model.empty_document(&source, options.dpi, numbers.len()))
            })?;
            Ok((source, numbers, doc))
        })?;
        let mut outcome = Outcome::recognize(
            doc,
            numbers,
            control,
            |n| {
                source.recognize_page(n, options.dpi, options.skip_pdf_text, control, |image| {
                    engine.with_engine(options, control, |model| model.recognize(image, n, control))
                })
            },
            on_page,
        )?;
        drop(source);
        if let Some(target) = &options.translate {
            outcome.translate(control, |doc| {
                translation
                    .as_deref_mut()
                    .context(tr(
                        "번역 모델을 사용할 수 없습니다",
                        "Translation is not available",
                    ))?
                    .translate_document(doc, target, control)
            });
            if outcome.translation_error.is_some()
                && let Some(session) = translation
            {
                session.unload();
            }
        }
        self.export_outcome(&mut outcome, control);
        Ok(outcome)
    }

    fn export_outcome(&self, outcome: &mut Outcome, control: &Control) {
        // Cancellation still stops inference and all subsequent jobs. Only
        // flush pages already completed, and never replace a complete result.
        let finalize = Control::default();
        for (format, target) in &self.targets {
            loop {
                outcome.cancelled = control.cancelled();
                let partial = outcome.document_partial();
                let mut path = target.clone();
                let result = protect(|| {
                    if partial {
                        path = partial_path(target, *format)?;
                    }
                    control.status(message!("저장 중 · {}", "Saving · {}", path.display()));
                    export::save_with_json(
                        &outcome.doc,
                        *format,
                        &path,
                        !partial && self.overwrite,
                        if outcome.cancelled {
                            &finalize
                        } else {
                            control
                        },
                        outcome,
                    )
                });
                match result {
                    // Ctrl+C during an atomic export: retry only that target
                    // under the partial name, not a second OCR pass.
                    Err(_) if !outcome.cancelled && control.cancelled() => continue,
                    Ok(saved) => outcome.outputs.push(saved),
                    Err(error) => outcome.export_errors.push(ExportFailure {
                        format: *format,
                        path,
                        error: format!("{error:#}"),
                    }),
                }
                break;
            }
        }
        outcome.cancelled = control.cancelled();
    }

    pub fn run(
        &self,
        engine: &mut Engine,
        options: &Settings,
        translation: Option<&mut Session>,
        control: &Control,
        on_page: impl Fn(&Page),
    ) -> Result<Document> {
        let source = Source::open(&self.path)?;
        engine.set_use_layout_deform(options.use_layout_deform);
        let mut doc = engine.run_filtered(
            &source,
            options.dpi,
            options.skip_pdf_text,
            options.pages.as_deref(),
            control,
            on_page,
        )?;
        drop(source);
        if let Some(target) = &options.translate {
            let session = translation.context(tr(
                "번역 모델을 사용할 수 없습니다",
                "Translation is not available",
            ))?;
            session.translate_document(&mut doc, target, control)?;
        }
        for (format, target) in &self.targets {
            control.status(message!("저장 중 · {}", "Saving · {}", target.display()));
            export::save(&doc, *format, target, self.overwrite, control).with_context(|| {
                message!("저장 실패 · {}", "Save failed · {}", target.display())
            })?;
        }
        Ok(doc)
    }
}

/// Keep the .ocr.pdf suffix so folder scans ignore generated partial PDFs.
/// Even --overwrite must not clobber a previous partial recovery.
fn partial_path(target: &Path, format: Format) -> Result<PathBuf> {
    let stem = target
        .file_stem()
        .context("Missing output filename")?
        .to_string_lossy();
    let base = stem.strip_suffix(".ocr").unwrap_or(&stem);
    let suffix = if base != stem || format == Format::Pdf {
        ".ocr"
    } else {
        ""
    };
    let mut path = target.with_file_name(format!("{base}.partial{suffix}.{}", format.ext()));
    let mut n = 2;
    while path.try_exists()? {
        path = target.with_file_name(format!("{base}.partial ({n}){suffix}.{}", format.ext()));
        n += 1;
    }
    Ok(path)
}

fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// Archive extensions accepted as inputs. Each archive opens as one document
/// whose supported members are its pages.
pub const ARCHIVES: &[&str] = &["zip"];

pub fn archive(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|s| ARCHIVES.iter().any(|ext| s.eq_ignore_ascii_case(ext)))
}

/// Check that an archive holds at least one supported document. The archive is
/// opened as one document, so its members become pages instead of being
/// extracted into separate files.
fn check_archive(path: &Path) -> Result<()> {
    let mut zip = ZipArchive::new(File::open(path)?).with_context(|| {
        message!(
            "압축 파일 열기 실패 · {}",
            "Cannot open archive · {}",
            path.display()
        )
    })?;
    let mut members = 0usize;
    let mut bytes = 0u64;
    for i in 0..zip.len() {
        let member = zip.by_index(i)?;
        let Some(relative) = member.enclosed_name().filter(|_| member.is_file()) else {
            continue;
        };
        if source::ignored_member(&relative) || !source::supported(&relative) {
            continue;
        }
        members += 1;
        bytes = bytes.saturating_add(member.size());
        source::check_archive_limits(path, members, bytes)?;
    }
    if members == 0 {
        bail!(message!(
            "압축 파일에 PDF 또는 이미지가 없습니다 · {}",
            "The archive contains no PDFs or images · {}",
            path.display()
        ));
    }
    Ok(())
}

pub fn collect(inputs: &[PathBuf], recursive: bool) -> Result<Vec<PathBuf>> {
    collect_with_warnings(inputs, recursive, |warning| eprintln!("Warning: {warning}"))
}

pub fn collect_with_warnings(
    inputs: &[PathBuf],
    recursive: bool,
    mut warn: impl FnMut(String),
) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    for input in inputs {
        let input = std::path::absolute(input)?;
        if input.is_dir() {
            let depth = if recursive { usize::MAX } else { 1 };
            for entry in WalkDir::new(&input)
                .max_depth(depth)
                .follow_links(false)
                .sort_by_file_name()
            {
                let entry = entry?;
                let p = entry.path();
                if !entry.file_type().is_file() {
                    continue;
                }
                if archive(p) {
                    if let Err(error) = check_archive(p) {
                        let detail = format!("{error:#}");
                        let path = p.display().to_string();
                        let reason = if detail.contains(&path) {
                            detail
                        } else {
                            format!("{path} · {detail}")
                        };
                        warn(message!(
                            "압축 파일 건너뜀 · {reason}",
                            "Skipped archive · {reason}"
                        ));
                        continue;
                    }
                    if seen.insert(key(p)) {
                        files.push(p.to_owned());
                    }
                } else if source::supported(p)
                    && !key(p).ends_with(".ocr.pdf")
                    && seen.insert(key(p))
                {
                    files.push(p.to_owned());
                }
            }
        } else if archive(&input) {
            check_archive(&input)?;
            if seen.insert(key(&input)) {
                files.push(input);
            }
        } else {
            ensure!(
                source::supported(&input),
                message!(
                    "지원하지 않는 파일 형식 · {}",
                    "Unsupported file type · {}",
                    input.display()
                )
            );
            if seen.insert(key(&input)) {
                files.push(input);
            }
        }
    }
    ensure!(
        !files.is_empty(),
        tr(
            "처리할 PDF 또는 이미지가 없습니다",
            "No PDFs or images found"
        )
    );
    Ok(files)
}

/// Reserve a unique base name for the entire group of formats. Also reserve
/// every input, so an overwrite request can never replace another input.
pub fn plan(
    files: &[PathBuf],
    formats: &[Format],
    out_dir: Option<&Path>,
    overwrite: bool,
) -> Result<Vec<Job>> {
    let mut reserved: HashSet<_> = files.iter().map(|p| key(p)).collect();
    let mut jobs = Vec::new();
    for file in files {
        let dir = std::path::absolute(
            out_dir
                .or_else(|| file.parent())
                .context(tr("출력 폴더가 없습니다", "Missing output folder"))?,
        )?;
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let mut suffix = 1;
        'choose: loop {
            let stem = if suffix == 1 {
                stem.to_string()
            } else {
                format!("{stem} ({suffix})")
            };
            let mut targets = Vec::new();
            for &format in formats {
                if !targets.iter().any(|(f, _)| *f == format) {
                    targets.push((format, dir.join(format!("{stem}.ocr.{}", format.ext()))));
                }
            }
            // A partial result for a.pdf can otherwise be the normal output
            // of a.partial.pdf in this same batch, even with --overwrite.
            let mut candidates = Vec::with_capacity(targets.len() * 2);
            for (format, target) in &targets {
                let normal = key(target);
                let partial = key(&partial_path(target, *format)?);
                if reserved.contains(&normal)
                    || reserved.contains(&partial)
                    || (!overwrite && target.try_exists()?)
                {
                    suffix += 1;
                    continue 'choose;
                }
                candidates.extend([normal, partial]);
            }
            reserved.extend(candidates);
            jobs.push(Job {
                path: file.clone(),
                targets,
                overwrite,
            });
            break;
        }
    }
    Ok(jobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn document() -> Document {
        Document {
            source: "sample.pdf".into(),
            source_sha256: "test".into(),
            total_pages: 3,
            dpi: 180,
            model: "test",
            backend: "test".into(),
            translated: None,
            pages: Vec::new(),
        }
    }

    fn page(number: usize) -> Page {
        Page {
            number,
            width: 12,
            height: 24,
            blocks: Vec::new(),
            preserve_pdf_text: false,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn missing_translation_model_is_rejected_before_loading_ocr() {
        let tmp = tempfile::tempdir().unwrap();
        let assets = Assets::new(Some(tmp.path().to_path_buf())).unwrap();
        let mut settings = Settings::default();
        settings.check_translator(&assets).unwrap();
        settings.translate = Some(Target::default());
        let error = settings.load(&assets, &Control::default()).err().unwrap();
        assert!(error.to_string().contains(crate::assets::TRANSLATOR));
    }

    #[test]
    fn render_panic_skips_only_that_page_and_does_not_reload_the_model() {
        let control = Control::default();
        let mut model = Some(0);
        let outcome = Outcome::recognize(
            document(),
            vec![1, 2, 3],
            &control,
            |n| {
                if n == 2 {
                    panic!("render failed on {n}");
                }
                with_model(
                    &mut model,
                    || panic!("unexpected reload"),
                    |uses| {
                        *uses += 1;
                        Ok(page(n))
                    },
                )
            },
            |_| {},
        )
        .unwrap();
        assert!(outcome.partial());
        assert_eq!(outcome.failed_pages.len(), 1);
        assert_eq!(outcome.failed_pages[0].page, 2);
        assert!(outcome.failed_pages[0].error.contains("render failed on 2"));
        assert_eq!(outcome.doc.pages[0].number, 1);
        assert_eq!(outcome.doc.pages[1].number, 3);
        assert_eq!(model, Some(2));
    }

    #[test]
    fn inference_panic_discards_the_mutated_model_before_the_next_page() {
        let mut model = Some("initial");
        let outcome = Outcome::recognize(
            document(),
            vec![1, 2, 3],
            &Control::default(),
            |n| {
                with_model(
                    &mut model,
                    || Ok("reloaded"),
                    |state| {
                        if n == 2 {
                            *state = "poisoned";
                            panic!("inference failed");
                        }
                        Ok(page(n))
                    },
                )
            },
            |_| {},
        )
        .unwrap();
        assert_eq!(model, Some("reloaded"));
        assert_eq!(outcome.failed_pages.len(), 1);
        assert_eq!(outcome.failed_pages[0].page, 2);
        assert!(outcome.failed_pages[0].error.contains("inference failed"));
        assert_eq!(outcome.doc.pages[1].number, 3);
    }

    #[test]
    fn translation_panic_preserves_the_original_ocr() {
        let control = Control::default();
        let mut outcome =
            Outcome::recognize(document(), vec![1], &control, |n| Ok(page(n)), |_| {}).unwrap();
        outcome.translate(&control, |doc| {
            doc.pages.clear();
            panic!("translation failed");
        });
        assert!(outcome.partial());
        assert_eq!(outcome.doc.pages[0].number, 1);
        assert!(
            outcome
                .translation_error
                .unwrap()
                .contains("translation failed")
        );
    }

    #[test]
    fn recovery_skips_a_failed_page_and_preserves_original_page_numbers() {
        let control = Control::default();
        let outcome = Outcome::recognize(
            document(),
            vec![1, 2, 3],
            &control,
            |n| {
                ensure!(n != 2, "damaged");
                Ok(page(n))
            },
            |_| {},
        )
        .unwrap();
        assert!(outcome.partial());
        let json = serde_json::to_value(&outcome).unwrap();
        assert_eq!(json["total_pages"], 3);
        assert_eq!(json["pages"][0]["number"], 1);
        assert_eq!(json["pages"][1]["number"], 3);
        assert_eq!(json["failed_pages"][0]["page"], 2);
        assert_eq!(json["failed_pages"][0]["error"], "damaged");
        assert!(json.get("cancelled").is_none());
        assert!(
            Outcome::recognize(document(), vec![2], &control, |_| bail!("damaged"), |_| {})
                .is_err()
        );
    }

    #[test]
    fn failed_formats_preserve_successful_exports_and_normal_filenames() {
        let tmp = tempfile::tempdir().unwrap();
        let control = Control::default();
        let mut doc = document();
        // The source disappeared after OCR: PDF needs it but Markdown does not.
        doc.source = tmp.path().join("missing.pdf");
        let mut outcome =
            Outcome::recognize(doc, vec![1, 2], &control, |n| Ok(page(n)), |_| {}).unwrap();
        let pdf = tmp.path().join("sample.ocr.pdf");
        let md = tmp.path().join("sample.ocr.md");
        let txt = tmp.path().join("sample.ocr.txt");
        let json = tmp.path().join("sample.ocr.json");
        std::fs::write(&txt, b"keep").unwrap();
        let job = Job {
            path: outcome.doc.source.clone(),
            targets: vec![
                (Format::Pdf, pdf.clone()),
                (Format::Md, md.clone()),
                (Format::Txt, txt.clone()),
                (Format::Json, json.clone()),
            ],
            overwrite: false,
        };
        job.export_outcome(&mut outcome, &control);
        assert!(outcome.partial() && !outcome.document_partial());
        assert_eq!(outcome.export_errors.len(), 2);
        for (failure, (format, path)) in outcome
            .export_errors
            .iter()
            .zip([(Format::Pdf, &pdf), (Format::Txt, &txt)])
        {
            assert_eq!(failure.format, format);
            assert_eq!(&failure.path, path);
            assert!(!failure.error.is_empty());
        }
        assert!(!pdf.exists());
        assert_eq!(std::fs::read(txt).unwrap(), b"keep");
        assert_eq!(outcome.outputs, [md.clone(), json.clone()]);
        assert_eq!(
            std::fs::read_to_string(md).unwrap(),
            format!("{}\n", outcome.doc.markdown())
        );
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
        assert_eq!(saved, serde_json::to_value(&outcome.doc).unwrap());
    }

    #[test]
    fn a_panicking_export_does_not_block_the_next_format() {
        let tmp = tempfile::tempdir().unwrap();
        let control = Control::new(|message| {
            if message.ends_with(".pdf") {
                panic!("injected PDF export failure");
            }
        });
        let mut outcome =
            Outcome::recognize(document(), vec![1], &control, |n| Ok(page(n)), |_| {}).unwrap();
        let md = tmp.path().join("sample.ocr.md");
        let job = Job {
            path: outcome.doc.source.clone(),
            targets: vec![
                (Format::Pdf, tmp.path().join("sample.ocr.pdf")),
                (Format::Md, md.clone()),
            ],
            overwrite: false,
        };
        job.export_outcome(&mut outcome, &control);
        assert_eq!(outcome.export_errors.len(), 1);
        assert!(
            outcome.export_errors[0]
                .error
                .contains("injected PDF export failure")
        );
        assert!(md.is_file());
        assert_eq!(outcome.outputs, [md]);
    }

    #[test]
    fn cancelled_job_flushes_completed_pages_without_overwriting_previous_results() {
        let tmp = tempfile::tempdir().unwrap();
        let control = Control::default();
        let mut outcome = Outcome::recognize(
            document(),
            vec![1, 2, 3],
            &control,
            |n| {
                assert!(n < 3);
                if n == 2 {
                    control.cancel();
                    control.check()?;
                }
                Ok(page(n))
            },
            |_| {},
        )
        .unwrap();
        assert!(outcome.cancelled && outcome.failed_pages.is_empty());
        outcome.translate(&control, |_| {
            panic!("translation started after cancellation")
        });
        let target = tmp.path().join("sample.ocr.json");
        let partial = tmp.path().join("sample.partial.ocr.json");
        std::fs::write(&target, b"complete").unwrap();
        std::fs::write(&partial, b"old").unwrap();
        let job = Job {
            path: outcome.doc.source.clone(),
            // Even a failure choosing a partial filename must not stop JSON.
            targets: vec![
                (Format::Txt, PathBuf::new()),
                (Format::Json, target.clone()),
            ],
            overwrite: true,
        };
        job.export_outcome(&mut outcome, &control);
        assert!(control.cancelled());
        assert_eq!(outcome.export_errors.len(), 1);
        assert_eq!(outcome.export_errors[0].format, Format::Txt);
        assert_eq!(std::fs::read(target).unwrap(), b"complete");
        assert_eq!(std::fs::read(partial).unwrap(), b"old");
        assert_eq!(
            outcome.outputs,
            [tmp.path().join("sample.partial (2).ocr.json")]
        );
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&outcome.outputs[0]).unwrap()).unwrap();
        assert_eq!(saved["cancelled"], true);
        assert_eq!(saved["pages"].as_array().unwrap().len(), 1);
        assert_eq!(saved["pages"][0]["number"], 1);
        assert!(Outcome::recognize(document(), vec![1], &control, |_| panic!(), |_| {}).is_err());
    }

    #[test]
    fn failed_translation_discards_mutated_copy_not_ocr() {
        let control = Control::default();
        let mut outcome =
            Outcome::recognize(document(), vec![3], &control, |n| Ok(page(n)), |_| {}).unwrap();
        // A successful page range is not a partial failure or a schema change.
        assert!(!outcome.partial());
        assert_eq!(
            serde_json::to_value(&outcome).unwrap(),
            serde_json::to_value(&outcome.doc).unwrap()
        );
        outcome.translate(&control, |doc| {
            doc.pages.clear();
            doc.translated = Some(Target::default());
            bail!("decoder error")
        });
        assert!(outcome.partial());
        assert_eq!(outcome.doc.pages[0].number, 3);
        assert!(outcome.doc.translated.is_none());
        assert_eq!(outcome.translation_error.as_deref(), Some("decoder error"));
    }

    #[test]
    fn partial_targets_cannot_collide_with_other_jobs_or_inputs() {
        let tmp = tempfile::tempdir().unwrap();
        for overwrite in [false, true] {
            for paths in [["a.pdf", "a.partial.pdf"], ["a.partial.pdf", "a.pdf"]] {
                let paths = paths.map(|name| tmp.path().join(name));
                let jobs = plan(&paths, &[Format::Pdf], None, overwrite).unwrap();
                let mut all = HashSet::new();
                for job in jobs {
                    let target = &job.targets[0].1;
                    assert!(all.insert(target.clone()));
                    assert!(all.insert(partial_path(target, Format::Pdf).unwrap()));
                }
            }
        }
        let paths = ["a.pdf", "a.partial.ocr.pdf"].map(|name| tmp.path().join(name));
        let jobs = plan(&paths, &[Format::Pdf], None, true).unwrap();
        assert_ne!(
            partial_path(&jobs[0].targets[0].1, Format::Pdf).unwrap(),
            paths[1]
        );
    }

    #[test]
    fn protects_inputs_and_reserves_same_stem_outputs() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = ["sample.pdf", "sample.png", "sample.ocr.pdf"].map(|s| tmp.path().join(s));
        let jobs = plan(&paths, &[Format::Pdf, Format::Md], None, true).unwrap();
        assert_eq!(jobs[0].targets[0].1, tmp.path().join("sample (2).ocr.pdf"));
        assert_eq!(jobs[1].targets[1].1, tmp.path().join("sample (3).ocr.md"));
    }

    #[test]
    fn directory_order_is_stable_and_ignores_generated_pdfs() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("a")).unwrap();
        for name in ["b.PDF", "c.png", "a/x.jpg", "b.ocr.PDF", "other.txt"] {
            std::fs::write(tmp.path().join(name), b"").unwrap();
        }
        let paths = vec![tmp.path().to_path_buf(), tmp.path().join("c.png")];
        assert_eq!(collect(&paths, false).unwrap().len(), 2);
        assert_eq!(collect(&paths, true).unwrap().len(), 3);
    }

    #[test]
    fn archives_open_as_one_document() {
        use std::io::Write as _;
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("bundle.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        for (name, data) in [
            ("docs/a.pdf", b"%PDF-".as_slice()),
            ("docs/b.PNG", b"png".as_slice()),
            ("notes.txt", b"text".as_slice()),
            ("../escape.png", b"x".as_slice()),
        ] {
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer.start_file(name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
        let files = collect(&[archive.clone()], false).unwrap();
        assert_eq!(files, [archive.clone()]);
        assert_eq!(collect(&[archive], false).unwrap(), files);
    }

    #[test]
    fn archive_without_documents_is_rejected() {
        use std::io::Write as _;
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("notes.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("notes.txt", options).unwrap();
        writer.write_all(b"text").unwrap();
        writer.finish().unwrap();
        let image = tmp.path().join("ok.png");
        std::fs::write(&image, []).unwrap();
        std::fs::write(tmp.path().join("broken.zip"), b"invalid").unwrap();
        let mut warnings = Vec::new();
        let files =
            collect_with_warnings(&[tmp.path().into()], true, |w| warnings.push(w)).unwrap();
        assert_eq!(files, [image]);
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().any(|w| w.contains("notes.zip")));
        assert!(collect(&[archive], false).is_err());
    }

    #[test]
    fn explicit_unsupported_file_is_rejected_with_its_path() {
        let tmp = tempfile::tempdir().unwrap();
        let notes = tmp.path().join("notes.txt");
        std::fs::write(&notes, b"text").unwrap();
        let error = collect(&[notes], false).unwrap_err().to_string();
        assert!(error.contains("notes.txt"), "{error}");
    }

    #[test]
    fn archive_member_count_is_bounded() {
        use std::io::Write as _;
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("many.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 0..=crate::source::ARCHIVE_MAX_MEMBERS {
            let name = format!("{i}.png");
            writer.start_file(name.as_str(), options).unwrap();
            writer.write_all(b"x").unwrap();
        }
        writer.finish().unwrap();
        let error = collect(&[archive], false).unwrap_err().to_string();
        assert!(error.contains("many.zip"), "{error}");
    }
}
