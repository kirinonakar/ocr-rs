use super::{
    Device, Mode, Recognizer,
    layout::{self, Layout, Region},
    structure,
};
use crate::locale::tr;
use crate::message;
use crate::{Assets, Block, Control, Page, Quad};
use anyhow::{Context, Result, ensure};
use image::{Rgb, RgbImage, imageops};

/// One model instance for the entire run, including mixed PDF/image batches.
pub struct Engine {
    layout: Option<Layout>,
    recognizer: Recognizer,
    mode: Mode,
    max_tokens: usize,
}

impl Engine {
    fn check_limit(max_tokens: usize) -> Result<()> {
        ensure!(
            (32..=6144).contains(&max_tokens),
            tr(
                "max_tokens 범위는 32–6144입니다",
                "max_tokens must be between 32 and 6144"
            )
        );
        Ok(())
    }

    pub fn set_limit(&mut self, max_tokens: usize) -> Result<()> {
        Self::check_limit(max_tokens)?;
        self.max_tokens = max_tokens;
        Ok(())
    }

    pub fn new(
        assets: &Assets,
        device: Device,
        mode: Mode,
        max_tokens: usize,
        control: &Control,
    ) -> Result<Self> {
        Self::check_limit(max_tokens)?;
        let recognizer = Recognizer::new(
            assets,
            device,
            matches!(mode, Mode::Auto | Mode::Spotting),
            control,
        )?;
        let layout = if mode == Mode::Auto {
            control.status(tr("PP-DocLayoutV4 로드 중", "Loading PP-DocLayoutV4"));
            Some(Layout::new(assets).context("PP-DocLayoutV4")?)
        } else {
            None
        };
        Ok(Self {
            layout,
            recognizer,
            mode,
            max_tokens,
        })
    }

    pub fn backend(&self) -> &str {
        &self.recognizer.backend
    }

    /// Reuse both model sessions across all interactive recognition modes.
    pub fn set_mode(&mut self, mode: Mode) -> Result<()> {
        ensure!(
            mode != Mode::Auto || self.layout.is_some(),
            "PP-DocLayoutV4 is not loaded"
        );
        self.mode = mode;
        Ok(())
    }

