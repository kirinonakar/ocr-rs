use super::{Mode, order, rectify::Rectify};
use crate::locale::tr;
use crate::{Assets, Quad, assets::LAYOUT};
use anyhow::{Context, Result, ensure};
use image::{
    RgbImage,
    imageops::{self, FilterType},
};
use ort::{environment::Environment, session::Session, value::Tensor};
use std::sync::OnceLock;

const LABELS: [&str; 25] = [
    "abstract",
    "algorithm",
    "aside_text",
    "chart",
    "content",
    "display_formula",
    "doc_title",
    "figure_title",
    "footer",
    "footer_image",
    "footnote",
    "formula_number",
    "header",
    "header_image",
    "image",
    "inline_formula",
    "number",
    "paragraph_title",
    "reference",
    "reference_content",
    "seal",
    "table",
    "text",
    "vertical_text",
    "vision_footnote",
];

#[derive(Debug, Clone, Copy)]
pub(super) struct Region {
    pub kind: &'static str,
    pub quad: Quad,
    pub score: Option<f32>,
    pub mode: Mode,
    query: usize,
}

impl Region {
    pub fn whole(image: &RgbImage, mode: Mode) -> Self {
        let kind = match mode {
            Mode::Formula => "display_formula",
            Mode::Chart => "chart",
            Mode::Table => "table",
            Mode::Seal => "seal",
            _ => "text",
        };
        Self {
            kind,
            quad: Quad::rect(0., 0., image.width() as f32, image.height() as f32),
            score: None,
            mode,
            query: 0,
        }
    }

    fn mode_for(kind: &str) -> Mode {
        match kind {
            "display_formula" | "inline_formula" => Mode::Formula,
            "chart" => Mode::Chart,
            "table" => Mode::Table,
            "seal" => Mode::Seal,
            _ => Mode::Spotting,
        }
    }

    pub fn picture(&self) -> bool {
        matches!(self.kind, "image" | "header_image" | "footer_image")
    }
}

pub(super) struct Layout(Session);

impl Layout {
    pub fn new(assets: &Assets) -> Result<Self> {
        Ok(Self(Self::session(assets, LAYOUT)?))
    }

