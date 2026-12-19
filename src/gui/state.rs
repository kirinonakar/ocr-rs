use super::interaction::Interaction;
use super::preferences::{Preferences, Theme};
use super::worker::{self, Event, Input, ModelWorker, Preview, PreviewRequest, Work};
use anyhow::Result;
use gpui::{
    AppContext, Context, Entity, FocusHandle, KeyDownEvent, RenderImage, ScrollHandle,
    Subscription, Window, point, px,
};
use ocr_rs::locale::Language;
use ocr_rs::locale::tr;
use ocr_rs::{
    Assets, Control, Document, Format, Page,
    batch::{self, ARCHIVES, Settings},
    export,
    inference::{Device, Mode},
    source::{EXTENSIONS, forget_password, password_required, remember_password},
    translate::Target as LanguageTarget,
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

pub const GITHUB: &str = "https://github.com/kirinonakar/ocr-rs";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Languages offered in the translation menu. The first entry is the default.
pub const LANGUAGES: [&str; 9] = [
    "Korean",
    "English",
    "Japanese",
    "Simplified Chinese",
    "Traditional Chinese",
    "Spanish",
    "French",
    "German",
    "Russian",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boxes {
    Off,
    Regions,
    Lines,
    Characters,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    Blocks,
    Markdown,
    #[default]
    Html,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Mode,
    Device,
    Boxes,
    Save,
    Run,
    Models,
    Batch,
    Files,
    FileTab { index: usize, x: u32 },
    HtmlBlock { index: usize, x: u32, y: u32 },
    Interface,
    Region,
    Fonts,
    Translate,
    Recent,
    About,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TabGroup {
    Right,
    Left,
    Others,
}

impl TabGroup {
    pub fn remaining(self, index: usize, len: usize) -> Option<std::ops::Range<usize>> {
        if index >= len {
            return None;
        }
        let keep = match self {
            Self::Right => 0..index + 1,
            Self::Left => index..len,
            Self::Others => index..index + 1,
        };
        (keep.len() < len).then_some(keep)
    }

    fn close(self, index: usize, entries: &mut Vec<Entry>, selected: &mut usize) -> bool {
        let Some(keep) = self.remaining(index, entries.len()) else {
            return false;
        };
        let changed = !keep.contains(selected);
        *selected = if changed { index } else { *selected } - keep.start;
        for entry in entries.drain(keep.end..) {
            forget_password(&entry.path);
        }
        for entry in entries.drain(..keep.start) {
            forget_password(&entry.path);
        }
        changed
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    PasteImage,
    Folder,
    Install,
    Run,
    Batch,
    Cancel,
    CloseAll,
    CloseTabs(usize, TabGroup),
    Toggle(Menu),
    Dismiss,
    SubmitPassword,
    Github,
    Mode(Mode),
    Device(Device),
    Dpi(u32),
    Boxes(Boxes),
    Select(usize),
    Remove(usize),
    Page(isize),
    Zoom(i32),
    Fit,
    Save(Format),
    SavePng,
    SavePdf,
    Include(Format),
    Copy,
    CopyBlock(usize),
    EditBlock(usize),
    DeleteBlock(usize),
    Font(Option<usize>),
    Recent(usize),
    ClearRecent,
    ToggleLayoutDeform,
    SkipPdfText,
    ExcludeRuby,
    AutoBackground,
    TranslationLanguage(usize),
    ToggleTranslation,
    HtmlBackground,
    View(Tab),
    SelectBlock(usize, bool),
    ClearBlock,
    SetLanguage(Language),
    SetTheme(Theme),
    ChangeFolder,
    RevealFolder,
    Mcp(bool),
    Reload,
    Retry(Mode),
    Rerun(Target),
    Undo,
}

/// Scope of a forced re-recognition that ignores previously finished results.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Document,
    Page,
    All,
}

pub struct Entry {
    pub path: PathBuf,
    // Keep pasted source bytes available for preview, OCR and export until tab close.
    clipboard_source: Option<tempfile::TempPath>,
    pub count: usize,
    pub number: usize,
    pub doc: Option<Arc<Document>>,
    // The other version is kept in memory only, with its own edit history.
    alternate: Option<Arc<Document>>,
    // Preview only. Keep the original intact for retry and export.
    translating: Vec<Page>,
    alternate_undo: Option<(usize, Page)>,

    pub error: Option<String>,
    pub running: bool,
    pub undo: Option<(usize, Page)>,
}

fn recognition_inputs(
    entries: &[Entry],
    selected: usize,
    target: Option<Target>,
    language: Option<&LanguageTarget>,
    reuse: bool,
) -> Vec<(usize, Input)> {
    let force = matches!(target, Some(Target::Document | Target::All));
    entries
        .iter()
        .enumerate()
        .filter(|(i, _)| target != Some(Target::Document) || *i == selected)
        .map(|(i, entry)| (i, entry.input(language, reuse, force)))
        .collect()
}

impl Entry {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            clipboard_source: None,
            count: 1,
            number: 1,
            doc: None,
            alternate: None,
            translating: Vec::new(),
            alternate_undo: None,

            error: None,
            running: false,
            undo: None,
        }
    }
    fn from_clipboard(item: Option<gpui::ClipboardItem>) -> Result<Self> {
        use std::io::Write;
        let Some(image) = item
            .into_iter()
            .flat_map(|item| item.entries)
            .find_map(|entry| {
                let gpui::ClipboardEntry::Image(image) = entry else {
                    return None;
                };
                EXTENSIONS
                    .contains(&image.format.extension())
                    .then_some(image)
            })
        else {
            anyhow::bail!(tr(
                "클립보드에 붙여넣을 수 있는 이미지가 없습니다.",
                "No supported image on the clipboard.",
            ));
        };
        let mut file = tempfile::Builder::new()
            .prefix("Clipboard-")
            .suffix(&format!(".{}", image.format.extension()))
            .tempfile()?;
        file.write_all(&image.bytes)?;
        let mut entry = Self::new(file.path().to_owned());
        entry.clipboard_source = Some(file.into_temp_path());
        Ok(entry)
    }

    // A change to the source invalidates the cached translation, never vice versa.
    pub(super) fn invalidate_translation(&mut self) {
        if self.doc.as_ref().is_some_and(|d| d.translated.is_none()) {
            self.alternate = None;
            self.alternate_undo = None;
        }
    }

    fn show_translation(&mut self, target: Option<&LanguageTarget>) {
        // If the requested language isn't cached, show the original while
        // translation is pending. Never translate an earlier translation.
        if let Some(other) = &self.alternate
            && (other.translated.is_none() || other.translated.as_ref() == target)
            && self
                .doc
                .as_ref()
                .is_some_and(|d| d.translated.as_ref() != target)
        {
            std::mem::swap(&mut self.doc, &mut self.alternate);
            std::mem::swap(&mut self.undo, &mut self.alternate_undo);
        }
    }

    fn receive_page(&mut self, page: Document) {
        self.count = page.total_pages;
        if page.pages[0].number == 1 {
            self.doc = Some(Arc::new(page));
            self.undo = None;
        } else {
            self.show_translation(None);
            if let Some(doc) = &mut self.doc {
                Arc::make_mut(doc).pages.extend(page.pages);
            }
        }
        self.alternate = None;
        self.alternate_undo = None;
    }

    fn finish_document(&mut self, doc: Arc<Document>) {
        self.translating.clear();
        self.count = doc.total_pages;
        // Page events contain the unmodified OCR pages, including resumed pages.
        self.alternate = self.doc.take().filter(|d| {
            doc.translated.is_some() && d.translated.is_none() && d.pages.len() == doc.pages.len()
        });
        self.doc = Some(doc);
        self.alternate_undo = self.undo.take().filter(|_| self.alternate.is_some());
    }

    pub fn complete(&self, target: Option<&LanguageTarget>) -> bool {
        self.doc
            .as_ref()
            .is_some_and(|d| d.pages.len() == d.total_pages && d.translated.as_ref() == target)
    }

    fn input(&self, target: Option<&LanguageTarget>, reuse: bool, force: bool) -> Input {
        let cached = if force {
            None
        } else if self.complete(target) {
            // A normal single-document Run again intentionally starts over.
            self.doc.clone().filter(|_| reuse)
        } else {
            // The final Page event can arrive before translation fails or
            // is cancelled. Keep those OCR pages, including manual edits.
            self.doc
                .iter()
                .chain(&self.alternate)
                .find(|d| d.translated.is_none())
                .cloned()
        };
        Input {
            path: self.path.clone(),
            cached,
        }
    }
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string()
    }
    pub fn page(&self) -> Option<&Page> {
        self.translating
            .get(self.number - 1)
            .or_else(|| self.doc.as_ref()?.pages.get(self.number - 1))
    }

    pub fn page_translated(&self) -> bool {
        self.translating.get(self.number - 1).is_some()
            || self.doc.as_ref().is_some_and(|doc| doc.translated.is_some())
    }
}

