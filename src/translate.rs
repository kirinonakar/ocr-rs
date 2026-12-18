//! Translation with the pinned Hy-MT3 GGUF model. The weights are loaded only
//! when a translation is requested, never while OCR models are loading, and
//! stay on the thread that owns the decoder.
use crate::assets::TRANSLATOR;
use crate::inference::Device;
use crate::inference::ffi::{Api, Ptr, c_path};
use crate::inline::{clean_block_ruby, clean_ruby, without_ruby};
use crate::locale::tr;
use crate::message;
use crate::{Assets, Block, Control, Document, Line, Page};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{convert::Infallible, ffi::CString, ptr, str::FromStr};

const CTX: u32 = 8192;
const BATCH: u32 = 512;
const CHUNK: usize = 1200;

/// Default target language when translation is requested without a language.
pub const DEFAULT_TARGET: &str = "Korean";

/// Target language as natural language, for example `Korean` or `japanese`.
/// The Hy-MT3 prompt understands the name directly, so any language it knows
/// can be requested without a fixed list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Target(String);

impl Default for Target {
    fn default() -> Self {
        Self(DEFAULT_TARGET.to_owned())
    }
}

impl Target {
    pub fn new(language: &str) -> Self {
        let language = language.trim();
        if language.is_empty() {
            Self::default()
        } else {
            Self(language.to_owned())
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Target {
    type Err = Infallible;

    fn from_str(language: &str) -> Result<Self, Self::Err> {
        Ok(Self::new(language))
    }
}

struct Handle(Ptr, unsafe extern "C" fn(Ptr));

impl Handle {
    fn new(raw: Ptr, free: unsafe extern "C" fn(Ptr), what: &str) -> Result<Self> {
        ensure!(
            !raw.is_null(),
            message!(
                "llama.cpp 초기화 실패 · {what}",
                "llama.cpp initialization failed · {what}"
            )
        );
        Ok(Self(raw, free))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: each successful initialization creates exactly one owner
        // paired with its matching destructor in the process-lifetime API.
        unsafe { (self.1)(self.0) }
    }
}

/// Owns one text decoder for the translation model.
pub struct Translator {
    api: &'static Api,
    ctx: Handle,
    model: Handle,
    pub backend: String,
}

// An interrupted decoder must not expose its partial output as usable text.
// Cancellation and backend failures are errors, never recoverable stop reasons.
enum Generation {
    Complete(String),
    Incomplete(&'static str),
}

impl Generation {
    fn finished(bytes: Vec<u8>) -> Self {
        let Ok(mut text) = String::from_utf8(bytes) else {
            return Self::Incomplete(tr("잘못된 번역 인코딩", "Invalid translation encoding"));
        };
        clean_ruby(&mut text);
        if text.trim().is_empty() {
            Self::Incomplete(tr("빈 번역 결과", "Empty translation"))
        } else {
            Self::Complete(text.trim().to_owned())
        }
    }
}

impl Translator {
    fn new(assets: &Assets, device: Device, control: &Control) -> Result<Self> {
        assets.verify_translator_for_load(control)?;
        let api = Api::global(&assets.runtime())?;
        if device != Device::Cpu {
            let result = api
                .gpu(&assets.runtime())
                .and_then(|gpu| Self::open(api, assets, gpu, control));
            match result {
                Ok(translator) => return Ok(translator),
                Err(e) if device == Device::Auto => {
                    control.status(message!("{e} · CPU 사용", "{e} · Switching to CPU"))
                }
                Err(e) => return Err(e),
            }
        }
        Self::open(api, assets, ptr::null_mut(), control)
    }

    fn open(api: &'static Api, assets: &Assets, gpu: Ptr, control: &Control) -> Result<Self> {
        control.check()?;
        let on_gpu = !gpu.is_null();
        let model_path = c_path(&assets.root.join(TRANSLATOR))?;
        let threads = std::thread::available_parallelism()
            .map_or(4, |n| n.get().div_ceil(2).clamp(1, 10)) as i32;
        // SAFETY: a verified, version-locked DLL provides the default params.
        // The path string and null-terminated device list live through loading
        // and the context borrows the model for its entire lifetime.
        unsafe {
            let backend = if on_gpu {
                format!("{threads} threads")
            } else {
                format!("CPU · {threads} threads")
            };
            control.status(message!(
                "Hy-MT3 번역 모델 로드 중 · {backend}",
                "Loading Hy-MT3 translation model · {backend}"
            ));
            let mut mp = (api.llama_model_default_params)();
            let mut devices = [gpu, ptr::null_mut()];
            mp.devices = devices.as_mut_ptr();
            mp.split_mode = 0;
            mp.n_gpu_layers = if on_gpu { 99 } else { 0 };
            let model = Handle::new(
                (api.llama_model_load_from_file)(model_path.as_ptr(), mp),
                api.llama_model_free,
                "Hy-MT3",
            )?;
            control.check()?;
            let mut cp = (api.llama_context_default_params)();
            cp.n_ctx = CTX;
            cp.n_seq_max = 1;
            cp.n_batch = BATCH;
            cp.n_ubatch = BATCH;
            cp.n_threads = threads;
            cp.n_threads_batch = threads;
            cp.offload_kqv = on_gpu;
            cp.op_offload = on_gpu;
            let ctx = Handle::new(
                (api.llama_init_from_model)(model.0, cp),
                api.llama_free,
                "translation decoder",
            )?;
            let backend = if on_gpu {
                format!("Vulkan · Hy-MT3")
            } else {
                backend
            };
            Ok(Self {
                api,
                ctx,
                model,
                backend,
            })
        }
    }

    /// Greedy generation for one prompt of the Hy-MT3 chat format.
    fn generate(
        &mut self,
        prompt: &str,
        max_tokens: usize,
        control: &Control,
    ) -> Result<Generation> {
        let api = self.api;
        let ctx = self.ctx.0;
        let prompt = CString::new(prompt).context(tr(
            "번역 입력에 사용할 수 없는 문자가 있습니다",
            "The text contains characters that cannot be translated",
        ))?;
        // SAFETY: inference is exclusive (&mut self). The prompt outlives
        // tokenization, every returned length is checked, and only the last
        // logit of each batch is read. One sequence is used at a time.
        unsafe {
            let vocab = (api.llama_model_get_vocab)(self.model.0);
            let memory = (api.llama_get_memory)(ctx);
            ensure!(
                !vocab.is_null() && !memory.is_null(),
                tr("잘못된 모델 상태", "Invalid model state")
            );
            let len = prompt.as_bytes().len() as i32;
            let needed = (api.llama_tokenize)(
                vocab,
                prompt.as_ptr(),
                len,
                ptr::null_mut(),
                0,
                false,
                true,
            );
            ensure!(
                needed < 0,
                message!(
                    "번역 입력 토큰화 실패 ({needed})",
                    "Translation input tokenization failed ({needed})"
                )
            );
            let mut tokens = vec![0i32; (-needed) as usize];
            let count = (api.llama_tokenize)(
                vocab,
                prompt.as_ptr(),
                len,
                tokens.as_mut_ptr(),
                tokens.len() as i32,
                false,
                true,
            );
            ensure!(
                count > 0,
                message!(
                    "번역 입력 토큰화 실패 ({count})",
                    "Translation input tokenization failed ({count})"
                )
            );
            tokens.truncate(count as usize);
            ensure!(
                tokens.len() + max_tokens + 8 < CTX as usize,
                tr(
                    "번역할 내용이 너무 깁니다",
                    "The text is too long to translate"
                )
            );
            (api.llama_memory_clear)(memory, false);
            let sampler = Handle::new(
                (api.llama_sampler_init_greedy)(),
                api.llama_sampler_free,
                "sampler",
            )?;
            let batch = Handle::new(
                (api.llama_batch_ext_init)(ctx),
                api.llama_batch_ext_free,
                "batch",
            )?;
            let mut pos = 0i32;
            for chunk in tokens.chunks(BATCH as usize) {
                control.check()?;
                (api.llama_batch_ext_clear)(batch.0);
                for (i, &token) in chunk.iter().enumerate() {
                    let index = (api.llama_batch_ext_add_token)(batch.0, 0, token);
                    let positions = [pos, pos, pos, 0];
                    ensure!(
                        index == i as i32
                            && (api.llama_batch_ext_set_pos)(
                                batch.0,
                                index,
                                positions.as_ptr()
                            )
                            && (api.llama_batch_ext_set_output_logits)(
                                batch.0,
                                index,
                                i + 1 == chunk.len(),
                            ),
                        tr("토큰 배치 오류", "Invalid token batch")
                    );
                    pos += 1;
                }
                let code = (api.llama_process)(ctx, 1, batch.0);
                ensure!(
                    code == 0,
                    message!("번역 처리 실패 ({code})", "Translation decoding failed ({code})")
                );
            }
            let mut id = (api.llama_sampler_sample)(sampler.0, ctx, -1);
            let mut ids = Vec::new();
            let mut bytes = Vec::new();
            let mut piece = vec![0u8; 512];
            loop {
                control.check()?;
                ensure!(id >= 0, tr("토큰 생성 실패", "Token generation failed"));
                if (api.llama_vocab_is_eog)(vocab, id) {
                    return Ok(Generation::finished(bytes));
                }
                // The token immediately after the budget may be the stop token.
                if ids.len() >= max_tokens {
                    return Ok(Generation::Incomplete(tr(
                        "출력 토큰 한도 도달",
                        "Output token limit reached",
                    )));
                }
                ids.push(id);
                if stuck(&ids) {
                    return Ok(Generation::Incomplete(tr(
                        "번역 반복 감지",
                        "Repetition detected",
                    )));
                }
                let mut n = (api.llama_token_to_piece)(
                    vocab,
                    id,
                    piece.as_mut_ptr().cast(),
                    piece.len() as i32,
                    0,
                    true,
                );
                if n < 0 {
                    ensure!(
                        n >= -1024 * 1024,
                        tr("비정상 토큰 길이", "Invalid token length")
                    );
                    piece.resize((-n) as usize, 0);
                    n = (api.llama_token_to_piece)(
                        vocab,
                        id,
                        piece.as_mut_ptr().cast(),
                        piece.len() as i32,
                        0,
                        true,
                    );
                }
                ensure!(n >= 0, tr("토큰 변환 실패", "Token conversion failed"));
                bytes.extend_from_slice(&piece[..n as usize]);
                (api.llama_batch_ext_clear)(batch.0);
                let index = (api.llama_batch_ext_add_token)(batch.0, 0, id);
                let positions = [pos, pos, pos, 0];
                ensure!(
                    index == 0
                        && (api.llama_batch_ext_set_pos)(batch.0, index, positions.as_ptr())
                        && (api.llama_batch_ext_set_output_logits)(batch.0, index, true),
                    tr("토큰 배치 오류", "Invalid token batch")
                );
                pos += 1;
                let code = (api.llama_process)(ctx, 1, batch.0);
                ensure!(
                    code == 0,
                    message!("번역 처리 실패 ({code})", "Translation decoding failed ({code})")
                );
                id = (api.llama_sampler_sample)(sampler.0, ctx, 0);
            }
        }
    }

    /// Translate text of any length by splitting it into context-sized pieces.
    /// Without a page to carry a warning, fail explicitly on an incomplete piece.
    pub fn text(&mut self, text: &str, target: &Target, control: &Control) -> Result<String> {
        self.text_with_fallback(text, target, control, |_, reason| anyhow::bail!("{reason}"))
    }

    fn text_with_fallback(
        &mut self,
        text: &str,
        target: &Target,
        control: &Control,
        fallback: impl FnMut(usize, &str) -> Result<()>,
    ) -> Result<String> {
        translate_chunks(
            text,
            control,
            |piece, budget| {
                let prompt = format!(
                    "<｜hy_begin▁of▁sentence｜><｜hy_User｜>Translate the following text into {target}. Note that you should only output the translated result without any additional explanation:\n{piece}<｜hy_Assistant｜>"
                );
                self.generate(&prompt, budget, control)
            },
            fallback,
        )
    }

    /// Reflow adjacent vertical paragraphs on the translation copy only.
    pub fn document(
        &mut self,
        doc: &mut Document,
        target: &Target,
        control: &Control,
    ) -> Result<()> {
        self.document_with_pages(doc, target, control, |_| {})
    }

    fn document_with_pages(
        &mut self,
        doc: &mut Document,
        target: &Target,
        control: &Control,
        mut ready: impl FnMut(&Page),
    ) -> Result<()> {
        for page in &mut doc.pages {
            control.check()?;
            group_vertical_paragraphs(&mut page.blocks, None);
        }
        let total: usize = doc.pages.iter().map(|p| p.blocks.len()).sum();
        let mut done = 0;
        for page in &mut doc.pages {
            for (index, block) in page.blocks.iter_mut().enumerate() {
                control.check()?;
                done += 1;
                control.status(message!(
                    "번역 중 · {done}/{total} · {target}",
                    "Translating · {done}/{total} · {target}"
                ));
                translate_block(self, block, index + 1, &mut page.warnings, target, control)?;
            }
            ready(page);
        }
        control.check()?;
        doc.translated = Some(target.clone());
        Ok(())
    }

    /// Translate one page. With `original`, only blocks whose content changed
    /// are translated, so already translated text is never translated twice.
    pub fn page(
        &mut self,
        page: &mut Page,
        original: Option<&Page>,
        target: &Target,
        control: &Control,
    ) -> Result<()> {
        group_vertical_paragraphs(&mut page.blocks, original);
        let total = page.blocks.len();
        let mut done = 0;
        for block in &mut page.blocks {
            control.check()?;
            done += 1;
            if let Some(original) = original
                && unchanged(block, &original.blocks)
            {
                clean_block_ruby(block);
                continue;
            }
            control.status(message!(
                "번역 중 · {done}/{total} · {target}",
                "Translating · {done}/{total} · {target}"
            ));
            translate_block(self, block, done, &mut page.warnings, target, control)?;
        }
        Ok(())
    }
}

/// Prefer a sentence or word boundary near the midpoint, with a character
/// boundary as a fallback for scripts with no spaces.
fn retry_split(piece: &str) -> Option<[&str; 2]> {
    let piece = piece.trim();
    let count = piece.chars().count();
    let mid = count / 2;
    let (at, ch) = piece
        .char_indices()
        .enumerate()
        .filter(|(i, _)| (i + 1).abs_diff(mid) <= count / 4)
        .min_by_key(|(i, (_, ch))| {
            let boundary = ch.is_whitespace() || matches!(ch, '.' | '!' | '?' | '。' | '！' | '？');
            (!boundary, (i + 1).abs_diff(mid))
        })?
        .1;
    let (a, b) = piece.split_at(at + ch.len_utf8());
    Some([a.trim_end(), b.trim_start()])
}

/// Retry at most once per half, keeping the original output budget. The
/// replacement is atomic: never mix a translated prefix with a missing suffix.
fn translate_chunks(
    text: &str,
    control: &Control,
    mut generate: impl FnMut(&str, usize) -> Result<Generation>,
    mut fallback: impl FnMut(usize, &str) -> Result<()>,
) -> Result<String> {
    let text = without_ruby(text);
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let mut out = Vec::new();
    for (i, piece) in chunks(&text).into_iter().enumerate() {
        let budget = (piece.chars().count() * 3).clamp(128, 2048);
        let mut attempt = |input: &str| -> Result<Generation> {
            control.check()?;
            let result = generate(input, budget)?;
            control.check()?;
            Ok(result)
        };
        let mut result = attempt(&piece)?;
        if matches!(result, Generation::Incomplete(_))
            && let Some([a, b]) = retry_split(&piece)
        {
            result = match attempt(a)? {
                Generation::Complete(left) => match attempt(b)? {
                    Generation::Complete(right) => Generation::Complete(format!("{left}\n{right}")),
                    failed => failed,
                },
                failed => failed,
            };
        }
        match result {
            Generation::Complete(value) => out.push(value),
            Generation::Incomplete(reason) => {
                fallback(i + 1, reason)?;
                out.push(piece);
            }
        }
    }
    Ok(out.join("\n"))
}

// Join only neighboring columns with matching top and bottom edges.
// Large gutters and offset speech balloons are separate translation units.
fn adjacent_paragraphs(a: &Block, b: &Block) -> bool {
    let [l, t, r, d] = a.quad.bounds();
    let [x, y, u, v] = b.quad.bounds();
    let height = (d - t).min(v - y);
    let gap = (l - u).max(x - r);
    let pitch = ((r - l) / a.lines.len().max(1) as f32).min((u - x) / b.lines.len().max(1) as f32);
    height > 0.
        && (t - y).abs().max((d - v).abs()) <= height * 0.08
        && gap.abs() <= (pitch * 0.45).min(height * 0.04)
}

fn vertical_body(block: &Block) -> String {
    if block.lines.is_empty() {
        return block.text.lines().map(str::trim).collect();
    }
    block.lines.iter().map(|line| line.text.trim()).collect()
}

fn group_vertical_paragraphs(blocks: &mut Vec<Block>, previous: Option<&Page>) {
    let eligible = |b: &Block| {
        b.kind == "vertical_text"
            && b.table.is_none()
            && !b.text.trim().is_empty()
            && !previous.is_some_and(|page| unchanged(b, &page.blocks))
    };
    let mut i = 0;
    while i < blocks.len() {
        let mut end = i + 1;
        if eligible(&blocks[i]) {
            while end < blocks.len()
                && eligible(&blocks[end])
                && adjacent_paragraphs(&blocks[end - 1], &blocks[end])
            {
                end += 1;
            }
        }
        if end > i + 1 {
            let group = &mut blocks[i..end];
            group.sort_by(|a, b| b.quad.bounds()[0].total_cmp(&a.quad.bounds()[0]));
            let [mut l, mut t, mut r, mut d] = group[0].quad.bounds();
            for block in &group[1..] {
                let [x, y, u, v] = block.quad.bounds();
                l = l.min(x);
                t = t.min(y);
                r = r.max(u);
                d = d.max(v);
            }
            let quad = crate::Quad::rect(l, t, r - l, d - t);
            let paragraphs = group.iter().map(vertical_body).collect::<Vec<_>>();
            let h = 1. / paragraphs.len() as f32;
            let merged = &mut group[0];
            merged.kind = "text".into();
            merged.quad = quad;
            merged.text = paragraphs.join("\n");
            merged.markdown = merged.text.clone();
            merged.lines = paragraphs
                .into_iter()
                .enumerate()
                .map(|(row, text)| Line {
                    text,
                    quad: quad.map(crate::Quad::rect(0., row as f32 * h, 1., h)),
                    estimated: true,
                })
                .collect();
            blocks.drain(i + 1..end);
        }
        i += 1;
    }
}

/// True when the block still matches the previously recognized page content.
fn unchanged(block: &Block, original: &[Block]) -> bool {
    original.iter().any(|o| {
        o.text == block.text
            && o.quad == block.quad
            && o.lines.len() == block.lines.len()
            && o.lines
                .iter()
                .zip(&block.lines)
                .all(|(a, b)| a.text == b.text)
    })
}

fn translate_block(
    translator: &mut Translator,
    block: &mut Block,
    number: usize,
    warnings: &mut Vec<String>,
    target: &Target,
    control: &Control,
) -> Result<()> {
    if block.is_formula() {
        return Ok(());
    }
    clean_block_ruby(block);
    let translate = |text: &str| {
        translator.text_with_fallback(text, target, control, |part, reason| {
            let warning = message!(
                "번역 · 영역 {number}, 조각 {part} · {reason} · 원문 유지",
                "Translation · Block {number}, chunk {part} · {reason} · Kept original text"
            );
            control.status(&warning);
            warnings.push(warning);
            Ok(())
        }).map(|text| crate::math::translated_inline(&text))
    };
    if block.table.is_some() {
        return translate_cells(block, control, translate);
    }
    if block.kind == "chart" {
        return translate_labels(block, control, translate);
    }
    translate_region(block, translate)
}

/// Translation can retain physical line breaks in just some entries. Let
/// each numbered entry wrap as one paragraph, before any manual corrections.
fn reflow_references(text: String) -> String {
    static ENTRY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:\[\d+\]|\d+[.)])\s+").unwrap()
    });
    if text.lines().filter(|s| ENTRY.is_match(s.trim_start())).take(2).count() < 2 {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if !out.is_empty() {
            if ENTRY.is_match(line) {
                out.push('\n');
            } else if !out.ends_with('-') {
                out.push(' ');
            }
        }
        out.push_str(line);
    }
    out
}

