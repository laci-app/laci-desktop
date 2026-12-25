//! Turns a photo of a paper into a clean page: straight, and white where the paper is.

use image::{DynamicImage, Rgb, RgbImage, imageops};

/// About 200 dots per inch on A4.
const LONGEST: f32 = 2300.0;

/// `corners` are the corners of the paper as parts of the photo (0 to 1): top left, top
/// right, bottom right, bottom left.
pub fn page(photo: &DynamicImage, corners: [(f32, f32); 4]) -> RgbImage {
    let photo = photo.to_rgb8();
    let (wide, high) = (photo.width() as f32 - 1.0, photo.height() as f32 - 1.0);
    let [a, b, c, d] = corners.map(|(x, y)| (x.clamp(0.0, 1.0) * wide, y.clamp(0.0, 1.0) * high));
    let long = |p: (f32, f32), q: (f32, f32)| (p.0 - q.0).hypot(p.1 - q.1);
    let (width, height) = (long(a, b).max(long(d, c)).max(16.0), long(a, d).max(long(b, c)).max(16.0));
    let scale = (LONGEST / width.max(height)).min(1.0);
    let (width, height) = ((width * scale) as u32, (height * scale) as u32);
    let map = projection([a, b, c, d]);
    let flat = RgbImage::from_fn(width, height, |x, y| {
        let (u, v) = (x as f32 / (width - 1) as f32, y as f32 / (height - 1) as f32);
        let w = map[6] * u + map[7] * v + 1.0;
        let at = ((map[0] * u + map[1] * v + map[2]) / w, (map[3] * u + map[4] * v + map[5]) / w);
        blend(&photo, at.0.clamp(0.0, wide), at.1.clamp(0.0, high))
    });
    whiten(flat)
}

/// Where the point (u, v) of the unit square lies in the photo, as eight numbers.
/// From Heckbert, "Fundamentals of Texture Mapping", 1989.
fn projection([a, b, c, d]: [(f32, f32); 4]) -> [f32; 8] {
    let (dx1, dy1, dx2, dy2) = (b.0 - c.0, b.1 - c.1, d.0 - c.0, d.1 - c.1);
    let (sx, sy) = (a.0 - b.0 + c.0 - d.0, a.1 - b.1 + c.1 - d.1);
    let below = dx1 * dy2 - dx2 * dy1;
    // Three corners on one line are no paper. Then only stretch it.
    let below = if below.abs() < 1e-3 { f32::INFINITY } else { below };
    let (g, h) = ((sx * dy2 - dx2 * sy) / below, (dx1 * sy - sx * dy1) / below);
    [b.0 - a.0 + g * b.0, d.0 - a.0 + h * d.0, a.0, b.1 - a.1 + g * b.1, d.1 - a.1 + h * d.1, a.1, g, h]
}

fn blend(photo: &RgbImage, x: f32, y: f32) -> Rgb<u8> {
    let (left, top) = (x as u32, y as u32);
    let (right, bottom) = ((left + 1).min(photo.width() - 1), (top + 1).min(photo.height() - 1));
    let (fx, fy) = (x.fract(), y.fract());
    let get = |x, y| photo.get_pixel(x, y).0;
    let (a, b, c, d) = (get(left, top), get(right, top), get(left, bottom), get(right, bottom));
    Rgb(std::array::from_fn(|i| {
        let line = |p: u8, q: u8| f32::from(p) * (1.0 - fx) + f32::from(q) * fx;
        (line(a[i], b[i]) * (1.0 - fy) + line(c[i], d[i]) * fy).round() as u8
    }))
}

/// Divides by the brightness of the paper around each point, so shadows go away.
fn whiten(mut page: RgbImage) -> RgbImage {
    const PART: u32 = 32;
    let (across, down) = (page.width().div_ceil(PART), page.height().div_ceil(PART));
    // The paper is the brightest thing in each part, except for a few points of noise.
    let paper = RgbImage::from_fn(across, down, |px, py| {
        let (x0, y0) = (px * PART, py * PART);
        let mut counts = [[0u32; 256]; 3];
        let mut total = 0;
        for y in (y0..(y0 + PART).min(page.height())).step_by(2) {
            for x in (x0..(x0 + PART).min(page.width())).step_by(2) {
                let pixel = page.get_pixel(x, y);
                (0..3).for_each(|i| counts[i][usize::from(pixel[i])] += 1);
                total += 1;
            }
        }
        Rgb(counts.map(|counts| {
            let mut left = total / 10;
            (0..256).rev().find(|&v| { let here = counts[v]; let hit = here > left; left = left.saturating_sub(here); hit }).unwrap_or(255) as u8
        }))
    });
    // Smooth, so that a dark picture on the page does not turn white in blocks.
    let paper = imageops::blur(&paper, 2.0);
    let paper = imageops::resize(&paper, page.width(), page.height(), imageops::FilterType::Triangle);
    for (pixel, paper) in page.pixels_mut().zip(paper.pixels()) {
        for i in 0..3 {
            let part = f32::from(pixel[i]) / f32::from(paper[i].max(60));
            // A little more contrast: almost white becomes white, and ink darker.
            pixel[i] = (((part - 0.12) / 0.8).clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crooked_paper_becomes_straight_and_white() {
        // A grey paper in the shadow on a dark table, with one black square in the middle.
        let corners = [(0.2, 0.1), (0.9, 0.2), (0.8, 0.9), (0.1, 0.8)];
        let points = corners.map(|(x, y)| (x * 799.0, y * 999.0));
        let map = projection(points);
        let at = |u: f32, v: f32| {
            let w = map[6] * u + map[7] * v + 1.0;
            ((map[0] * u + map[1] * v + map[2]) / w, (map[3] * u + map[4] * v + map[5]) / w)
        };
        for (i, (u, v)) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].into_iter().enumerate() {
            let (x, y) = at(u, v);
            assert!((x - points[i].0).abs() < 0.5 && (y - points[i].1).abs() < 0.5, "corner {i}: {x} {y}");
        }
        let mut photo = RgbImage::from_pixel(800, 1000, Rgb([30, 30, 30]));
        for i in 0..1200 {
            for j in 0..1200 {
                let (u, v) = (i as f32 / 1199.0, j as f32 / 1199.0);
                let ink = (0.47..0.53).contains(&u) && (0.47..0.53).contains(&v);
                let shade = if ink { 20 } else { 120 + (u * 90.0) as u8 };
                let (x, y) = at(u, v);
                photo.put_pixel(x as u32, y as u32, Rgb([shade; 3]));
            }
        }
        let page = page(&DynamicImage::ImageRgb8(photo), corners);
        let (w, h) = page.dimensions();
        for (u, v) in [(0.1, 0.1), (0.9, 0.1), (0.9, 0.9), (0.1, 0.9), (0.3, 0.5)] {
            let pixel = page.get_pixel((u * w as f32) as u32, (v * h as f32) as u32);
            assert!(pixel[0] > 235, "paper at {u} {v}: {pixel:?}");
        }
        assert!(page.get_pixel(w / 2, h / 2)[0] < 40, "the ink stays dark");
        // Corners that make no sense must not crash it.
        super::page(&DynamicImage::new_rgb8(50, 50), [(0.5, 0.5); 4]);
        super::page(&DynamicImage::new_rgb8(50, 50), [(f32::NAN, 9.0), (-3.0, 0.0), (0.0, 0.0), (1.0, 1.0)]);
    }
}
