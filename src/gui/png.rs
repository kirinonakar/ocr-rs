//! PNG export that reproduces the positioned HTML preview. The page is drawn
//! with GDI into a 32-bit DIB and saved as PNG, so the saved image matches the
//! preview layout without depending on GPUI's test-only capture API.
use anyhow::{Context, Result, ensure};
use image::{Rgb, RgbImage};
use ocr_rs::locale::tr;
use ocr_rs::message;
use ocr_rs::{Control, Document, Line, Quad, Source};
use std::collections::HashMap;
use std::io::Write as _;
use std::path::Path;
use unicode_width::UnicodeWidthChar;
use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DEFAULT_PITCH, DIB_RGB_COLORS, DT_LEFT, DT_NOCLIP, DT_NOPREFIX, DT_SINGLELINE, DT_TOP,
    DeleteDC, DeleteObject, DrawTextW, FW_BOLD, FW_NORMAL, FillRect, GdiFlush,
    GetTextExtentPoint32W, HBITMAP, HDC, HFONT, HGDIOBJ, OUT_TT_PRECIS, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};

const INK: u32 = 0x152339;
const LINE_HEIGHT: f32 = 1.3;

fn colorref(rgb: u32) -> u32 {
    ((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff)
}

struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    base: HFONT,
    bits: *mut u8,
    width: i32,
    height: i32,
    face: Vec<u16>,
    /// Em size in pixels per unit of GDI character height, measured once.
    em_ratio: f32,
    fonts: HashMap<(i32, bool), HFONT>,
}