#[test]
fn wrap_only_within_numbered_references() {
    assert_eq!(reflow_references("25. Author\nTitle\n2020; 5: 2.\n26. Next\nentry".into()),
        "25. Author Title 2020; 5: 2.\n26. Next entry");
    assert_eq!(reflow_references("Author\nAnother author".into()), "Author\nAnother author");
}

/// One request carries the whole region so the model keeps the context of the
/// passage, then the result is fitted back onto the recognized line boxes.
fn translate_region(
    block: &mut Block,
    translate: impl FnOnce(&str) -> Result<String>,
) -> Result<()> {
    let original = if block.kind == "vertical_text" {
        // Vertical columns break sentences mid-line, so join them directly.
        vertical_body(block)
    } else {
        block.text.trim().to_owned()
    };
    if original.is_empty() || !original.chars().any(char::is_alphabetic) {
        return Ok(());
    }
    let translated = translate(&original)?;
    let translated = if block.is_reference() {
        reflow_references(translated)
    } else {
        translated
    };
    if translated.is_empty() {
        return Ok(());
    }
    if block.lines.len() > 1 && translated.lines().count() == block.lines.len() {
        for (line, text) in block.lines.iter_mut().zip(translated.lines()) {
            line.text = text.to_owned();
        }
    } else if block.lines.len() > 1 {
        let pieces = split_like(&translated, &block.lines);
        for (line, text) in block.lines.iter_mut().zip(pieces) {
            line.text = text;
        }
    } else if let Some(line) = block.lines.first_mut() {
        line.text = translated.clone();
    }
    block.text = translated;
    block.markdown = match block.kind.as_str() {
        kind @ ("doc_title" | "paragraph_title") => {
            crate::document::heading_markdown(kind, &block.text)
        }
        _ => block.text.clone(),
    };
    Ok(())
}

