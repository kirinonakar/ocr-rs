use anyhow::Result;
use image::{Rgb, RgbImage};
use lopdf::{Document as Pdf, Object, Stream, dictionary};
use ocr_rs::{Block, Control, Document, Format, Line, Page, Quad, Source, export::save};
use std::{fs, path::Path};

const LABEL: &str = "한글 日本語 A&B <script>alert(1)</script> 😀";

fn recognized(path: &Path) -> Result<Document> {
    recognized_with(path, LABEL)
}

fn recognized_with(path: &Path, label: &str) -> Result<Document> {
    let source = Source::open(path)?;
    let mut pages = Vec::new();
    for number in 1..=source.count() {
        let image = source.render(number, 144)?;
        let quad = Quad::rect(50., 44., image.width() as f32 - 100., 32.);
        let text = format!("{label} {number}");
        let line = Line {
            quad,
            text: text.clone(),
            estimated: false,
        };
        let b = Block {
            quad,
            layout_score: Some(0.9),
            kind: "text".to_string(),
            text: text.clone(),
            markdown: text,
            lines: vec![line],
            table: None,
            bars: vec![],
        };
        pages.push(Page {
            number,
            width: image.width(),
            height: image.height(),
            blocks: vec![b],
            preserve_pdf_text: false,
            warnings: vec![],
        });
    }
    Ok(Document {
        source: source.path.clone(),
        source_sha256: source.fingerprint().to_owned(),
        total_pages: source.count(),
        dpi: 144,
        model: "PaddleOCR-VL-1.8",
        backend: "test".into(),
        translated: None,
        pages,
    })
}

fn multi_page(path: &Path) -> Result<()> {
    let mut pdf = Pdf::with_version("1.7");
    let tree = pdf.new_object_id();
    let font =
        pdf.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
    let fonts = pdf.add_object(dictionary! {"OcrRs"=>font});
    let inherited = pdf.add_object(dictionary! {"Font"=>fonts});
    let mut kids = vec![];
    for rotation in [0, 90, 180, 270] {
        let draw=pdf.add_object(Stream::new(dictionary!{},b"0.2 0.4 0.8 rg 50 80 150 120 re f\nBT /OcrRs 14 Tf 60 220 Td (Vector label) Tj ET\n1.2 0 0 1.1 20 30 cm\n".to_vec()));
        let array = pdf.add_object(vec![Object::Reference(draw)]);
        let note=pdf.add_object(dictionary!{"Type"=>"Annot","Subtype"=>"Text","Contents"=>Object::string_literal("retain"),
            "Rect"=>vec![60.into(),80.into(),70.into(),90.into()]});
        let page = pdf.add_object(
            dictionary! {"Type"=>"Page","Parent"=>tree,"Contents"=>array,
            "Annots"=>vec![Object::Reference(note)],"Rotate"=>rotation},
        );
        kids.push(Object::Reference(page));
    }
    pdf.set_object(tree,dictionary!{"Type"=>"Pages","Kids"=>kids,"Count"=>4,"Resources"=>inherited,
        "MediaBox"=>vec![0.into(),0.into(),440.into(),340.into()],"CropBox"=>vec![20.into(),30.into(),420.into(),310.into()]});
    let root = pdf.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    pdf.trailer.set("Root", root);
    pdf.save(path)?;
    Ok(())
}

#[test]
fn pure_html_does_not_require_source_or_duplicate_text() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let image = dir.path().join("한글 & 日本語.png");
    RgbImage::from_pixel(680, 140, Rgb([200, 240, 255])).save(&image)?;
    let doc = recognized(&image)?;
    let path = dir.path().join("result.html");
    fs::remove_file(&image)?;
    save(&doc, Format::Html, &path, false, &Control::default())?;
    let html = fs::read_to_string(path)?;
    assert_eq!(html.matches("한글 日本語").count(), 1);
    assert!(html.contains("A&amp;B &lt;script&gt;"));
    for forbidden in [
        "<img",
        "<image",
        "<script>",
        "base64,",
        "<details>",
        "data:image",
    ] {
        assert!(!html.contains(forbidden));
    }
    assert!(html.contains("aspect-ratio:680/140") && html.contains("textLength=\"580.000\""));
    Ok(())
}

