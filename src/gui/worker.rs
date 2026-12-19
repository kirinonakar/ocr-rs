use anyhow::{Context, Result};
use gpui::RenderImage;
use image::{Frame, RgbImage, Rgba, RgbaImage};
use ocr_rs::locale::tr;
use ocr_rs::message;
use ocr_rs::{
    Assets, Control, Document, Format, Page, Quad, Source,
    batch::{self, RecoveringEngine, Settings},
    export,
    inference::{Device, Mode},
    translate::Session,
};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Instant,
};
use tokio::sync::mpsc::UnboundedSender;

pub struct Preview {
    pub colors: super::colors::ColorCache,
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub count: usize,
}

pub fn texture(image: RgbImage) -> Arc<RenderImage> {
    let (w, h) = image.dimensions();
    let bgra = RgbaImage::from_fn(w, h, |x, y| {
        let [r, g, b] = image.get_pixel(x, y).0;
        Rgba([b, g, r, 255])
    });
    Arc::new(RenderImage::new(vec![Frame::new(bgra)]))
}

pub enum Event {
    Loading(u64, String),
    Loaded(u64, Result<Option<String>>),
    Corrected(usize, usize, Page, Option<Page>),
    Status(String),
    Preview(usize, Result<Preview>),
    Files(Vec<PathBuf>),
    Start(usize, usize, usize), // tab index, current job, total jobs
    Page(usize, Document),
    TranslatedPage(usize, Page),
    Result(usize, Result<Arc<Document>>),
    Finish(Result<String>),
}

pub struct PreviewRequest {
    pub ticket: usize,
    pub path: PathBuf,
    pub page: usize,
    pub dpi: u32,
}

pub fn preview_worker(events: UnboundedSender<Event>) -> mpsc::Sender<PreviewRequest> {
    let (tx, rx) = mpsc::channel::<PreviewRequest>();
    std::thread::Builder::new()
        .name("preview".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let mut cached: Option<(Source, Option<std::time::SystemTime>)> = None;
            while let Ok(mut request) = rx.recv() {
                // Rapid paging keeps at most the currently rendering page and
                // the most recent request. Ignore all intermediate navigation.
                for next in rx.try_iter() {
                    request = next;
                }
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || -> Result<Preview> {
                        let stamp = request.path.metadata()?.modified().ok();
                        if cached
                            .as_ref()
                            .is_none_or(|(s, t)| s.path != request.path || *t != stamp)
                        {
                            cached = None;
                            cached = Some((Source::open(&request.path)?, stamp));
                        }
                        let source = &cached.as_ref().unwrap().0;
                        let image = source.render(request.page, request.dpi)?;
                        let (width, height) = image.dimensions();
                        let image = ocr_rs::colors::preview_size(image);
                        Ok(Preview {
                            colors: Default::default(),
                            width,
                            height,
                            image: texture(image),
                            count: source.count(),
                        })
                    },
                ))
                .unwrap_or_else(|_| {
                    Err(anyhow::anyhow!(tr(
                        "미리 보기 렌더링 오류",
                        "Preview rendering failed"
                    )))
                });
                if events.send(Event::Preview(request.ticket, result)).is_err() {
                    break;
                }
            }
        })
        .expect("preview thread");
    tx
}

pub struct Input {
    pub path: PathBuf,
    pub cached: Option<Arc<Document>>,
}

impl Input {
    pub fn full_document(&self) -> Option<&Arc<Document>> {
        self.cached
            .as_ref()
            .filter(|d| d.pages.len() == d.total_pages)
    }

