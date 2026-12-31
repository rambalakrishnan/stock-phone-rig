//! Screen-quad detection, perspective rectification, and debug overlay for camera frames.
//!
//! The detector is a dependency-light classical CV path for the Asahi/M1 fork:
//! segment display-like color content, pick the largest block-connected region,
//! fit a convex hull, simplify to four corners, and rectify through `vision`.

use anyhow::{anyhow, bail, Context, Result};
use image::{ImageBuffer, Rgb, RgbImage};
use std::path::Path;
use vision::{generate_grid, Dimensions, Homography};
pub use vision::{Point2, Quad};

pub use image::RgbImage as Image;

/// Result of a screen detection pass.
#[derive(Debug, Clone)]
pub struct ScreenDetection {
    pub quad: Quad,
    pub mask_pixels: usize,
    pub active_blocks: usize,
    pub hull_points: usize,
}

fn is_screen_pixel(r: u8, g: u8, b: u8) -> bool {
    let (r, g, b) = (r as i32, g as i32, b as i32);
    // Broad green/yellow/white display content. The mask is intentionally
    // permissive; the geometry/edge gates below and HUD admission in the
    // caller reject warm room scenes and other false positives.
    let greenish = g > 55 && g * 100 >= r * 78 && g * 100 >= b * 75;
    // Blue/purple UI elements and text outlines.
    let bluish = b > 100 && b * 100 >= g * 80 && b * 100 >= r * 80;
    greenish || bluish
}

/// Detect the largest screen-like quadrilateral in an RGB camera frame.
///
/// Coordinates are in image pixels, ordered TL, TR, BR, BL.
pub fn detect_screen_quad(img: &RgbImage) -> Result<ScreenDetection> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        bail!("empty image");
    }
    let mut mask = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let p = img.get_pixel(x as u32, y as u32);
            mask[y * w + x] = is_screen_pixel(p[0], p[1], p[2]);
        }
    }

    const BLOCK: usize = 8;
    let bw = (w + BLOCK - 1) / BLOCK;
    let bh = (h + BLOCK - 1) / BLOCK;
    let mut active = vec![false; bw * bh];
    let mut counts = vec![0u32; bw * bh];
    for by in 0..bh {
        let y0 = by * BLOCK;
        let y1 = (y0 + BLOCK).min(h);
        for bx in 0..bw {
            let x0 = bx * BLOCK;
            let x1 = (x0 + BLOCK).min(w);
            let mut cnt = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    if mask[y * w + x] {
                        cnt += 1;
                    }
                }
            }
            let area = ((y1 - y0) * (x1 - x0)) as u32;
            counts[by * bw + bx] = cnt;
            active[by * bw + bx] = cnt * 100 >= area * 10;
        }
    }

    // Connected components over active blocks (8-neighbour).
    let mut labels = vec![0u32; bw * bh];
    let mut best_comp: Vec<usize> = Vec::new();
    let mut best_pixels: u32 = 0;
    let mut label = 0u32;
    for by in 0..bh {
        for bx in 0..bw {
            let idx = by * bw + bx;
            if !active[idx] || labels[idx] != 0 {
                continue;
            }
            label += 1;
            let mut stack = vec![(bx, by)];
            labels[idx] = label;
            let mut comp = Vec::new();
            let mut comp_pixels = 0u32;
            while let Some((cx, cy)) = stack.pop() {
                let cidx = cy * bw + cx;
                comp.push(cidx);
                comp_pixels += counts[cidx];
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = cx as i32 + dx;
                        let ny = cy as i32 + dy;
                        if nx < 0 || ny < 0 || nx >= bw as i32 || ny >= bh as i32 {
                            continue;
                        }
                        let nidx = ny as usize * bw + nx as usize;
                        if active[nidx] && labels[nidx] == 0 {
                            labels[nidx] = label;
                            stack.push((nx as usize, ny as usize));
                        }
                    }
                }
            }
            if comp_pixels > best_pixels {
                best_pixels = comp_pixels;
                best_comp = comp;
            }
        }
    }

    if best_comp.is_empty() || best_pixels < 64 {
        bail!("no screen-like region found");
    }

    let mut in_best = vec![false; bw * bh];
    for &idx in &best_comp {
        in_best[idx] = true;
    }

    let mut points: Vec<(i32, i32)> = Vec::new();
    let mut mask_pixels = 0usize;
    for y in 0..h {
        let by = y / BLOCK;
        for x in 0..w {
            let bx = x / BLOCK;
            if in_best[by * bw + bx] && mask[y * w + x] {
                points.push((x as i32, y as i32));
                mask_pixels += 1;
            }
        }
    }
    if points.len() < 16 {
        bail!("screen-like region too small");
    }

    points.sort_unstable();
    points.dedup();
    let hull = convex_hull(points);
    if hull.len() < 4 {
        bail!("convex hull has fewer than four points");
    }

    let hull_points = hull.len();
    let quad_points = simplify_to_quad(hull);
    let quad = order_quad(quad_points)?;
    validate_quad_geometry(&quad, w as f64, h as f64, mask_pixels)?;

    Ok(ScreenDetection {
        quad,
        mask_pixels,
        active_blocks: best_comp.len(),
        hull_points,
    })
}

