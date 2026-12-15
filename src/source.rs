use crate::locale::tr;
use crate::message;
use crate::{Control, Document, Page, inference::Engine};
use anyhow::{Context, Result, ensure};
use hayro::{
    PixmapSettings, RenderCache,
    hayro_interpret::{
        InterpreterSettings, font::FontQuery, hayro_cmap::CidFamily, util::TransformExt,
    },
    hayro_syntax::{Pdf, page::Page as PdfPage},
    kurbo::Affine,
    vello_cpu::color::palette::css::WHITE,
};
use image::{DynamicImage, ImageDecoder, ImageReader, Rgb, RgbImage};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};

pub const EXTENSIONS: &[&str] = &[
    "pdf", "png", "jpg", "jpeg", "jfif", "webp", "avif", "bmp", "tif", "tiff", "gif",
];
pub const DEFAULT_DPI: u32 = 180;

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|s| EXTENSIONS.iter().any(|ext| s.eq_ignore_ascii_case(ext)))
}

enum Content {
    Pdf(Pdf),
    Image(Vec<u8>),
}

/// A snapshot is used throughout OCR. Exports bind to its hash to prevent a
/// text layer from being applied to a different version of the original.
pub struct Source {
    pub path: PathBuf,
    sha256: String,
    content: Content,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let bytes = std::fs::read(&path).with_context(|| {
            message!(
                "파일 열기 실패 · {}",
                "Cannot open file · {}",
                path.display()
            )
        })?;
        ensure!(!bytes.is_empty(), tr("빈 파일입니다", "Empty file"));
        let mut sha256 = String::with_capacity(64);
        for b in Sha256::digest(&bytes) {
            write!(&mut sha256, "{b:02x}")?;
        }
        let content = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            || bytes.starts_with(b"%PDF-")
        {
            let pdf = Pdf::new(bytes).map_err(|e| {
                anyhow::anyhow!(message!(
                    "PDF를 열 수 없습니다 · {e:?}",
                    "Cannot open PDF · {e:?}"
                ))
            })?;
            ensure!(
                !pdf.pages().is_empty(),
                tr("페이지가 없는 PDF입니다", "The PDF contains no pages")
            );
            Content::Pdf(pdf)
        } else {
            if !is_avif(&bytes) {
                image::guess_format(&bytes)
                    .context(tr("지원하지 않는 이미지입니다", "Unsupported image format"))?;
            }
            Content::Image(bytes)
        };
        Ok(Self {
            content,
            path,
            sha256,
        })
    }

    pub fn for_document(doc: &Document) -> Result<Self> {
        let source = Self::open(&doc.source)?;
        ensure!(
            source.sha256 == doc.source_sha256,
            tr(
                "OCR 이후 원본이 변경되었습니다. 다시 인식하세요",
                "The source changed after OCR. Please recognize it again."
            )
        );
        Ok(source)
    }

    pub fn count(&self) -> usize {
        match &self.content {
            Content::Pdf(pdf) => pdf.pages().len(),
            Content::Image(_) => 1,
        }
    }

    pub fn fingerprint(&self) -> &str {
        &self.sha256
    }

    pub(crate) fn pdf(&self) -> Option<&Pdf> {
        match &self.content {
            Content::Pdf(pdf) => Some(pdf),
            _ => None,
        }
    }

    pub fn render(&self, number: usize, dpi: u32) -> Result<RgbImage> {
        ensure!(
            (1..=self.count()).contains(&number),
            message!(
                "존재하지 않는 페이지 · {number}",
                "Page {number} does not exist"
            )
        );
        match &self.content {
            Content::Pdf(pdf) => render_pdf(&pdf.pages()[number - 1], dpi),
            Content::Image(bytes) => decode(bytes),
        }
    }
}