    fn original(
        self,
        engine: Option<&mut RecoveringEngine>,
        settings: &Settings,
        control: &Control,
        events: &UnboundedSender<Event>,
        index: usize,
    ) -> Result<Document> {
        // Translation is a separate stage. A cancelled or failed attempt
        // leaves all OCR pages intact, so retry without opening the source.
        if let Some(doc) = self.full_document().filter(|d| d.translated.is_none()) {
            return Ok((**doc).clone());
        }
        let native = engine.context(tr("모델 준비 실패", "Model not ready"))?;
        let source = Source::open(&self.path)?;
        let previous = self.cached.filter(|d| {
            d.translated.is_none()
                && d.source_sha256 == source.fingerprint()
                && d.total_pages == source.count()
        });
        let done = previous.as_ref().map_or(0, |d| d.pages.len());
        let dpi = previous.as_ref().map_or(settings.dpi, |d| d.dpi);
        let backend =
            native.with_engine(settings, control, |model| Ok(model.backend().to_owned()))?;
        let mut tail = Document {
            source: source.path.clone(),
            source_sha256: source.fingerprint().into(),
            total_pages: source.count(),
            dpi,
            model: "PaddleOCR-VL-1.8",
            backend,
            translated: None,
            pages: Vec::new(),
        };
        let mut pages = previous.map_or_else(Vec::new, |d| d.pages.clone());
        for number in done + 1..=source.count() {
            let page = recover_page(number, control, |dimensions| {
                source.recognize_page(number, dpi, settings.skip_pdf_text, control, |image| {
                    *dimensions = image.dimensions();
                    native.with_engine(settings, control, |model| {
                        model.recognize(image, number, control)
                    })
                })
            })?;
            let _ = events.send(Event::Page(
                index,
                Document {
                    pages: vec![page.clone()],
                    ..tail.clone()
                },
            ));
            pages.push(page);
        }
        control.check()?;
        tail.pages = pages;
        Ok(tail)
    }
}

fn recover_page(
    number: usize,
    control: &Control,
    run: impl FnOnce(&mut (u32, u32)) -> Result<Page>,
) -> Result<Page> {
    control.check()?;
    let mut dimensions = (1, 1);
    let result = batch::protect(|| run(&mut dimensions));
    control.check()?;
    Ok(result.unwrap_or_else(|error| Page {
        number,
        width: dimensions.0,
        height: dimensions.1,
        blocks: Vec::new(),
        preserve_pdf_text: true,
        warnings: vec![message!(
            "{number}쪽 건너뜀 · {error:#}",
            "Skipped page {number} · {error:#}"
        )],
    }))
}

pub enum Work {
    Discover(Vec<PathBuf>),
    Translate {
        documents: Vec<(usize, Arc<Document>)>,
        target: ocr_rs::translate::Target,
        device: Device,
    },
    Install(Assets),
    Recognize {
        settings: Settings,
        files: Vec<(usize, Input)>,
        output: Option<(PathBuf, Vec<Format>)>,
    },
    Correct {
        index: usize,
        number: usize,
        doc: Arc<Document>,
        original: Option<Arc<Document>>,
        selection: Quad,
        mode: Mode,
        settings: Settings,
    },
    RetryPage {
        index: usize,
        number: usize,
        doc: Arc<Document>,
        settings: Settings,
    },
    Save(Arc<Document>, Format, PathBuf),
    SavePng {
        doc: Arc<Document>,
        number: usize,
        path: PathBuf,
        style: super::png::PreviewStyle,
    },
    SavePngZip {
        doc: Arc<Document>,
        path: PathBuf,
        style: super::png::PreviewStyle,
    },
    SavePdf {
        doc: Arc<Document>,
        numbers: Vec<usize>,
        path: PathBuf,
        style: super::png::PreviewStyle,
    },
}

enum Command {
    Load {
        ticket: u64,
        assets: Assets,
        device: Device,
        control: Control,
    },
    Task(Work, Control),
}

/// All native decoder handles stay on one thread. Only a device/model-folder
/// change replaces a live session. Tasks carry lightweight data, not pointers.
pub struct ModelWorker {
    tx: Option<mpsc::Sender<Command>>,
    thread: Option<std::thread::JoinHandle<()>>,
    events: UnboundedSender<Event>,
}

