use crate::locale::tr;
use crate::message;
use crate::{Control, Document, Page, inference::Engine};
use anyhow::{Context, Result, ensure};
use hayro::{
    PixmapSettings, RenderCache,
    hayro_interpret::{
        InterpreterSettings, font::FontQuery, hayro_cmap::CidFamily, util::TransformExt,
    },
    hayro_syntax::{DecryptionError, LoadPdfError, Pdf, PdfData, page::Page as PdfPage},
    kurbo::Affine,
    vello_cpu::color::palette::css::WHITE,
};
use image::{DynamicImage, ImageDecoder, ImageReader, Rgb, RgbImage};
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap},
    fmt::Write as _,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError},
};
use zip::ZipArchive;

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
    /// Supported archive members, in page order.
    Archive(Vec<Content>),
}

impl Content {
    fn count(&self) -> usize {
        match self {
            Self::Pdf(pdf) => pdf.pages().len(),
            Self::Image(_) => 1,
            Self::Archive(parts) => parts.iter().map(Self::count).sum(),
        }
    }

    fn render(&self, number: usize, dpi: u32) -> Result<RgbImage> {
        match self {
            Self::Pdf(pdf) => render_pdf(&pdf.pages()[number - 1], dpi),
            Self::Image(bytes) => decode(bytes),
            Self::Archive(parts) => {
                let mut rest = number;
                for part in parts {
                    let pages = part.count();
                    if rest <= pages {
                        return part.render(rest, dpi);
                    }
                    rest -= pages;
                }
                anyhow::bail!(message!(
                    "존재하지 않는 페이지 · {number}",
                    "Page {number} does not exist"
                ))
            }
        }
    }

    fn pdf_page(&self, number: usize) -> Option<(&Pdf, usize)> {
        match self {
            Self::Pdf(pdf) => Some((pdf, number)),
            Self::Image(_) => None,
            Self::Archive(parts) => {
                let mut rest = number;
                for part in parts {
                    let pages = part.count();
                    if rest <= pages {
                        return part.pdf_page(rest);
                    }
                    rest -= pages;
                }
                None
            }
        }
    }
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
        let content = if crate::batch::archive(&path) {
            read_archive(&path, &bytes).with_context(|| {
                message!(
                    "압축 파일 열기 실패 · {}",
                    "Cannot open archive · {}",
                    path.display()
                )
            })?
        } else {
            parse(&path, bytes, &path)?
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
        self.content.count()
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

    /// PDF backing a page and the page number inside that PDF. Archive members
    /// can be PDFs, so a page does not always belong to the source PDF itself.
    pub(crate) fn pdf_page(&self, number: usize) -> Option<(&Pdf, usize)> {
        self.content.pdf_page(number)
    }

    pub fn render(&self, number: usize, dpi: u32) -> Result<RgbImage> {
        ensure!(
            (1..=self.count()).contains(&number),
            message!(
                "존재하지 않는 페이지 · {number}",
                "Page {number} does not exist"
            )
        );
        self.content.render(number, dpi)
    }
}

fn parse(path: &Path, bytes: Vec<u8>, password_path: &Path) -> Result<Content> {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        || bytes.starts_with(b"%PDF-")
    {
        let pdf = open_pdf(bytes, password_path)?;
        ensure!(
            !pdf.pages().is_empty(),
            tr("페이지가 없는 PDF입니다", "The PDF contains no pages")
        );
        Ok(Content::Pdf(pdf))
    } else {
        if !is_avif(&bytes) {
            image::guess_format(&bytes)
                .context(tr("지원하지 않는 이미지입니다", "Unsupported image format"))?;
        }
        Ok(Content::Image(bytes))
    }
}

/// Raised when a PDF is encrypted and no valid password is known yet.
#[derive(Debug)]
pub struct PasswordRequired;

impl std::fmt::Display for PasswordRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr("암호가 필요한 PDF입니다", "This PDF requires a password"))
    }
}

impl std::error::Error for PasswordRequired {}

/// Whether an error chain, including archive context, asks for a password.
pub fn password_required(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.downcast_ref::<PasswordRequired>().is_some())
}

/// Passwords entered in this process, keyed by the absolute document path.
static PASSWORDS: LazyLock<Mutex<HashMap<PathBuf, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn password_key(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Remember a password for this session so preview, OCR and exports can
/// reopen the same encrypted PDF without asking again.
pub fn remember_password(path: &Path, password: &str) {
    PASSWORDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(password_key(path), password.to_owned());
}

/// Discard a remembered password, e.g. after the document is removed.
pub fn forget_password(path: &Path) {
    PASSWORDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&password_key(path));
}