impl Canvas {
    fn new(width: u32, height: u32, family: &str) -> Result<Self> {
        let (w, h) = (width as i32, height as i32);
        ensure!(w > 0 && h > 0, tr("빈 페이지", "Empty page"));
        let face: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: the DC owns every GDI handle until Drop; the DIB bits are
        // only read after GdiFlush and stay mapped for the life of the bitmap.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            ensure!(!dc.is_null(), "CreateCompatibleDC failed");
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = w;
            info.bmiHeader.biHeight = -h;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                anyhow::bail!("CreateDIBSection failed");
            }
            let old = SelectObject(dc, bitmap);
            let base = CreateFontW(
                -16,
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_TT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                DEFAULT_PITCH as u32,
                face.as_ptr(),
            );
            SelectObject(dc, base);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, colorref(INK));
            // GDI sizes a font by ascent+descent, while the preview sizes it by
            // em. A full-width glyph advances exactly one em, so measure one once
            // to convert the requested pixel sizes.
            let mut em_ratio = 1.0f32;
            let probe = CreateFontW(
                -100,
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_TT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                DEFAULT_PITCH as u32,
                face.as_ptr(),
            );
            if !probe.is_null() {
                SelectObject(dc, probe);
                let sample: Vec<u16> = "한".encode_utf16().collect();
                let mut extent = SIZE { cx: 0, cy: 0 };
                if GetTextExtentPoint32W(dc, sample.as_ptr(), sample.len() as i32, &mut extent) != 0
                    && extent.cx > 0
                {
                    em_ratio = (extent.cx as f32 / 100.).clamp(0.5, 2.);
                }
                SelectObject(dc, base);
                DeleteObject(probe);
            }
            Ok(Self {
                dc,
                bitmap,
                old,
                base,
                bits: bits.cast(),
                width: w,
                height: h,
                face,
                em_ratio,
                fonts: HashMap::new(),
            })
        }
    }

    fn font(&mut self, height: i32, bold: bool) -> HFONT {
        let key = (height.max(1), bold);
        if let Some(&font) = self.fonts.get(&key) {
            return font;
        }
        // SAFETY: `self.face` is a NUL-terminated UTF-16 family name that lives
        // with the canvas.
        let font = unsafe {
            CreateFontW(
                -key.0,
                0,
                0,
                0,
                if bold { FW_BOLD } else { FW_NORMAL } as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_TT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                DEFAULT_PITCH as u32,
                self.face.as_ptr(),
            )
        };
        self.fonts.insert(key, font);
        font
    }

    /// Select a font whose em size is `em` pixels and return its glyph box
    /// height, which GDI uses for ascent+descent.
    fn select(&mut self, em: f32, bold: bool) -> f32 {
        let height = ((em / self.em_ratio).round() as i32).max(1);
        let font = self.font(height, bold);
        // SAFETY: the DC is valid and every cached font is deleted in Drop.
        unsafe { SelectObject(self.dc, font) };
        height as f32
    }

    fn measure(&self, wide: &[u16]) -> f32 {
        let mut extent = SIZE { cx: 0, cy: 0 };
        // SAFETY: the DC has a selected font and the slice outlives the call.
        unsafe {
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut extent);
        }
        extent.cx as f32
    }

    fn fill(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        let rect = RECT {
            left: x.round() as i32,
            top: y.round() as i32,
            right: (x + w).round() as i32,
            bottom: (y + h).round() as i32,
        };
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        // SAFETY: the brush is created and deleted within this call.
        unsafe {
            let brush = CreateSolidBrush(colorref(color));
            FillRect(self.dc, &rect, brush);
            DeleteObject(brush);
        }
    }

    fn stroke(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        self.fill(x, y, w, 1., color);
        self.fill(x, y + h - 1., w, 1., color);
        self.fill(x, y, 1., h, color);
        self.fill(x + w - 1., y, 1., h, color);
    }

    /// Greedy word wrap matching the preview: Latin words stay together, CJK
    /// characters can break anywhere, and trailing whitespace is dropped.
    fn wrap(&self, text: &str, width: f32) -> Vec<String> {
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            let mut line = String::new();
            let mut used = 0.0f32;
            for token in tokens(paragraph) {
                let wide: Vec<u16> = token.encode_utf16().collect();
                let w = self.measure(&wide);
                if token.chars().all(char::is_whitespace) {
                    if !line.is_empty() {
                        line.push_str(&token);
                        used += w;
                    }
                    continue;
                }
                if used + w > width && !line.trim_end().is_empty() {
                    lines.push(line.trim_end().to_owned());
                    line.clear();
                    used = 0.;
                }
                line.push_str(&token);
                used += w;
            }
            lines.push(line.trim_end().to_owned());
        }
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        lines
    }

    /// Draw one measured span like the preview does: the box height is the font
    /// size, scaled to the box width, and vertically centred on the glyph box.
    fn span(&mut self, text: &str, bounds: [f32; 4], bold: bool, center: bool) {
        let [x, y, r, b] = bounds;
        let (width, height) = (r - x, b - y);
        if width < 0.5 || height < 0.5 || text.is_empty() {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let em = height.clamp(2., 300.);
        let mut cell = self.select(em, bold);
        let natural = self.measure(&wide).max(0.1);
        let factor = (width / natural).min(1.15);
        let fitted = if (factor - 1.).abs() > 0.015 {
            cell = self.select((factor * em).max(1.), bold);
            self.measure(&wide)
        } else {
            natural
        };
        let offset = if center {
            ((width - fitted) * 0.5).max(0.)
        } else {
            0.
        };
        // Centre the glyph box in the line box, as the preview paints it.
        let top = y + (height - cell) * 0.5;
        let mut rect = RECT {
            left: (x + offset).floor() as i32,
            top: top.floor() as i32,
            right: (x + width + 2.).ceil() as i32,
            bottom: (top + cell + 2.).ceil() as i32,
        };
        // SAFETY: single line with DT_NOCLIP, so glyphs are never cut by the
        // box, matching the preview which paints without clipping.
        unsafe {
            DrawTextW(
                self.dc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut rect,
                DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_NOCLIP,
            );
        }
    }

    /// Wrapped horizontal paragraph for a merged (translated) vertical block.
    /// The size is fitted with the preview's 1.3 line spacing and rows are drawn
    /// one by one, so the saved text matches what is on screen.
    fn paragraph(&mut self, text: &str, bounds: [f32; 4]) {
        let [x, y, r, b] = bounds;
        let (width, height) = (r - x, b - y);
        let text = text.trim();
        if width < 1. || height < 1. || text.is_empty() {
            return;
        }
        let mut low = 1.0f32;
        let mut high = width.min(height).max(1.);
        let mut chosen = 1.0f32;
        for _ in 0..12 {
            let mid = (low + high) * 0.5;
            self.select(mid, false);
            let count = self.wrap(text, width).len() as f32;
            if count * LINE_HEIGHT * mid <= height + 0.5 {
                chosen = mid;
                low = mid;
            } else {
                high = mid;
            }
        }
        let cell = self.select(chosen, false);
        let spacing = chosen * LINE_HEIGHT;
        let lines = self.wrap(text, width);
        for (index, line) in lines.iter().enumerate() {
            let wide: Vec<u16> = line.encode_utf16().collect();
            let top = y + index as f32 * spacing + (spacing - cell) * 0.5;
            let mut rect = RECT {
                left: x.floor() as i32,
                top: top.floor() as i32,
                right: (x + width + 2.).ceil() as i32,
                bottom: (top + cell + 2.).ceil() as i32,
            };
            // SAFETY: single wrapped row with DT_NOCLIP.
            unsafe {
                DrawTextW(
                    self.dc,
                    wide.as_ptr(),
                    wide.len() as i32,
                    &mut rect,
                    DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_NOCLIP,
                );
            }
        }
    }

    fn blit(&mut self, raster: &RgbImage) {
        let (w, h) = (self.width as u32, self.height as u32);
        let scaled;
        let source = if raster.dimensions() == (w, h) {
            raster
        } else {
            scaled = image::imageops::resize(raster, w, h, image::imageops::FilterType::Triangle);
            &scaled
        };
        // SAFETY: the DIB section exposes a top-down BGRA buffer of this size.
        let bytes = unsafe { std::slice::from_raw_parts_mut(self.bits, (w * h * 4) as usize) };
        for (chunk, pixel) in bytes.chunks_exact_mut(4).zip(source.pixels()) {
            chunk[0] = pixel[2];
            chunk[1] = pixel[1];
            chunk[2] = pixel[0];
            chunk[3] = 255;
        }
    }

    fn image(&self) -> RgbImage {
        let (w, h) = (self.width, self.height);
        // SAFETY: GDI drawing is flushed and the DIB buffer is read-only here.
        unsafe { GdiFlush() };
        let bytes = unsafe { std::slice::from_raw_parts(self.bits, (w * h * 4) as usize) };
        let mut out = RgbImage::new(w as u32, h as u32);
        for (pixel, chunk) in out.pixels_mut().zip(bytes.chunks_exact(4)) {
            *pixel = Rgb([chunk[2], chunk[1], chunk[0]]);
        }
        out
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: deselect cached fonts and the bitmap before deleting them.
        unsafe {
            SelectObject(self.dc, self.base);
            for (_, font) in self.fonts.drain() {
                DeleteObject(font);
            }
            SelectObject(self.dc, self.old);
            DeleteObject(self.base);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// Render one page like the positioned HTML preview.
fn render(
    doc: &Document,
    number: usize,
    family: &str,
    background: bool,
    control: &Control,
) -> Result<RgbImage> {
    let page = doc
        .pages
        .iter()
        .find(|p| p.number == number)
        .context(tr("페이지 결과가 없습니다", "No page result"))?;
    let mut canvas = Canvas::new(page.width, page.height, family)?;
    // The DIB starts zeroed (black), so the page paper is filled white first.
    canvas.fill(0., 0., page.width as f32, page.height as f32, 0xffffff);
    if background
        && let Ok(source) = Source::for_document(doc)
        && let Ok(raster) = source.render(number, doc.dpi)
    {
        canvas.blit(&raster);
    }
    let translated = doc.translated.is_some();
    let frame = Quad::rect(0., 0., page.width as f32, page.height as f32);
    for block in &page.blocks {
        control.check()?;
        if !block.quad.valid() {
            continue;
        }
        let merged = translated
            .then(|| super::positioned::merged_vertical(block))
            .flatten();
        let quad = match &merged {
            Some(_) => super::positioned::widened(block, frame),
            None => block.quad,
        };
        let [x, y, r, b] = quad.bounds();
        // Over the original raster, mask the region white like the preview.
        if background {
            canvas.fill(x, y, r - x, b - y, 0xffffff);
        }
        for bar in &block.bars {
            let [bx, by, br, bb] = bar.quad.bounds();
            canvas.fill(bx, by, br - bx, bb - by, bar.color);
        }
        if let Some(text) = merged {
            canvas.paragraph(&text, [x, y, r, b]);
            continue;
        }
        if let Some(grid) = &block.table {
            for cell in &grid.cells {
                let bounds = block.quad.map(grid.bounds(cell));
                let [cx, cy, cr, cb] = bounds.bounds();
                canvas.stroke(cx, cy, cr - cx, cb - cy, 0x8290a2);
                for line in block
                    .lines
                    .iter()
                    .skip(cell.first_line)
                    .take(cell.line_count)
                {
                    if !background && line.quad.bounds()[1] < cy {
                        let [lx, ly, lr, lb] = line.quad.bounds();
                        canvas.fill(lx, ly, lr - lx, lb - ly, 0xffffff);
                    }
                    draw_line(
                        &mut canvas,
                        line,
                        cell.row == 0 && grid.cells.len() > 1,
                        !translated,
                    );
                }
            }
        } else {
            let bold = matches!(block.kind.as_str(), "doc_title" | "paragraph_title");
            for line in &block.lines {
                draw_line(&mut canvas, line, bold, !translated);
            }
        }
    }
    control.check()?;
    Ok(canvas.image())
}

/// Save one page as PNG, matching the positioned HTML preview layout.
pub fn write(
    doc: &Document,
    number: usize,
    path: &Path,
    family: &str,
    background: bool,
    control: &Control,
) -> Result<()> {
    let image = render(doc, number, family, background, control)?;
    image
        .save(path)
        .with_context(|| message!("저장 실패 · {}", "Save failed · {}", path.display()))
}

/// Save every recognized page as PNG inside one ZIP archive. The caller chooses
/// the archive path, so the saved ZIP can be given a different name.
pub fn write_zip(
    doc: &Document,
    path: &Path,
    family: &str,
    background: bool,
    control: &Control,
) -> Result<()> {
    let target = std::path::absolute(path)?;
    ensure!(
        target != doc.source && !same_file::is_same_file(&doc.source, &target).unwrap_or(false),
        tr(
            "원본 파일을 덮어쓸 수 없습니다",
            "Cannot overwrite the original document"
        )
    );
    ensure!(
        !doc.pages.is_empty(),
        tr("페이지 결과가 없습니다", "No page results")
    );
    let dir = target
        .parent()
        .context(tr("잘못된 출력 경로", "Invalid output path"))?;
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut zip = zip::ZipWriter::new(&mut temp);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for page in &doc.pages {
            control.check()?;
            let image = render(doc, page.number, family, background, control)?;
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(image)
                .write_to(&mut png, image::ImageFormat::Png)
                .with_context(|| {
                    message!("저장 실패 · {}", "Save failed · {}", target.display())
                })?;
            zip.start_file(format!("{:04}.png", page.number), options)?;
            zip.write_all(png.get_ref())?;
        }
        zip.finish()?;
    }
    temp.persist(&target)
        .with_context(|| message!("저장 실패 · {}", "Save failed · {}", target.display()))?;
    Ok(())
}

/// Save the given pages as one PDF, matching the positioned HTML preview
/// layout. Over the original page each OCR region stays a white box and the
/// recognized text is kept as real text that can be selected, copied and
/// searched.
pub fn write_pdf(
    doc: &Document,
    numbers: &[usize],
    path: &Path,
    family: &str,
    background: bool,
    control: &Control,
) -> Result<()> {
    ocr_rs::export::save_preview(
        doc,
        numbers,
        |number| render(doc, number, family, background, control),
        path,
        true,
        control,
    )?;
    Ok(())
}

fn draw_line(canvas: &mut Canvas, line: &Line, bold: bool, vertical: bool) {
    let (w, h) = line.quad.dimensions();
    let upright = vertical && h > w * 1.7;
    if let Some(parts) = ocr_rs::inline::ruby_lines(line, upright) {
        for part in parts {
            draw_line(canvas, &part, bold, upright);
        }
        return;
    }
    if vertical && h > w * 1.7 && line.text.chars().count() > 1 {
        for (_, c, q) in line.characters() {
            if c.is_whitespace() || c.is_control() {
                continue;
            }
            let glyph = match c {
                '…' => '⋮',
                'ー' => '丨',
                '「' => '﹁',
                '」' => '﹂',
                other => other,
            };
            canvas.span(&glyph.to_string(), q.bounds(), bold, true);
        }
        return;
    }
    let pieces = ocr_rs::inline::pieces(&line.text);
    if pieces.len() > 1 {
        let chars = |t: &str| t.chars().filter(|c| !c.is_control()).count().max(1);
        let total = pieces.iter().map(|p| chars(p.text())).sum::<usize>() as f32;
        let [left, top, right, bottom] = line.quad.bounds();
        let script = (bottom - top) * 0.72;
        let mut x = left;
        for piece in pieces {
            let width = (right - left) * chars(piece.text()) as f32 / total;
            let [y, end] = match piece {
                ocr_rs::inline::Piece::Text(_) | ocr_rs::inline::Piece::Ruby(..) => [top, bottom],
                ocr_rs::inline::Piece::Sup(_) => [top, top + script],
                ocr_rs::inline::Piece::Sub(_) => [bottom - script, bottom],
            };
            canvas.span(
                &piece.text().replace(['\r', '\n', '\t'], " "),
                [x, y, x + width, end],
                bold,
                false,
            );
            x += width;
        }
        return;
    }
    canvas.span(
        &line.text.replace(['\r', '\n', '\t'], " "),
        line.quad.bounds(),
        bold,
        false,
    );
}

/// Break text into wrap units: words of narrow characters, whitespace runs and
/// single wide (CJK) characters.
fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut space = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            space.push(c);
        } else if c.width() == Some(2) {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            if !space.is_empty() {
                out.push(std::mem::take(&mut space));
            }
            out.push(c.to_string());
        } else {
            if !space.is_empty() {
                out.push(std::mem::take(&mut space));
            }
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    if !space.is_empty() {
        out.push(space);
    }
    out
}
