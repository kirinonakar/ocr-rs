//! Searchable text is written with rendering mode 3. For PDF input, append
//! only the updated page dictionaries, font and text streams as a new revision.
mod position;
use crate::locale::tr;
use crate::message;
use crate::{Control, Document, Page, Source, source::pixel_to_pdf};
use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, write::ZlibEncoder};
use hayro::kurbo::{Affine, Point};
use image::RgbImage;
use lopdf::{
    Dictionary, Document as Pdf, IncrementalDocument, Object, ObjectId, Stream, dictionary,
};
use position::Positions;
use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write as _,
    io::Write,
};
use unicode_width::UnicodeWidthChar;

const FONT_DATA: &[u8] = include_bytes!("../../assets/pdf.ttf");
const MARKER: &[u8] = b"OcrRsTextLayer";

pub(super) fn write(
    doc: &Document,
    source: &Source,
    out: &mut impl Write,
    control: &Control,
) -> Result<()> {
    if let Some(original) = source.pdf() {
        let bytes = original.data().as_ref();
        let previous = Pdf::load_mem(bytes).context(tr(
            "원본 PDF 객체를 읽을 수 없습니다",
            "Cannot read source PDF objects",
        ))?;
        ensure!(
            !previous.is_encrypted(),
            tr(
                "암호화된 PDF에 텍스트를 추가할 수 없습니다",
                "Cannot add a text layer to an encrypted PDF"
            )
        );
        let pages = previous.get_pages();
        ensure!(
            pages.len() == doc.total_pages,
            tr(
                "PDF 페이지 수가 변경되었습니다",
                "The PDF page count has changed"
            )
        );
        let mut update = IncrementalDocument::create_from(bytes.to_vec(), previous);
        let font = Font::add(doc.pages.iter(), &mut update.new_document)?;
        for page in &doc.pages {
            control.check()?;
            if page.preserve_pdf_text && page.blocks.is_empty() {
                continue;
            }
            let id = *pages
                .get(&(page.number as u32))
                .context(tr("페이지 번호 오류", "Invalid page number"))?;
            let pdf_page = original
                .pages()
                .get(page.number - 1)
                .context(tr("원본 페이지 없음", "Source page missing"))?;
            let transform = pixel_to_pdf(pdf_page, doc.dpi)?;
            let mut positions = Positions::default();
            let raster;
            if doc.translated.is_none() {
                if !page.preserve_pdf_text {
                    positions.glyphs = crate::pdf_text::Glyphs::read(
                        pdf_page,
                        transform.inverse(),
                        (page.width, page.height),
                    )
                    .visible;
                }
                if positions.glyphs.is_empty() && !page.blocks.is_empty() {
                    // A failed optional alignment pass must not prevent export.
                    raster = crate::batch::protect(|| source.render(page.number, doc.dpi)).ok();
                    positions.image = raster.as_ref();
                }
            }
            overlay(&mut update, id, page, transform, &font, &positions)?;
        }
        update.save_to(out)?;
    } else {
        let mut pdf = Pdf::with_version("1.7");
        let tree = pdf.new_object_id();
        let font = Font::add(doc.pages.iter(), &mut pdf)?;
        let mut kids = Vec::new();
        for page in &doc.pages {
            control.check()?;
            let rgb = source.render(page.number, doc.dpi)?;
            let id = raster_page(&mut pdf, tree, page, rgb, doc.dpi, &font, false)?;
            kids.push(Object::Reference(id));
        }
        pdf.objects.insert(
            tree,
            Object::Dictionary(
                dictionary! {"Type"=>"Pages","Count"=>kids.len() as i64,"Kids"=>kids},
            ),
        );
        let catalog = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
        pdf.trailer.set("Root", catalog);
        pdf.save_to(out)?;
    }
    Ok(())
}

