//! PNG export that reproduces the positioned HTML preview. The page is drawn
//! with GDI into a 32-bit DIB and saved as PNG, so the saved image matches the
//! preview layout without depending on GPUI's test-only capture API.
use anyhow::{Context, Result, ensure};
use image::{Rgb, RgbImage};
use ocr_rs::locale::tr;
use ocr_rs::message;
use ocr_rs::{Control, Document, Line, Quad, Source};
use std::collections::HashMap;
use std::path::Path;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DEFAULT_PITCH, DIB_RGB_COLORS, DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_TOP,
    DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, FW_BOLD, FW_NORMAL, FillRect, GdiFlush,
    HBITMAP, HDC, HFONT, HGDIOBJ, OUT_TT_PRECIS, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};

const INK: u32 = 0x152339;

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
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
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
            Ok(Self {
                dc,
                bitmap,
                old,
                base,
                bits: bits.cast(),
                width: w,
                height: h,
                face,
                fonts: HashMap::new(),
            })
        }
    }

    fn font(&mut self, size: f32, bold: bool) -> HFONT {
        let key = ((size.round() as i32).max(1), bold);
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

    fn select(&mut self, size: f32, bold: bool) {
        let font = self.font(size, bold);
        // SAFETY: the DC is valid and every cached font is deleted in Drop.
        unsafe { SelectObject(self.dc, font) };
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

    fn line_width(&self, wide: &[u16]) -> f32 {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: the text slice outlives the call and DT_CALCRECT writes to `rect`.
        unsafe {
            DrawTextW(
                self.dc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut rect,
                DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT,
            );
        }
        (rect.right - rect.left) as f32
    }

    fn wrapped_height(&self, wide: &[u16], width: f32) -> f32 {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width.round() as i32,
            bottom: 0,
        };
        // SAFETY: same contract as `line_width`, with word wrapping enabled.
        unsafe {
            DrawTextW(
                self.dc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut rect,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT,
            );
        }
        (rect.bottom - rect.top) as f32
    }

    /// Draw one measured span like the preview does: box height as the font
    /// size, then scaled to the box width.
    fn span(&mut self, text: &str, bounds: [f32; 4], bold: bool, center: bool) {
        let [x, y, r, b] = bounds;
        let (width, height) = (r - x, b - y);
        if width < 0.5 || height < 0.5 || text.is_empty() {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let size = height.clamp(2., 300.);
        self.select(size, bold);
        let natural = self.line_width(&wide).max(0.1);
        let factor = (width / natural).min(1.15);
        let fitted = if (factor - 1.).abs() > 0.015 {
            let scaled = (factor * size).max(1.);
            self.select(scaled, bold);
            self.line_width(&wide)
        } else {
            natural
        };
        let offset = if center {
            ((width - fitted) * 0.5).max(0.)
        } else {
            0.
        };
        let mut rect = RECT {
            left: (x + offset).round() as i32,
            top: y.round() as i32,
            right: (x + width).round() as i32,
            bottom: (y + height).round() as i32,
        };
        // SAFETY: single-line DT_TOP drawing inside the span box.
        unsafe {
            DrawTextW(
                self.dc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut rect,
                DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }

    /// Wrapped horizontal paragraph for a merged (translated) vertical block.
    fn paragraph(&mut self, text: &str, bounds: [f32; 4]) {
        let [x, y, r, b] = bounds;
        let (width, height) = (r - x, b - y);
        let text = text.trim();
        if width < 1. || height < 1. || text.is_empty() {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut chosen = 1.0f32;
        let mut low = 1.0f32;
        let mut high = width.min(height).max(1.);
        for _ in 0..12 {
            let mid = (low + high) * 0.5;
            self.select(mid, false);
            if self.wrapped_height(&wide, width) <= height + 0.5 {
                chosen = mid;
                low = mid;
            } else {
                high = mid;
            }
        }
        self.select(chosen, false);
        let mut rect = RECT {
            left: x.round() as i32,
            top: y.round() as i32,
            right: (x + width).round() as i32,
            bottom: (y + height).round() as i32,
        };
        // SAFETY: word-wrapped drawing inside the widened block box.
        unsafe {
            DrawTextW(
                self.dc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut rect,
                DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX,
            );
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

/// Save one page as PNG, matching the positioned HTML preview layout.
pub fn write(
    doc: &Document,
    number: usize,
    path: &Path,
    family: &str,
    background: bool,
    control: &Control,
) -> Result<()> {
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
            let bold = matches!(block.html_tag(), "h1" | "h2");
            for line in &block.lines {
                draw_line(&mut canvas, line, bold, !translated);
            }
        }
    }
    control.check()?;
    canvas.image().save(path).with_context(|| {
        message!(
            "저장 실패 · {}",
            "Save failed · {}",
            path.display()
        )
    })
}

fn draw_line(canvas: &mut Canvas, line: &Line, bold: bool, vertical: bool) {
    let (w, h) = line.quad.dimensions();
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
                ocr_rs::inline::Piece::Text(_) => [top, bottom],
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
