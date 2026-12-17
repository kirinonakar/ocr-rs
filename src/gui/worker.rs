use anyhow::{Context, Result};
use gpui::RenderImage;
use image::{Frame, RgbImage, Rgba, RgbaImage, imageops};
use ocr_rs::locale::tr;
use ocr_rs::message;
use ocr_rs::{
    Assets, Control, Document, Format, Page, Quad, Source,
    batch::{self, Settings},
    export,
    inference::{Device, Engine, Mode},
    translate::Session,
};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Instant,
};
use tokio::sync::mpsc::UnboundedSender;

pub struct Preview {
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
    Start(usize),
    Page(usize, Document),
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
                        let image = if width.max(height) > 3200 {
                            let ratio = 3200. / width.max(height) as f32;
                            imageops::thumbnail(
                                &image,
                                ((width as f32 * ratio) as u32).max(1),
                                ((height as f32 * ratio) as u32).max(1),
                            )
                        } else {
                            image
                        };
                        Ok(Preview {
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
    pub completed: Option<Arc<Document>>,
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
        files: Vec<Input>,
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
        family: String,
        background: bool,
    },
    SavePngZip {
        doc: Arc<Document>,
        path: PathBuf,
        family: String,
        background: bool,
    },
    SavePdf {
        doc: Arc<Document>,
        numbers: Vec<usize>,
        path: PathBuf,
        family: String,
        background: bool,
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
                                let mut loaded =
                                    Engine::new(&assets, device, Mode::Auto, 4096, &control)?;
                                loaded.warm_up(&control)?;
                                let name = loaded.backend().to_owned();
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
        mut engine: Option<&mut Engine>,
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
                for (index, source) in documents {
                    control.check()?;
                    let mut translated = (*source).clone();
                    session.translate_document(&mut translated, &target, control)?;
                    control.check()?;
                    events
                        .send(Event::Result(index, Ok(Arc::new(translated))))
                        .ok()
                        .context(tr("종료됨", "Closed"))?;
                }
                Ok(message!(
                    "번역 완료 · {target}",
                    "Translation complete · {target}"
                ))
            }
            Work::Discover(paths) => {
                let files = batch::collect(&paths, true)?;
                control.check()?;
                let _ = events.send(Event::Files(files));
                Ok(tr("문서를 불러왔습니다", "Documents loaded").to_owned())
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
                family,
                background,
            } => {
                super::png::write(&doc, number, &path, &family, background, control)?;
                Ok(message!("저장 완료 · {}", "Saved · {}", path.display()))
            }
            Work::SavePngZip {
                doc,
                path,
                family,
                background,
            } => {
                super::png::write_zip(&doc, &path, &family, background, control)?;
                Ok(message!("저장 완료 · {}", "Saved · {}", path.display()))
            }
            Work::SavePdf {
                doc,
                numbers,
                path,
                family,
                background,
            } => {
                super::png::write_pdf(&doc, &numbers, &path, &family, background, control)?;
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
                let mut page = engine.correct_with_source(
                    &doc,
                    number,
                    selection,
                    mode,
                    control,
                    source_page.as_mut(),
                )?;
                if let Some(target) = &settings.translate {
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
                engine.set_mode(settings.mode)?;
                let source = Source::open(&doc.source)?;
                if source.fingerprint() != doc.source_sha256 || source.count() != doc.total_pages {
                    anyhow::bail!(tr(
                        "원본 파일이 바뀌어 이 페이지를 다시 인식할 수 없습니다",
                        "The original file changed, so this page cannot be re-recognized"
                    ));
                }
                let result = engine.run_filtered(
                    &source,
                    doc.dpi,
                    settings.skip_pdf_text,
                    Some(&number.to_string()),
                    control,
                    |_| {},
                )?;
                control.check()?;
                let mut page = result
                    .pages
                    .into_iter()
                    .next()
                    .context(tr("페이지 결과가 없습니다", "No page result"))?;
                let source_page = settings.translate.as_ref().map(|_| page.clone());
                if let Some(target) = &settings.translate {
                    let assets = assets.context(tr("모델 준비 실패", "Model not ready"))?;
                    let session = translation
                        .get_or_insert_with(|| Session::new(assets, settings.device));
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
                    .map(|input| input.path.clone())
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
                for (i, (input, job)) in files.into_iter().zip(&jobs).enumerate() {
                    control.check()?;
                    let doc = if let Some(doc) = input
                        .completed
                        .as_ref()
                        .filter(|d| d.pages.len() == d.total_pages)
                    {
                        reused += 1;
                        doc.clone()
                    } else {
                        let native = engine
                            .as_deref_mut()
                            .context(tr("모델 준비 실패", "Model not ready"))?;
                        native.set_mode(settings.mode)?;
                        events
                            .send(Event::Start(i))
                            .ok()
                            .context(tr("종료됨", "Closed"))?;
                        let result = protect(|| {
                            let source = Source::open(&job.path)?;
                            let previous = input.completed.filter(|d| {
                                d.source_sha256 == source.fingerprint()
                                    && d.total_pages == source.count()
                            });
                            let done = previous.as_ref().map_or(0, |d| d.pages.len());
                            let dpi = previous.as_ref().map_or(settings.dpi, |d| d.dpi);
                            let backend = native.backend().to_owned();
                            let mut tail = native.run_filtered(
                                &source,
                                dpi,
                                settings.skip_pdf_text,
                                Some(&format!("{}-", done + 1)),
                                control,
                                |p| {
                                    let _ = events.send(Event::Page(
                                        i,
                                        Document {
                                            source: source.path.clone(),
                                            source_sha256: source.fingerprint().into(),
                                            total_pages: source.count(),
                                            dpi,
                                            model: "PaddleOCR-VL-1.8",
                                            backend: backend.clone(),
                                            translated: None,
                                            pages: vec![p.clone()],
                                        },
                                    ));
                                },
                            )?;
                            if let Some(prev) = previous {
                                tail.pages.splice(0..0, prev.pages.iter().cloned());
                            }
                            if let Some(target) = &settings.translate {
                                let assets = assets
                                    .context(tr("모델 준비 실패", "Model not ready"))?;
                                let session = translation
                                    .get_or_insert_with(|| Session::new(assets, settings.device));
                                session.translate_document(&mut tail, target, control)?;
                            }
                            Ok(tail)
                        });
                        match result {
                            Ok(doc) => {
                                pages += doc.pages.len();
                                warnings +=
                                    doc.pages.iter().map(|p| p.warnings.len()).sum::<usize>();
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
                if let Some((dir, _)) = output {
                    return Ok(message!(
                        "문서 {}개 저장 완료 · 기존 결과 {reused}개 · {}",
                        "Saved {} documents · {reused} reused · {}",
                        jobs.len(),
                        dir.display()
                    ));
                }
                let note = if warnings > 0 {
                    message!(" · 경고 {warnings}건", " · Warnings {warnings}")
                } else {
                    String::new()
                };
                Ok(message!(
                    "{pages}쪽 인식 완료 · {:.1}초{note}",
                    "Processed {pages} pages · {:.1}s{note}",
                    start.elapsed().as_secs_f32()
                ))
            }
        }
    }
}