/// Write one rendered page image with its invisible text layer and return the
/// new page object. The raster carries the visible page, while the text layer
/// keeps the recognized text selectable and searchable.
fn raster_page(
    pdf: &mut Pdf,
    tree: ObjectId,
    page: &Page,
    raster: RgbImage,
    dpi: u32,
    font: &Font,
    preview: bool,
) -> Result<ObjectId> {
    let (w, h) = raster.dimensions();
    ensure!(
        (w, h) == (page.width, page.height),
        tr(
            "이미지 크기가 변경되었습니다",
            "The image dimensions have changed"
        )
    );
    let ratio = 72. / dpi as f64;
    let width = w as f64 * ratio;
    let height = h as f64 * ratio;
    let transform = Affine::new([ratio, 0., 0., -ratio, 0., height]);
    let text = text_stream(
        page,
        transform,
        font,
        "OcrRs",
        &Positions {
            image: Some(&raster),
            glyphs: vec![],
        },
    )?;
    let (color_space, pixels) =
        if preview && let Some((palette, indices)) = super::indexed_preview(&raster) {
            let last = palette.len() / 3 - 1;
            (
                Object::Array(vec![
                    "Indexed".into(),
                    "DeviceRGB".into(),
                    (last as i64).into(),
                    Object::String(palette, lopdf::StringFormat::Hexadecimal),
                ]),
                indices,
            )
        } else {
            ("DeviceRGB".into(), raster.into_raw())
        };
    let mut image = Stream::new(
        dictionary! {
            "Type"=>"XObject", "Subtype"=>"Image", "Width"=>w, "Height"=>h,
            "ColorSpace"=>color_space,"BitsPerComponent"=>8
        },
        pixels,
    );
    // lopdf's default level 9 is expensive on multi-megapixel pages.
    // Keep the RGB samples lossless and avoid cloning the full raster.
    if preview {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&image.content)?;
        let compressed = encoder.finish()?;
        if compressed.len() < image.content.len() {
            image.dict.set("Filter", "FlateDecode");
            image.set_content(compressed);
        }
    } else {
        image.compress()?;
    }
    let image_id = pdf.add_object(image);
    let draw = pdf.add_object(Stream::new(
        dictionary! {},
        format!("q\n{width:.5} 0 0 {height:.5} 0 0 cm\n/Original Do\nQ\n").into_bytes(),
    ));
    let text = pdf.add_object(text);
    Ok(pdf.add_object(dictionary! {
        "Type"=>"Page", "Parent"=>tree, "MediaBox"=>vec![0.into(),0.into(),width.into(),height.into()],
        "Resources"=>dictionary!{ "XObject"=>dictionary!{"Original"=>image_id}, "Font"=>dictionary!{"OcrRs"=>font.id} },
        "Contents"=>vec![Object::Reference(draw),Object::Reference(text)]
    }))
}

/// Write the requested pages rendered like the positioned HTML preview as one
/// PDF. Each raster already shows the original page under white OCR boxes, so
/// only the invisible text layer is added on top.
pub(super) fn preview(
    doc: &Document,
    numbers: &[usize],
    mut render: impl FnMut(usize) -> Result<RgbImage>,
    out: &mut impl Write,
    control: &Control,
) -> Result<()> {
    control.check()?;
    ensure!(
        !numbers.is_empty(),
        tr("페이지 결과가 없습니다", "No page results")
    );
    let mut pdf = Pdf::with_version("1.7");
    let tree = pdf.new_object_id();
    let selected: HashSet<_> = numbers.iter().copied().collect();
    let font = Font::add(
        doc.pages.iter().filter(|p| selected.contains(&p.number)),
        &mut pdf,
    )?;
    let mut kids = Vec::new();
    for &number in numbers {
        control.check()?;
        let page = doc
            .pages
            .iter()
            .find(|p| p.number == number)
            .context(tr("페이지 결과가 없습니다", "No page result"))?;
        let raster = render(number)?;
        let id = raster_page(&mut pdf, tree, page, raster, doc.dpi, &font, true)?;
        kids.push(Object::Reference(id));
    }
    let count = kids.len() as i64;
    pdf.objects.insert(
        tree,
        Object::Dictionary(dictionary! {"Type"=>"Pages","Count"=>count,"Kids"=>kids}),
    );
    let catalog = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", catalog);
    pdf.save_to(out)?;
    Ok(())
}