#[test]
fn ruby_exports_keep_readings_out_of_plain_text() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let image = dir.path().join("ruby.png");
    RgbImage::from_pixel(640, 120, Rgb([255; 3])).save(&image)?;
    let doc = recognized_with(
        &image,
        r"ちょっと\<ruby>寄\<rt>よ\</rt>\</ruby>り<ruby>道<rt>みち</rt></ruby>してるだけ",
    )?;
    for (format, name) in [
        (Format::Html, "ruby.html"),
        (Format::Md, "ruby.md"),
        (Format::Txt, "ruby.txt"),
    ] {
        let path = dir.path().join(name);
        save(&doc, format, &path, false, &Control::default())?;
        let result = fs::read_to_string(path)?;
        if name == "ruby.txt" {
            assert_eq!(result.trim(), "ちょっと寄り道してるだけ 1");
        } else {
            assert!(result.contains("<ruby>寄<rt>よ</rt></ruby>り<ruby>道<rt>みち</rt></ruby>"));
        }
    }
    Ok(())
}

#[test]
fn scripts_render_in_markdown_positioned_html_and_text() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let image = dir.path().join("scripts.png");
    RgbImage::from_pixel(640, 120, Rgb([255, 255, 255])).save(&image)?;
    let doc = recognized_with(&image, "H<sub>2</sub>O x<sup>2</sup> <script>")?;
    let control = Control::default();

    let html_path = dir.path().join("scripts.html");
    save(&doc, Format::Html, &html_path, false, &control)?;
    let html = fs::read_to_string(html_path)?;
    assert!(html.contains("<tspan dy=\"0.22em\" font-size=\"0.72em\">2</tspan>"));
    assert!(html.contains("<tspan dy=\"-0.38em\" font-size=\"0.72em\">2</tspan>"));
    assert!(!html.contains("&lt;sub&gt;") && !html.contains("&lt;sup&gt;"));
    assert!(html.contains("&lt;script&gt;"));

    let md_path = dir.path().join("scripts.md");
    save(&doc, Format::Md, &md_path, false, &control)?;
    let markdown = fs::read_to_string(md_path)?;
    assert!(markdown.contains("H<sub>2</sub>O x<sup>2</sup>"));

    let txt_path = dir.path().join("scripts.txt");
    save(&doc, Format::Txt, &txt_path, false, &control)?;
    assert_eq!(fs::read_to_string(txt_path)?.trim(), "H2O x2 <script> 1");
    Ok(())
}

#[test]
fn never_overwrites_original_or_leaves_partial_results() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let image = dir.path().join("source.png");
    RgbImage::from_pixel(400, 200, Rgb([100, 50, 25])).save(&image)?;
    let doc = recognized(&image)?;
    let out = dir.path().join("result.pdf");
    let control = Control::default();
    assert!(save(&doc, Format::Pdf, &image, true, &control).is_err());
    fs::write(&out, b"existing")?;
    assert!(save(&doc, Format::Pdf, &out, false, &control).is_err());
    RgbImage::from_pixel(400, 200, Rgb([80, 50, 25])).save(&image)?;
    assert!(save(&doc, Format::Pdf, &out, true, &control).is_err());
    assert_eq!(fs::read(&out)?, b"existing");
    control.cancel();
    assert!(save(&doc, Format::Md, &out, true, &control).is_err());
    assert_eq!(fs::read_dir(dir.path())?.count(), 2);
    Ok(())
}