impl Drop for ModelWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl ModelWorker {
    pub fn new(events: UnboundedSender<Event>) -> Self {
        let (tx, rx) = mpsc::channel();
        let feedback = events.clone();
        let thread = std::thread::Builder::new()
            .name("ocr-rs-model".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let mut engine = None;
                let mut assets_loaded: Option<Assets> = None;
                // Loaded on the first translated document, never at start-up.
                let mut translation: Option<Session> = None;
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        Command::Load {
                            ticket,
                            assets,
                            device,
                            control,
                        } => {
                            if control.cancelled() {
                                continue;
                            }
                            drop(engine.take());
                            translation = None;
                            let result = protect(|| {
                                if !assets.ready() {
                                    return Ok(None);
                                }
                                let settings = Settings {
                                    device,
                                    ..Settings::default()
                                };
                                let mut loaded =
                                    RecoveringEngine::load(&assets, &settings, &control)?;
                                let name = loaded.with_engine(&settings, &control, |model| {
                                    model.warm_up(&control)?;
                                    Ok(model.backend().to_owned())
                                })?;
                                engine = Some(loaded);
                                Ok(Some(name))
                            });
                            assets_loaded = Some(assets);
                            let _ = feedback.send(Event::Loaded(ticket, result));
                        }
                        Command::Task(task, control) => {
                            let result = protect(|| {
                                task.run(
                                    engine.as_mut(),
                                    assets_loaded.as_ref(),
                                    &mut translation,
                                    &control,
                                    &feedback,
                                )
                            });
                            let _ = feedback.send(Event::Finish(result));
                        }
                    }
                }
                drop(engine);
            })
            .expect("OCR worker");
        Self {
            tx: Some(tx),
            thread: Some(thread),
            events,
        }
    }

    pub fn preload(&self, ticket: u64, assets: Assets, device: Device) -> Result<Control> {
        let events = self.events.clone();
        let control = Control::new(move |msg| {
            let _ = events.send(Event::Loading(ticket, msg));
        });
        self.tx
            .as_ref()
            .unwrap()
            .send(Command::Load {
                ticket,
                assets,
                device,
                control: control.clone(),
            })
            .map_err(|_| anyhow::anyhow!("Model worker stopped"))?;
        Ok(control)
    }

    pub fn launch(&self, task: Work) -> Result<Control> {
        let events = self.events.clone();
        let reporter = events.clone();
        let control = Control::new(move |msg| {
            let _ = reporter.send(Event::Status(msg));
        });
        let worker = control.clone();
        if matches!(
            task,
            Work::Discover(_)
                | Work::Install(_)
                | Work::Save(..)
                | Work::SavePng { .. }
                | Work::SavePngZip { .. }
                | Work::SavePdf { .. }
        ) {
            // File I/O remains available while weights are loading.
            std::thread::Builder::new()
                .name("ocr-rs-io".into())
                .stack_size(12 * 1024 * 1024)
                .spawn(move || {
                    let mut translation = None;
                    let outcome =
                        protect(|| task.run(None, None, &mut translation, &worker, &events));
                    let _ = events.send(Event::Finish(outcome));
                })?;
        } else {
            self.tx
                .as_ref()
                .unwrap()
                .send(Command::Task(task, worker))
                .map_err(|_| anyhow::anyhow!("Model worker stopped"))?;
        }
        Ok(control)
    }
}

fn protect<T>(run: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| {
        Err(anyhow::anyhow!(tr(
            "문서 처리 중 내부 오류가 발생했습니다",
            "An error occurred while processing the document"
        )))
    })
}