fn cross(o: (i32, i32), a: (i32, i32), b: (i32, i32)) -> i64 {
    (a.0 - o.0) as i64 * (b.1 - o.1) as i64
        - (a.1 - o.1) as i64 * (b.0 - o.0) as i64
}

fn convex_hull(mut points: Vec<(i32, i32)>) -> Vec<(i32, i32)> {
    if points.len() <= 1 {
        return points;
    }
    points.sort_unstable();
    points.dedup();
    let mut lower: Vec<(i32, i32)> = Vec::new();
    for &p in &points {
        while lower.len() >= 2
            && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0
        {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<(i32, i32)> = Vec::new();
    for &p in points.iter().rev() {
        while upper.len() >= 2
            && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0
        {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn simplify_to_quad(mut pts: Vec<(i32, i32)>) -> Vec<(i32, i32)> {
    while pts.len() > 4 {
        let n = pts.len();
        let mut best_i = 0usize;
        let mut best_area = f64::INFINITY;
        for i in 0..n {
            let a = pts[(i + n - 1) % n];
            let b = pts[i];
            let c = pts[(i + 1) % n];
            let area = ((b.0 - a.0) as f64 * (c.1 - a.1) as f64
                - (b.1 - a.1) as f64 * (c.0 - a.0) as f64)
                .abs()
                * 0.5;
            if area < best_area {
                best_area = area;
                best_i = i;
            }
        }
        pts.remove(best_i);
    }
    pts
}

fn order_quad(points: Vec<(i32, i32)>) -> Result<Quad> {
    if points.len() != 4 {
        bail!("expected 4 quad points, got {}", points.len());
    }
    let mut pts: Vec<Point2> = points
        .into_iter()
        .map(|(x, y)| Point2::new(x as f64, y as f64))
        .collect();
    let cx = pts.iter().map(|p| p.x).sum::<f64>() / 4.0;
    let cy = pts.iter().map(|p| p.y).sum::<f64>() / 4.0;
    pts.sort_by(|a, b| {
        let aa = (a.y - cy).atan2(a.x - cx);
        let bb = (b.y - cy).atan2(b.x - cx);
        aa.partial_cmp(&bb).unwrap_or(std::cmp::Ordering::Equal)
    });
    let signed = signed_area_points(&pts);
    if signed < 0.0 {
        pts.reverse();
    }
    let start = pts
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let sa = a.x + a.y;
            let sb = b.x + b.y;
            sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0);
    pts.rotate_left(start);
    let quad = Quad::new([pts[0], pts[1], pts[2], pts[3]]);
    quad.validate()
        .map_err(|e| anyhow!("invalid detected quad: {e:?}"))?;
    Ok(quad)
}

fn signed_area_points(pts: &[Point2]) -> f64 {
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let p = pts[i];
        let q = pts[(i + 1) % pts.len()];
        sum += p.x * q.y - q.x * p.y;
    }
    0.5 * sum
}

/// Additional geometry gates for a detected display quadrilateral.
///
/// A color-mask candidate is not enough: a room, curtain, or patterned object
/// can occasionally produce a large connected blob. The active phone display
/// is a wide landscape rectangle (about 2.17:1 for the Galaxy A16) seen under
/// perspective, so reject extreme aspect ratios, tiny/cropped quads, and
/// near-empty hulls before any HUD work is attempted.
fn validate_quad_geometry(quad: &Quad, frame_w: f64, frame_h: f64, mask_pixels: usize) -> Result<()> {
    let corners = quad.corners;
    let dist = |a: Point2, b: Point2| ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();
    let top = dist(corners[0], corners[1]);
    let bottom = dist(corners[3], corners[2]);
    let left = dist(corners[0], corners[3]);
    let right = dist(corners[1], corners[2]);
    if top.min(bottom).min(left).min(right) < 24.0 {
        bail!("detected quad has a side shorter than 24 px");
    }
    let width = (top + bottom) * 0.5;
    let height = (left + right) * 0.5;
    let aspect = (width / height).max(height / width);
    // Landscape phone display is ~2.17:1; allow rotation/portrait orientation
    // and perspective foreshortening, but reject squares and thin slivers.
    if !(1.20..=3.40).contains(&aspect) {
        bail!("detected quad aspect ratio {aspect:.2} is not screen-like");
    }

    let area = quad.signed_area().abs();
    let frame_area = frame_w * frame_h;
    if area < frame_area * 0.03 {
        bail!("detected quad too small ({area:.1} px^2)");
    }
    if area > frame_area * 0.90 {
        bail!("detected quad covers nearly the entire frame; refusing");
    }

    // The selected display-colored pixels should meaningfully fill the fitted
    // quad. Holes from dark UI are fine; a mostly empty hull is not.
    let fill = mask_pixels as f64 / area;
    if fill < 0.12 {
        bail!("detected quad is mostly empty (mask fill {fill:.2})");
    }

    // Reject extreme perspective: the two roughly parallel edge pairs should
    // not differ wildly in length.
    let side_ratio = (top.max(bottom) / top.min(bottom))
        .max(left.max(right) / left.min(right));
    if side_ratio > 2.2 {
        bail!("detected quad perspective too extreme (side ratio {side_ratio:.2})");
    }

    // All corners must lie inside the frame with a small tolerance.
    for p in &corners {
        if p.x < -1.0 || p.y < -1.0 || p.x > frame_w + 1.0 || p.y > frame_h + 1.0 {
            bail!("detected quad leaves the frame");
        }
    }

    // A display fully in view should not have two or more corners on the
    // image boundary. Room/curtain blobs and blown-out regions typically
    // touch multiple frame edges; rejecting those avoids "bogus quad" crops.
    let border_tol = 2.0;
    let touching = corners
        .iter()
        .filter(|p| {
            p.x <= border_tol
                || p.y <= border_tol
                || p.x >= frame_w - border_tol
                || p.y >= frame_h - border_tol
        })
        .count();
    if touching >= 2 {
        bail!("detected quad touches the frame border ({touching} corners)");
    }
    Ok(())
}

/// Expand a quad outward from its centroid by `pad_fraction` (0.02 = 2%).
pub fn pad_quad(quad: &Quad, pad_fraction: f64) -> Result<Quad> {
    if !(pad_fraction >= 0.0 && pad_fraction < 0.5) {
        bail!("pad fraction must be in [0, 0.5)");
    }
    let cx = quad.corners.iter().map(|p| p.x).sum::<f64>() / 4.0;
    let cy = quad.corners.iter().map(|p| p.y).sum::<f64>() / 4.0;
    let s = 1.0 + pad_fraction;
    let mut corners = quad.corners;
    for p in &mut corners {
        p.x = cx + (p.x - cx) * s;
        p.y = cy + (p.y - cy) * s;
    }
    let out = Quad::new(corners);
    out.validate()
        .map_err(|e| anyhow!("padded quad invalid: {e:?}"))?;
    Ok(out)
}

fn sample_bilinear(img: &RgbImage, x: f64, y: f64) -> [u8; 3] {
    let w = img.width() as isize;
    let h = img.height() as isize;
    let x0 = x.floor() as isize;
    let y0 = y.floor() as isize;
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;
    let clamp = |v: isize, n: isize| v.clamp(0, n - 1) as u32;
    let p00 = img.get_pixel(clamp(x0, w), clamp(y0, h));
    let p10 = img.get_pixel(clamp(x0 + 1, w), clamp(y0, h));
    let p01 = img.get_pixel(clamp(x0, w), clamp(y0 + 1, h));
    let p11 = img.get_pixel(clamp(x0 + 1, w), clamp(y0 + 1, h));
    let mut out = [0u8; 3];
    for c in 0..3 {
        let top = p00[c] as f64 * (1.0 - fx) + p10[c] as f64 * fx;
        let bot = p01[c] as f64 * (1.0 - fx) + p11[c] as f64 * fx;
        out[c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// Warp the detected screen quad to an axis-aligned RGB canvas.
pub fn rectify_screen(img: &RgbImage, quad: &Quad, out_w: u32, out_h: u32) -> Result<RgbImage> {
    if out_w == 0 || out_h == 0 {
        bail!("output dimensions must be > 0");
    }
    let src_dims = Dimensions::new(img.width(), img.height());
    let dst_dims = Dimensions::new(out_w, out_h);
    let dst_quad = Quad::new([
        Point2::new(0.0, 0.0),
        Point2::new(out_w as f64, 0.0),
        Point2::new(out_w as f64, out_h as f64),
        Point2::new(0.0, out_h as f64),
    ]);
    let output_to_source = Homography::from_quads(&dst_quad, quad)
        .map_err(|e| anyhow!("homography failed: {e:?}"))?;
    let grid = generate_grid(src_dims, dst_dims, &output_to_source)
        .map_err(|e| anyhow!("grid failed: {e:?}"))?;
    let mut out = ImageBuffer::new(out_w, out_h);
    for y in 0..out_h {
        for x in 0..out_w {
            let [sx, sy] = grid.get(x, y).unwrap();
            let rgb = sample_bilinear(img, sx as f64 - 0.5, sy as f64 - 0.5);
            out.put_pixel(x, y, Rgb(rgb));
        }
    }
    Ok(out)
}

/// Draw a debug overlay with the quad edges and corner markers.
pub fn draw_quad_overlay(img: &RgbImage, quad: &Quad) -> RgbImage {
    let mut out = img.clone();
    let corners = quad.corners;
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        draw_line(&mut out, a.x, a.y, b.x, b.y, [255, 0, 0]);
    }
    for p in &corners {
        draw_circle(&mut out, p.x, p.y, 5, [0, 255, 0]);
    }
    out
}

fn draw_line(img: &mut RgbImage, x0: f64, y0: f64, x1: f64, y1: f64, color: [u8; 3]) {
    let steps = ((x1 - x0).abs().max((y1 - y0).abs())).ceil().max(1.0) as usize;
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let x = (x0 + (x1 - x0) * t).round() as i32;
        let y = (y0 + (y1 - y0) * t).round() as i32;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let px = x + dx;
                let py = y + dy;
                if px >= 0 && py >= 0 && px < img.width() as i32 && py < img.height() as i32 {
                    img.put_pixel(px as u32, py as u32, Rgb(color));
                }
            }
        }
    }
}

fn draw_circle(img: &mut RgbImage, cx: f64, cy: f64, r: i32, color: [u8; 3]) {
    let cx = cx.round() as i32;
    let cy = cy.round() as i32;
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r * r {
                let px = cx + dx;
                let py = cy + dy;
                if px >= 0 && py >= 0 && px < img.width() as i32 && py < img.height() as i32 {
                    img.put_pixel(px as u32, py as u32, Rgb(color));
                }
            }
        }
    }
}