    pub(super) fn session(assets: &Assets, name: &str) -> Result<Session> {
        // ort permits exactly one environment to be built per process.
        static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();
        let env = ENV
            .get_or_init(|| {
                ort::init_from(assets.runtime().join("onnxruntime.dll"))
                    .map_err(|e| e.to_string())?
                    .with_name("ocr-rs")
                    .with_telemetry(false)
                    .build()
                    .map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(6));
        let mut builder = Session::builder(env)?
            .with_intra_threads(threads)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(builder.commit_from_file(assets.root.join(name))?)
    }

    pub fn detect(
        &mut self,
        image: &RgbImage,
        use_layout_deform: bool,
    ) -> Result<(Vec<Region>, Option<Rectify>)> {
        const SIDE: usize = 800;
        let w = image.width() as f32;
        let h = image.height() as f32;
        let thumb = imageops::resize(image, SIDE as u32, SIDE as u32, FilterType::CatmullRom);
        let mut data = vec![0f32; 3 * SIDE * SIDE];
        for (i, p) in thumb.pixels().enumerate() {
            for c in 0..3 {
                data[c * SIDE * SIDE + i] = p[c] as f32 / 255.;
            }
        }
        let shape = Tensor::from_array(([1, 2], vec![800f32; 2]))?;
        let scale = Tensor::from_array(([1, 2], vec![800. / h, 800. / w]))?;
        let input = Tensor::from_array(([1, 3, SIDE, SIDE], data))?;
        let outputs = self
            .0
            .run(ort::inputs!["im_shape"=>shape,"image"=>input,"scale_factor"=>scale])?;
        ensure!(
            outputs.len() == 6,
            tr(
                "예상하지 못한 PP-DocLayoutV4 출력",
                "Unexpected PP-DocLayoutV4 output"
            )
        );
        let (_, boxes) = outputs[0].try_extract_tensor::<f32>()?;
        let (_, count) = outputs[1].try_extract_tensor::<i32>()?;
        let (_, queries) = outputs[2].try_extract_tensor::<i64>()?;
        let (_, rel) = outputs[3].try_extract_tensor::<f32>()?;
        let (_, next) = outputs[4].try_extract_tensor::<f32>()?;
        // Gate the page and its region coordinates together.
        let correction = if use_layout_deform {
            let (shape, warp) = outputs[5].try_extract_tensor::<f32>()?;
            if super::trace() {
                eprintln!("warp {shape:?} {:?}", warp.get(..5));
            }
            let params = <[f32; 5]>::try_from(warp).context("Invalid V4 warp parameters")?;
            Rectify::new(w, h, params)
        } else {
            None
        };
        let stride = queries.len();
        ensure!(
            stride == 300
                && count.len() == 1
                && (0..=300).contains(&count[0])
                && boxes.len() >= 10 * count[0] as usize
                && rel.len() == stride * stride
                && next.len() == rel.len(),
            tr(
                "PP-DocLayoutV4 텐서 크기 오류",
                "Invalid PP-DocLayoutV4 tensor size"
            )
        );
        let mut candidates = Vec::new();
        for (row, &q) in boxes
            .as_chunks::<10>()
            .0
            .iter()
            .zip(queries)
            .take(count[0] as usize)
        {
            if !row.iter().all(|v| v.is_finite()) || row[0] < 0. || row[1] < 0.45 {
                continue;
            }
            let Some(&kind) = LABELS.get(row[0] as usize) else {
                continue;
            };
            ensure!(
                (0..stride as i64).contains(&q),
                tr("잘못된 PP-DocLayoutV4 쿼리", "Invalid PP-DocLayoutV4 query")
            );
            let quad = Quad(std::array::from_fn(|i| [row[2 + i * 2], row[3 + i * 2]])).clamp(w, h);
            let (bw, bh) = quad.dimensions();
            if bw < 3. || bh < 3. {
                continue;
            }
            candidates.push(Region {
                kind,
                quad,
                score: Some(row[1]),
                mode: Region::mode_for(kind),
                query: q as usize,
            });
        }
        if super::trace() {
            eprintln!("V4 · {w}×{h} · {candidates:?}");
        }
        // One detection per query. Exclude redundant image/page boxes, and
        // text already covered by a table or chart (including inner labels).
        candidates.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap());
        let mut regions = Vec::<Region>::new();
        for region in &candidates {
            let [l, t, r, b] = region.quad.bounds();
            let area = (r - l) * (b - t);
            if area <= 0. {
                continue;
            }
            if region.picture() && area > w * h * 0.82 && candidates.iter().any(|v| !v.picture()) {
                continue;
            }
            // A paragraph and all of its individual lines can be returned
            // together. IoU alone cannot suppress this kind of duplicate.
            if region.mode == Mode::Spotting
                && candidates.iter().any(|other| nested_text(region, other))
            {
                continue;
            }
            if regions.iter().any(|other| {
                if other.query == region.query {
                    return true;
                }
                let (inter, area2) = overlap(region, other);
                let threshold = if region.kind == other.kind { 0.6 } else { 0.92 };
                inter > threshold * (area + area2 - inter)
            }) {
                continue;
            }
            if matches!(region.mode, Mode::Spotting)
                && candidates.iter().any(|other| {
                    matches!(other.mode, Mode::Table | Mode::Chart | Mode::Formula)
                        && overlap(region, other).0 > 0.9 * area
                })
            {
                continue;
            }
            if region.kind == "inline_formula"
                && candidates.iter().any(|other| {
                    other.mode == Mode::Spotting
                        && !other.picture()
                        && overlap(region, other).0 > 0.9 * area
                })
            {
                continue;
            }
            regions.push(*region);
        }
        regions.sort_by_key(|r| r.query);
        let kept = regions.iter().map(|r| r.query).collect::<Vec<_>>();
        let mut sorted: Vec<_> = order::decode(&kept, rel, next, stride)
            .into_iter()
            .map(|i| regions[i])
            .collect();
        if let Some(plan) = &correction {
            for region in &mut sorted {
                region.quad = plan.region(region.quad);
            }
        }
        Ok((sorted, correction))
    }