/// Chart labels sit in separate boxes, so each label is translated on its own.
fn translate_labels(
    block: &mut Block,
    control: &Control,
    mut translate: impl FnMut(&str) -> Result<String>,
) -> Result<()> {
    for line in &mut block.lines {
        control.check()?;
        let original = line.text.trim();
        if original.is_empty() || !original.chars().any(char::is_alphabetic) {
            continue;
        }
        let translated = translate(original)?;
        if !translated.is_empty() {
            line.text = translated;
        }
    }
    if !block.lines.is_empty() {
        crate::inference::refine::update_text(block);
    }
    Ok(())
}

/// Each table cell is one region; merged cells keep their spanning geometry.
fn translate_cells(
    block: &mut Block,
    control: &Control,
    mut translate: impl FnMut(&str) -> Result<String>,
) -> Result<()> {
    let Some(table) = &block.table else {
        return Ok(());
    };
    let ranges: Vec<(usize, usize)> = table
        .cells
        .iter()
        .map(|cell| {
            (
                cell.first_line.min(block.lines.len()),
                (cell.first_line + cell.line_count).min(block.lines.len()),
            )
        })
        .collect();
    for (start, end) in ranges {
        control.check()?;
        if start >= end {
            continue;
        }
        let original = block.lines[start..end]
            .iter()
            .map(|line| line.text.trim())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if original.is_empty() || !original.chars().any(char::is_alphabetic) {
            continue;
        }
        let translated = translate(&original)?;
        if translated.is_empty() {
            continue;
        }
        let pieces = split_like(&translated, &block.lines[start..end]);
        for (line, text) in block.lines[start..end].iter_mut().zip(pieces) {
            line.text = text;
        }
    }
    refresh_table(block);
    Ok(())
}

