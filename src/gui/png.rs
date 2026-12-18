//! PNG export that reproduces the positioned HTML preview. The page is drawn
//! with GDI into a 32-bit DIB and saved as PNG, so the saved image matches the
//! preview layout without depending on GPUI's test-only capture API.
use anyhow::{Context, Result, ensure};
use image::RgbImage;
use ocr_rs::colors::{DEFAULT, PageColors};
use ocr_rs::locale::tr;
use ocr_rs::message;
use ocr_rs::{Control, Document, Line, Quad, Source};
use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::path::Path;
use unicode_width::UnicodeWidthChar;
use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DEFAULT_PITCH, DIB_RGB_COLORS, DT_LEFT, DT_NOCLIP, DT_NOPREFIX, DT_SINGLELINE, DT_TOP,
    DeleteDC, DeleteObject, DrawTextW, FW_BOLD, FW_NORMAL, FillRect, GdiFlush,
    GetTextExtentPoint32W, GetTextMetricsW, HBITMAP, HDC, HFONT, HGDIOBJ, OUT_TT_PRECIS,
    SelectObject, SetBkMode, SetTextColor, TEXTMETRICW, TRANSPARENT,
};

const INK: u32 = DEFAULT.ink;

type WrapToken = (String, Vec<u16>);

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
    /// Full-width character advance per requested em, measured once.
    em_ratio: f32,
    fonts: HashMap<(i32, bool), (HFONT, f32)>,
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
            // Calibrate the advance separately from the line height. Some
            // fallback fonts do not advance a full em for this glyph.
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

    // A negative CreateFont height requests the em, not the full line.
    // Centre ascent + descent just like GPUI's shaped-line baseline.
    fn select(&mut self, em: f32, bold: bool) -> f32 {
        let key = (((em / self.em_ratio).round() as i32).max(1), bold);
        if let Some(&(font, cell)) = self.fonts.get(&key) {
            // SAFETY: cached fonts live until the DC is released.
            unsafe { SelectObject(self.dc, font) };
            return cell;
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
        // SAFETY: the selected font belongs to this canvas and metrics
        // is writable for the duration of GetTextMetricsW.
        let cell = unsafe {
            SelectObject(self.dc, font);
            let mut metrics: TEXTMETRICW = std::mem::zeroed();
            if GetTextMetricsW(self.dc, &mut metrics) != 0 {
                (metrics.tmAscent + metrics.tmDescent) as f32
            } else {
                key.0 as f32
            }
        };
        self.fonts.insert(key, (font, cell));
        cell
    }

    fn ink(&self, color: u32) {
        // SAFETY: the canvas owns the live device context.
        unsafe {
            SetTextColor(self.dc, colorref(color));
        }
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
    fn wrap(&self, paragraphs: &[Vec<WrapToken>], width: f32) -> Vec<String> {
        let mut lines = Vec::new();
        for paragraph in paragraphs {
            let mut line = String::new();
            let mut used = 0.0f32;
            for (token, wide) in paragraph {
                let w = self.measure(wide);
                if token.chars().all(char::is_whitespace) {
                    if !line.is_empty() {
                        line.push_str(token);
                        used += w;
                    }
                    continue;
                }
                if used + w > width && !line.trim_end().is_empty() {
                    lines.push(line.trim_end().to_owned());
                    line.clear();
                    used = 0.;
                }
                if w > width {
                    for c in token.chars() {
                        let advance = self.measure(c.encode_utf16(&mut [0; 2]));
                        if used + advance > width && !line.is_empty() {
                            lines.push(std::mem::take(&mut line));
                            used = 0.;
                        }
                        line.push(c);
                        used += advance;
                    }
                } else {
                    line.push_str(token);
                    used += w;
                }
            }
            lines.push(line.trim_end().to_owned());
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        lines
    }

    /// Draw one measured span like the preview does: the box height is the font
    /// size, scaled to the box width, and vertically centred on the glyph box.
    fn span(&mut self, text: &str, bounds: [f32; 4], bold: bool) {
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
        let offset = ((width - fitted) * 0.5).max(0.);
        // Centre the glyph box in the line box, as the preview paints it.
        let top = y + (height - cell) * 0.5;
        let mut rect = RECT {
            left: (x + offset).floor() as i32,
            top: top.round() as i32,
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

    /// Wrapped horizontal paragraph with one font size for the entire region.
    /// The size is fitted with the preview's line spacing and rows are drawn
    /// one by one, so the saved text matches what is on screen.
    fn paragraph(
        &mut self,
        text: &str,
        bounds: [f32; 4],
        bold: bool,
        font_limit: f32,
        leading: f32,
    ) {
        let [x, y, r, b] = bounds;
        let (width, height) = (r - x, b - y);
        if width < 1. || height < 1. || text.is_empty() {
            return;
        }
        // Token boundaries and UTF-16 do not depend on the trial font size.
        let paragraphs: Vec<Vec<_>> = text
            .split('\n')
            .map(|p| {
                tokens(p)
                    .into_iter()
                    .map(|t| {
                        let wide = t.encode_utf16().collect::<Vec<_>>();
                        (t, wide)
                    })
                    .collect()
            })
            .collect();
        let mut low = 1.0f32;
        let mut high = width.min(height).min(font_limit).max(1.);
        let mut chosen = 1.0f32;
        for _ in 0..12 {
            let mid = (low + high) * 0.5;
            self.select(mid, bold);
            let count = self.wrap(&paragraphs, width).len() as f32;
            if count * leading * mid <= height + 0.5 {
                chosen = mid;
                low = mid;
            } else {
                high = mid;
            }
        }
        let cell = self.select(chosen, bold);
        let spacing = chosen * leading;
        let lines = self.wrap(&paragraphs, width);
        for (index, line) in lines.iter().enumerate() {
            let wide: Vec<u16> = line.encode_utf16().collect();
            let top = y + index as f32 * spacing + (spacing - cell) * 0.5;
            let mut rect = RECT {
                left: x.floor() as i32,
                top: top.round() as i32,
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
        let bytes =
            unsafe { std::slice::from_raw_parts_mut(self.bits, w as usize * h as usize * 4) };
        for (chunk, pixel) in bytes
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(source.as_raw().as_chunks::<3>().0)
        {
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
        let bytes = unsafe { std::slice::from_raw_parts(self.bits, w as usize * h as usize * 4) };
        let mut out = RgbImage::new(w as u32, h as u32);
        for (pixel, chunk) in out
            .as_mut()
            .as_chunks_mut::<3>()
            .0
            .iter_mut()
            .zip(bytes.as_chunks::<4>().0)
        {
            *pixel = [chunk[2], chunk[1], chunk[0]];
        }
        out
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: deselect cached fonts and the bitmap before deleting them.
        unsafe {
            SelectObject(self.dc, self.base);
            for (_, (font, _)) in self.fonts.drain() {
                DeleteObject(font);
            }
            SelectObject(self.dc, self.old);
            DeleteObject(self.base);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

pub struct PreviewStyle {
    pub family: String,
    pub background: bool,
    pub auto_background: bool,
    pub exclude_ruby: bool,
}

/// Render one page like the positioned HTML preview.
fn render(
    doc: &Document,
    number: usize,
    style: &PreviewStyle,
    source: Option<&Source>,
    control: &Control,
) -> Result<RgbImage> {
    let page = doc
        .pages
        .iter()
        .find(|p| p.number == number)
        .context(tr("페이지 결과가 없습니다", "No page result"))?;
    let mut canvas = Canvas::new(page.width, page.height, &style.family)?;
    // Preserve white paper when the original background is unavailable.
    let raster = source.and_then(|s| s.render(number, doc.dpi).ok());
    let background = style.background && raster.is_some();
    if let Some(image) = raster.as_ref().filter(|_| background) {
        canvas.blit(image);
    } else {
        canvas.fill(0., 0., page.width as f32, page.height as f32, 0xffffff);
    }
    let colors = raster
        .filter(|_| style.auto_background)
        .map(|image| PageColors::new(image, page));
    let sample = |q| colors.as_ref().map_or(DEFAULT, |c| c.sample(q));
    let translated = doc.translated.is_some();
    let reference_limit = page.reference_font_limit();
    let frame = Quad::rect(0., 0., page.width as f32, page.height as f32);
    if background && colors.is_none() {
        for block in &page.blocks {
            let [x, y, r, b] = block.background_mask().bounds();
            canvas.fill(x, y, r - x, b - y, 0xffffff);
        }
    }
    for block in &page.blocks {
        control.check()?;
        if !block.quad.valid() {
            continue;
        }
        let original = block.background_mask();
        let palette = sample(block.quad);
        let filtered = block.display_with_ruby_hidden(style.exclude_ruby);
        let display = filtered.positioned();
        let block = display.as_ref();
        let paragraph = block.paragraph_bounds(translated, frame);
        let quad = paragraph.unwrap_or(block.quad);
        let bold = matches!(block.kind.as_str(), "doc_title" | "paragraph_title");
        let [x, y, r, b] = quad.bounds();
        if colors.is_some() {
            if background && original != quad {
                let [l, t, r, b] = original.bounds();
                canvas.fill(l, t, r - l, b - t, palette.paper);
            }
            canvas.ink(palette.ink);
        }
        if colors.is_some() || (background && paragraph.is_some()) {
            canvas.fill(x, y, r - x, b - y, palette.paper);
        }
        for bar in &block.bars {
            let [bx, by, br, bb] = bar.quad.bounds();
            canvas.fill(bx, by, br - bx, bb - by, bar.color);
        }
        if paragraph.is_some() {
            canvas.paragraph(
                &block.text,
                [x, y, r, b],
                bold,
                block.font_limit(reference_limit),
                block.paragraph_leading(),
            );
            continue;
        }
        if let Some(grid) = &block.table {
            for cell in &grid.cells {
                let bounds = block.quad.map(grid.bounds(cell));
                let [cx, cy, cr, cb] = bounds.bounds();
                let cell_colors = sample(bounds);
                if colors.is_some() {
                    canvas.fill(cx, cy, cr - cx, cb - cy, cell_colors.paper);
                    canvas.ink(cell_colors.ink);
                }
                canvas.stroke(cx, cy, cr - cx, cb - cy, 0x8290a2);
                for line in block
                    .lines
                    .iter()
                    .skip(cell.first_line)
                    .take(cell.line_count)
                {
                    if !background && line.quad.bounds()[1] < cy {
                        let [lx, ly, lr, lb] = line.quad.bounds();
                        canvas.fill(lx, ly, lr - lx, lb - ly, cell_colors.paper);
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
            for line in &block.lines {
                draw_line(&mut canvas, line, bold, !translated);
            }
        }
    }
    control.check()?;
    Ok(canvas.image())
}

// The source fingerprint and archive directory are checked once per export.
fn background_source(
    doc: &Document,
    background: bool,
    control: &Control,
) -> Result<Option<Source>> {
    control.check()?;
    Ok(if background {
        Source::for_document(doc).ok()
    } else {
        None
    })
}

fn encode_png(image: &RgbImage, out: impl Write) -> Result<()> {
    let mut encoder = png::Encoder::new(out, image.width(), image.height());
    encoder.set_deflate_compression(png::DeflateCompression::Level(1));
    let indexed;
    let pixels = if let Some((palette, indices)) = ocr_rs::export::indexed_preview(image) {
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_palette(palette);
        encoder.set_filter(png::Filter::NoFilter);
        indexed = indices;
        &indexed
    } else {
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_filter(png::Filter::Sub);
        image.as_raw()
    };
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(())
}

fn save_progress(control: &Control, format: &str, current: usize, total: usize, number: usize) {
    let status = if total == 1 {
        message!(
            "{number}쪽 · {format} 저장 중",
            "Page {number} · Saving {format}"
        )
    } else if current == 0 {
        message!(
            "0/{total}쪽 · {format} 저장 준비 중",
            "0/{total} pages · Preparing {format}"
        )
    } else {
        message!(
            "{current}/{total}쪽 · {format} 저장 중",
            "Page {current}/{total} · Saving {format}"
        )
    };
    control.status(status);
}

/// Save one page as PNG, matching the positioned HTML preview layout.
pub fn write(
    doc: &Document,
    number: usize,
    path: &Path,
    style: &PreviewStyle,
    control: &Control,
) -> Result<()> {
    save_progress(control, "PNG", 1, 1, number);
    let source = background_source(doc, style.background || style.auto_background, control)?;
    let image = render(doc, number, style, source.as_ref(), control)?;
    let mut out = BufWriter::new(std::fs::File::create(path)?);
    encode_png(&image, &mut out)
        .with_context(|| message!("저장 실패 · {}", "Save failed · {}", path.display()))?;
    out.flush()?;
    Ok(())
}

/// Save every recognized page as PNG inside one ZIP archive. The caller chooses
/// the archive path, so the saved ZIP can be given a different name.
pub fn write_zip(
    doc: &Document,
    path: &Path,
    style: &PreviewStyle,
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
        let total = doc.pages.len();
        if total > 1 {
            save_progress(control, "PNG ZIP", 0, total, 0);
        }
        let source = background_source(doc, style.background || style.auto_background, control)?;
        let mut zip = zip::ZipWriter::new(BufWriter::new(&mut temp));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (index, page) in doc.pages.iter().enumerate() {
            control.check()?;
            save_progress(control, "PNG ZIP", index + 1, total, page.number);
            let image = render(doc, page.number, style, source.as_ref(), control)?;
            zip.start_file(format!("{:04}.png", page.number), options)?;
            encode_png(&image, &mut zip).with_context(|| {
                message!("저장 실패 · {}", "Save failed · {}", target.display())
            })?;
        }
        control.check()?;
        zip.finish()?.flush()?;
    }
    temp.persist(&target)
        .with_context(|| message!("저장 실패 · {}", "Save failed · {}", target.display()))?;
    Ok(())
}

/// Save the given pages as one PDF, matching the positioned HTML preview
/// layout. Each OCR region uses the selected preview colors and the
/// recognized text is kept as real text that can be selected, copied and
/// searched.
pub fn write_pdf(
    doc: &Document,
    numbers: &[usize],
    path: &Path,
    style: &PreviewStyle,
    control: &Control,
) -> Result<()> {
    let total = numbers.len();
    if total > 1 {
        save_progress(control, "PDF", 0, total, 0);
    }
    let source = background_source(doc, style.background || style.auto_background, control)?;
    let mut current = 0;
    ocr_rs::export::save_preview(
        doc,
        numbers,
        |number| {
            current += 1;
            save_progress(control, "PDF", current, total, number);
            render(doc, number, style, source.as_ref(), control)
        },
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
            canvas.span(&glyph.to_string(), q.bounds(), bold);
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
            );
            x += width;
        }
        return;
    }
    canvas.span(
        &line.text.replace(['\r', '\n', '\t'], " "),
        line.quad.bounds(),
        bold,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_png_and_pdf_keep_sampled_colors_on_plain_paper() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("source.png");
        RgbImage::from_fn(400, 160, |x, _| {
            image::Rgb(if x < 80 { [255, 224, 32] } else { [96, 16, 64] })
        })
        .save(&source)?;
        let quad = Quad::rect(20., 20., 340., 100.);
        let doc = Document {
            source_sha256: Source::open(&source)?.fingerprint().into(),
            source,
            total_pages: 1,
            dpi: 144,
            model: "test",
            backend: String::new(),
            translated: None,
            pages: vec![ocr_rs::Page {
                number: 1,
                width: 400,
                height: 160,
                preserve_pdf_text: false,
                warnings: vec![],
                blocks: vec![ocr_rs::Block {
                    kind: "text".into(),
                    quad,
                    layout_score: None,
                    text: "TEST".into(),
                    markdown: "TEST".into(),
                    lines: vec![Line {
                        text: "TEST".into(),
                        quad,
                        estimated: false,
                    }],
                    table: None,
                    bars: vec![],
                }],
            }],
        };
        let mut style = PreviewStyle {
            family: "Malgun Gothic".into(),
            background: false,
            auto_background: true,
            exclude_ruby: false,
        };
        let control = Control::default();
        let png = dir.path().join("preview.png");
        let pdf = dir.path().join("preview.pdf");
        write(&doc, 1, &png, &style, &control)?;
        write_pdf(&doc, &[1], &pdf, &style, &control)?;
        for path in [&png, &pdf] {
            let image = Source::open(path)?.render(1, doc.dpi)?;
            assert_eq!(image.get_pixel(5, 5).0, [255; 3]);
            assert_eq!(image.get_pixel(30, 25).0, [96, 16, 64]);
            assert!(
                image
                    .pixels()
                    .filter(|p| p[0] > 240 && p[1] > 200 && p[2] < 50)
                    .count()
                    > 100
            );
        }
        style.auto_background = false;
        write(&doc, 1, &png, &style, &control)?;
        assert_eq!(
            Source::open(&png)?.render(1, doc.dpi)?.get_pixel(30, 25).0,
            [255; 3]
        );
        Ok(())
    }

    #[test]
    fn preview_progress_counts_exported_pages_in_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let doc = Document {
            source: dir.path().join("source.zip"),
            source_sha256: String::new(),
            total_pages: 12,
            dpi: 144,
            model: "test",
            backend: String::new(),
            translated: None,
            pages: [3, 7, 12]
                .map(|number| ocr_rs::Page {
                    number,
                    width: 100,
                    height: 100,
                    blocks: vec![],
                    preserve_pdf_text: false,
                    warnings: vec![],
                })
                .into(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let control = Control::new(move |msg| tx.send(msg).unwrap());
        let style = PreviewStyle {
            family: "Malgun Gothic".into(),
            background: false,
            auto_background: false,
            exclude_ruby: false,
        };
        write_zip(&doc, &dir.path().join("pages.zip"), &style, &control)?;
        write_pdf(
            &doc,
            &[12, 3],
            &dir.path().join("pages.pdf"),
            &style,
            &control,
        )?;
        for (format, total) in [("PNG ZIP", 3), ("PDF", 2)] {
            for i in 0..=total {
                let msg = rx.try_recv()?;
                assert!(
                    msg.contains(format) && msg.contains(&format!("{i}/{total}")),
                    "{msg}"
                );
            }
        }
        write(&doc, 7, &dir.path().join("single.png"), &style, &control)?;
        write_pdf(&doc, &[7], &dir.path().join("single.pdf"), &style, &control)?;
        for format in ["PNG", "PDF"] {
            let msg = rx.try_recv()?;
            assert!(msg.contains(format) && msg.contains('7'), "{msg}");
        }
        Ok(())
    }

    #[test]
    fn full_font_height_centres_ink_in_the_line() -> Result<()> {
        let mut canvas = Canvas::new(440, 120, "Malgun Gothic")?;
        canvas.fill(0., 0., 440., 120., 0xffffff);
        canvas.span("한글 가나다", [20., 30., 320., 80.], false);
        let rendered = canvas.image();
        let mut rows = rendered
            .rows()
            .enumerate()
            .filter(|(_, row)| row.clone().any(|pixel| pixel[1] < 160))
            .map(|(y, _)| y);
        let first = rows.next().expect("no glyphs");
        let last = rows.last().unwrap_or(first);
        let center = (first + last + 1) as f32 * 0.5;
        assert!((center - 55.).abs() < 5., "ink center {center}");
        Ok(())
    }

    #[test]
    fn png_has_exact_colours_with_and_without_palette() -> Result<()> {
        let mut image = RgbImage::from_pixel(103, 35, image::Rgb([255; 3]));
        image.put_pixel(102, 34, image::Rgb([33, 44, 55]));
        for indexed in [true, false] {
            if !indexed {
                image.put_pixel(0, 0, image::Rgb([33, 55, 66]));
            }
            assert_eq!(ocr_rs::export::indexed_preview(&image).is_some(), indexed);
            let mut bytes = Vec::new();
            encode_png(&image, &mut bytes)?;
            assert_eq!(image::load_from_memory(&bytes)?.into_rgb8(), image);
        }
        Ok(())
    }
}