    pub fn supplement(image: &RgbImage, sorted: &mut Vec<Region>) {
        let h = image.height() as f32;
        if sorted.iter().any(|r| r.kind == "vertical_text") {
            return;
        }
        for quad in super::refine::uncovered(image, sorted) {
            let [_, top, _, bottom] = quad.bounds();
            let idx = sorted
                .iter()
                .position(|r| r.quad.bounds()[1] > top)
                .unwrap_or(sorted.len());
            let caption = sorted.get(idx).is_some_and(|r| {
                matches!(r.kind, "chart" | "image" | "table")
                    && r.quad.bounds()[1] - bottom < h * 0.05
            });
            sorted.insert(
                idx,
                Region {
                    kind: if caption { "figure_title" } else { "text" },
                    quad,
                    score: None,
                    mode: Mode::Spotting,
                    query: 0,
                },
            );
        }
    }
}

// Layout can return both a complete bibliography column and individual
// entries inside it. Keep the column, including entries lacking a child box.
fn nested_text(region: &Region, other: &Region) -> bool {
    let (inside, outer) = overlap(region, other);
    let area = region.quad.area();
    (region.kind == other.kind || (region.kind == "reference_content" && other.kind == "reference"))
        && outer > area * 1.10
        && inside > area * 0.93
}

#[test]
fn bibliography_keeps_columns_and_standalone_entries() {
    let column = Region {
        kind: "reference",
        quad: Quad::rect(10., 10., 200., 500.),
        mode: Mode::Spotting,
        query: 0,
        score: None,
    };
    let mut entry = Region {
        kind: "reference_content",
        quad: Quad::rect(12., 30., 198., 50.),
        ..column
    };
    assert!(nested_text(&entry, &column));
    assert!(!nested_text(&column, &entry));
    entry.quad = Quad::rect(220., 30., 198., 50.);
    assert!(!nested_text(&entry, &column));
}

fn overlap(a: &Region, b: &Region) -> (f32, f32) {
    let [l, t, r, d] = a.quad.bounds();
    let [x, y, u, v] = b.quad.bounds();
    (
        (r.min(u) - l.max(x)).max(0.) * (d.min(v) - t.max(y)).max(0.),
        (u - x) * (v - y),
    )
}

/// Rectify rotated or skewed regions, keeping the inverse mapping for text
/// spotting. Output positions are always converted back to source pixels.
pub(super) fn crop(image: &RgbImage, region: Region) -> (RgbImage, Quad) {
    let (w, h) = region.quad.dimensions();
    let pad = (h * 0.06).clamp(2., 7.);
    let bounds = region
        .quad
        .map(Quad::rect(
            -pad / w,
            -pad / h,
            1. + pad * 2. / w,
            1. + pad * 2. / h,
        ))
        .clamp(image.width() as f32, image.height() as f32);
    let (w, h) = bounds.dimensions();
    let limit = (2400. / w.max(h)).min(1.);
    let width = (w * limit).round().max(1.) as u32;
    let height = (h * limit).round().max(1.) as u32;
    let crop = RgbImage::from_fn(width, height, |x, y| {
        let [x, y] = bounds.point(
            (x as f32 + 0.5) / width as f32,
            (y as f32 + 0.5) / height as f32,
        );
        imageops::interpolate_bilinear(
            image,
            (x - 0.5).clamp(0., (image.width() - 1) as f32),
            (y - 0.5).clamp(0., (image.height() - 1) as f32),
        )
        .unwrap_or(image::Rgb([255; 3]))
    });
    (crop, bounds)
}

#[test]
#[ignore = "requires installed layout model and runtime"]
fn installed_layout() -> Result<()> {
    let mut layout = Layout::new(&Assets::new(None)?)?;
    let image = RgbImage::new(360, 640);
    assert!(layout.detect(&image, false)?.1.is_none());
    layout.detect(&image, true)?;
    Ok(())
}