/// Fit one translated passage onto the existing line boxes. Boundaries follow
/// whitespace where possible and use character proportions for scripts without
/// word separators, so the original geometry stays valid.
fn split_like(text: &str, lines: &[Line]) -> Vec<String> {
    let count = lines.len();
    if count <= 1 {
        return vec![text.to_owned()];
    }
    let weights: Vec<usize> = lines
        .iter()
        .map(|line| {
            line.text
                .chars()
                .filter(|c| !c.is_whitespace())
                .count()
                .max(1)
        })
        .collect();
    let total: usize = weights.iter().sum();
    let chars: Vec<char> = text.chars().collect();
    let mut boundaries = Vec::with_capacity(count + 1);
    boundaries.push(0);
    let mut prefix = 0usize;
    for weight in &weights[..count - 1] {
        prefix += weight;
        let at = (chars.len() * prefix / total).clamp(*boundaries.last().unwrap(), chars.len());
        boundaries.push(at);
    }
    boundaries.push(chars.len());
    for i in 1..count {
        let low = boundaries[i - 1];
        let high = boundaries[i + 1];
        let at = boundaries[i];
        let window = at.saturating_sub(24)..=(at + 24).min(high);
        let mut best = at;
        let mut distance = usize::MAX;
        for candidate in window {
            if candidate <= low || candidate >= high {
                continue;
            }
            let boundary = candidate == chars.len() || chars[candidate].is_whitespace();
            if boundary && candidate.abs_diff(at) < distance {
                distance = candidate.abs_diff(at);
                best = candidate;
            }
        }
        boundaries[i] = best;
    }
    boundaries
        .windows(2)
        .map(|pair| {
            chars[pair[0]..pair[1]]
                .iter()
                .collect::<String>()
                .trim()
                .to_owned()
        })
        .collect()
}