impl Work {
    fn run(
        self,
        mut engine: Option<&mut RecoveringEngine>,
        assets: Option<&Assets>,
        translation: &mut Option<Session>,
        control: &Control,
        events: &UnboundedSender<Event>,
    ) -> Result<String> {
        control.check()?;
        match self {
            Work::Translate {
                documents,
                target,
                device,
            } => {
                let assets = assets.context(tr("모델 준비 실패", "Model not ready"))?;
                let session = translation.get_or_insert_with(|| Session::new(assets, device));
                let mut warnings = 0;
                for (index, source) in documents {
                    control.check()?;
                    let mut translated = (*source).clone();
                    session.translate_with_pages(&mut translated, &target, control, |page| {
                        let _ = events.send(Event::TranslatedPage(index, page.clone()));
                    })?;
                    control.check()?;
                    warnings += translated
                        .pages
                        .iter()
                        .map(|p| p.warnings.len())
                        .sum::<usize>();
                    events
                        .send(Event::Result(index, Ok(Arc::new(translated))))
                        .ok()
                        .context(tr("종료됨", "Closed"))?;
                }
                let note = warning_note(warnings);
                Ok(message!(
                    "번역 완료 · {target}{note}",
                    "Translation complete · {target}{note}"
                ))
            }
            Work::Discover(paths) => {
                let mut skipped = 0;
                let mut first = String::new();
                let files = batch::collect_with_warnings(&paths, true, |warning| {
                    skipped += 1;
                    if skipped == 1 {
                        first = warning;
                    }
                })?;
                control.check()?;
                let _ = events.send(Event::Files(files));
                let mut summary = tr("문서를 불러왔습니다", "Documents loaded").to_owned();
                if skipped > 0 {
                    summary.push_str(&format!("{} · {first}", warning_note(skipped)));
                }
                Ok(summary)
            }
            Work::Install(assets) => {
                assets.install(control)?;
                Ok(tr("모델 설치 및 검증 완료", "Models installed and verified").to_owned())
            }
            Work::Save(doc, format, path) => {
                let path = export::save(&doc, format, &path, true, control)?;
                Ok(message!("저장 완료 · {}", "Saved · {}", path.display()))
            }
            Work::SavePng {
                doc,
                number,
                path,
                style,
            } => {
                super::png::write(&doc, number, &path, &style, control)?;
                Ok(message!("저장 완료 · {}", "Saved · {}", path.display()))
            }
            Work::SavePngZip { doc, path, style } => {
                super::png::write_zip(&doc, &path, &style, control)?;
                Ok(message!("저장 완료 · {}", "Saved · {}", path.display()))
            }
            Work::SavePdf {
                doc,
                numbers,
                path,
                style,
            } => {
                super::png::write_pdf(&doc, &numbers, &path, &style, control)?;
                Ok(message!("저장 완료 · {}", "Saved · {}", path.display()))
            }
            Work::Correct {
                index,
                number,
                doc,
                original,
                selection,
                mode,
                settings,
            } => {
                let engine = engine.context(tr("모델 준비 실패", "Model not ready"))?;
                let mut source_page = original
                    .as_ref()
                    .and_then(|d| d.pages.get(number - 1))
                    .cloned();
                let mut page = engine.with_engine(&settings, control, |engine| {
                    engine.correct_with_source(
                        &doc,
                        number,
                        selection,
                        mode,
                        control,
                        source_page.as_mut(),
                    )
                })?;
                // Correct the displayed version. One correction must not mark
                // a pending, untranslated document as entirely translated.
                if let Some(target) = &doc.translated {
                    let assets = assets.context(tr("모델 준비 실패", "Model not ready"))?;
                    let session =
                        translation.get_or_insert_with(|| Session::new(assets, settings.device));
                    if source_page.is_none() {
                        source_page = Some(page.clone());
                    }
                    let previous = doc.pages.iter().find(|p| p.number == number);
                    session.translate_page(&mut page, previous, target, control)?;
                }
                control.check()?;
                let _ = events.send(Event::Corrected(index, number, page, source_page));
                Ok(tr(
                    "선택 영역을 다시 인식했습니다 · Ctrl+Z로 취소",
                    "Selection recognized · Ctrl+Z to undo",
                )
                .to_owned())
            }
            Work::RetryPage {
                index,
                number,
                doc,
                settings,
            } => {
                let engine = engine.context(tr("모델 준비 실패", "Model not ready"))?;
                let source = Source::open(&doc.source)?;
                if source.fingerprint() != doc.source_sha256 || source.count() != doc.total_pages {
                    anyhow::bail!(tr(
                        "원본 파일이 바뀌어 이 페이지를 다시 인식할 수 없습니다",
                        "The original file changed, so this page cannot be re-recognized"
                    ));
                }
                let result = engine.with_engine(&settings, control, |engine| {
                    engine.run_filtered(
                        &source,
                        doc.dpi,
                        settings.skip_pdf_text,
                        Some(&number.to_string()),
                        control,
                        |_| {},
                    )
                })?;
                control.check()?;
                let mut page = result
                    .pages
                    .into_iter()
                    .next()
                    .context(tr("페이지 결과가 없습니다", "No page result"))?;
                let source_page = doc.translated.as_ref().map(|_| page.clone());
                if let Some(target) = &doc.translated {
                    let assets = assets.context(tr("모델 준비 실패", "Model not ready"))?;
                    let session =
                        translation.get_or_insert_with(|| Session::new(assets, settings.device));
                    session.translate_page(&mut page, None, target, control)?;
                }
                let _ = events.send(Event::Corrected(index, number, page, source_page));
                Ok(tr(
                    "페이지를 다시 인식했습니다 · Ctrl+Z로 취소",
                    "Page recognized · Ctrl+Z to undo",
                )
                .to_owned())
            }
            Work::Recognize {
                settings,
                files,
                output,
            } => {
                let start = Instant::now();
                let paths = files
                    .iter()
                    .map(|(_, input)| input.path.clone())
                    .collect::<Vec<_>>();
                let jobs = if let Some((dir, formats)) = &output {
                    batch::plan(&paths, formats, Some(dir), false)?
                } else {
                    batch::plan(&paths, &[], None, false)?
                };
                let mut failures = Vec::new();
                let mut pages = 0;
                let mut warnings = 0;
                let mut reused = 0;
                for (position, ((i, input), job)) in files.into_iter().zip(&jobs).enumerate() {
                    control.check()?;
                    let doc = if let Some(doc) = input
                        .full_document()
                        .filter(|d| d.translated == settings.translate)
                    {
                        reused += 1;
                        doc.clone()
                    } else {
                        events
                            .send(Event::Start(i, position + 1, jobs.len()))
                            .ok()
                            .context(tr("종료됨", "Closed"))?;
                        let result = protect(|| {
                            let mut tail = input.original(
                                engine.as_deref_mut(),
                                &settings,
                                control,
                                events,
                                i,
                            )?;
                            if let Some(target) = &settings.translate {
                                let assets =
                                    assets.context(tr("모델 준비 실패", "Model not ready"))?;
                                let session = translation
                                    .get_or_insert_with(|| Session::new(assets, settings.device));
                                session.translate_with_pages(
                                    &mut tail,
                                    target,
                                    control,
                                    |page| {
                                        let _ = events.send(Event::TranslatedPage(i, page.clone()));
                                    },
                                )?;
                            }
                            control.check()?;
                            Ok(tail)
                        });
                        match result {
                            Ok(doc) => {
                                pages += doc.pages.len();
                                let doc = Arc::new(doc);
                                let _ = events.send(Event::Result(i, Ok(doc.clone())));
                                doc
                            }
                            Err(e) => {
                                failures.push(format!("{} · {e:#}", job.path.display()));
                                let _ = events.send(Event::Result(i, Err(e)));
                                continue;
                            }
                        }
                    };
                    warnings += doc.pages.iter().map(|p| p.warnings.len()).sum::<usize>();
                    for (format, destination) in &job.targets {
                        control.check()?;
                        control.status(message!(
                            "저장 중 · {}",
                            "Saving · {}",
                            destination.display()
                        ));
                        if let Err(e) = export::save(&doc, *format, destination, false, control) {
                            failures.push(format!("{} · {e:#}", destination.display()));
                        }
                    }
                }
                control.check()?;
                if !failures.is_empty() {
                    anyhow::bail!(message!(
                        "오류 {}건 · {}",
                        "Errors {} · {}",
                        failures.len(),
                        failures[0]
                    ));
                }
                let note = warning_note(warnings);
                if let Some((dir, _)) = output {
                    return Ok(message!(
                        "문서 {}개 저장 완료 · 기존 결과 {reused}개{note} · {}",
                        "Saved {} documents · {reused} reused{note} · {}",
                        jobs.len(),
                        dir.display()
                    ));
                }
                Ok(message!(
                    "{pages}쪽 인식 완료 · {:.1}초{note}",
                    "Processed {pages} pages · {:.1}s{note}",
                    start.elapsed().as_secs_f32()
                ))
            }
        }
    }
}