fn decode(bytes: &[u8]) -> Result<RgbImage> {
    if is_avif(bytes) {
        let image = imgalifier_avif::decode_avif(bytes)
            .map_err(|e| anyhow::Error::msg(e.to_string()))
            .context(tr("AVIF를 열 수 없습니다", "Cannot open AVIF"))?;
        ensure!(
            image.width > 0
                && image.height > 0
                && image.width as u64 * image.height as u64 <= 100_000_000,
            tr(
                "이미지 크기가 너무 큽니다 (최대 1억 픽셀)",
                "Image exceeds the 100-megapixel limit"
            )
        );
        return Ok(flatten_rgba(image.width, image.height, &image.data));
    }
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let (w, h) = decoder.dimensions();
    ensure!(
        w > 0
            && h > 0
            && w as u64 * h as u64 <= 100_000_000
            && decoder.total_bytes() <= 512 * 1024 * 1024,
        tr(
            "이미지 크기가 너무 큽니다 (최대 1억 픽셀)",
            "Image exceeds the 100-megapixel limit"
        )
    );
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    if !image.color().has_alpha() {
        return Ok(image.into_rgb8());
    }
    let rgba = image.into_rgba8();
    Ok(flatten_rgba(rgba.width(), rgba.height(), rgba.as_raw()))
}

/// AVIF uses the ISO base media container, so the brand list of the leading
/// `ftyp` box distinguishes it from the formats `image` handles.
fn is_avif(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let end = len.clamp(12, bytes.len()).min(128);
    bytes[8..end]
        .chunks(4)
        .any(|brand| brand == b"avif" || brand == b"avis")
}

/// Composite straight-alpha RGBA over white, as scalar OCR expects.
fn flatten_rgba(width: u32, height: u32, rgba: &[u8]) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        let i = ((y * width + x) * 4) as usize;
        let p = &rgba[i..i + 4];
        let a = p[3] as u32;
        Rgb(std::array::from_fn(|c| {
            ((a * p[c] as u32 + 255 * (255 - a) + 127) / 255) as u8
        }))
    })
}

fn scale(page: &PdfPage<'_>, dpi: u32) -> Result<f32> {
    ensure!(
        (72..=600).contains(&dpi),
        tr("DPI 범위는 72–600입니다", "DPI must be between 72 and 600")
    );
    let (w, h) = page.render_dimensions();
    let factor = (dpi as f32 / 72.)
        .min((28_000_000. / (w * h)).sqrt())
        .min(12000. / w.max(h));
    ensure!(
        factor.is_finite() && w * factor >= 1. && h * factor >= 1.,
        tr("잘못된 PDF 페이지 크기", "Invalid PDF page size")
    );
    Ok(factor)
}

/// Undo precisely the same crop-box, rotation, origin and scale transform as
/// the renderer. The PDF overlay remains in the original page's user space.
pub(crate) fn pixel_to_pdf(page: &PdfPage<'_>, dpi: u32) -> Result<Affine> {
    Ok(
        (Affine::scale(scale(page, dpi)? as f64) * page.initial_transform(true).to_kurbo())
            .inverse(),
    )
}

fn render_pdf(page: &PdfPage<'_>, dpi: u32) -> Result<RgbImage> {
    let factor = scale(page, dpi)?;
    let config = PixmapSettings {
        x_scale: factor,
        y_scale: factor,
        bg_color: WHITE,
    };
    let settings = InterpreterSettings {
        font_resolver: Arc::new(|query| match query {
            FontQuery::Standard(s) => Some(s.get_font_data()),
            FontQuery::Fallback(f) => {
                let file = f
                    .character_collection
                    .as_ref()
                    .and_then(|c| match c.family {
                        CidFamily::AdobeKorea1 => Some(if f.is_bold {
                            "malgunbd.ttf"
                        } else {
                            "malgun.ttf"
                        }),
                        CidFamily::AdobeJapan1 => Some(if f.is_bold {
                            "YuGothB.ttc"
                        } else {
                            "YuGothR.ttc"
                        }),
                        CidFamily::AdobeGB1 => Some("msyh.ttc"),
                        CidFamily::AdobeCNS1 => Some("msjh.ttc"),
                        _ => None,
                    });
                if let Some(file) = file
                    && let Some(windows) = std::env::var_os("WINDIR")
                    && let Ok(data) = std::fs::read(PathBuf::from(windows).join("Fonts").join(file))
                {
                    return Some((Arc::new(data), 0));
                }
                Some(f.pick_standard_font().get_font_data())
            }
        }),
        ..Default::default()
    };
    let pixmap = hayro::render(
        page,
        &RenderCache::new(),
        &settings,
        &Default::default(),
        &config,
    );
    let mut pixels = RgbImage::new(pixmap.width() as u32, pixmap.height() as u32);
    for (p, rgba) in pixels
        .pixels_mut()
        .zip(pixmap.data_as_u8_slice().as_chunks::<4>().0)
    {
        p.0.copy_from_slice(&rgba[..3]);
    }
    Ok(pixels)
}