fn inherited_resources(pdf: &Pdf, mut id: ObjectId) -> Result<Dictionary> {
    let mut seen = HashSet::new();
    while seen.insert(id) {
        let node = pdf.get_dictionary(id)?;
        if node.has(b"Resources") {
            let object = node.get_deref(b"Resources", pdf)?;
            if !matches!(object, Object::Null) {
                return Ok(object.as_dict()?.clone());
            }
        }
        let Ok(parent) = node.get(b"Parent") else {
            return Ok(Dictionary::new());
        };
        id = parent.as_reference()?;
    }
    bail!(tr("순환 PDF 페이지 트리", "Cycle in PDF page tree"))
}

fn overlay(
    update: &mut IncrementalDocument,
    id: ObjectId,
    page: &Page,
    transform: Affine,
    font: &Font,
    positions: &Positions,
) -> Result<()> {
    let prev = update.get_prev_documents();
    let mut node = prev.get_dictionary(id)?.clone();
    let mut resources = inherited_resources(prev, id)?;
    let mut fonts = if resources.has(b"Font") {
        prev.get_dict_in_dict(&resources, b"Font")?.clone()
    } else {
        dictionary! {}
    };
    let mut name = "OcrRs".to_owned();
    while fonts.has(name.as_bytes()) {
        name.push('X');
    }
    fonts.set(name.as_bytes(), font.id);
    // Copy the dictionaries onto just this page. Mutating an inherited font
    // dictionary could change the meaning of a name used by siblings.
    resources.set("Font", fonts);
    node.set("Resources", resources);
    let mut contents = Vec::new();
    if let Ok(obj) = node.get(b"Contents") {
        match prev.dereference(obj)?.1 {
            Object::Array(items) => contents.extend(items.iter().cloned()),
            Object::Stream(_) => contents.push(obj.clone()),
            Object::Null => {}
            _ => bail!(message!(
                "PDF Contents 형식 오류 · {}쪽",
                "Invalid PDF content stream on page {}",
                page.number
            )),
        }
    }
    // Replace our previous layer only when OCR included those regions.
    contents.retain(|item| {
        page.preserve_pdf_text
            || !prev
                .dereference(item)
                .ok()
                .and_then(|(_, o)| o.as_stream().ok())
                .is_some_and(|s| {
                    s.dict
                        .get(MARKER)
                        .and_then(Object::as_bool)
                        .unwrap_or(false)
                })
    });
    let layer = update
        .new_document
        .add_object(text_stream(page, transform, font, &name, positions)?);
    // Put the fully isolated invisible stream first. Even a page ending with
    // a non-identity CTM or a clipping path cannot move the OCR coordinates.
    contents.insert(0, Object::Reference(layer));
    node.set("Contents", contents);
    update.new_document.set_object(id, node);
    Ok(())
}

fn text_stream(
    page: &Page,
    transform: Affine,
    font: &Font,
    name: &str,
    positions: &Positions,
) -> Result<Stream> {
    let mut buf = format!("q\nBT\n/{name} 1 Tf\n3 Tr\n");
    for line in page.blocks.iter().flat_map(|b| &b.lines) {
        let text = crate::inline::plain(&line.text).replace(char::is_control, "");
        for (part, quad) in positions.parts(&text, line.quad) {
            add_line(&mut buf, part, quad, transform, font)?;
        }
    }
    buf.push_str("ET\nQ\n");
    let mut stream = Stream::new(dictionary! {MARKER=>true}, buf.into_bytes());
    stream.compress()?;
    Ok(stream)
}

fn add_line(
    buf: &mut String,
    text: &str,
    quad: crate::Quad,
    transform: Affine,
    font: &Font,
) -> Result<()> {
    let point = |u, v| {
        let [x, y] = quad.point(u, v);
        transform * Point::new(x as f64, y as f64)
    };
    let baseline = point(0., 0.83);
    let advance = point(1., 0.83) - baseline;
    let up = point(0.5, 0.) - point(0.5, 1.);
    let mut units = 0.;
    let mut encoded = String::new();
    for c in text.chars() {
        units += width(c) as f64 / 1000.;
        write!(encoded, "{:04X}", font.codes[&c])?;
    }
    if encoded.is_empty() || !quad.valid() {
        return Ok(());
    }
    writeln!(
        buf,
        "{:.6} {:.6} {:.6} {:.6} {:.6} {:.6} Tm <{encoded}> Tj",
        advance.x / units,
        advance.y / units,
        up.x,
        up.y,
        baseline.x,
        baseline.y
    )?;
    Ok(())
}