fn open_pdf(bytes: Vec<u8>, path: &Path) -> Result<Pdf> {
    let data: PdfData = bytes.into();
    let key = password_key(path);
    let remembered = PASSWORDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned();
    match Pdf::new_with_password(data.clone(), remembered.as_deref().unwrap_or("")) {
        Ok(pdf) => Ok(pdf),
        Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected)) => {
            // A remembered password that no longer works is discarded so the
            // user is asked again instead of every retry failing silently.
            if remembered.is_some() {
                PASSWORDS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&key);
            }
            Err(PasswordRequired.into())
        }
        Err(e) => Err(anyhow::anyhow!(message!(
            "PDF를 열 수 없습니다 · {e:?}",
            "Cannot open PDF · {e:?}"
        ))),
    }
}

/// Members loaded into memory as pages. These bounds stop a crafted archive
/// from exhausting memory before any page is rendered.
pub(crate) const ARCHIVE_MAX_MEMBERS: usize = 1_000;
pub(crate) const ARCHIVE_MAX_BYTES: u64 = 1024 * 1024 * 1024;

pub(crate) fn check_archive_limits(path: &Path, members: usize, bytes: u64) -> Result<()> {
    ensure!(
        members <= ARCHIVE_MAX_MEMBERS,
        message!(
            "압축 파일 항목이 너무 많습니다 · {} (최대 {}개)",
            "Archive has too many members · {} (maximum {})",
            path.display(),
            ARCHIVE_MAX_MEMBERS
        )
    );
    ensure!(
        bytes <= ARCHIVE_MAX_BYTES,
        message!(
            "압축 파일 내용이 너무 큽니다 · {} (최대 {} MiB)",
            "Archive contents exceed the size limit · {} (maximum {} MiB)",
            path.display(),
            ARCHIVE_MAX_BYTES / (1024 * 1024)
        )
    );
    Ok(())
}

/// Read every supported archive member as a page source in natural name order.
fn read_archive(archive: &Path, bytes: &[u8]) -> Result<Content> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))?;
    let mut members = Vec::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let member = zip.by_index(i)?;
        if !member.is_file() {
            continue;
        }
        let Some(relative) = member.enclosed_name() else {
            continue;
        };
        if ignored_member(&relative) || !supported(&relative) {
            continue;
        }
        check_archive_limits(
            archive,
            members.len() + 1,
            total.saturating_add(member.size()),
        )?;
        let remaining = ARCHIVE_MAX_BYTES - total;
        let mut data = Vec::new();
        member
            .take(remaining + 1)
            .read_to_end(&mut data)
            .with_context(|| {
                message!(
                    "압축 해제 실패 · {}",
                    "Cannot extract · {}",
                    relative.display()
                )
            })?;
        total += data.len() as u64;
        check_archive_limits(archive, members.len() + 1, total)?;
        let content = parse(&relative, data, archive).with_context(|| {
            message!(
                "압축 파일 항목 열기 실패 · {}",
                "Cannot open archive member · {}",
                relative.display()
            )
        })?;
        members.push((relative.to_string_lossy().to_lowercase(), content));
    }
    members.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    ensure!(
        !members.is_empty(),
        tr(
            "압축 파일에 PDF 또는 이미지가 없습니다",
            "The archive contains no PDFs or images"
        )
    );
    Ok(Content::Archive(members.into_iter().map(|(_, c)| c).collect()))
}

/// Compare archive member names so runs of digits sort by numeric value, which
/// keeps `2.png` before `10.png`.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut a = a.as_bytes();
    let mut b = b.as_bytes();
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let a_run = digit_run(a).len();
            let b_run = digit_run(b).len();
            let order = {
                let a_num = trim_zeros(&a[..a_run]);
                let b_num = trim_zeros(&b[..b_run]);
                a_num
                    .len()
                    .cmp(&b_num.len())
                    .then_with(|| a_num.cmp(b_num))
            };
            if order != Ordering::Equal {
                return order;
            }
            if a_run != b_run {
                // Same value with different zero padding: keep the shorter run first.
                return a_run.cmp(&b_run);
            }
            a = &a[a_run..];
            b = &b[b_run..];
        } else if x != y {
            return x.cmp(&y);
        } else {
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}

fn digit_run(bytes: &[u8]) -> &[u8] {
    let len = bytes.iter().take_while(|c| c.is_ascii_digit()).count();
    &bytes[..len]
}

fn trim_zeros(digits: &[u8]) -> &[u8] {
    let zeros = digits.iter().take_while(|c| **c == b'0').count();
    &digits[zeros..]
}

/// macOS resource forks and archive metadata are not documents.
pub(crate) fn ignored_member(path: &Path) -> bool {
    let name = path.to_string_lossy();
    name.split(['/', '\\']).any(|part| part == "__MACOSX")
        || path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("._"))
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

/// Use identical fallback glyph outlines for rendering and text masking.
pub(crate) fn pdf_interpreter_settings() -> InterpreterSettings {
    InterpreterSettings {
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
    }
}