    pub fn recognize(
        &mut self,
        image: &RgbImage,
        number: usize,
        control: &Control,
    ) -> Result<Page> {
        control.check()?;
        let (width, height) = image.dimensions();
        ensure!(
            width > 0 && height > 0,
            tr("비어 있는 이미지", "Empty image")
        );
        let mut page = Page {
            number,
            width,
            height,
            blocks: Vec::new(),
            warnings: Vec::new(),
        };
        if uniform(image) {
            return Ok(page);
        }
        let mut regions = if self.mode == Mode::Auto
            && let Some(layout) = &mut self.layout
        {
            control.status(message!(
                "{number}쪽 · PP-DocLayoutV4 분석 중",
                "Page {number} · Analyzing layout with PP-DocLayoutV4"
            ));
            layout.detect(image)?
        } else {
            vec![Region::whole(image, self.mode)]
        };
        if regions.is_empty() {
            page.warnings.push(
                tr(
                    "감지된 영역이 없어 전체 페이지에서 글줄을 찾았습니다",
                    "No regions detected. Used full-page text spotting.",
                )
                .to_owned(),
            );
            regions.push(Region::whole(image, Mode::Spotting));
        }
        for (index, &region) in regions.iter().enumerate() {
            control.check()?;
            control.status(message!(
                "{number}쪽 · 영역 {}/{} · {}",
                "Page {number} · Region {}/{} · {}",
                index + 1,
                regions.len(),
                region.kind
            ));
            let (mut crop, bounds) = layout::crop(image, region);
            if region.kind == "vertical_text" {
                super::geometry::clear_edge(&mut crop);
                let mut lines = Vec::new();
                for (x, y, r, b) in super::geometry::columns(&crop) {
                    let (w, h) = (r - x, b - y);
                    let margin = (w / 7).max(3);
                    let mut strip =
                        RgbImage::from_pixel(w + 2 * margin, h + 2 * margin, Rgb([255; 3]));
                    imageops::replace(
                        &mut strip,
                        &imageops::crop_imm(&crop, x, y, w, h).to_image(),
                        margin.into(),
                        margin.into(),
                    );
                    let read = self.recognizer.generate(
                        &strip,
                        Mode::Text,
                        self.max_tokens.min(256),
                        control,
                    )?;
                    let text = read.text.split_whitespace().collect::<String>();
                    if text.is_empty() || read.warning.is_some() {
                        continue;
                    }
                    let (cw, ch) = (crop.width() as f32, crop.height() as f32);
                    lines.push(crate::Line {
                        text,
                        quad: bounds.map(Quad::rect(
                            x as f32 / cw,
                            y as f32 / ch,
                            w as f32 / cw,
                            h as f32 / ch,
                        )),
                        estimated: false,
                    });
                }
                if !lines.is_empty() {
                    let text = lines
                        .iter()
                        .map(|l| l.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    page.blocks.push(Block {
                        kind: region.kind.into(),
                        quad: region.quad,
                        layout_score: region.score,
                        markdown: text.replace('\n', "  \n"),
                        text,
                        lines,
                        table: None,
                        bars: vec![],
                    });
                    continue;
                }
            }
            let (crop, bounds) = pad_thin(crop, bounds);
            if let Some(block) = self.process(&crop, region, bounds, &mut page.warnings, control)? {
                page.blocks.push(block);
            }
        }
        if page.blocks.is_empty() && self.mode == Mode::Auto {
            let region = Region::whole(image, Mode::Text);
            let (crop, bounds) = layout::crop(image, region);
            let (crop, bounds) = pad_thin(crop, bounds);
            if let Some(block) = self.process(&crop, region, bounds, &mut page.warnings, control)? {
                page.blocks.push(block);
            }
        }
        // Locations from padded crops may extend just beyond the original.
        for block in &mut page.blocks {
            let aligned = super::geometry::align_rows(image, block);
            for line in &mut block.lines {
                if !aligned && block.kind != "vertical_text" && !line.estimated {
                    super::geometry::align_y(image, line);
                }
                line.quad = line.quad.clamp(width as f32, height as f32);
            }
            if block.table.is_none() {
                block.lines.retain(|line| line.quad.valid());
            }
            if block.lines.is_empty() {
                block.lines = structure::estimate_lines(&block.text, block.quad);
            }
        }
        super::refine::clean_page(&mut page);
        Ok(page)
    }

    /// Compile first-use GPU kernels before the user opens a document.
    pub fn warm_up(&mut self, control: &Control) -> Result<()> {
        if !self.backend().starts_with("Vulkan") {
            return Ok(());
        }
        control.status(tr("GPU 준비 중", "Preparing GPU"));
        let frame = RgbImage::from_pixel(448, 252, Rgb([255; 3]));
        self.recognizer.generate(&frame, Mode::Text, 1, control)?;
        control.check()
    }

    fn process(
        &mut self,
        image: &RgbImage,
        mut region: Region,
        bounds: Quad,
        warnings: &mut Vec<String>,
        control: &Control,
    ) -> Result<Option<Block>> {
        let generate =
            |recognizer: &mut Recognizer, mode, warnings: &mut Vec<String>| -> Result<String> {
                let output = recognizer.generate(image, mode, self.max_tokens, control)?;
                if let Some(w) = output.warning {
                    warnings.push(format!("{} · {w}", region.kind));
                }
                if std::env::var_os("OCR_RS_TRACE").is_some() {
                    eprintln!("{mode:?} · {}", output.text);
                }
                Ok(output.text)
            };
        let raw = generate(&mut self.recognizer, region.mode, warnings)?;
        let mut lines = Vec::new();
        let mut text = raw.clone();
        let mut markdown = String::new();
        let mut structure = None;
        match region.mode {
            Mode::Spotting => {
                lines = structure::spots(&raw, bounds);
                if !lines.is_empty() {
                    // Spotting sometimes drops spaces inside Korean headings.
                    // Borrow spaces from a direct read only when every other
                    // character agrees. The measured boxes never change.
                    if self.mode == Mode::Auto && structure::needs_spacing(&lines, region.kind) {
                        let direct = generate(&mut self.recognizer, Mode::Text, warnings)?;
                        structure::restore_spacing(&mut lines, &direct);
                    }
                    text = structure::join_spots(&lines);
                } else if region.picture() {
                    return Ok(None);
                } else {
                    warnings.push(
                        tr(
                            "위치 인식이 불완전하여 영역 기준으로 다시 인식했습니다",
                            "Text positions were incomplete. Retried with region OCR.",
                        )
                        .to_owned(),
                    );
                    text = generate(&mut self.recognizer, Mode::Text, warnings)?;
                }
                if self.mode == Mode::Auto
                    && region.kind == "text"
                    && structure::looks_like_equation(&text)
                {
                    let math = generate(&mut self.recognizer, Mode::Formula, warnings)?;
                    if !math.is_empty() && math.contains(['=', '≈', '∑', '∫', '≠', '≤', '≥', '\\'])
                    {
                        region.kind = "display_formula";
                        text = structure::formula(&math);
                        markdown = format!("$$\n{text}\n$$");
                        lines.clear();
                    }
                }
            }
            Mode::Table | Mode::Chart => {
                let table = region.mode == Mode::Table;
                if let Some(grid) = structure::grid(&raw, region.quad, table) {
                    text = grid.text;
                    markdown = grid.markdown;
                    lines = grid.lines;
                    structure = grid.table;
                }
                // Preserve the semantic recognition in the result. For the
                // overlay match detected label positions, including chart axes.
                let labels = structure::spots(
                    &generate(&mut self.recognizer, Mode::Spotting, warnings)?,
                    bounds,
                );
                if let Some(grid) = &mut structure
                    && grid.cells.len() == 1
                    && super::geometry::same_paragraph(&text, &labels)
                {
                    // A framed passage may be classified as a single cell.
                    // Retain its frame and the individual spotted rows.
                    grid.cells[0].line_count = labels.len();
                    lines = labels;
                    text = structure::join_spots(&lines);
                    markdown = text.clone();
                } else if table && !lines.is_empty() {
                    let mut available = labels;
                    for line in &mut lines {
                        let center = line.quad.point(0.5, 0.5);
                        if let Some((best, _)) = available
                            .iter()
                            .enumerate()
                            .filter(|(_, l)| l.text == line.text)
                            .min_by_key(|(_, l)| {
                                let [x, y] = l.quad.point(0.5, 0.5);
                                ((center[0] - x).hypot(center[1] - y) * 100.) as u32
                            })
                        {
                            *line = available.swap_remove(best);
                        }
                    }
                } else {
                    lines = labels;
                }
            }
            Mode::Formula => {
                text = structure::formula(&raw);
                markdown = format!("$$\n{text}\n$$");
            }
            _ => {}
        }
        if text.trim().is_empty() {
            return Ok(None);
        }
        if markdown.is_empty() {
            markdown = match region.kind {
                "doc_title" => format!("# {text}"),
                "paragraph_title" => format!("## {text}"),
                _ => text.clone(),
            };
        }
        if lines.is_empty() {
            lines = structure::estimate_lines(&text, region.quad);
        }
        let bars = if region.mode == Mode::Chart {
            super::chart::bars(image, bounds, &lines)
        } else {
            vec![]
        };
        let mut block = Block {
            kind: region.kind.to_owned(),
            quad: region.quad,
            layout_score: region.score,
            text,
            markdown,
            lines,
            table: structure,
            bars,
        };
        if block.table.is_some() {
            super::refine::table_geometry(&mut block, image);
        }
        Ok(Some(block))
    }
}

fn uniform(img: &RgbImage) -> bool {
    let first = img.get_pixel(0, 0);
    img.pixels()
        .all(|p| (0..3).all(|i| p[i].abs_diff(first[i]) < 8))
}

/// Avoid extreme aspect ratios and degenerate token grids on narrow labels.
fn pad_thin(crop: RgbImage, bounds: Quad) -> (RgbImage, Quad) {
    let (w, h) = crop.dimensions();
    let (nw, nh) = (w.max(28).max(h / 32), h.max(28).max(w / 32));
    if (nw, nh) == (w, h) {
        return (crop, bounds);
    }
    let (dx, dy) = ((nw - w) / 2, (nh - h) / 2);
    let mut canvas = RgbImage::from_pixel(nw, nh, Rgb([255; 3]));
    imageops::replace(&mut canvas, &crop, dx as i64, dy as i64);
    (
        canvas,
        bounds.map(Quad::rect(
            -(dx as f32) / w as f32,
            -(dy as f32) / h as f32,
            nw as f32 / w as f32,
            nh as f32 / h as f32,
        )),
    )
}