pub fn select_pages(spec: Option<&str>, count: usize) -> Result<Vec<usize>> {
    let Some(spec) = spec else {
        return Ok((1..=count).collect());
    };
    let mut numbers = BTreeSet::new();
    for item in spec.split(',').map(str::trim) {
        let num = |raw: &str| {
            raw.trim()
                .parse::<usize>()
                .with_context(|| message!("잘못된 페이지 · {item}", "Invalid page · {item}"))
        };
        let (start, end) = if let Some((a, b)) = item.split_once('-') {
            (num(a)?, if b.is_empty() { count } else { num(b)? })
        } else {
            let v = num(item)?;
            (v, v)
        };
        ensure!(
            start > 0 && start <= end && end <= count,
            message!(
                "페이지 범위 오류 · {item} (총 {count}쪽)",
                "Invalid page range · {item} ({count} pages)"
            )
        );
        numbers.extend(start..=end);
    }
    Ok(numbers.into_iter().collect())
}

impl Engine {
    pub fn run(
        &mut self,
        source: &Source,
        dpi: u32,
        pages: Option<&str>,
        control: &Control,
        on_page: impl Fn(&Page),
    ) -> Result<Document> {
        self.run_filtered(source, dpi, false, pages, control, on_page)
    }

    pub fn run_filtered(
        &mut self,
        source: &Source,
        dpi: u32,
        skip_pdf_text: bool,
        pages: Option<&str>,
        control: &Control,
        on_page: impl Fn(&Page),
    ) -> Result<Document> {
        let numbers = select_pages(pages, source.count())?;
        let mut result = Document {
            source: source.path.clone(),
            source_sha256: source.sha256.clone(),
            total_pages: source.count(),
            dpi,
            model: "PaddleOCR-VL-1.8",
            backend: self.backend().to_owned(),
            translated: None,
            pages: Vec::with_capacity(numbers.len()),
        };
        for number in numbers {
            control.check()?;
            control.status(message!(
                "{number}/{}쪽 불러오는 중",
                "Loading page {number} of {}",
                source.count()
            ));
            let mut image = source.render(number, dpi)?;
            let glyphs = if let Some(pdf) = source.pdf() {
                let page = &pdf.pages()[number - 1];
                let glyphs =
                    crate::pdf_text::Glyphs::read(page, pixel_to_pdf(page, dpi)?.inverse(), &image);
                if skip_pdf_text {
                    glyphs.mask(&mut image);
                }
                Some(glyphs)
            } else {
                None
            };
            let mut page = self
                .recognize(&image, number, control)
                .with_context(|| message!("{number}쪽 인식 실패", "OCR failed on page {number}"))?;
            if !skip_pdf_text && let Some(glyphs) = glyphs {
                glyphs.restore(&mut page);
            }
            on_page(&page);
            result.pages.push(page);
        }
        control.check()?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_ranges_are_checked_sorted_and_unique() {
        assert_eq!(select_pages(Some("4-,2,1-2"), 5).unwrap(), vec![1, 2, 4, 5]);
        for bad in ["0", "-2", "1,", "2-1", "4", "x", "1-999999999"] {
            assert!(select_pages(Some(bad), 3).is_err(), "{bad}");
        }
    }

    #[test]
    fn avif_brands_are_detected() {
        let mut file = b"\0\0\0\x18ftypavif\0\0\0\0mif1avif".to_vec();
        assert!(is_avif(&file));
        file[8..12].copy_from_slice(b"avis");
        assert!(is_avif(&file));
        assert!(!is_avif(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"));
        assert!(!is_avif(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic"));
        assert!(!is_avif(b"ftyp"));
    }
}