/// Load an image as RGB.
pub fn load_rgb(path: &Path) -> Result<RgbImage> {
    let img = image::open(path).with_context(|| format!("open {}", path.display()))?;
    Ok(img.to_rgb8())
}

/// Save an RGB image (format from extension: png/ppm supported).
pub fn save_rgb(img: &RgbImage, path: &Path) -> Result<()> {
    img.save(path).with_context(|| format!("save {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_green_rectangle_quad() {
        let mut img = RgbImage::from_pixel(200, 120, Rgb([15, 15, 15]));
        for y in 20..100 {
            for x in 30..170 {
                img.put_pixel(x, y, Rgb([40, 180, 70]));
            }
        }
        let det = detect_screen_quad(&img).expect("detect");
        let xs: Vec<f64> = det.quad.corners.iter().map(|p| p.x).collect();
        let ys: Vec<f64> = det.quad.corners.iter().map(|p| p.y).collect();
        assert!(
            (xs.iter().cloned().fold(f64::INFINITY, f64::min) - 30.0).abs() < 2.0,
            "detected quad: {:?}",
            det.quad
        );
        assert!((xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max) - 170.0).abs() < 2.0);
        assert!((ys.iter().cloned().fold(f64::INFINITY, f64::min) - 20.0).abs() < 2.0);
        assert!((ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max) - 100.0).abs() < 2.0);
    }

    #[test]
    fn rectifies_full_frame_as_identity() {
        let mut img = RgbImage::from_pixel(3, 2, Rgb([0, 0, 0]));
        img.put_pixel(1, 1, Rgb([255, 128, 64]));
        let quad = Quad::new([
            Point2::new(0.0, 0.0),
            Point2::new(3.0, 0.0),
            Point2::new(3.0, 2.0),
            Point2::new(0.0, 2.0),
        ]);
        let out = rectify_screen(&img, &quad, 3, 2).expect("rectify");
        assert_eq!(out.get_pixel(1, 1), &Rgb([255, 128, 64]));
    }

    fn draw_screen_like_scene() -> RgbImage {
        // Dim room with warm beige/brown furniture and a few saturated tiny
        // colored specks. No coherent display-like region is present.
        let mut img = RgbImage::from_pixel(256, 144, Rgb([58, 52, 44]));
        for y in 0..144 {
            for x in 0..256 {
                let warm = ((x / 17 + y / 11) % 3) as u8;
                let p = match warm {
                    0 => Rgb([120, 98, 72]),
                    1 => Rgb([88, 80, 68]),
                    _ => Rgb([44, 42, 38]),
                };
                img.put_pixel(x, y, p);
            }
        }
        // Small isolated green/blue/white specks, each below block threshold.
        for i in 0..40u32 {
            let x = (i * 37 + 11) % 250;
            let y = (i * 53 + 7) % 138;
            let c = match i % 3 {
                0 => Rgb([20, 170, 40]),
                1 => Rgb([40, 90, 210]),
                _ => Rgb([240, 240, 240]),
            };
            img.put_pixel(x, y, c);
        }
        img
    }

    #[test]
    fn rejects_warm_room_scene_without_display() {
        let img = draw_screen_like_scene();
        assert!(
            detect_screen_quad(&img).is_err(),
            "a dim room with scattered specks must not produce a display quad"
        );
    }

    #[test]
    fn rejects_square_green_region() {
        let mut img = RgbImage::from_pixel(240, 160, Rgb([12, 14, 16]));
        for y in 30..130 {
            for x in 70..170 {
                img.put_pixel(x, y, Rgb([30, 170, 80]));
            }
        }
        let err = detect_screen_quad(&img).expect_err("square region is not phone-shaped");
        let message = format!("{err:#}");
        assert!(
            message.contains("aspect ratio") || message.contains("mostly empty"),
            "unexpected error: {message}"
        );
    }

    #[test]
    fn rejects_tiny_screen_region() {
        let mut img = RgbImage::from_pixel(400, 300, Rgb([10, 10, 10]));
        for y in 100..120 {
            for x in 100..140 {
                img.put_pixel(x, y, Rgb([40, 180, 70]));
            }
        }
        assert!(detect_screen_quad(&img).is_err());
    }

    #[test]
    fn rejects_region_touching_frame_border() {
        let mut img = RgbImage::from_pixel(240, 160, Rgb([12, 14, 16]));
        for y in 0..110 {
            for x in 20..220 {
                img.put_pixel(x, y, Rgb([32, 165, 76]));
            }
        }
        let err = detect_screen_quad(&img).expect_err("border-touching blob must be rejected");
        let message = format!("{err:#}");
        assert!(
            message.contains("border") || message.contains("entire frame") || message.contains("aspect"),
            "unexpected error: {message}"
        );
    }

    #[test]
    fn accepts_landscape_green_screen_with_perspective() {
        // Trapezoid: top edge shorter than bottom edge, as with a tilted phone.
        let mut img = RgbImage::from_pixel(300, 180, Rgb([15, 15, 15]));
        for y in 30..150 {
            let t = (y - 30) as f32 / 120.0;
            let x0 = 70.0 - 20.0 * t;
            let x1 = 230.0 + 20.0 * t;
            for x in (x0.round() as i32)..=(x1.round() as i32) {
                if x >= 0 && x < 300 {
                    img.put_pixel(x as u32, y, Rgb([32, 160, 84]));
                }
            }
        }
        let det = detect_screen_quad(&img).expect("perspective screen should detect");
        assert!(det.quad.signed_area().abs() > 10_000.0);
    }
}