fn width(c: char) -> u32 {
    if c.width().unwrap_or(1) >= 2 {
        1000
    } else {
        500
    }
}

struct Font {
    id: ObjectId,
    codes: BTreeMap<char, u16>,
}

impl Font {
    fn add<'a>(pages: impl Iterator<Item = &'a Page>, pdf: &mut Pdf) -> Result<Self> {
        let mut codes = BTreeMap::new();
        for c in pages
            .flat_map(|p| &p.blocks)
            .flat_map(|b| &b.lines)
            .flat_map(|l| l.text.chars())
            .filter(|c| !c.is_control())
        {
            codes.insert(c, 0);
        }
        ensure!(
            codes.len() <= u16::MAX as usize,
            tr(
                "서로 다른 문자가 65,535개를 초과합니다",
                "The document contains more than 65,535 distinct characters"
            )
        );
        for (i, code) in codes.values_mut().enumerate() {
            *code = (i + 1) as u16;
        }
        let map = unicode_map(&codes)?;
        let font_file = pdf.add_object(Stream::new(
            dictionary! {"Length1"=>FONT_DATA.len() as i64},
            FONT_DATA.to_vec(),
        ));
        let descriptor=pdf.add_object(dictionary!{
            "Type"=>"FontDescriptor","FontName"=>"GlyphLessFont","Flags"=>5,
            "FontBBox"=>vec![0.into(),(-170).into(),1000.into(),830.into()],
            "ItalicAngle"=>0,"Ascent"=>830,"Descent"=>-170,"CapHeight"=>830,"StemV"=>80,"FontFile2"=>font_file
        });
        let mut glyphs = vec![0, 0];
        let mut widths = Vec::<Object>::new();
        for c in codes.keys() {
            glyphs.extend_from_slice(&[0, 1]);
            widths.push(width(*c).into());
        }
        let mut cid_map = Stream::new(dictionary! {}, glyphs);
        cid_map.compress()?;
        let gid = pdf.add_object(cid_map);
        let descendant=pdf.add_object(dictionary!{
            "Type"=>"Font","Subtype"=>"CIDFontType2","BaseFont"=>"GlyphLessFont",
            "CIDSystemInfo"=>dictionary!{"Registry"=>Object::string_literal("Adobe"),"Ordering"=>Object::string_literal("Identity"),"Supplement"=>0},
            "FontDescriptor"=>descriptor,"CIDToGIDMap"=>gid,"DW"=>500,"W"=>vec![1.into(),Object::Array(widths)]
        });
        let mut cmap = Stream::new(dictionary! {}, map.into_bytes());
        cmap.compress()?;
        let to_unicode = pdf.add_object(cmap);
        let id = pdf.add_object(dictionary! {
            "Type"=>"Font","Subtype"=>"Type0","BaseFont"=>"GlyphLessFont","Encoding"=>"Identity-H",
            "DescendantFonts"=>vec![Object::Reference(descendant)],"ToUnicode"=>to_unicode
        });
        Ok(Self { id, codes })
    }
}

fn unicode_map(codes: &BTreeMap<char, u16>) -> Result<String> {
    let mut map = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /OcrRsUCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    for group in codes.iter().collect::<Vec<_>>().chunks(100) {
        writeln!(map, "{} beginbfchar", group.len())?;
        for &(ch, code) in group {
            write!(map, "<{code:04X}> <")?;
            for word in ch.encode_utf16(&mut [0; 2]) {
                write!(map, "{word:04X}")?;
            }
            map.push_str(">\n");
        }
        map.push_str("endbfchar\n");
    }
    map.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    Ok(map)
}