/// Rebuild the table text and Markdown from the translated cell lines.
fn refresh_table(block: &mut Block) {
    let Some(table) = &block.table else {
        return;
    };
    let rows = table.rows.len().saturating_sub(1);
    let columns = table.columns.len().saturating_sub(1);
    if rows == 0 || columns == 0 {
        return;
    }
    let merged = table.cells.iter().any(|c| c.colspan > 1 || c.rowspan > 1);
    let mut values = vec![vec![String::new(); columns]; rows];
    for cell in &table.cells {
        if cell.row >= rows || cell.column >= columns {
            continue;
        }
        let start = cell.first_line.min(block.lines.len());
        let end = (cell.first_line + cell.line_count).min(block.lines.len());
        values[cell.row][cell.column] = block.lines[start..end]
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
    }
    let text = values
        .iter()
        .map(|row| row.join("\t"))
        .collect::<Vec<_>>()
        .join("\n");
    let markdown = if merged {
        let mut markup = String::from("<table>\n");
        for (r, row) in values.iter().enumerate() {
            markup.push_str("<tr>");
            for (c, value) in row.iter().enumerate() {
                let Some(cell) = table
                    .cells
                    .iter()
                    .find(|cell| cell.row == r && cell.column == c)
                else {
                    continue;
                };
                let mut attrs = String::new();
                if cell.colspan > 1 {
                    attrs.push_str(&format!(" colspan=\"{}\"", cell.colspan));
                }
                if cell.rowspan > 1 {
                    attrs.push_str(&format!(" rowspan=\"{}\"", cell.rowspan));
                }
                markup.push_str(&format!(
                    "<td{attrs}>{}</td>",
                    crate::inline::html(value)
                ));
            }
            markup.push_str("</tr>\n");
        }
        markup.push_str("</table>");
        markup
    } else {
        let mut markup = String::new();
        for (r, row) in values.iter().enumerate() {
            markup.push('|');
            for value in row {
                let escaped = crate::inline::html(value)
                    .replace('|', "\\|")
                    .replace('\n', "<br>");
                markup.push_str(&format!(" {escaped} |"));
            }
            markup.push('\n');
            if r == 0 {
                markup.push_str(&format!("|{}\n", " --- |".repeat(columns)));
            }
        }
        markup.trim_end().to_owned()
    };
    block.text = text;
    block.markdown = markdown;
}