/// A block being corrected in the active result view.
pub struct Editing {
    pub index: usize,
    pub editor: Entity<super::editor::BlockEditor>,
    _events: Subscription,
    _blur: Subscription,
}

/// A password request for an encrypted PDF, shown as a modal dialog.
pub struct PasswordPrompt {
    pub path: PathBuf,
    pub input: String,
    /// True when the previously submitted password was rejected.
    pub failed: bool,
}

pub struct Workspace {
    pub ui: Preferences,
    pub options: ocr_rs::output_options::OutputOptions,
    pub fonts: Vec<String>,
    pub focus: FocusHandle,
    pub assets: Assets,
    pub ready: bool,
    pub backend: Option<String>,
    pub loading: Option<Control>,
    pub load_message: String,
    pub model_error: Option<String>,
    config_dir: PathBuf,
    pub(super) generation: u64,
    worker: ModelWorker,
    pub logo: Arc<RenderImage>,
    pub entries: Vec<Entry>,
    pub selected: usize,
    pub selected_block: Option<usize>,
    pub editing: Option<Editing>,
    pub menu: Option<Menu>,
    pub password: Option<PasswordPrompt>,
    /// Path whose submitted password is being verified by the preview worker.
    verifying: Option<PathBuf>,
    pub settings: Settings,
    pub formats: Vec<Format>,
    pub boxes: Boxes,
    pub tab: Tab,
    /// Show the original page raster under the positioned HTML preview.
    pub html_background: bool,
    pub interaction: Interaction,
    pub preview: Option<Preview>,
    // Display only. Never use the previous raster for the new page's OCR or selection.
    previous_preview: Option<Preview>,
    pub preview_error: Option<String>,
    pub zoom: i32, // 0 is fit page, otherwise percent of original width
    pub preview_scroll: ScrollHandle,
    pub result_scroll: ScrollHandle,
    pub tabs: ScrollHandle,
    pub message: String,
    pub error: bool,
    pub busy: Option<Control>,
    picking: bool,
    pub progress: Option<(usize, usize)>,
    pub preview_size: (f32, f32),
    ticket: usize,
    preview_tx: mpsc::Sender<PreviewRequest>,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(stop) = &self.busy {
            stop.cancel();
        }
        if let Some(stop) = &self.loading {
            stop.cancel();
        }
    }
}

impl Workspace {
    pub fn new(
        assets: Assets,
        inputs: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = Assets::config_dir().unwrap_or_else(|_| assets.root.clone());
        Self::with_config(assets, config, inputs, window, cx)
    }

