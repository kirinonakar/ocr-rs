use crate::{Page, Quad};
use image::{Rgb, RgbImage, imageops};

/// V4 predicts a correction in centered, square-normalized page coordinates.
/// See PaddleX components/common/page_rectify.py for conventions and gates.
pub(super) struct Rectify {
    input: [f32; 2],
    output: [f32; 2],
    sin: f32,
    cos: f32,
    shear: f32,
    kx: f32,
    ky: f32,
    origin: [f32; 2],
    size: [u32; 2],
    turn: Option<i32>,
}

impl Rectify {
    pub fn new(w: f32, h: f32, params: [f32; 5]) -> Option<Self> {
        let [roll, conf, shear, mut kx, mut ky] = params;
        if !params.iter().all(|x| x.is_finite())
            || conf < 0.9
            || roll.abs() > 180.
            || shear.abs() >= 80.
        {
            return None;
        }
        let q = (roll / 90.).round() as i32;
        let tilt = (kx.abs() * h / w).max(ky.abs() * w / h) * 0.5;
        let fine = (roll - 90. * q as f32).abs() >= 2.
            || shear.abs() >= 2.
            || tilt.atan().to_degrees() >= 2.;
        if !fine && q == 0 {
            return None;
        }
        if !fine || kx.abs().max(ky.abs()) > 1.5 {
            kx = 0.;
            ky = 0.;
        }
        let scale = (1.7 / (kx.abs() + ky.abs())).min(1.);
        let (sin, cos) = if fine {
            roll.to_radians().sin_cos()
        } else {
            [(0., 1.), (1., 0.), (0., -1.), (-1., 0.)][q.rem_euclid(4) as usize]
        };
        let output = if q % 2 == 0 { [w, h] } else { [h, w] };
        let mut plan = Self {
            input: [w, h],
            output,
            sin,
            cos,
            shear: if fine { shear.to_radians().tan() } else { 0. },
            kx: kx * scale,
            ky: ky * scale,
            origin: [0., 0.],
            size: output.map(|x| x as u32),
            turn: (!fine).then_some(q.rem_euclid(4)),
        };
        let [l, t, r, b] = Quad(Quad::rect(0., 0., w, h).0.map(|p| plan.forward(p))).bounds();
        // Fit the whole sheet without allocating a magnified canvas near a vanishing line.
        let fit = (1.5 * w * h / ((r - l) * (b - t))).sqrt().min(1.);
        plan.output = output.map(|x| x * fit);
        plan.origin = [l * fit, t * fit];
        if fine {
            plan.size = [r - l, b - t].map(|x| (x * fit).ceil() as u32);
        }
        Some(plan)
    }

    fn forward(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let u = x / self.input[0] - 0.5;
        let v = y / self.input[1] - 0.5;
        let d = 1. + self.kx * u + self.ky * v;
        let b = self.sin * u + self.cos * v;
        let a = self.cos * u - self.sin * v + self.shear * b;
        [
            a * self.output[0] / d - self.origin[0],
            b * self.output[1] / d - self.origin[1],
        ]
    }

    pub fn region(&self, q: Quad) -> Quad {
        let mut points = q.0.map(|p| self.forward(p));
        // Start at the upright top-left corner, regardless of the input quadrant.
        let start = (0..4)
            .min_by(|&i, &j| {
                (points[i][0] + points[i][1]).total_cmp(&(points[j][0] + points[j][1]))
            })
            .unwrap();
        points.rotate_left(start);
        Quad(points).clamp(self.size[0] as f32, self.size[1] as f32)
    }

    fn inverse(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let b = (y + self.origin[1]) / self.output[1];
        let a = (x + self.origin[0]) / self.output[0] - self.shear * b;
        let u = self.cos * a + self.sin * b;
        let v = self.cos * b - self.sin * a;
        let d = (1. - self.kx * u - self.ky * v).max(0.001);
        [(u / d + 0.5) * self.input[0], (v / d + 0.5) * self.input[1]]
    }

    pub fn apply(&self, image: &RgbImage) -> RgbImage {
        match self.turn {
            Some(1) => imageops::rotate90(image),
            Some(2) => imageops::rotate180(image),
            Some(3) => imageops::rotate270(image),
            _ => RgbImage::from_fn(self.size[0], self.size[1], |x, y| {
                let [a, b] = self.inverse([x as f32 + 0.5, y as f32 + 0.5]);
                imageops::interpolate_bilinear(image, a - 0.5, b - 0.5).unwrap_or(Rgb([255; 3]))
            }),
        }
    }

    pub fn restore(&self, page: &mut Page) {
        let [w, h] = self.input;
        page.width = w as u32;
        page.height = h as u32;
        let restore = |q: &mut Quad| *q = Quad(q.0.map(|p| self.inverse(p))).clamp(w, h);
        for block in &mut page.blocks {
            restore(&mut block.quad);
            for line in block.all_lines_mut() {
                restore(&mut line.quad);
            }
            for bar in &mut block.bars {
                restore(&mut bar.quad);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gates_and_round_trip() {
        for params in [
            [90., 0.89, 0., 0., 0.],
            [1., 1., 1., 0.01, 0.],
            [f32::NAN, 1., 0., 0., 0.],
        ] {
            assert!(Rectify::new(400., 600., params).is_none());
        }
        for roll in [8., -90., 179., 90.] {
            let plan = Rectify::new(400., 600., [roll, 0.99, 3., 0.2, -0.13]).unwrap();
            for p in [[0., 0.], [400., 600.], [230., 150.]] {
                let [a, b] = plan.inverse(plan.forward(p));
                assert!((a - p[0]).abs() < 0.001 && (b - p[1]).abs() < 0.001);
            }
        }
    }
    #[test]
    fn perspective_straightens_converging_edges() {
        let plan = Rectify::new(800., 1000., [0., 1., 0., 0.4, 0.]).unwrap();
        // The vertical offsets from the center scale by 0.9 on the left
        // and 1.1 on the right. Both should map to the same height.
        let q = Quad([[200., 410.], [600., 390.], [600., 610.], [200., 590.]]);
        let upright = plan.region(q);
        assert!((upright.0[0][1] - upright.0[1][1]).abs() < 0.001);
        assert!((upright.0[2][1] - upright.0[3][1]).abs() < 0.001);
    }

    #[test]
    fn exact_quarter_turn() {
        let plan = Rectify::new(3., 2., [89., 1., 0., 0., 0.]).unwrap();
        let image = RgbImage::from_fn(3, 2, |x, y| Rgb([(x + 3 * y) as u8; 3]));
        let out = plan.apply(&image);
        assert_eq!(out.dimensions(), (2, 3));
        assert_eq!(out[(1, 0)], image[(0, 0)]);
        assert!((plan.inverse([1.5, 0.5])[0] - 0.5).abs() < 1e-5);
    }
}