fn warning_note(warnings: usize) -> String {
    if warnings > 0 {
        message!(" · 경고 {warnings}건", " · Warnings {warnings}")
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn failed_pages_keep_positions_and_cancellation_stops_recovery() {
        let control = Control::default();
        let pages = (1..=3)
            .map(|n| {
                recover_page(n, &control, |size| {
                    *size = (640, 480);
                    if n == 1 {
                        panic!("decoder");
                    }
                    if n == 2 {
                        anyhow::bail!("render");
                    }
                    Ok(Page {
                        number: n,
                        width: 640,
                        height: 480,
                        blocks: vec![],
                        warnings: vec![],
                        preserve_pdf_text: false,
                    })
                })
                .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(pages[0].width, 640);
        assert!(pages[0].warnings[0].contains("decoder"));
        assert!(pages[1].warnings[0].contains("render"));
        assert_eq!(pages[2].number, 3);
        assert!(pages[2].warnings.is_empty());
        assert!(
            recover_page(4, &control, |_| {
                control.cancel();
                anyhow::bail!("cancel")
            })
            .is_err()
        );
    }

    use super::*;

    #[test]
    #[ignore = "requires the installed Hy-MT3 model and runtime"]
    fn translation_sends_each_page_before_the_document() -> Result<()> {
        let assets = Assets::new(None)?;
        let doc = Document {
            source: "test.pdf".into(),
            source_sha256: String::new(),
            total_pages: 2,
            dpi: 144,
            model: "test",
            backend: String::new(),
            translated: None,
            pages: (1..=2)
                .map(|number| Page {
                    number,
                    width: 400,
                    height: 300,
                    blocks: vec![],
                    preserve_pdf_text: false,
                    warnings: vec![],
                })
                .collect(),
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        Work::Translate {
            documents: vec![(3, Arc::new(doc))],
            target: Default::default(),
            device: Device::Auto,
        }
        .run(None, Some(&assets), &mut None, &Control::default(), &tx)?;
        for n in 1..=2 {
            assert!(matches!(rx.try_recv(), Ok(Event::TranslatedPage(3, p)) if p.number == n));
        }
        assert!(matches!(rx.try_recv(), Ok(Event::Result(3, Ok(d))) if d.translated.is_some()));
        Ok(())
    }

    #[test]
    fn translation_batch_never_exports_a_pending_original_on_failure() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let assets = Assets::new(Some(dir.path().to_owned()))?;
        let settings = Settings {
            translate: Some(Default::default()),
            ..Default::default()
        };
        let file = |name: &str, translated| {
            let path = dir.path().join(name);
            Input {
                path: path.clone(),
                cached: Some(Arc::new(Document {
                    source: path,
                    source_sha256: String::new(),
                    total_pages: 1,
                    dpi: 144,
                    model: "test",
                    backend: String::new(),
                    translated,
                    pages: vec![Page {
                        number: 1,
                        width: 400,
                        height: 300,
                        blocks: vec![],
                        preserve_pdf_text: false,
                        warnings: vec!["test warning".into()],
                    }],
                })),
            }
        };
        let work = |files| Work::Recognize {
            files,
            settings: settings.clone(),
            output: Some((dir.path().to_owned(), vec![Format::Json])),
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        // No OCR engine and no source files. Only the pending document should
        // try translation, which must fail without the optional model.
        let result = work(vec![
            (0, file("ready.pdf", settings.translate.clone())),
            (3, file("pending.pdf", None)),
        ])
        .run(None, Some(&assets), &mut None, &Control::default(), &tx);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains(ocr_rs::assets::TRANSLATOR)
        );
        assert!(dir.path().join("ready.ocr.json").is_file());
        assert!(!dir.path().join("pending.ocr.json").exists());
        assert!(matches!(rx.try_recv(), Ok(Event::Start(3, 2, 2))));
        assert!(matches!(rx.try_recv(), Ok(Event::Result(3, Err(_)))));
        let summary = work(vec![(0, file("cached.pdf", settings.translate.clone()))]).run(
            None,
            None,
            &mut None,
            &Control::default(),
            &tx,
        )?;
        assert!(summary.contains(&warning_note(1)));
        Ok(())
    }
}