    pub fn with_config(
        assets: Assets,
        config_dir: PathBuf,
        inputs: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ui = Preferences::load(&config_dir, window.appearance());
        ui.apply(window);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<Event>();
        cx.spawn(async move |this, cx| {
            while let Some(msg) = events.recv().await {
                if this.update(cx, |this, cx| this.handle(msg, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let logo = image::load_from_memory(include_bytes!("../../app.png"))
            .unwrap()
            .thumbnail(96, 96)
            .into_rgba8();
        let mut logo = logo;
        for p in logo.pixels_mut() {
            p.0.swap(0, 2);
        }
        let logo = Arc::new(RenderImage::new(vec![image::Frame::new(logo)]));
        let options = ocr_rs::output_options::OutputOptions::read(&config_dir);
        let mut fonts = window.text_system().all_font_names();
        fonts.retain(|s| !s.starts_with('@'));
        fonts.sort_unstable_by_key(|s| s.to_lowercase());
        fonts.dedup();
        let mut state = Self {
            ui,
            ready: assets.ready(),
            assets,
            focus,
            logo,
            entries: Vec::new(),
            selected: 0,
            selected_block: None,
            editing: None,
            menu: None,
            password: None,
            verifying: None,
            settings: Settings {
                use_layout_deform: options.use_layout_deform,
                skip_pdf_text: options.skip_pdf_text,
                translate: options.translation_target(),
                ..Settings::default()
            },
            options,
            fonts,
            formats: vec![Format::Md, Format::Pdf],
            boxes: Boxes::Lines,
            tab: Tab::Html,
            html_background: true,
            interaction: Interaction::default(),
            preview: None,
            previous_preview: None,
            preview_error: None,
            zoom: 0,
            preview_scroll: ScrollHandle::new(),
            result_scroll: ScrollHandle::new(),
            tabs: ScrollHandle::new(),
            message: String::new(),
            error: false,
            busy: None,
            picking: false,
            progress: None,
            preview_size: (0., 0.),
            ticket: 0,
            preview_tx: worker::preview_worker(tx.clone()),
            worker: ModelWorker::new(tx),
            config_dir,
            backend: None,
            loading: None,
            generation: 0,
            load_message: String::new(),
            model_error: None,
        };
        state.preload();
        if !inputs.is_empty() {
            state.discover(inputs, cx);
        }
        state
    }

    pub fn output_font(&self) -> gpui::Font {
        let mut face = super::components::document_font();
        if let Some(name) = self
            .fonts
            .iter()
            .find(|f| f.eq_ignore_ascii_case(self.options.family()))
        {
            face.family = name.clone().into();
        }
        face
    }
    pub fn current(&self) -> Option<&Entry> {
        self.entries.get(self.selected)
    }
    pub fn page(&self) -> Option<&Page> {
        self.current().and_then(Entry::page)
    }
    pub fn can_save_all(&self) -> bool {
        !self.entries.is_empty() && self.pending() == 0
    }

    pub fn pending(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| !e.complete(self.settings.translate.as_ref()))
            .count()
    }

    fn preload(&mut self) {
        if let Some(previous) = self.loading.take() {
            previous.cancel();
        }
        self.generation += 1;
        self.backend = None;
        self.model_error = None;
        self.ready = self.assets.ready();
        self.load_message = tr("모델 로딩 중", "Loading models").to_owned();
        match self
            .worker
            .preload(self.generation, self.assets.clone(), self.settings.device)
        {
            Ok(c) => self.loading = Some(c),
            Err(e) => self.model_error = Some(e.to_string()),
        }
    }

    pub fn use_folder(&mut self, path: PathBuf) -> Result<()> {
        let assets = Assets::new(Some(path))?;
        assets.save_location(&self.config_dir)?;
        self.assets = assets;
        self.preload();
        self.message.clear();
        Ok(())
    }

    fn reveal(&self) -> Result<()> {
        std::fs::create_dir_all(&self.assets.root)?;
        let explorer =
            PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()))
                .join("explorer.exe");
        std::process::Command::new(explorer)
            .arg(&self.assets.root)
            .spawn()?;
        Ok(())
    }

    fn launch(&mut self, work: Work, label: &str) {
        if self.busy.is_some() {
            return;
        }
        self.menu = None;
        self.message = label.to_owned();
        self.error = false;
        match self.worker.launch(work) {
            Ok(stop) => self.busy = Some(stop),
            Err(e) => self.fail(e),
        }
    }
    fn fail(&mut self, error: anyhow::Error) {
        self.error = true;
        self.message = format!("{error:#}");
    }
    pub fn discover(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.picking && !paths.is_empty() {
            self.launch(
                Work::Discover(paths),
                tr("파일 목록 읽는 중", "Reading files…"),
            );
            cx.notify();
        }
    }

    fn handle(&mut self, msg: Event, cx: &mut Context<Self>) {
        match msg {
            Event::Loading(ticket, message) => {
                if ticket == self.generation {
                    self.load_message = message;
                }
            }
            Event::Loaded(ticket, result) => {
                if ticket != self.generation {
                    return;
                }
                self.loading = None;
                match result {
                    Ok(backend) => self.backend = backend,
                    Err(e) => self.model_error = Some(format!("{e:#}")),
                }
            }
            Event::Corrected(i, number, page, original) => {
                if let Some(entry) = self.entries.get_mut(i)
                    && let Some(doc) = &mut entry.doc
                    && number <= doc.pages.len()
                {
                    if let Some(original) = original
                        && let Some(source) = &mut entry.alternate
                    {
                        let previous = &mut Arc::make_mut(source).pages[number - 1];
                        entry.alternate_undo =
                            Some((number, std::mem::replace(previous, original)));
                    }
                    let previous = &mut Arc::make_mut(doc).pages[number - 1];
                    entry.undo = Some((number, std::mem::replace(previous, page)));
                    entry.invalidate_translation();
                    self.interaction.clear_selection();
                    self.selected_block = None;
                }
            }
            Event::Status(message) => {
                if !self.busy.as_ref().is_some_and(Control::cancelled) {
                    self.message = message;
                }
            }
            Event::Preview(ticket, result) => {
                if ticket != self.ticket {
                    return;
                }
                self.clear_previous_preview(cx);
                match result {
                    Ok(preview) => {
                        self.verifying = None;
                        if let Some(entry) = self.entries.get_mut(self.selected) {
                            entry.count = preview.count;
                        }
                        self.preview = Some(preview);
                    }
                    Err(e) if password_required(&e) => {
                        if let Some(path) = self.current().map(|e| e.path.clone()) {
                            let failed = self.verifying.take().as_ref() == Some(&path);
                            self.preview_error = None;
                            self.password = Some(PasswordPrompt {
                                path,
                                input: String::new(),
                                failed,
                            });
                        } else {
                            self.preview_error = Some(format!("{e:#}"));
                        }
                    }
                    Err(e) => {
                        self.verifying = None;
                        self.preview_error = Some(format!("{e:#}"));
                    }
                }
            }
            Event::Files(files) => {
                self.options.remember(&files);
                if let Err(e) = self.options.save(&self.config_dir) {
                    self.fail(e);
                }
                let mut known: std::collections::HashMap<_, _> = self
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(i, e)| (e.path.to_string_lossy().to_lowercase(), i))
                    .collect();
                let mut first = None;
                for path in files {
                    let index = *known
                        .entry(path.to_string_lossy().to_lowercase())
                        .or_insert_with(|| {
                            self.entries.push(Entry::new(path));
                            self.entries.len() - 1
                        });
                    first.get_or_insert(index);
                }
                self.selected = first.unwrap_or(0);
                self.repreview(cx);
            }
            Event::Start(i, current, total) => {
                if let Some(e) = self.entries.get_mut(i) {
                    e.running = true;
                    e.error = None;

                    if i == self.selected {
                        self.selected_block = None;
                    }
                }
                self.progress = Some((current, total));
            }
            Event::Page(i, p) => {
                if let Some(e) = self.entries.get_mut(i) {
                    e.receive_page(p);
                }
            }
            Event::TranslatedPage(i, page) => {
                if let Some(e) = self.entries.get_mut(i) {
                    if self.selected == i && e.number == page.number {
                        self.selected_block = None;
                    }
                    e.translating.push(page);
                }
            }
            Event::Result(i, result) => {
                let mut ask = None;
                if let Some(e) = self.entries.get_mut(i) {
                    e.running = false;

                    match result {
                        Ok(doc) => {
                            e.error = None;
                            e.finish_document(doc);
                        }
                        Err(error) if !self.busy.as_ref().is_some_and(Control::cancelled) => {
                            if password_required(&error) {
                                ask = Some(e.path.clone());
                            }
                            e.error = Some(format!("{error:#}"))
                        }
                        Err(_) => {}
                    }
                }
                if let Some(path) = ask {
                    self.selected = i;
                    self.repreview(cx);
                    self.password = Some(PasswordPrompt {
                        path,
                        input: String::new(),
                        failed: false,
                    });
                }
            }
            Event::Finish(result) => {
                let cancelled = self.busy.take().is_some_and(|c| c.cancelled());
                self.ready = self.assets.ready();
                if self.ready
                    && self.backend.is_none()
                    && self.loading.is_none()
                    && result.is_ok()
                    && self.model_error.is_none()
                {
                    self.preload();
                }
                self.progress = None;
                for e in &mut self.entries {
                    e.running = false;
                    e.translating.clear();
                }
                if cancelled {
                    self.error = false;
                    self.message = tr(
                        "취소됨 · 완료된 페이지를 보존했습니다",
                        "Cancelled · Finished pages retained",
                    )
                    .into();
                } else {
                    match result {
                        Ok(message) => {
                            self.error = false;
                            self.message = message;
                        }
                        Err(e) => self.fail(e),
                    }
                }
            }
        }
        cx.notify();
    }

    /// Route typing to the password dialog while it is open.
    fn password_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if self.password.is_none() {
            return;
        }
        let modifiers = keystroke.modifiers;
        match keystroke.key.as_str() {
            "escape" => {
                self.password = None;
                self.verifying = None;
            }
            "enter" => {
                self.submit_password(cx);
                return;
            }
            "backspace" if !modifiers.control => {
                if let Some(prompt) = self.password.as_mut() {
                    prompt.input.pop();
                }
            }
            "v" if modifiers.control => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    if let Some(prompt) = self.password.as_mut() {
                        prompt.input.extend(text.chars().filter(|c| !c.is_control()));
                    }
                }
            }
            _ if !modifiers.control && !modifiers.alt => {
                if let Some(text) = &keystroke.key_char {
                    if let Some(prompt) = self.password.as_mut() {
                        prompt.input.extend(text.chars().filter(|c| !c.is_control()));
                    }
                }
            }
            _ => return,
        }
        cx.notify();
    }

    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.password.take() else {
            return;
        };
        if prompt.input.is_empty() {
            self.password = Some(prompt);
            return;
        }
        remember_password(&prompt.path, &prompt.input);
        if let Some(entry) = self.entries.get_mut(self.selected) {
            entry.error = None;
        }
        // The preview worker verifies the password; a wrong one reopens the
        // dialog with an error message.
        if self.current().is_some_and(|e| e.path == prompt.path) {
            self.repreview(cx);
            self.verifying = Some(prompt.path);
        }
        cx.notify();
    }

    /// The raster currently on screen, including during a pending page turn.
    pub fn displayed_preview(&self) -> Option<&Preview> {
        self.preview.as_ref().or(self.previous_preview.as_ref())
    }

    fn clear_previous_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(old) = self.previous_preview.take() {
            cx.drop_image(old.image, None);
        }
    }

    fn repreview(&mut self, cx: &mut Context<Self>) {
        self.clear_previous_preview(cx);
        self.zoom = 0;
        self.request_preview(cx);
    }

    fn request_preview(&mut self, cx: &mut Context<Self>) {
        self.ticket += 1;
        self.editing = None;
        self.interaction.clear_selection();
        if let Some(old) = self.preview.take() {
            cx.drop_image(old.image, None);
        }
        self.preview_error = None;
        self.password = None;
        self.verifying = None;
        self.selected_block = None;
        self.preview_scroll.set_offset(point(px(0.), px(0.)));
        self.result_scroll.set_offset(point(px(0.), px(0.)));
        if let Some(e) = self.current() {
            self.tabs.scroll_to_item(self.selected);
            let _ = self.preview_tx.send(PreviewRequest {
                ticket: self.ticket,
                path: e.path.clone(),
                page: e.number,
                dpi: self.settings.dpi,
            });
        }
    }

    fn copy(&mut self, index: Option<usize>) -> Result<()> {
        let text = if let Some(i) = index {
            self.page()
                .and_then(|p| p.blocks.get(i))
                .map(|b| b.markdown.clone())
        } else {
            self.current()
                .and_then(|e| e.doc.as_ref())
                .map(|d| d.markdown())
        };
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            let text = if self.options.exclude_ruby {
                ocr_rs::inline::without_ruby(&text)
            } else {
                std::borrow::Cow::Borrowed(text.as_str())
            };
            export::copy_text(&text)?;
            self.message = if index.is_some() {
                tr("선택한 영역을 복사했습니다", "Block copied")
            } else {
                tr(
                    "문서 전체를 Markdown으로 복사했습니다",
                    "Document copied as Markdown",
                )
            }
            .to_owned();
            self.error = false;
        }
        Ok(())
    }

    fn switch_translation(&mut self) {
        let target = self.settings.translate.as_ref();
        let mut documents = Vec::new();
        for (index, entry) in self.entries.iter_mut().enumerate() {
            entry.show_translation(target);
            if target.is_some()
                && let Some(doc) = &entry.doc
                && doc.translated.is_none()
                && !doc.pages.is_empty()
            {
                documents.push((index, doc.clone()));
            }
        }
        self.selected_block = None;
        self.interaction = Interaction::default();
        if let Some(target) = target
            && !documents.is_empty()
        {
            self.launch(
                Work::Translate {
                    documents,
                    target: target.clone(),
                    device: self.settings.device,
                },
                tr(
                    "인식 결과 번역 준비 중",
                    "Preparing to translate OCR results",
                ),
            );
        }
    }

    fn run(&mut self, output: Option<PathBuf>, target: Option<Target>) {
        if self.entries.is_empty() {
            return;
        }
        let multiple = self.entries.len() > 1;
        let reuse = multiple || output.is_some();
        if output.is_none() && multiple && self.pending() == 0 && target.is_none() {
            self.message = tr(
                "모든 문서의 인식이 끝났습니다",
                "All documents are already recognized",
            )
            .to_owned();
            return;
        }
        let files = recognition_inputs(
            &self.entries,
            self.selected,
            target,
            self.settings.translate.as_ref(),
            reuse,
        );
        if (!self.ready || self.model_error.is_some())
            && files.iter().any(|(_, f)| f.full_document().is_none())
        {
            self.menu = Some(Menu::Models);
            return;
        }
        self.launch(
            Work::Recognize {
                settings: self.settings.clone(),
                files,
                output: output.map(|d| (d, self.formats.clone())),
            },
            if target.is_some() {
                tr("다시 인식 준비 중", "Preparing to re-recognize")
            } else {
                tr("작업 준비 중", "Preparing job")
            },
        );
    }

    pub(super) fn edit_block(&mut self, i: usize, text: String) {
        let Some(mut page) = self.page().cloned() else {
            return;
        };
        let Some(block) = page.blocks.get_mut(i) else {
            return;
        };
        if block.text == text {
            return;
        }
        if text.trim().is_empty() {
            page.blocks.remove(i);
        } else if let Err(e) = block.edit(&text) {
            self.fail(e);
            return;
        }
        self.handle_edit(page);
    }
    pub(super) fn delete_block(&mut self, i: usize) {
        let Some(mut page) = self.page().cloned() else {
            return;
        };
        if i >= page.blocks.len() {
            return;
        }
        page.blocks.remove(i);
        self.editing = None;
        let e = &mut self.entries[self.selected];
        e.invalidate_translation();
        if let Some(doc) = &mut e.doc {
            let old = std::mem::replace(&mut Arc::make_mut(doc).pages[e.number - 1], page);
            e.undo = Some((e.number, old));
            self.selected_block = None;
            self.interaction.clear_selection();
            self.error = false;
            self.message = tr(
                "영역을 삭제했습니다 · Ctrl+Z로 취소",
                "Block deleted · Ctrl+Z to undo",
            )
            .into();
        }
    }
    fn handle_edit(&mut self, page: Page) {
        let e = &mut self.entries[self.selected];
        e.invalidate_translation();
        if let Some(doc) = &mut e.doc {
            let old = std::mem::replace(&mut Arc::make_mut(doc).pages[e.number - 1], page);
            e.undo = Some((e.number, old));
            self.selected_block = None;
            self.interaction.clear_selection();
            self.error = false;
            self.message = tr(
                "영역을 수정했습니다 · Ctrl+Z로 취소",
                "Block edited · Ctrl+Z to undo",
            )
            .into();
        }
    }

    /// Share the editor and undo history across both result views.
    fn begin_edit(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .editing
            .as_ref()
            .is_some_and(|editing| editing.index == i)
        {
            return;
        }
        let Some(text) = self
            .page()
            .and_then(|page| page.blocks.get(i))
            .map(|block| block.text.clone())
        else {
            return;
        };
        let palette = self.ui.theme.palette();
        let font = self.output_font();
        let editor = cx.new(|cx| super::editor::BlockEditor::new(text, font, palette, cx));
        let focus = editor.read(cx).focus.clone();
        let entity = cx.entity();
        let events = cx.subscribe_in(
            &editor,
            window,
            move |this, _, event: &super::editor::EditorEvent, window, cx| {
                let apply = matches!(event, super::editor::EditorEvent::Apply);
                this.finish_edit(apply, window, cx);
            },
        );
        let deferred = entity.clone();
        let blur = cx.on_blur(&focus, window, move |_, window, cx| {
            let entity = deferred.clone();
            window.defer(cx, move |window, cx| {
                let _ = entity.update(cx, |this, cx| this.finish_edit(true, window, cx));
            });
        });
        self.selected_block = Some(i);
        if self.tab == Tab::Blocks {
            self.result_scroll.scroll_to_item(i);
        }
        self.editing = Some(Editing {
            index: i,
            editor,
            _events: events,
            _blur: blur,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn finish_edit(&mut self, apply: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        if apply {
            let text = editing.editor.read(cx).text();
            self.edit_block(editing.index, text);
        }
        drop(editing);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn select_block(&mut self, i: usize, from_image: bool) {
        self.selected_block = Some(i);
        if from_image && self.tab != Tab::Html {
            if self.tab == Tab::Blocks {
                self.result_scroll.scroll_to_item(i);
            }
        } else if let Some(page) = self.page()
            && let Some(b) = page.blocks.get(i)
        {
            let [x, y] = b.quad.point(0.5, 0.5);
            let (w, h) = self.preview_size;
            let area = self.preview_scroll.bounds().size;
            let x = (x / page.width as f32 * w + 20. - f32::from(area.width) * 0.5).max(0.);
            let y = (y / page.height as f32 * h + 20. - f32::from(area.height) * 0.5).max(0.);
            let max = self.preview_scroll.max_offset();
            self.preview_scroll
                .set_offset(point(-px(x).min(max.x), -px(y).min(max.y)));
        }
    }

    pub fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        use Action::*;
        if self.picking {
            return;
        }
        if self.tab == Tab::Html && self.editing.is_some() {
            self.finish_edit(true, window, cx);
        }
        let menu = self.menu.take();
        let busy = self.busy.is_some();
        match action {
            Dismiss => {
                self.password = None;
                self.verifying = None;
            }
            SubmitPassword => self.submit_password(cx),
            Github => {
                cx.open_url(GITHUB);
                self.menu = Some(Menu::About);
            }
            ExcludeRuby | AutoBackground => {
                let flag = match action {
                    AutoBackground => &mut self.options.auto_background,
                    _ => &mut self.options.exclude_ruby,
                };
                *flag = !*flag;
                if let Err(e) = self.options.save(&self.config_dir) {
                    self.fail(e);
                }
                self.menu = Some(Menu::Interface);
            }
            Font(index) => {
                self.options.font = index.and_then(|i| self.fonts.get(i).cloned());
                if let Err(e) = self.options.save(&self.config_dir) {
                    self.fail(e);
                }
                self.menu = Some(Menu::Interface);
            }
            ToggleLayoutDeform | SkipPdfText if !busy => {
                if matches!(action, ToggleLayoutDeform) {
                    self.settings.use_layout_deform = !self.settings.use_layout_deform;
                    self.options.use_layout_deform = self.settings.use_layout_deform;
                } else {
                    self.settings.skip_pdf_text = !self.settings.skip_pdf_text;
                    self.options.skip_pdf_text = self.settings.skip_pdf_text;
                }
                if let Err(e) = self.options.save(&self.config_dir) {
                    self.fail(e);
                }
                self.menu = Some(Menu::Interface);
            }
            TranslationLanguage(_) | ToggleTranslation if !busy => {
                self.finish_edit(true, window, cx);
                if let TranslationLanguage(index) = action {
                    self.options.translation_language =
                        ocr_rs::translate::Target::new(LANGUAGES[index]);
                    self.menu = Some(Menu::Interface);
                } else {
                    self.options.translation_enabled = !self.options.translation_enabled;
                }
                let target = self.options.translation_target();
                if target != self.settings.translate {
                    self.settings.translate = target;
                    self.switch_translation();
                }
                if let Err(e) = self.options.save(&self.config_dir) {
                    self.fail(e);
                }
            }
            Recent(i) if !busy => {
                if let Some(p) = self.options.recent.get(i).cloned() {
                    self.discover(vec![p], cx);
                }
            }
            ClearRecent => {
                self.options.recent.clear();
                if let Err(e) = self.options.save(&self.config_dir) {
                    self.fail(e);
                }
            }
            SetLanguage(_) | SetTheme(_) => {
                if let SetLanguage(language) = action {
                    self.ui.language = language;
                }
                if let SetTheme(theme) = action {
                    self.ui.theme = theme;
                }
                self.ui.apply(window);
                if !busy {
                    self.message.clear();
                    self.error = false;
                }
                if let Err(e) = self.ui.save(&self.config_dir) {
                    self.fail(e);
                }
                self.menu = Some(Menu::Interface);
            }
            ChangeFolder if !busy => self.pick(Action::ChangeFolder, window, cx),
            RevealFolder => {
                if let Err(e) = self.reveal() {
                    self.fail(e);
                }
                self.menu = Some(Menu::Models);
            }
            Reload if !busy => self.preload(),
            Mcp(toml) => {
                let copied = std::env::current_exe()
                    .map_err(anyhow::Error::from)
                    .and_then(|exe| {
                        let cli = exe.with_file_name("ocr-rs-cli.exe");
                        export::copy_text(&mcp_config(&cli, &self.assets.root, toml)?)
                    });
                match copied {
                    Ok(()) => {
                        self.error = false;
                        self.message =
                            tr("MCP 설정을 복사했습니다", "MCP configuration copied").to_owned();
                    }
                    Err(e) => self.fail(e),
                }
            }
            Retry(mode) if !busy => {
                if let Some(selection) = self.interaction.selection
                    && let Some(entry) = self.current()
                    && let Some(doc) = entry.doc.clone()
                {
                    self.launch(
                        Work::Correct {
                            index: self.selected,
                            number: entry.number,
                            original: entry.alternate.clone().filter(|_| doc.translated.is_some()),
                            doc,
                            selection,
                            mode,
                            settings: self.settings.clone(),
                        },
                        tr("선택 영역 확대 인식 중", "Recognizing enlarged selection"),
                    );
                }
            }
            Rerun(Target::Page) if !busy => {
                if let Some(entry) = self.current()
                    && let Some(doc) = entry.doc.clone()
                {
                    self.launch(
                        Work::RetryPage {
                            index: self.selected,
                            number: entry.number,
                            doc,
                            settings: self.settings.clone(),
                        },
                        tr("페이지 다시 인식 중", "Re-recognizing page"),
                    );
                }
            }
            Rerun(target) if !busy => self.run(None, Some(target)),
            Undo if !busy => {
                if let Some(e) = self.entries.get_mut(self.selected)
                    && let Some((n, old)) = e.undo.take()
                    && let Some(doc) = &mut e.doc
                    && let Some(page) = Arc::make_mut(doc).pages.get_mut(n - 1)
                {
                    *page = old;
                    e.invalidate_translation();
                    self.selected_block = None;
                    self.interaction.clear_selection();
                    self.error = false;
                    self.message =
                        tr("이전 인식 결과로 되돌렸습니다", "Restored previous result").into();
                }
            }
            Toggle(super::state::Menu::Save) | Save(_) | SavePng | SavePdf
                if self
                    .current()
                    .and_then(|e| e.doc.as_ref())
                    .is_some_and(|doc| doc.translated != self.settings.translate) =>
            {
                self.error = true;
                self.message = tr(
                    "번역이 끝나지 않았습니다. 실행을 눌러 계속하거나 번역을 끄고 원문을 저장하세요.",
                    "Translation is pending. Run to continue or turn off Translate to save the original.",
                )
                .into();
            }
            Toggle(which) => {
                if menu != Some(which) {
                    if let Menu::HtmlBlock { index, .. } = which {
                        self.select_block(index, false);
                    }
                    self.menu = Some(which);
                }
            }
            Open | Folder if !busy => self.pick(action, window, cx),
            PasteImage if !busy => match Entry::from_clipboard(cx.read_from_clipboard()) {
                Ok(entry) => {
                    self.selected = self.entries.len();
                    self.entries.push(entry);
                    self.repreview(cx);
                    self.error = false;
                    self.message = tr("이미지를 붙여넣었습니다.", "Image pasted.").into();
                }
                Err(error) => self.fail(error),
            },
            Remove(i) if !busy && i < self.entries.len() => {
                forget_password(&self.entries[i].path);
                self.entries.remove(i);
                if self.selected > i {
                    self.selected -= 1;
                }
                self.selected = self.selected.min(self.entries.len().saturating_sub(1));
                self.repreview(cx);
            }
            CloseTabs(index, group) if !busy => {
                if group.close(index, &mut self.entries, &mut self.selected) {
                    self.repreview(cx);
                } else if !self.entries.is_empty() {
                    self.tabs.scroll_to_item(self.selected);
                }
            }
            CloseAll if !busy => {
                for entry in &self.entries {
                    forget_password(&entry.path);
                }
                self.entries.clear();
                self.selected = 0;
                self.repreview(cx);
                self.message.clear();
                self.error = false;
            }
            Select(i) if i < self.entries.len() => {
                self.selected = i;
                self.repreview(cx);
            }
            Page(delta) => {
                if let Some(e) = self.entries.get_mut(self.selected) {
                    let next = e.number.saturating_add_signed(delta).clamp(1, e.count);
                    if next != e.number {
                        e.number = next;
                        // Rapid turns keep the last completed page until the latest reply.
                        if let Some(old) = self.preview.take() {
                            self.previous_preview = Some(old);
                        }
                        self.request_preview(cx);
                    }
                }
            }
            Run if !busy => self.run(None, None),
            Batch if !busy && !self.formats.is_empty() => self.pick(action, window, cx),
            Cancel => {
                if let Some(stop) = &self.busy {
                    stop.cancel();
                    self.message = tr("취소 중…", "Cancelling…").to_owned();
                }
            }
            Install if !busy => {
                self.model_error = None;
                self.launch(
                    Work::Install(self.assets.clone()),
                    tr("다운로드 준비 중", "Preparing download…"),
                );
            }
            Mode(m) if !busy => self.settings.mode = m,
            Device(d) if !busy && d != self.settings.device => {
                self.settings.device = d;
                self.preload();
            }
            Dpi(dpi) if !busy => {
                self.settings.dpi = dpi;
                self.repreview(cx);
            }
            Boxes(b) => self.boxes = b,
            HtmlBackground => self.html_background = !self.html_background,
            Fit => {
                self.zoom = 0;
                self.preview_scroll.set_offset(point(px(0.), px(0.)));
            }
            Zoom(delta) => {
                if let Some(p) = self.displayed_preview() {
                    let current = if self.zoom == 0 {
                        (self.preview_size.0 * 100. / p.width as f32).round() as i32
                    } else {
                        self.zoom
                    };
                    self.zoom = if delta > 0 {
                        current + (current / 4).max(2)
                    } else {
                        current - (current / 5).max(2)
                    }
                    .clamp(1, 500);
                }
            }
            View(tab) => {
                self.editing = None;
                self.tab = tab;
                self.result_scroll.set_offset(point(px(0.), px(0.)));
            }
            SelectBlock(i, left) => self.select_block(i, left),
            ClearBlock => {
                self.selected_block = None;
                self.interaction.clear_selection();
            }
            Copy => {
                if let Err(e) = self.copy(None) {
                    self.fail(e);
                }
            }
            EditBlock(i) if !busy => {
                self.begin_edit(i, window, cx);
            }
            DeleteBlock(i) if !busy => {
                self.delete_block(i);
            }
            CopyBlock(i) => {
                if let Err(e) = self.copy(Some(i)) {
                    self.fail(e);
                }
            }
            Include(f) => {
                if self.formats.contains(&f) {
                    self.formats.retain(|v| *v != f);
                } else {
                    self.formats.push(f);
                }
                self.menu = Some(super::state::Menu::Batch);
            }
            Save(_) | SavePng | SavePdf if !busy => self.pick(action, window, cx),
            _ => {}
        }
        cx.notify();
    }

    // rfd's Windows async implementation runs the modal COM loop on
    // a dedicated STA thread. Never nest it inside an active GPUI update.
    fn pick(&mut self, action: Action, window: &Window, cx: &mut Context<Self>) {
        let dialog = rfd::AsyncFileDialog::new().set_parent(window);
        let folder = self.assets.root.clone();
        let doc = self.current().and_then(|e| e.doc.clone());
        self.picking = true;
        cx.spawn(async move |this, cx| {
            let files = match action {
                Action::Open => {
                    let filter: Vec<&str> = EXTENSIONS.iter().chain(ARCHIVES).copied().collect();
                    dialog
                        .set_title(tr(
                            "PDF, 이미지 및 ZIP 열기",
                            "Open PDFs, images and ZIPs",
                        ))
                        .add_filter(tr("PDF, 이미지 및 ZIP", "PDFs, images and ZIPs"), &filter)
                        .pick_files()
                        .await
                        .unwrap_or_default()
                }
                Action::Save(f) => {
                    if let Some(doc) = &doc {
                        let name = format!(
                            "{}.ocr.{}",
                            doc.source.file_stem().unwrap_or_default().to_string_lossy(),
                            f.ext()
                        );
                        dialog
                            .add_filter(f.ext(), &[f.ext()])
                            .set_file_name(name)
                            .save_file()
                            .await
                            .into_iter()
                            .collect()
                    } else {
                        vec![]
                    }
                }
                Action::SavePng => {
                    if let Some(doc) = &doc {
                        let archive = batch::archive(&doc.source);
                        let (ext, filter) = if archive {
                            ("zip", tr("ZIP 압축", "ZIP archive"))
                        } else {
                            ("png", tr("PNG 이미지", "PNG image"))
                        };
                        let name = format!(
                            "{}.ocr.{ext}",
                            doc.source.file_stem().unwrap_or_default().to_string_lossy()
                        );
                        dialog
                            .add_filter(filter, &[ext])
                            .set_file_name(name)
                            .save_file()
                            .await
                            .into_iter()
                            .collect()
                    } else {
                        vec![]
                    }
                }
                Action::SavePdf => {
                    if let Some(doc) = &doc {
                        let name = format!(
                            "{}.ocr.pdf",
                            doc.source.file_stem().unwrap_or_default().to_string_lossy()
                        );
                        dialog
                            .add_filter(tr("PDF 문서", "PDF document"), &["pdf"])
                            .set_file_name(name)
                            .save_file()
                            .await
                            .into_iter()
                            .collect()
                    } else {
                        vec![]
                    }
                }
                _ => {
                    let dialog = match action {
                        Action::ChangeFolder => dialog
                            .set_directory(folder)
                            .set_title(tr("모델 폴더 선택", "Choose a model folder")),
                        Action::Batch => dialog
                            .set_title(tr("일괄 저장할 폴더 선택", "Select a batch output folder")),
                        _ => dialog.set_title(tr(
                            "폴더 추가 · 하위 폴더 포함",
                            "Add folder and subfolders",
                        )),
                    };
                    dialog.pick_folder().await.into_iter().collect()
                }
            };
            let paths: Vec<_> = files.into_iter().map(|f| f.path().to_owned()).collect();
            let _ = this.update(cx, |s, cx| {
                s.picking = false;
                if action == Action::ChangeFolder {
                    s.menu = Some(Menu::Models);
                }
                if let Some(mut path) = paths.first().cloned() {
                    match action {
                        Action::ChangeFolder => {
                            if let Err(e) = s.use_folder(path) {
                                s.fail(e);
                            }
                        }
                        Action::Batch => s.run(Some(path), None),
                        Action::Save(f) => {
                            if let Some(doc) = doc {
                                if path.extension().is_none() {
                                    path.set_extension(f.ext());
                                }
                                s.launch(Work::Save(doc, f, path), tr("저장 중", "Saving…"));
                            }
                        }
                        Action::SavePng => {
                            if let Some(doc) = doc {
                                let archive = batch::archive(&doc.source);
                                if archive {
                                    if !path
                                        .extension()
                                        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
                                    {
                                        path.set_extension("zip");
                                    }
                                } else if path.extension().is_none() {
                                    path.set_extension("png");
                                }
                                let number = s.current().map_or(1, |e| e.number);
                                let style = super::png::PreviewStyle {
                                    family: s.output_font().family.to_string(),
                                    background: s.html_background,
                                    auto_background: s.options.auto_background,
                                    exclude_ruby: s.options.exclude_ruby,
                                };
                                let work = if archive {
                                    Work::SavePngZip { doc, path, style }
                                } else {
                                    Work::SavePng { doc, number, path, style }
                                };
                                s.launch(work, tr("저장 중", "Saving…"));
                            }
                        }
                        Action::SavePdf => {
                            if let Some(doc) = doc {
                                if path.extension().is_none() {
                                    path.set_extension("pdf");
                                }
                                // An archive opens as one document whose members
                                // are its pages, so its preview PDF keeps every
                                // page like the PNG bundle does.
                                let numbers = if batch::archive(&doc.source) {
                                    doc.pages.iter().map(|p| p.number).collect()
                                } else {
                                    vec![s.current().map_or(1, |e| e.number)]
                                };
                                let style = super::png::PreviewStyle {
                                    family: s.output_font().family.to_string(),
                                    background: s.html_background,
                                    auto_background: s.options.auto_background,
                                    exclude_ruby: s.options.exclude_ruby,
                                };
                                s.launch(
                                    Work::SavePdf {
                                        doc,
                                        numbers,
                                        path,
                                        style,
                                    },
                                    tr("저장 중", "Saving…"),
                                );
                            }
                        }
                        _ => s.discover(paths, cx),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.password.is_some() {
            self.password_key(event, cx);
            return;
        }
        let key = &event.keystroke;
        let action = match (key.modifiers.control, key.key.as_str()) {
            (true, ",") => Action::Toggle(Menu::Interface),
            (true, "o") if key.modifiers.shift => Action::Folder,
            (true, "o") => Action::Open,
            (true, "enter") => Action::Run,
            (true, "s") if self.current().is_some_and(|e| e.doc.is_some()) => {
                Action::Toggle(Menu::Save)
            }
            (true, "c") => Action::Copy,
            (true, "v") if self.editing.is_none() => Action::PasteImage,
            (true, "z") => Action::Undo,
            (false, "enter") if self.interaction.selection.is_some() => {
                Action::Retry(self.settings.mode)
            }
            (true, "+" | "=") => Action::Zoom(1),
            (true, "-") => Action::Zoom(-1),
            (true, "0") => Action::Fit,
            (false, "pageup") => Action::Page(-1),
            (false, "pagedown") => Action::Page(1),
            (false, "escape") if self.menu.is_some() => Action::Dismiss,
            (false, "escape") if self.busy.is_some() => Action::Cancel,
            (false, "escape") => Action::ClearBlock,
            _ => return,
        };
        self.act(action, window, cx);
    }
}

fn mcp_config(cli: &Path, models: &Path, toml: bool) -> Result<String> {
    let args = serde_json::json!(["--model-dir", models, "mcp"]);
    if toml {
        Ok(format!(
            "[mcp_servers.ocr-rs]\ncommand = {}\nargs = {args}\ntool_timeout_sec = 600\n",
            serde_json::to_string(cli)?
        ))
    } else {
        Ok(serde_json::to_string_pretty(
            &serde_json::json!({"mcpServers":{"ocr-rs":{"command":cli,"args":args}}}),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_image_lives_until_tab_closes() -> Result<()> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(3, 2).write_to(&mut bytes, image::ImageFormat::Png)?;
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.into_inner());
        let paste = || Entry::from_clipboard(Some(gpui::ClipboardItem::new_image(&image)));
        let entry = paste()?;
        let other = paste()?;
        let path = entry.path.clone();
        assert_ne!(path, other.path);
        assert_eq!(image::image_dimensions(&path)?, (3, 2));
        drop(entry);
        assert!(!path.exists());
        assert!(other.path.exists());
        let text = gpui::ClipboardItem::new_string("text".into());
        assert!(Entry::from_clipboard(Some(text)).is_err());
        assert!(Entry::from_clipboard(None).is_err());
        Ok(())
    }

    #[test]
    fn close_tabs_relative_to_context_tab() {
        use TabGroup::*;
        for (group, selected, expected, active) in [
            (Right, 0, "abc", 0),
            (Right, 4, "abc", 2),
            (Left, 4, "cde", 2),
            (Left, 0, "cde", 0),
            (Others, 2, "c", 0),
            (Others, 3, "c", 0),
        ] {
            let mut entries: Vec<_> = ["a", "b", "c", "d", "e"]
                .into_iter()
                .map(|name| Entry::new(name.into()))
                .collect();
            let mut current = selected;
            let changed = group.close(2, &mut entries, &mut current);
            assert_eq!(current, active);
            assert_eq!(changed, selected != 2 && entries[current].name() == "c");
            let names = entries.iter().map(Entry::name).collect::<String>();
            assert_eq!(names, expected);
        }
        assert!(Left.remaining(0, 3).is_none());
        assert!(Right.remaining(2, 3).is_none());
        assert!(Others.remaining(0, 1).is_none());
        assert!(Others.remaining(3, 3).is_none());
    }

    fn page(number: usize) -> Document {
        Document {
            source: "document.pdf".into(),
            source_sha256: String::new(),
            total_pages: 2,
            dpi: 144,
            model: "test",
            backend: String::new(),
            translated: None,
            pages: vec![Page {
                number,
                width: 400,
                height: 300,
                blocks: vec![],
                preserve_pdf_text: false,
                warnings: vec![],
            }],
        }
    }

    #[test]
    fn rerun_document_only_queues_selected_tab_even_with_pending_neighbors() {
        let mut entries =
            ["pending.pdf", "document.pdf", "partial.pdf"].map(|path| Entry::new(path.into()));
        entries[1].receive_page(page(1));
        entries[1].receive_page(page(2));
        entries[2].receive_page(page(1));
        let files = recognition_inputs(&entries, 1, Some(Target::Document), None, true);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, 1);
        assert_eq!(files[0].1.path, entries[1].path);
        assert!(files[0].1.cached.is_none());

        let all = recognition_inputs(&entries, 1, Some(Target::All), None, true);
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|(_, input)| input.cached.is_none()));
        let normal = recognition_inputs(&entries, 1, None, None, true);
        assert_eq!(normal.len(), 3);
        assert!(normal[1].1.full_document().is_some());
    }

    #[test]
    fn translation_preview_falls_back_to_source_until_each_page_arrives() {
        let mut entry = Entry::new("document.pdf".into());
        entry.receive_page(page(1));
        entry.receive_page(page(2));
        let mut first = page(1).pages.remove(0);
        first.width = 500;
        entry.translating.push(first);
        assert!(entry.page_translated());
        assert_eq!(entry.page().unwrap().width, 500);
        assert!(!entry.complete(Some(&LanguageTarget::default())));
        entry.number = 2;
        assert!(!entry.page_translated());
        assert_eq!(entry.page().unwrap().number, 2);
        assert_eq!(entry.doc.as_ref().unwrap().pages[0].width, 400);
    }

    #[test]
    fn translation_retry_reuses_ocr_after_final_page_without_a_result() {
        let target = LanguageTarget::default();
        let mut entry = Entry::new("document.pdf".into());
        entry.receive_page(page(1));
        entry.receive_page(page(2));
        // Cancellation or a fatal error: no successful Result event follows.
        let original = entry.doc.clone().unwrap();
        assert!(entry.complete(None));
        assert!(!entry.complete(Some(&target)));
        for reuse in [false, true] {
            let input = entry.input(Some(&target), reuse, false);
            assert!(Arc::ptr_eq(input.full_document().unwrap(), &original));
        }
        assert!(entry.input(Some(&target), true, true).cached.is_none());

        let mut translated = (*original).clone();
        translated.translated = Some(target.clone());
        let translated = Arc::new(translated);
        entry.finish_document(translated.clone());
        assert!(entry.complete(Some(&target)));
        assert!(entry.input(Some(&target), false, false).cached.is_none());
        let other = LanguageTarget::new("Japanese");
        entry.show_translation(Some(&other));
        assert!(!entry.complete(Some(&other)));
        let input = entry.input(Some(&other), true, false);
        assert!(Arc::ptr_eq(input.full_document().unwrap(), &original));
        entry.show_translation(Some(&target));
        let input = entry.input(Some(&target), true, false);
        assert!(Arc::ptr_eq(input.full_document().unwrap(), &translated));
    }

    #[test]
    fn translated_result_keeps_original_pages_until_edited_or_replaced() {
        let target = LanguageTarget::default();
        let mut entry = Entry::new("document.pdf".into());
        entry.receive_page(page(1));
        entry.receive_page(page(2));
        entry.number = 2;
        let original = entry.doc.clone().unwrap();
        let mut translated = (*original).clone();
        translated.translated = Some(Default::default());
        let translated = Arc::new(translated);
        entry.finish_document(translated.clone());
        entry.undo = Some((2, entry.page().unwrap().clone()));
        entry.show_translation(None);
        assert!(Arc::ptr_eq(entry.doc.as_ref().unwrap(), &original));
        assert_eq!(entry.page().unwrap().number, 2);
        assert!(entry.undo.is_none());
        entry.show_translation(Some(&target));
        assert!(Arc::ptr_eq(entry.doc.as_ref().unwrap(), &translated));
        assert!(entry.undo.is_some());
        entry.show_translation(None);
        entry.invalidate_translation();
        entry.show_translation(Some(&target));
        assert!(Arc::ptr_eq(entry.doc.as_ref().unwrap(), &original));
        entry.finish_document(translated);
        entry.receive_page(page(1));
        entry.show_translation(Some(&target));
        assert!(!entry.complete(Some(&target)));
        assert!(entry.alternate.is_none());
    }

    #[test]
    fn config_roundtrips_windows_paths() {
        let exe = Path::new(r"C:\OCR 도구\ocr-rs-cli.exe");
        let root = Path::new(r"D:\模型 경로");
        let config: serde_json::Value =
            serde_json::from_str(&mcp_config(exe, root, false).unwrap()).unwrap();
        assert_eq!(
            config["mcpServers"]["ocr-rs"]["args"][1],
            root.to_str().unwrap()
        );
        assert_eq!(config["mcpServers"]["ocr-rs"]["args"][2], "mcp");
        assert!(
            mcp_config(exe, root, true)
                .unwrap()
                .contains(r#"command = "C:\\OCR 도구\\ocr-rs-cli.exe""#)
        );
    }
}
