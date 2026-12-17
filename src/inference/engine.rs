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
    detector: Option<super::detector::Detector>,
    layout: Option<Layout>,
    recognizer: Recognizer,
    mode: Mode,
    max_tokens: usize,
    use_layout_deform: bool,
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
        let detector = if layout.is_some() {
            Some(super::detector::Detector::new(assets).context("PP-OCRv6")?)
        } else {
            None
        };
        Ok(Self {
            detector,
            layout,
            recognizer,
            mode,
            max_tokens,
            use_layout_deform: false,
        })
    }

    /// Enable PP-DocLayoutV4 page rectification in Auto mode.
    pub fn set_use_layout_deform(&mut self, enabled: bool) {
        self.use_layout_deform = enabled;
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
            preserve_pdf_text: false,
            warnings: Vec::new(),
        };
        if uniform(image) {
            return Ok(page);
        }
        let (mut regions, correction) = if self.mode == Mode::Auto
            && let Some(layout) = &mut self.layout
        {
            control.status(message!(
                "{number}쪽 · PP-DocLayoutV4 분석 중",
                "Page {number} · Analyzing layout with PP-DocLayoutV4"
            ));
            layout.detect(image, self.use_layout_deform)?
        } else {
            (vec![Region::whole(image, self.mode)], None)
        };
        control.check()?;
        let corrected = correction.as_ref().map(|plan| plan.apply(image));
        let image = corrected.as_ref().unwrap_or(image);
        (page.width, page.height) = image.dimensions();
        // Keep the llama context on its owning thread. Only the separate
        // ONNX session is borrowed by the detector worker.
        let mut detector = self.detector.take();
        let outcome = std::thread::scope(|scope| {
            let job = detector
                .as_mut()
                .filter(|_| self.mode == Mode::Auto)
                .map(|d| scope.spawn(move || d.detect(image)));
            if self.mode == Mode::Auto && self.layout.is_some() {
                Layout::supplement(image, &mut regions);
            }
            let result = self.read_regions(image, number, control, &mut page, regions);
            let boxes = job.map(|j| {
                j.join()
                    .unwrap_or_else(|_| anyhow::bail!("PP-OCRv6 worker failed"))
            });
            result?;
            match boxes.transpose() {
                Ok(b) => Ok::<_, anyhow::Error>(b.unwrap_or_default()),
                Err(e) => {
                    page.warnings.push(format!("PP-OCRv6: {e}"));
                    Ok(vec![])
                }
            }
        });
        self.detector = detector;
        let boxes = outcome?;
        let mut page = self.finish_page(image, page, &boxes, control)?;
        if self.mode == Mode::Auto && super::fusion::use_page_context(&page) {
            control.status(message!(
                "{number}쪽 · 전체 글줄과 영역 인식 대조 중",
                "Page {number} · Cross-checking layout against page text"
            ));
            let frame = Quad::rect(0., 0., page.width as f32, page.height as f32);
            match self
                .recognizer
                .generate(image, Mode::Spotting, self.max_tokens, control)
            {
                Ok(read) => {
                    let spots = structure::spots(&read.text, frame);
                    super::fusion::verify_conflicts(&mut page, &spots, |quad| {
                        let mut region = Region::whole(image, Mode::Text);
                        region.quad = quad;
                        let (crop, bounds) = small_crop(image, region);
                        let (crop, _) = pad_thin(crop, bounds);
                        let check = self.recognizer.generate(
                            &crop,
                            Mode::Text,
                            self.max_tokens.min(256),
                            control,
                        );
                        control.check()?;
                        Ok(check
                            .ok()
                            .filter(|r| r.warning.is_none() && !r.text.contains('\n'))
                            .map(|r| r.text))
                    })?;
                    super::fusion::combine(&mut page, &spots, &boxes, read.warning.is_none());
                }
                Err(e) => {
                    control.check()?;
                    page.warnings.push(format!(
                        "{}: {e}",
                        tr("글줄 대조 실패", "Page cross-check failed")
                    ));
                }
            }
        }
        if let Some(plan) = correction {
            plan.restore(&mut page);
        }
        Ok(page)
    }

    fn read_regions(
        &mut self,
        image: &RgbImage,
        number: usize,
        control: &Control,
        page: &mut Page,
        mut regions: Vec<Region>,
    ) -> Result<()> {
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
        if image.width().max(image.height()) <= 1000
            && regions.iter().any(|r| r.mode == Mode::Chart)
            && regions.len() >= 8
        {
            for region in &mut regions {
                if region.kind == "text" && region.quad.dimensions().1 <= 40. {
                    region.mode = Mode::Text;
                }
            }
        }
        let mut reads = std::collections::VecDeque::new();
        for (index, &region) in regions.iter().enumerate() {
            control.check()?;
            control.status(message!(
                "{number}쪽 · 영역 {}/{} · {}",
                "Page {number} · Region {}/{} · {}",
                index + 1,
                regions.len(),
                region.kind
            ));
            if reads.is_empty() && self.recognizer.slots > 1 && region.kind != "vertical_text" {
                let group = &regions[index..];
                let mut pixels = 0.;
                let crops: Vec<_> = group
                    .iter()
                    .take(32)
                    .take_while(|r| {
                        pixels += r.quad.area();
                        r.kind != "vertical_text" && pixels < 9_000_000.
                    })
                    .map(|&r| {
                        let (im, b) = small_crop(image, r);
                        let (im, b) = pad_thin(im, b);
                        (im, b, r.mode)
                    })
                    .collect();
                if crops.len() > 1 {
                    let requests: Vec<_> = crops.iter().map(|(im, _, mode)| (im, *mode)).collect();
                    let outputs =
                        self.recognizer
                            .generate_many(&requests, self.max_tokens, control)?;
                    reads.extend(crops.into_iter().zip(outputs));
                }
            }
            if let Some(((crop, bounds, _), read)) = reads.pop_front() {
                if let Some(block) = self.process(
                    &crop,
                    region,
                    bounds,
                    &mut page.warnings,
                    control,
                    Some(read),
                )? {
                    page.blocks.push(block);
                }
                continue;
            }
            let (mut crop, bounds) = small_crop(image, region);
            if region.kind == "vertical_text" {
                super::geometry::clear_edge(&mut crop);
                let lines = read_columns(
                    &crop,
                    bounds,
                    self.max_tokens,
                    &mut page.warnings,
                    |strip, limit| self.recognizer.generate(strip, Mode::Text, limit, control),
                )?;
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
            if let Some(block) =
                self.process(&crop, region, bounds, &mut page.warnings, control, None)?
            {
                page.blocks.push(block);
            }
        }
        if page.blocks.is_empty() && self.mode == Mode::Auto {
            let region = Region::whole(image, Mode::Text);
            let (crop, bounds) = layout::crop(image, region);
            let (crop, bounds) = pad_thin(crop, bounds);
            if let Some(block) =
                self.process(&crop, region, bounds, &mut page.warnings, control, None)?
            {
                page.blocks.push(block);
            }
        }
        Ok(())
    }

    fn read_missing_labels(
        &mut self,
        image: &RgbImage,
        page: &mut Page,
        boxes: &[Quad],
        control: &Control,
    ) -> Result<()> {
        let chart = image.width().max(image.height()) <= 1000
            && page.blocks.iter().any(|b| b.kind == "chart")
            && boxes.len() >= 10;
        if chart {
            super::refine::repeated_headings(&mut page.blocks);
        }
        let small = missing_label_regions(image, boxes, &page.blocks, chart, control)?;
        // A photograph can contain a single small label. Read its detected
        // strip when spotting produced only detached digits.
        for block in page.blocks.iter_mut().filter(|_| chart) {
            if block.kind != "image"
                || !block
                    .text
                    .split_whitespace()
                    .all(|s| s.parse::<u32>().is_ok())
            {
                continue;
            }
            let mut inside = boxes
                .iter()
                .filter(|q| block.quad.contains(q.point(0.5, 0.5)));
            let Some(&q) = inside.next() else { continue };
            if inside.next().is_some() || q.dimensions().1 > 35. {
                continue;
            }
            let mut region = Region::whole(image, Mode::Text);
            region.quad = q;
            let crop = small_crop(image, region).0;
            let read =
                self.recognizer
                    .generate(&crop, Mode::Text, self.max_tokens.min(64), control)?;
            if read.warning.is_none()
                && read.text.chars().any(char::is_alphabetic)
                && block.text.split_whitespace().any(|s| read.text.contains(s))
            {
                block.lines = structure::estimate_lines(&read.text, q);
                super::refine::update_text(block);
            }
        }
        if !small.is_empty() {
            let start = page.blocks.len();
            self.read_regions(image, page.number, control, page, small)?;
            // Insert missed entries before the next row in the same column.
            let extra = page.blocks.split_off(start);
            for block in extra {
                let [x, y] = block.quad.point(0.5, 0.5);
                let index = page
                    .blocks
                    .iter()
                    .position(|b| {
                        let [l, t, r, _] = b.quad.bounds();
                        x >= l && x <= r && t > y
                    })
                    .unwrap_or(page.blocks.len());
                page.blocks.insert(index, block);
            }
        }
        Ok(())
    }

    fn finish_page(
        &mut self,
        image: &RgbImage,
        mut page: Page,
        boxes: &[Quad],
        control: &Control,
    ) -> Result<Page> {
        let (width, height) = image.dimensions();
        if !boxes.is_empty() {
            self.read_missing_labels(image, &mut page, boxes, control)?;
        }
        // Locations from padded crops may extend just beyond the original.
        for block in &mut page.blocks {
            control.check()?;
            if let Some(rows) = super::detector::missing_rows(block, boxes) {
                // Recover a truncated paragraph with independent line crops.
                let mut replacement = vec![];
                for group in rows.chunks(12) {
                    let crops: Vec<_> = group
                        .iter()
                        .map(|q| {
                            let mut region = Region::whole(image, Mode::Text);
                            region.quad = *q;
                            let (im, bounds) = layout::crop(image, region);
                            pad_thin(im, bounds).0
                        })
                        .collect();
                    let requests: Vec<_> = crops.iter().map(|im| (im, Mode::Text)).collect();
                    for (read, quad) in self
                        .recognizer
                        .generate_many(&requests, self.max_tokens.min(512), control)?
                        .into_iter()
                        .zip(group)
                    {
                        if !read.text.is_empty() && read.warning.is_none() {
                            replacement.push(crate::Line {
                                text: read.text.replace('\n', " "),
                                quad: *quad,
                                estimated: false,
                            });
                        }
                    }
                }
                if replacement.len() == rows.len() {
                    block.lines = replacement;
                    super::refine::update_text(block);
                }
            }
            let aligned = super::geometry::align_rows(image, block);
            if !aligned {
                super::detector::refine(block, boxes);
            }
            let adjust = !aligned && block.kind != "vertical_text";
            for line in block.all_lines_mut() {
                if adjust && !line.estimated {
                    super::geometry::align_y(image, line);
                }
                line.quad = line.quad.clamp(width as f32, height as f32);
            }
            // A rotated spotting box can describe just the edge of an
            // upright Japanese title. Recover its single column from layout.
            let (w, h) = block.quad.dimensions();
            if matches!(block.kind.as_str(), "doc_title" | "paragraph_title")
                && h > w * 2.
                && let [line] = block.lines.as_mut_slice()
                && line
                    .text
                    .chars()
                    .any(|c| matches!(c, 'ぁ'..='ヿ' | '一'..='龯'))
                && !block.quad.contains(line.quad.point(0.5, 0.5))
            {
                let advance = h / crate::inline::plain(&line.text).chars().count().max(1) as f32;
                line.quad = block
                    .quad
                    .map(Quad::rect(0., 0., (advance / w).min(1.), 1.));
                line.estimated = true;
            }
            super::circles::correct(image, block);
            if block.table.is_none() {
                block.lines.retain(|line| line.quad.valid());
            }
            if block.lines.is_empty() {
                block.lines = structure::estimate_lines(&block.text, block.quad);
            }
        }
        let text_boxes = page
            .blocks
            .iter()
            .filter(|b| matches!(b.kind.as_str(), "text" | "doc_title" | "paragraph_title"))
            .flat_map(|b| b.lines.iter().map(|l| l.quad))
            .collect::<Vec<_>>();
        for block in page.blocks.iter_mut().filter(|b| b.kind == "image") {
            // A page-sized frame may include part of a nearby text line.
            // Prefer the dedicated region when the illustration repeats it.
            block.lines.retain(|line| {
                !text_boxes
                    .iter()
                    .any(|q| q.overlap(line.quad) > 0.60 * line.quad.area())
            });
            super::refine::update_text(block);
        }
        // Large illustrations and empty ruled frames can elicit a stray
        // label along the border. Discard it only if there is no supporting
        // detection and the predicted line has no glyph-sized ink.
        if !boxes.is_empty() {
            page.blocks.retain(|block| {
                block.kind != "image"
                    || block.lines.iter().any(|line| {
                        let q = line.quad;
                        if boxes.iter().any(|d| d.overlap(q) > 0.) {
                            return true;
                        }
                        let [x, y, r, b] = q.bounds();
                        let mut rows = 0;
                        for v in y as u32..b as u32 {
                            let n = (x as u32..r as u32)
                                .filter(|&u| image.get_pixel(u, v)[1] < 160)
                                .count();
                            if n > 3 && (n as f32) < (r - x) * 0.8 {
                                rows += 1;
                            }
                        }
                        rows as f32 > (b - y) * 0.25
                    })
            });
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
        mut first: Option<super::vl::Generation>,
    ) -> Result<Option<Block>> {
        let mut generate =
            |recognizer: &mut Recognizer, mode, warnings: &mut Vec<String>| -> Result<String> {
                let output = match first.take() {
                    Some(read) => read,
                    None => recognizer.generate(image, mode, self.max_tokens, control)?,
                };
                if let Some(w) = output.warning {
                    warnings.push(format!("{} · {w}", region.kind));
                }
                if super::trace() {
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
                let mut labels = structure::spots(
                    &generate(&mut self.recognizer, Mode::Spotting, warnings)?,
                    bounds,
                );
                if table {
                    // Padding may include text from neighbouring regions.
                    labels.retain(|l| region.quad.contains(l.quad.point(0.5, 0.5)));
                    if let Some(grid) = structure::recover_columns(&labels, region.quad, &text)
                        .or_else(|| structure::collapsed_rows(&labels, structure.as_ref()?, &text))
                    {
                        super::refine::trace_correction("table_rows", region.quad);
                        text = grid.text;
                        markdown = grid.markdown;
                        lines = grid.lines;
                        structure = grid.table;
                    }
                } else if let Some(grid) = structure::chart_values(&labels, region.quad, &text) {
                    super::refine::trace_correction("chart_values", region.quad);
                    text = grid.text;
                    markdown = grid.markdown;
                }
                if let Some(grid) = &mut structure
                    && grid.columns.len() == 2
                    && (grid.cells.len() == 1
                        || (grid.cells.len() == 2
                            && labels.len() >= 5
                            && lines.first().is_some_and(|l| l.text.chars().count() <= 12)))
                    && super::geometry::same_paragraph(&text, &labels)
                {
                    // A framed passage may be classified as a single cell.
                    // Retain its frame and the individual spotted rows.
                    grid.rows = vec![0., 1.];
                    grid.cells.truncate(1);
                    grid.cells[0].rowspan = 1;
                    grid.cells[0].line_count = labels.len();
                    lines = labels;
                    text = structure::join_spots(&lines);
                    markdown = text.clone();
                } else if self.mode == Mode::Auto
                    && let Some(grid) = &structure
                    && super::refine::mixed_layout(grid, &text, &labels, image)
                {
                    // Retain semantic text and Markdown alongside the measured lines.
                    structure = None;
                    lines = labels;
                } else if let Some(grid) = &mut structure {
                    super::refine::match_table_lines(&mut lines, &labels);
                    // Splits and merges do not always have a one-to-one mapping.
                    // Use the independent runs for the original-image overlay
                    // when they cover the table, keeping logical cells editable.
                    if lines.iter().any(|l| l.estimated)
                        && (super::geometry::same_paragraph(&text, &labels)
                            || (labels.len() >= lines.len()
                                && lines.iter().filter(|l| !l.estimated).count() * 2
                                    >= lines.len()))
                    {
                        grid.source_lines = labels;
                    }
                } else if !table || lines.is_empty() {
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
                kind @ ("doc_title" | "paragraph_title") => {
                    crate::document::heading_markdown(kind, &text)
                }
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

fn missing_label_regions(
    image: &RgbImage,
    boxes: &[Quad],
    blocks: &[Block],
    chart: bool,
    control: &Control,
) -> Result<Vec<Region>> {
    let mut small = Vec::new();
    for &q in boxes {
        control.check()?;
        if let Some(mode) = super::detector::missing_label(q, blocks, chart) {
            let mut region = Region::whole(image, mode);
            let (w, h) = q.dimensions();
            if h > w {
                region.kind = "vertical_text";
            }
            region.quad = q;
            small.push(region);
        }
    }
    Ok(small)
}

fn read_columns(
    crop: &RgbImage,
    bounds: Quad,
    max_tokens: usize,
    warnings: &mut Vec<String>,
    mut generate: impl FnMut(&RgbImage, usize) -> Result<super::vl::Generation>,
) -> Result<Vec<crate::Line>> {
    let (cw, ch) = (crop.width() as f32, crop.height() as f32);
    let mut lines = Vec::new();
    // A small reading runs immediately to the right of its main column.
    // Feed both to the model together so kana never become standalone dialogue.
    let mut columns = super::geometry::columns(crop).into_iter().peekable();
    while let Some((mut x, mut y, r, mut b)) = columns.next() {
        let mut main_right = r;
        if let Some(&(l, t, right, end)) = columns.peek()
            && ((r - x) * 10 <= (right - l) * 6 || (x == right && (r - x) * 10 <= (right - l) * 7))
            && x - right <= (right - l) / 2
            && end - t >= right - l
            && y + (right - l) / 3 >= t
            && b <= end + (right - l) / 3
        {
            columns.next();
            main_right = right;
            x = l;
            y = y.min(t);
            b = b.max(end);
        }
        let (w, h) = (r - x, b - y);
        let quad = bounds.map(Quad::rect(
            x as f32 / cw,
            y as f32 / ch,
            (main_right - x) as f32 / cw,
            h as f32 / ch,
        ));
        let column = imageops::crop_imm(crop, x, y, w, h).to_image();
        let mut recognize = |margin: u32, limit| -> Result<super::vl::Generation> {
            let mut strip = RgbImage::from_pixel(w + 2 * margin, h + 2 * margin, Rgb([255; 3]));
            imageops::replace(&mut strip, &column, margin.into(), margin.into());
            let mut read = generate(&strip, limit)?;
            read.text.retain(|c| !c.is_whitespace());
            if read.text.is_empty() && read.warning.is_none() {
                read.warning = Some(tr("빈 결과", "Empty result").into());
            }
            Ok(read)
        };
        // Other recovery passes treat the entire vertical block as covered.
        // Retry just this column with more whitespace and the full token budget.
        let margin = if main_right < r {
            (w / 24).max(1)
        } else {
            (w / 7).max(3)
        };
        let mut read = recognize(margin, max_tokens.min(256))?;
        if let Some(reason) = read.warning {
            let [left, top, ..] = quad.bounds();
            let location = format!("vertical_text ({left:.0}, {top:.0}) · {reason}");
            read = recognize((w / 2).max(8), max_tokens)?;
            if let Some(retry) = read.warning {
                warnings.push(message!(
                    "{location} · 열 재인식 실패({retry}). 내용이 누락될 수 있습니다.",
                    "{location} · Column retry failed ({retry}). Text may be missing."
                ));
                continue;
            }
            warnings.push(message!(
                "{location} · 열 재인식 성공",
                "{location} · Column recovered on retry"
            ));
        }
        lines.push(crate::Line {
            text: read.text,
            quad,
            estimated: false,
        });
    }
    // A whole balloon provides context for small kana and readings that
    // isolated strips miss. Keep the column coordinates and order.
    if lines.len() > 1
        && lines
            .iter()
            .any(|l| l.text.chars().any(|c| matches!(c, 'ぁ'..='ヿ')))
        && let read = generate(crop, max_tokens)?
        && read.warning.is_none()
    {
        reconcile_columns(&mut lines, &read.text);
    }
    // When ink from the two bands touches, the detector can give us a
    // single wide box. Estimate the base width from the vertical advance.
    for line in &mut lines {
        if crate::inline::has_ruby(&line.text) {
            let count = crate::inline::plain(&line.text).chars().count();
            let (width, height) = line.quad.dimensions();
            let advance = height / count.max(1) as f32;
            if count >= 3 && width > advance * 1.10 {
                let fraction = (advance * 0.85 / width).max(0.65);
                line.quad = line.quad.map(Quad::rect(0., 0., fraction, 1.));
            }
        }
    }
    Ok(lines)
}

fn reconcile_columns(lines: &mut [crate::Line], passage: &str) {
    use crate::inline::{Piece, has_ruby, pieces, plain};
    let compact = passage
        .split_whitespace()
        .collect::<String>()
        .replace("･･･", "…")
        .replace("・・・", "…");
    // Consume each ruby group as a unit, even when it spans several kanji.
    let mut units = Vec::new();
    for part in pieces(&compact) {
        match part {
            Piece::Ruby(base, reading) => units.push((base, Some(reading))),
            Piece::Text(t) if !t.contains(['<', '>']) => units.extend(
                t.char_indices()
                    .map(|(i, c)| (&t[i..i + c.len_utf8()], None)),
            ),
            _ => return,
        }
    }
    let mut units = units.into_iter().peekable();
    let mut anchored = false;
    let last = lines.len() - 1;
    for (i, line) in lines.iter_mut().enumerate() {
        let base = plain(&line.text);
        let mut remaining = base.as_str();
        let mut annotated = String::new();
        let mut matched = true;
        while !remaining.is_empty() || i == last {
            let Some((text, reading)) = units.next() else {
                break;
            };
            if let Some(tail) = remaining.strip_prefix(text) {
                remaining = tail;
            } else {
                matched = false;
                remaining = remaining
                    .char_indices()
                    .nth(text.chars().count())
                    .map_or("", |(n, _)| &remaining[n..]);
            }
            if let Some(kana) = reading {
                annotated.push_str(&format!("<ruby>{text}<rt>{kana}</rt></ruby>"));
                // The strip can transcribe small kana inline after the base.
                if let Some(tail) = remaining.strip_prefix(kana)
                    && units.peek().is_some_and(|(next, _)| {
                        tail.starts_with(next) && !remaining.starts_with(next)
                    })
                {
                    remaining = tail;
                }
            } else {
                annotated.push_str(text);
            }
        }
        matched &= remaining.is_empty();
        if matched && has_ruby(&annotated) {
            line.text = annotated;
        } else if !matched && anchored && i == last && short_kana_variant(&base, &annotated) {
            // The preceding column disambiguates a short kana fragment.
            line.text = annotated;
        }
        anchored = matched;
    }
}

fn short_kana_variant(a: &str, b: &str) -> bool {
    let kana = |c: char| matches!(c,'ぁ'..='ゖ'|'ァ'..='ヺ'|'ー');
    let (a, b) = (a.chars().collect::<Vec<_>>(), b.chars().collect::<Vec<_>>());
    (3..=6).contains(&a.len())
        && a.len().abs_diff(b.len()) <= 1
        && a.last() == b.last()
        && a.last().is_some_and(|&c| !c.is_alphanumeric())
        && a[..a.len() - 1]
            .iter()
            .chain(&b[..b.len() - 1])
            .all(|&c| kana(c))
        && a.iter().zip(&b).any(|(&x, &y)| kana(x) && x == y)
}

fn small_crop(image: &RgbImage, region: Region) -> (RgbImage, Quad) {
    let (crop, bounds) = layout::crop(image, region);
    let (w, h) = crop.dimensions();
    if region.mode == Mode::Text
        && region.quad.area() < image.width() as f32 * image.height() as f32
        && w <= 400
        && h <= 50
    {
        return (
            imageops::resize(&crop, w * 4, h * 4, imageops::FilterType::Lanczos3),
            bounds,
        );
    }
    (crop, bounds)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_readings_stay_with_their_main_column() {
        let mut crop = RgbImage::from_pixel(90, 100, Rgb([255; 3]));
        for (x, w, h) in [(70, 7, 24), (50, 18, 78), (20, 18, 78)] {
            imageops::replace(&mut crop, &RgbImage::new(w, h), x, 10);
        }
        let mut reads = [
            "住すんでる",
            "人です",
            "<ruby>住<rt>す</rt></ruby>んでる人です",
        ]
        .into_iter();
        let lines = read_columns(
            &crop,
            Quad::rect(0., 0., 90., 100.),
            512,
            &mut vec![],
            |_, _| {
                Ok(super::super::vl::Generation {
                    text: reads.next().unwrap().into(),
                    warning: None,
                })
            },
        )
        .unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "<ruby>住<rt>す</rt></ruby>んでる");
        assert_eq!(lines[1].text, "人です");
        assert!((lines[0].quad.bounds()[2] - 68.).abs() < 0.01);
    }

    #[test]
    fn retries_only_failed_columns_and_reports_unresolved_gaps() {
        let mut crop = RgbImage::from_pixel(100, 80, Rgb([255; 3]));
        for x in [10, 40, 70] {
            imageops::replace(&mut crop, &RgbImage::new(12, 60), x, 10);
        }
        let mut responses = [
            ("右", None),
            ("partial", Some("limit")),
            ("中 文", None),
            ("  ", None),
            ("bad", Some("repeat")),
        ]
        .into_iter();
        let mut calls = Vec::new();
        let mut warnings = Vec::new();
        let lines = read_columns(
            &crop,
            Quad::rect(100., 200., 100., 80.),
            512,
            &mut warnings,
            |strip, limit| {
                calls.push((strip.width(), limit));
                let (text, warning) = responses.next().unwrap();
                Ok(super::super::vl::Generation {
                    text: text.into(),
                    warning: warning.map(String::from),
                })
            },
        )
        .unwrap();
        assert_eq!(
            calls,
            [(18, 256), (18, 256), (28, 512), (18, 256), (28, 512)]
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "右");
        assert_eq!(lines[1].text, "中文");
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("(140, 210) · limit"));
        assert!(warnings[1].contains("(110, 210)") && warnings[1].contains("repeat"));
    }

    #[test]
    fn missing_labels_include_candidates_past_24() {
        let image = RgbImage::new(100, 800);
        let boxes: Vec<_> = (0..40)
            .map(|i| Quad::rect(10., (i * 20) as f32, 60., 12.))
            .collect();
        let regions =
            missing_label_regions(&image, &boxes, &[], true, &Control::default()).unwrap();
        assert_eq!(regions.len(), boxes.len());
        for (region, q) in regions.iter().zip(boxes) {
            assert_eq!(region.quad.bounds(), q.bounds());
        }
    }
}