fn chunks(text: &str) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        for part in split_long(line) {
            if !current.is_empty() && current.chars().count() + part.chars().count() + 1 > CHUNK {
                chunks.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(&part);
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    if chunks.is_empty() {
        chunks.push(text.trim().to_owned());
    }
    chunks
}

fn split_long(line: &str) -> Vec<String> {
    if line.chars().count() <= CHUNK {
        return vec![line.to_owned()];
    }
    let mut parts = Vec::new();
    let mut current = String::new();
    for sentence in sentence_split(line) {
        let size = sentence.chars().count();
        if size > CHUNK {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
            let mut buffer = String::new();
            for ch in sentence.chars() {
                if buffer.chars().count() >= CHUNK {
                    parts.push(std::mem::take(&mut buffer));
                }
                buffer.push(ch);
            }
            if !buffer.is_empty() {
                current = buffer;
            }
            continue;
        }
        if !current.is_empty() && current.chars().count() + size > CHUNK {
            parts.push(std::mem::take(&mut current));
        }
        current.push_str(&sentence);
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

fn sentence_split(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in line.chars() {
        current.push(ch);
        if matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | ';' | '；') {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn stuck(tokens: &[i32]) -> bool {
    if tokens.len() < 96 || !tokens.len().is_multiple_of(8) {
        return false;
    }
    (1..=64.min(tokens.len() / 5)).any(|period| {
        let len = 96.max(period * 5);
        let tail = &tokens[tokens.len() - len..];
        tail[period..] == tail[..len - period]
    })
}

/// Lazily created translation model. Loading happens on the first request, so
/// starting OCR or opening documents never reads the translation weights.
pub struct Session {
    assets: Assets,
    device: Device,
    translator: Option<Translator>,
}

impl Session {
    pub fn new(assets: &Assets, device: Device) -> Self {
        Self {
            assets: assets.clone(),
            device,
            translator: None,
        }
    }

    pub fn loaded(&self) -> bool {
        self.translator.is_some()
    }

    pub fn unload(&mut self) {
        self.translator = None;
    }

    fn get(&mut self, control: &Control) -> Result<&mut Translator> {
        if self.translator.is_none() {
            ensure!(
                self.assets.translator_ready(),
                message!(
                    "{} 누락. 모델 다운로드를 실행하세요 (ocr-rs-cli models download)",
                    "{} is missing. Download models with ocr-rs-cli models download.",
                    TRANSLATOR
                )
            );
            self.translator = Some(Translator::new(&self.assets, self.device, control)?);
        }
        Ok(self.translator.as_mut().unwrap())
    }

    pub fn translate_document(
        &mut self,
        doc: &mut Document,
        target: &Target,
        control: &Control,
    ) -> Result<()> {
        self.get(control)?.document(doc, target, control)
    }

    pub fn translate_with_pages(
        &mut self,
        doc: &mut Document,
        target: &Target,
        control: &Control,
        ready: impl FnMut(&Page),
    ) -> Result<()> {
        self.get(control)?.document_with_pages(doc, target, control, ready)
    }

    /// Translate a single page, e.g. after re-recognizing a region or page.
    pub fn translate_page(
        &mut self,
        page: &mut Page,
        original: Option<&Page>,
        target: &Target,
        control: &Control,
    ) -> Result<()> {
        self.get(control)?.page(page, original, target, control)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_paragraphs_translate_as_one_horizontal_passage() {
        use crate::{Quad, output_options::OutputOptions};
        let paragraph = |x, text: &str| {
            let quad = Quad::rect(x, 20., 60., 300.);
            Block {
                kind: "vertical_text".into(),
                quad,
                layout_score: None,
                text: text.into(),
                markdown: text.into(),
                lines: text
                    .lines()
                    .map(|s| Line {
                        text: s.into(),
                        quad,
                        estimated: false,
                    })
                    .collect(),
                table: None,
                bars: vec![],
            }
        };
        let annotated = "<ruby>道<rt>みち</rt></ruby>を\n歩く。";
        let mut blocks = vec![
            paragraph(10., "離れた台詞"),
            paragraph(100., "次の段落。"),
            paragraph(164., annotated),
        ];
        let mut options = OutputOptions::default();
        options.exclude_ruby = true;
        let hidden = blocks[2].display_with_ruby_hidden(options.exclude_ruby);
        assert_eq!(hidden.text, "道を\n歩く。");
        assert_eq!(hidden.lines[0].text, "道を");
        options.exclude_ruby = false;
        assert_eq!(blocks[2].display_with_ruby_hidden(options.exclude_ruby).text, annotated);
        group_vertical_paragraphs(&mut blocks, None);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].kind, "vertical_text");
        let merged = &mut blocks[1];
        assert_eq!(merged.kind, "text");
        assert_eq!(merged.quad.bounds(), [100., 20., 224., 320.]);
        clean_block_ruby(merged);
        translate_region(merged, |input| {
            assert_eq!(input, "道を歩く。\n次の段落。");
            Ok("길을 걷는다.\n다음 문단.".into())
        })
        .unwrap();
        assert_eq!(merged.lines[1].text, "다음 문단.");
        assert!(merged.lines[0].quad.bounds()[1] < merged.lines[1].quad.bounds()[1]);
    }

    #[test]
    fn interrupted_translation_retries_both_halves_once() {
        let mut calls = Vec::new();
        let source = "가".repeat(100);
        let output = translate_chunks(
            &source,
            &Control::default(),
            |text, budget| {
                calls.push((text.chars().count(), budget));
                Ok(match calls.len() {
                    1 => Generation::Incomplete("token limit"),
                    2 => Generation::Complete("first".into()),
                    3 => Generation::Complete("second".into()),
                    _ => panic!("unexpected extra attempt"),
                })
            },
            |_, _| panic!("both retries succeeded"),
        )
        .unwrap();
        assert_eq!(output, "first\nsecond");
        assert_eq!(calls, [(100, 300), (50, 300), (50, 300)]);
    }

    #[test]
    fn failed_retry_preserves_the_entire_middle_chunk_with_a_warning() {
        let middle = "文".repeat(CHUNK);
        let mut calls = 0;
        let mut warnings = Vec::new();
        let result = translate_chunks(
            &format!("before\n{middle}\nafter"),
            &Control::default(),
            |text, _| {
                calls += 1;
                Ok(match calls {
                    1 | 5 => Generation::Complete(text.to_uppercase()),
                    2 => Generation::finished(Vec::new()),
                    3 => Generation::Complete("discard this partial result".into()),
                    4 => Generation::Incomplete("repetition"),
                    _ => panic!("unbounded retries"),
                })
            },
            |part, reason| {
                warnings.push((part, reason.to_owned()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result, format!("BEFORE\n{middle}\nAFTER"));
        assert_eq!(warnings, [(2, "repetition".to_owned())]);
    }

    #[test]
    fn empty_translation_and_cancellation_are_not_successes() {
        for bytes in [vec![0xff], b"  ".to_vec(), b"<rt>reading</rt>".to_vec()] {
            let result = translate_chunks(
                "字",
                &Control::default(),
                |_, _| Ok(Generation::finished(bytes.clone())),
                |_, reason| anyhow::bail!("{reason}"),
            );
            assert!(result.is_err());
        }
        let control = Control::default();
        let result = translate_chunks(
            "text",
            &control,
            |_, _| {
                control.cancel();
                Ok(Generation::Incomplete("interrupted"))
            },
            |_, _| panic!("cancellation must not fall back"),
        );
        assert!(result.is_err());
    }

    #[test]
    fn translation_removes_readings_without_losing_base_or_scripts() {
        assert_eq!(
            without_ruby("<ruby>道<rt>みち</ruby>へ<ruby>行<rt>い</rt></ruby>く"),
            "道へ行く"
        );
        let input = r"\<ruby>애지중지\<rt>たし\</rt>\</ruby>한 곳에 \<ruby>도\<rt>へん\</rt>\</ruby>과 돌로 된 별장이 있을 텐데…";
        assert_eq!(
            without_ruby(input),
            "애지중지한 곳에 도과 돌로 된 별장이 있을 텐데…"
        );
        assert_eq!(
            without_ruby(
                "ちょっと<ruby>寄<rt>よ</rt></ruby>り<ruby>道<rt>みち</rt></ruby>してるだけ"
            ),
            "ちょっと寄り道してるだけ"
        );
        assert_eq!(
            without_ruby("&lt;ruby&gt;道&lt;rt&gt;みち&lt;/rt&gt;&lt;/ruby&gt;"),
            "道"
        );
        assert_eq!(
            without_ruby(
                "<RUBY><rb>日本</rb><rp>(</rp><rt>にほん</rt><rp>)</rp></RUBY> H<sub>2</sub>O"
            ),
            "日本 H<sub>2</sub>O"
        );
        assert_eq!(
            without_ruby("<ruby>東<rt>とう</rt>京<rt>きょう</rt></ruby> x<sup>2</sup>"),
            "東京 x<sup>2</sup>"
        );
    }

    #[test]
    #[ignore = "requires the installed Hy-MT3 model and runtime"]
    fn installed_translation_uses_only_ruby_base() -> Result<()> {
        let control = Control::default();
        let mut session = Session::new(&Assets::new(None)?, Device::Auto);
        let translator = session.get(&control)?;
        let target = Target::default();
        let annotated = translator.text(
            r"ちょっと\<ruby>寄\<rt>よ\</rt>\</ruby>り<ruby>道<rt>みち</rt></ruby>してるだけ。",
            &target,
            &control,
        )?;
        let plain = translator.text("ちょっと寄り道してるだけ。", &target, &control)?;
        assert!(!annotated.is_empty() && !annotated.contains('<'));
        assert_eq!(annotated, plain);
        eprintln!("{annotated}");
        Ok(())
    }

    #[test]
    fn long_text_is_split_within_the_chunk_budget() {
        let line = "This is a sentence. ".repeat(200);
        let pieces = chunks(&line);
        assert!(pieces.len() > 1);
        assert!(pieces.iter().all(|p| p.chars().count() <= CHUNK + 1));
        assert_eq!(
            pieces
                .iter()
                .flat_map(|p| p.chars())
                .filter(|c| *c == '.')
                .count(),
            200
        );
    }

    #[test]
    fn natural_language_targets_default_to_korean() {
        assert_eq!(Target::default().as_str(), "Korean");
        assert_eq!(Target::new("   ").as_str(), "Korean");
        assert_eq!(" japanese ".parse::<Target>().unwrap().as_str(), "japanese");
        assert_eq!(
            serde_json::to_string(&Target::default()).unwrap(),
            "\"Korean\""
        );
    }
}