fn render_pdf(page: &PdfPage<'_>, dpi: u32) -> Result<RgbImage> {
    let factor = scale(page, dpi)?;
    let config = PixmapSettings {
        x_scale: factor,
        y_scale: factor,
        bg_color: WHITE,
    };
    let pixmap = hayro::render(
        page,
        &RenderCache::new(),
        &pdf_interpreter_settings(),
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
        let mut result = self.empty_document(source, dpi, numbers.len());
        for number in numbers {
            let page = source.recognize_page(number, dpi, skip_pdf_text, control, |image| {
                self.recognize(image, number, control)
            })?;
            on_page(&page);
            result.pages.push(page);
        }
        control.check()?;
        Ok(result)
    }

    pub(crate) fn empty_document(&self, source: &Source, dpi: u32, capacity: usize) -> Document {
        Document {
            source: source.path.clone(),
            source_sha256: source.sha256.clone(),
            total_pages: source.count(),
            dpi,
            model: "PaddleOCR-VL-1.8",
            backend: self.backend().to_owned(),
            translated: None,
            pages: Vec::with_capacity(capacity),
        }
    }
}

impl Source {
    /// Only borrow the native model for inference, not rendering or glyph
    /// processing. A bad PDF page need not invalidate a healthy model.
    pub fn recognize_page(
        &self,
        number: usize,
        dpi: u32,
        skip_pdf_text: bool,
        control: &Control,
        recognize: impl FnOnce(&RgbImage) -> Result<Page>,
    ) -> Result<Page> {
        control.check()?;
        control.status(message!(
            "{number}/{}쪽 불러오는 중",
            "Loading page {number} of {}",
            self.count()
        ));
        let mut image = self.render(number, dpi)?;
        let glyphs = if let Some((pdf, page_number)) = self.pdf_page(number) {
            let page = &pdf.pages()[page_number - 1];
            let glyphs = crate::pdf_text::Glyphs::read(
                page,
                pixel_to_pdf(page, dpi)?.inverse(),
                image.dimensions(),
            );
            if skip_pdf_text {
                glyphs.mask(&mut image);
            }
            Some(glyphs)
        } else {
            None
        };
        let mut page = recognize(&image)
            .with_context(|| message!("{number}쪽 인식 실패", "OCR failed on page {number}"))?;
        page.preserve_pdf_text = skip_pdf_text && glyphs.is_some();
        if !skip_pdf_text && let Some(glyphs) = glyphs {
            glyphs.restore(&mut page);
        }
        Ok(page)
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

    #[test]
    fn archive_members_become_pages() {
        use std::io::Write as _;
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("pages.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        for (name, shade) in [("b.png", 200u8), ("a.png", 100u8)] {
            let mut png = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(RgbImage::from_pixel(8, 6, Rgb([shade, 0, 0])))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer.start_file(name, options).unwrap();
            writer.write_all(png.get_ref()).unwrap();
        }
        writer
            .start_file("notes.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"text").unwrap();
        writer.finish().unwrap();
        let source = Source::open(&archive).unwrap();
        assert_eq!(source.count(), 2);
        assert_eq!(
            source.render(1, 72).unwrap().get_pixel(0, 0),
            &Rgb([100, 0, 0])
        );
        assert_eq!(
            source.render(2, 72).unwrap().get_pixel(0, 0),
            &Rgb([200, 0, 0])
        );
        assert!(source.render(3, 72).is_err());
        assert!(source.pdf().is_none());
    }

    #[test]
    fn archive_members_sort_naturally() {
        let mut names = ["10.png", "2.png", "a10.png", "a2.png", "b.png", "1.png"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            ["1.png", "2.png", "10.png", "a2.png", "a10.png", "b.png"]
        );
    }

    #[test]
    fn archive_limits_reject_excess_members_and_bytes() {
        let path = Path::new("bundle.zip");
        assert!(check_archive_limits(path, ARCHIVE_MAX_MEMBERS, ARCHIVE_MAX_BYTES).is_ok());
        assert!(check_archive_limits(path, ARCHIVE_MAX_MEMBERS + 1, 0).is_err());
        assert!(check_archive_limits(path, 1, ARCHIVE_MAX_BYTES + 1).is_err());
    }

    #[test]
    fn archive_members_are_limited_while_reading() {
        use std::io::Write as _;
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("many.zip");
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, Rgb([0, 0, 0])))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 0..=ARCHIVE_MAX_MEMBERS {
            let name = format!("{i}.png");
            writer.start_file(name.as_str(), options).unwrap();
            writer.write_all(&png).unwrap();
        }
        writer.finish().unwrap();
        let error = match Source::open(&archive) {
            Ok(_) => panic!("archive with too many members was accepted"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("many.zip"), "{error}");
    }
}