#[test]
fn pdf_preserves_bytes_annotations_resources_and_rotation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("vector.pdf");
    multi_page(&input)?;
    let out = dir.path().join("overlay.pdf");
    let doc = recognized(&input)?;
    save(&doc, Format::Pdf, &out, false, &Control::default())?;
    let original = fs::read(&input)?;
    let updated = fs::read(&out)?;
    assert!(updated.starts_with(&original));
    let result = Pdf::load_mem(&updated)?;
    let before = Source::open(&input)?;
    let after = Source::open(&out)?;
    assert_eq!(result.get_pages().len(), 4);
    for (i, id) in result.page_iter().enumerate() {
        let p = result.get_dictionary(id)?;
        let fonts = p.get(b"Resources")?.as_dict()?.get(b"Font")?.as_dict()?;
        assert!(fonts.has(b"OcrRs") && fonts.has(b"OcrRsX"));
        assert_eq!(p.get(b"Annots")?.as_array()?.len(), 1);
        assert_eq!(p.get(b"Rotate")?.as_i64()?, i as i64 * 90);
        let streams = result.get_page_contents(id);
        assert_eq!(streams.len(), 2);
        let bytes = result
            .get_object(streams[0])?
            .as_stream()?
            .get_plain_content()?;
        let contents = String::from_utf8(bytes)?;
        assert!(contents.contains("3 Tr") && contents.contains("/OcrRsX 1 Tf"));
        let matrix = contents
            .lines()
            .find(|s| s.contains(" Tm "))
            .unwrap()
            .split_whitespace()
            .take(6)
            .map(|s| s.parse::<f64>().unwrap())
            .collect::<Vec<_>>();
        let (x, y) = [(45., 274.72), (55.28, 55.), (395., 65.28), (384.72, 285.)][i];
        assert!(
            (matrix[4] - x).abs() < 0.01 && (matrix[5] - y).abs() < 0.01,
            "page {} {matrix:?}",
            i + 1
        );
        assert_eq!(
            before.render(i + 1, 144)?.as_raw(),
            after.render(i + 1, 144)?.as_raw()
        );
    }
    let repeated = dir.path().join("again.pdf");
    save(
        &recognized(&out)?,
        Format::Pdf,
        &repeated,
        false,
        &Control::default(),
    )?;
    let pdf = Pdf::load(&repeated)?;
    for id in pdf.page_iter() {
        assert_eq!(pdf.get_page_contents(id).len(), 2);
    }
    Ok(())
}

#[test]
fn selection_keeps_unrecognized_pdf_pages_intact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("many.pdf");
    multi_page(&src)?;
    let mut doc = recognized(&src)?;
    doc.pages.retain(|p| p.number == 2);
    let out = dir.path().join("selected.pdf");
    save(&doc, Format::Pdf, &out, false, &Control::default())?;
    let result = Pdf::load(&out)?;
    let pages = result
        .page_iter()
        .map(|id| result.get_page_contents(id).len())
        .collect::<Vec<_>>();
    assert_eq!(pages, [1, 2, 1, 1]);
    Ok(())
}

#[test]
fn skip_existing_ocr_masks_only_covered_pixels_and_keeps_the_layer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let image = dir.path().join("scan.png");
    RgbImage::from_pixel(400, 200, Rgb([0; 3])).save(&image)?;
    let pdf = dir.path().join("scan.pdf");
    let control = Control::default();
    save(
        &recognized_with(&image, "ABCD")?,
        Format::Pdf,
        &pdf,
        false,
        &control,
    )?;
    let source = Source::open(&pdf)?;
    let mut doc = recognized_with(&pdf, "extra")?;
    let mut page = doc.pages.remove(0);
    let mut extra = std::mem::take(&mut page.blocks);
    let page = source.recognize_page(1, 144, true, &control, |pixels| {
        for x in 51..249 {
            assert_eq!(pixels.get_pixel(x, 60)[0], 255, "x={x}");
        }
        assert_eq!(pixels.get_pixel(60, 100)[0], 0);
        assert_eq!(pixels.get_pixel(380, 60)[0], 0);
        Ok(page)
    })?;
    doc.pages.push(page);
    let out = dir.path().join("saved.pdf");
    save(&doc, Format::Pdf, &out, false, &control)?;
    let result = Pdf::load(&out)?;
    assert_eq!(result.extract_text(&[1])?.matches("ABCD").count(), 1);

    // New text elsewhere on the scan must be added alongside the old layer.
    let quad = Quad::rect(50., 120., 300., 32.);
    extra[0].quad = quad;
    extra[0].lines[0].quad = quad;
    doc.pages[0].blocks = extra;
    let mixed = dir.path().join("mixed.pdf");
    save(&doc, Format::Pdf, &mixed, false, &control)?;
    let text = Pdf::load(&mixed)?.extract_text(&[1])?;
    assert_eq!(text.matches("ABCD").count(), 1);
    assert_eq!(text.matches("extra").count(), 1);
    Ok(())
}
