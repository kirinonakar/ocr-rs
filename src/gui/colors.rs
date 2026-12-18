//! Sample the preview texture, whose resolution can differ from the OCR page.
use gpui::RenderImage;
use ocr_rs::Quad;
use std::{cell::RefCell, collections::HashMap};

pub use ocr_rs::colors::{Colors, DEFAULT};
use ocr_rs::colors::{estimate, pixel_bounds};

#[derive(Default)]
pub struct ColorCache(RefCell<HashMap<[usize; 4], Colors>>);

impl ColorCache {
    // Owned by one Preview, so changing documents or pages drops all samples.
    pub fn sample(&self, image: &RenderImage, page: (f32, f32), quad: Quad) -> Colors {
        let size = image.size(0);
        let (w, h) = (size.width.0 as usize, size.height.0 as usize);
        let rect = pixel_bounds(page, quad, w, h);
        let mut cache = self.0.borrow_mut();
        if let Some(&colors) = cache.get(&rect) {
            return colors;
        }
        let Some(bytes) = image.as_bytes(0) else {
            return DEFAULT;
        };
        let colors = estimate(rect, |x, y| {
            let i = 4 * (y * w + x);
            [bytes[i + 2], bytes[i + 1], bytes[i]]
        });
        if cache.len() >= 8192 {
            cache.clear();
        }
        cache.insert(rect, colors);
        colors
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn samples_scaled_boxes_and_ignores_borders_and_noise() {
        let image = RgbImage::from_fn(100, 40, |x, y| {
            Rgb(if x < 50 {
                [248, 230, 160]
            } else if x == 50 || y == 0 {
                [0, 0, 0]
            } else if (60..90).contains(&x) && (15..25).contains(&y) {
                [252, 234, 195]
            } else if x == 55 && y == 10 {
                [255, 0, 0]
            } else {
                [23, 55, 110]
            })
        });
        let image = crate::worker::texture(image);
        let cache = ColorCache::default();
        let sample = |x| cache.sample(&image, (200., 80.), Quad::rect(x, 0., 100., 80.));
        assert_eq!(
            sample(100.),
            Colors {
                paper: 0x17376e,
                ink: 0xfceac3
            }
        );
        assert_eq!(
            sample(0.),
            Colors {
                paper: 0xf8e6a0,
                ink: DEFAULT.ink
            }
        );
        assert_eq!(sample(300.), DEFAULT);
    }
}
