//! Shared color sampling for the preview and positioned exports.
use crate::{Page, Quad};
use image::{RgbImage, imageops};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub paper: u32,
    pub ink: u32,
}

pub const DEFAULT: Colors = Colors {
    paper: 0xffffff,
    ink: 0x152339,
};

pub fn preview_size(image: RgbImage) -> RgbImage {
    let (width, height) = image.dimensions();
    if width.max(height) > 3200 {
        let ratio = 3200. / width.max(height) as f32;
        imageops::thumbnail(
            &image,
            ((width as f32 * ratio) as u32).max(1),
            ((height as f32 * ratio) as u32).max(1),
        )
    } else {
        image
    }
}

pub struct PageColors {
    image: RgbImage,
    page: (f32, f32),
}

impl PageColors {
    pub fn new(image: RgbImage, page: &Page) -> Self {
        Self {
            image: preview_size(image),
            page: (page.width as f32, page.height as f32),
        }
    }

    pub fn sample(&self, quad: Quad) -> Colors {
        let (w, h) = self.image.dimensions();
        let rect = pixel_bounds(self.page, quad, w as usize, h as usize);
        estimate(rect, |x, y| self.image.get_pixel(x as u32, y as u32).0)
    }
}

pub fn pixel_bounds(page: (f32, f32), quad: Quad, w: usize, h: usize) -> [usize; 4] {
    let [l, t, r, b] = quad.bounds();
    let x = |v: f32| (v * w as f32 / page.0).clamp(0., w as f32);
    let y = |v: f32| (v * h as f32 / page.1).clamp(0., h as f32);
    [
        x(l) as usize,
        y(t) as usize,
        x(r).ceil() as usize,
        y(b).ceil() as usize,
    ]
}

#[derive(Default, Clone, Copy)]
struct Bin {
    count: u32,
    sum: [u32; 3],
}
impl Bin {
    fn mean(self) -> [u32; 3] {
        self.sum.map(|v| v / self.count)
    }
}

fn pack([r, g, b]: [u32; 3]) -> u32 {
    r << 16 | g << 8 | b
}

pub fn estimate([l, t, r, b]: [usize; 4], pixel: impl Fn(usize, usize) -> [u8; 3]) -> Colors {
    if r <= l || b <= t {
        return DEFAULT;
    }
    // Omit thin outlines and grid rules. Limit work on page-sized regions.
    let inset = ((r - l).min(b - t) / 10).min(3);
    let step = ((((r - l) * (b - t)) as f32 / 16384.).sqrt().ceil() as usize).max(1);
    let mut bins = [Bin::default(); 512];
    for y in (t + inset..b - inset).step_by(step) {
        for x in (l + inset..r - inset).step_by(step) {
            let [r, g, b] = pixel(x, y);
            // Quantize for voting only. Return the measured channel averages.
            let bin =
                &mut bins[((r as usize >> 5) << 6) | ((g as usize >> 5) << 3) | (b as usize >> 5)];
            bin.count += 1;
            for (sum, value) in bin.sum.iter_mut().zip([r, g, b]) {
                *sum += value as u32;
            }
        }
    }
    let Some(bg) = bins
        .iter()
        .max_by_key(|bin| bin.count)
        .filter(|bin| bin.count > 0)
    else {
        return DEFAULT;
    };
    let paper = bg.mean();
    // Prefer repeated, contrasting pixels over antialiased edges and outliers.
    let mut best = 0u64;
    let mut ink = if 299 * paper[0] + 587 * paper[1] + 114 * paper[2] < 140000 {
        0xffffff
    } else {
        DEFAULT.ink
    };
    for bin in &bins {
        if bin.count < (bg.count / 1000).max(2) {
            continue;
        }
        let color = bin.mean();
        let distance: u32 = color
            .into_iter()
            .zip(paper)
            .map(|(a, b)| a.abs_diff(b).pow(2))
            .sum();
        if distance < 3 * 32 * 32 {
            continue;
        }
        let score = u64::from(distance).pow(2) * u64::from(bin.count);
        if score > best {
            best = score;
            ink = pack(color);
        }
    }
    Colors {
        paper: pack(paper),
        ink,
    }
}
