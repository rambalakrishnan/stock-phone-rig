//! Pure-Rust homography and Core ML MIL `resample` coordinate-grid helpers.
//!
//! Geometry is deliberately CPU-side (f64 for solving, f32 for the grid sent
//! to the ANE-friendly `resample` op). The `[1, H, W, 2]` grid is row-major
//! with channel order `(x, y)` in source-image coordinates after applying
//! `output_to_source`.
//!
//! Whether the model expects pixel coordinates or normalized coordinates is
//! expressed by [`CoordinateMode`]; this must match the converted Core ML
//! model's `coordinates_mode` and `align_corners` attributes.

use serde::{Deserialize, Serialize};
use std::fmt;

/// 3x3 homography matrix in row-major order.
pub type Mat3 = [[f64; 3]; 3];

/// A 2D point in image/canvas pixel coordinates (origin top-left, y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Errors from geometry validation, homography solving, or grid generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeometryError {
    /// A width or height was zero or the element count overflowed.
    InvalidDimensions,
    /// The quad is self-intersecting, concave, or has collinear corners.
    DegenerateQuad,
    /// The quad is convex but wound in the non-canonical direction.
    NonCanonicalOrientation,
    /// A linear system or matrix inversion was singular.
    SingularHomography,
    /// An input or intermediate value was NaN or infinite.
    NonFinite,
}

impl fmt::Display for GeometryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions => f.write_str("invalid or overflowing dimensions"),
            Self::DegenerateQuad => f.write_str("degenerate, concave, or self-intersecting quad"),
            Self::NonCanonicalOrientation => {
                f.write_str("quad orientation is not canonical TL, TR, BR, BL")
            }
            Self::SingularHomography => f.write_str("singular homography"),
            Self::NonFinite => f.write_str("non-finite geometry value"),
        }
    }
}

impl std::error::Error for GeometryError {}

/// Coordinate convention expected by the Core ML `resample` op.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CoordinateMode {
    /// Unnormalized source pixel coordinates (`0..width-1`, `0..height-1`).
    #[default]
    Pixel,
    /// Normalized `[0, 1]` coordinates.
    NormalizedZeroOne,
    /// Normalized `[-1, 1]` coordinates.
    NormalizedMinusOneToOne,
}

/// Parameters for generating the `[1, out_height, out_width, 2]` fp32 warp grid.
#[derive(Debug, Clone, PartialEq)]
pub struct WarpGridSpec {
    pub out_width: usize,
    pub out_height: usize,
    pub source_width: usize,
    pub source_height: usize,
    /// Maps output/canvas pixel coordinates `(u, v)` to source pixel coordinates.
    pub output_to_source: Mat3,
    pub mode: CoordinateMode,
    /// Passed through to the normalization formula; matches MIL `resample`'s
    /// `align_corners` attribute when normalized coordinates are used.
    pub align_corners: bool,
}

fn all_finite_points(points: &[Point; 4]) -> bool {
    points
        .iter()
        .all(|p| p.x.is_finite() && p.y.is_finite())
}

fn cross(a: Point, b: Point, c: Point) -> f64 {
    (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x)
}

/// Validate a quad ordered `[TL, TR, BR, BL]` in y-down image coordinates:
/// finite, strictly convex, non-degenerate, and positively oriented.
pub fn validate_quad(quad: [Point; 4]) -> Result<(), GeometryError> {
    if !all_finite_points(&quad) {
        return Err(GeometryError::NonFinite);
    }

    const EPS: f64 = 1e-9;
    let mut positive = 0;
    let mut negative = 0;
    for i in 0..4 {
        let c = cross(quad[i], quad[(i + 1) % 4], quad[(i + 2) % 4]);
        if c > EPS {
            positive += 1;
        } else if c < -EPS {
            negative += 1;
        } else {
            return Err(GeometryError::DegenerateQuad);
        }
    }

    if positive == 4 {
        Ok(())
    } else if negative == 4 {
        Err(GeometryError::NonCanonicalOrientation)
    } else {
        // Mixed turn directions: concave or self-intersecting quad.
        Err(GeometryError::DegenerateQuad)
    }
}

fn solve_linear_8(mut a: [[f64; 9]; 8]) -> Option<[f64; 8]> {
    const PIVOT_EPS: f64 = 1e-12;
    for col in 0..8 {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for row in (col + 1)..8 {
            let v = a[row][col].abs();
            if v > best {
                best = v;
                pivot = row;
            }
        }
        if !best.is_finite() || best < PIVOT_EPS {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
        }
        let div = a[col][col];
        for k in col..9 {
            a[col][k] /= div;
        }
        for row in 0..8 {
            if row == col {
                continue;
            }
            let factor = a[row][col];
            if factor == 0.0 {
                continue;
            }
            for k in col..9 {
                a[row][k] -= factor * a[col][k];
            }
        }
    }

    let mut x = [0.0f64; 8];
    for i in 0..8 {
        x[i] = a[i][8];
        if !x[i].is_finite() {
            return None;
        }
    }
    Some(x)
}

/// Solve a projective homography mapping four `src` points to four `dst`
/// points using the 4-point DLT with `h33 = 1`.
pub fn solve_homography(src: [Point; 4], dst: [Point; 4]) -> Result<Mat3, GeometryError> {
    if !all_finite_points(&src) || !all_finite_points(&dst) {
        return Err(GeometryError::NonFinite);
    }

    let mut a = [[0.0f64; 9]; 8];
    for i in 0..4 {
        let (x, y) = (src[i].x, src[i].y);
        let (u, v) = (dst[i].x, dst[i].y);
        let r = i * 2;
        a[r] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u];
        a[r + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v];
    }

    let h = solve_linear_8(a).ok_or(GeometryError::SingularHomography)?;
    let m = [
        [h[0], h[1], h[2]],
        [h[3], h[4], h[5]],
        [h[6], h[7], 1.0],
    ];
    if m.iter().flatten().any(|v| !v.is_finite()) {
        return Err(GeometryError::NonFinite);
    }
    Ok(m)
}

/// Invert a 3x3 homography matrix.
pub fn invert_homography(m: &Mat3) -> Result<Mat3, GeometryError> {
    if m.iter().flatten().any(|v| !v.is_finite()) {
        return Err(GeometryError::NonFinite);
    }
    let a = m[0][0];
    let b = m[0][1];
    let c = m[0][2];
    let d = m[1][0];
    let e = m[1][1];
    let f = m[1][2];
    let g = m[2][0];
    let h = m[2][1];
    let i = m[2][2];

    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if !det.is_finite() || det.abs() < 1e-12 {
        return Err(GeometryError::SingularHomography);
    }

    let inv = [
        [(e * i - f * h) / det, (c * h - b * i) / det, (b * f - c * e) / det],
        [(f * g - d * i) / det, (a * i - c * g) / det, (c * d - a * f) / det],
        [(d * h - e * g) / det, (b * g - a * h) / det, (a * e - b * d) / det],
    ];
    if inv.iter().flatten().any(|v| !v.is_finite()) {
        return Err(GeometryError::NonFinite);
    }
    Ok(inv)
}

/// Apply a homography to a point, rejecting a near-zero homogeneous `w`.
pub fn apply_homography(m: &Mat3, p: Point) -> Option<Point> {
    if !p.x.is_finite() || !p.y.is_finite() {
        return None;
    }
    let x = m[0][0] * p.x + m[0][1] * p.y + m[0][2];
    let y = m[1][0] * p.x + m[1][1] * p.y + m[1][2];
    let w = m[2][0] * p.x + m[2][1] * p.y + m[2][2];
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || w.abs() < 1e-12 {
        return None;
    }
    let out = Point::new(x / w, y / w);
    if !out.x.is_finite() || !out.y.is_finite() {
        None
    } else {
        Some(out)
    }
}

/// Build the output-canvas-pixel -> source-pixel homography for a canonical
/// `[TL, TR, BR, BL]` source/display quad and a `canvas_w x canvas_h` output.
///
/// Canvas corner pixel indices `(0,0)`, `(w-1,0)`, `(w-1,h-1)`, `(0,h-1)` map
/// to the quad corners. This is the full-frame/identity calibration helper
/// used by the scaffold; a corner tracker can supply any validated quad.
pub fn build_inverse_homography(
    quad: [Point; 4],
    canvas_w: usize,
    canvas_h: usize,
) -> Result<Mat3, GeometryError> {
    if canvas_w == 0 || canvas_h == 0 {
        return Err(GeometryError::InvalidDimensions);
    }
    validate_quad(quad)?;
    let w = (canvas_w - 1) as f64;
    let h = (canvas_h - 1) as f64;
    let canvas = [
        Point::new(0.0, 0.0),
        Point::new(w, 0.0),
        Point::new(w, h),
        Point::new(0.0, h),
    ];
    solve_homography(canvas, quad)
}

/// Normalize one source-axis coordinate according to the MIL `resample`
/// convention. Sizes of 0 or 1 are handled without dividing by zero.
pub fn normalize_axis(px: f64, size: usize, mode: CoordinateMode, align_corners: bool) -> f64 {
    if size <= 1 || mode == CoordinateMode::Pixel {
        return px;
    }
    let denom_last = (size - 1) as f64;
    let denom_count = size as f64;
    match mode {
        CoordinateMode::Pixel => px,
        CoordinateMode::NormalizedZeroOne => {
            if align_corners {
                px / denom_last
            } else {
                (px + 0.5) / denom_count
            }
        }
        CoordinateMode::NormalizedMinusOneToOne => {
            if align_corners {
                2.0 * px / denom_last - 1.0
            } else {
                2.0 * (px + 0.5) / denom_count - 1.0
            }
        }
    }
}

/// Generate the fp32 `[1, out_height, out_width, 2]` sampling grid for the
/// Core ML MIL `resample` op. Each output pixel `(u, v)` (integer pixel
/// indices) is mapped through `output_to_source` and normalized per
/// [`CoordinateMode`]; the two channels are `(x, y)`.
pub fn generate_warp_grid(spec: &WarpGridSpec) -> Result<Vec<f32>, GeometryError> {
    let out_pixels = spec
        .out_width
        .checked_mul(spec.out_height)
        .ok_or(GeometryError::InvalidDimensions)?;
    let values = out_pixels
        .checked_mul(2)
        .ok_or(GeometryError::InvalidDimensions)?;
    if out_pixels == 0 || spec.source_width == 0 || spec.source_height == 0 {
        return Err(GeometryError::InvalidDimensions);
    }
    if spec.output_to_source.iter().flatten().any(|v| !v.is_finite()) {
        return Err(GeometryError::NonFinite);
    }

    let mut grid: Vec<f32> = Vec::new();
    grid.try_reserve_exact(values)
        .map_err(|_| GeometryError::InvalidDimensions)?;

    for v in 0..spec.out_height {
        for u in 0..spec.out_width {
            let src = apply_homography(
                &spec.output_to_source,
                Point::new(u as f64, v as f64),
            )
            .ok_or(GeometryError::SingularHomography)?;
            let x = normalize_axis(
                src.x,
                spec.source_width,
                spec.mode,
                spec.align_corners,
            );
            let y = normalize_axis(
                src.y,
                spec.source_height,
                spec.mode,
                spec.align_corners,
            );
            let (xf, yf) = (x as f32, y as f32);
            if !xf.is_finite() || !yf.is_finite() {
                return Err(GeometryError::NonFinite);
            }
            grid.push(xf);
            grid.push(yf);
        }
    }
    debug_assert_eq!(grid.len(), values);
    Ok(grid)
}

/// Maximum HID digitizer coordinate (0..=32767), shared by HOGP Report ID 1
/// and the TinyUSB OTG backup report.
pub const HID_MAX: u16 = 32767;

/// Map rectified canvas pixel coordinates to HID units `0..=32767`.
/// Coordinates outside the canvas are clamped. A single-pixel canvas maps to
/// `(0, 0)`.
pub fn canvas_to_hid(x: f32, y: f32, canvas_w: usize, canvas_h: usize) -> (u16, u16) {
    let axis = |v: f32, size: usize| -> u16 {
        if size <= 1 || !v.is_finite() {
            return 0;
        }
        let max_px = (size - 1) as f32;
        let clamped = v.clamp(0.0, max_px);
        let scaled = (clamped / max_px) * (HID_MAX as f32);
        scaled.round().clamp(0.0, HID_MAX as f32) as u16
    };
    (axis(x, canvas_w), axis(y, canvas_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(a: f64, b: f64, eps: f64) {
        assert!((a - b).abs() <= eps, "expected {a} ~= {b} (eps {eps})");
    }

    fn unit_square() -> [Point; 4] {
        [
            Point::new(0.0, 0.0),
            Point::new(1.0, 0.0),
            Point::new(1.0, 1.0),
            Point::new(0.0, 1.0),
        ]
    }

    #[test]
    fn identity_homography_maps_corners() {
        let q = unit_square();
        let h = solve_homography(q, q).unwrap();
        for p in q {
            let r = apply_homography(&h, p).unwrap();
            assert_close(r.x, p.x, 1e-9);
            assert_close(r.y, p.y, 1e-9);
        }
    }

    #[test]
    fn homography_maps_square_to_known_perspective_quad() {
        let src = unit_square();
        let dst = [
            Point::new(10.0, 20.0),
            Point::new(110.0, 15.0),
            Point::new(120.0, 90.0),
            Point::new(5.0, 80.0),
        ];
        let h = solve_homography(src, dst).unwrap();
        for (s, d) in src.iter().zip(dst.iter()) {
            let r = apply_homography(&h, *s).unwrap();
            assert_close(r.x, d.x, 1e-7);
            assert_close(r.y, d.y, 1e-7);
        }
        // Center maps inside the destination quad, not to a trivial corner.
        let center = apply_homography(&h, Point::new(0.5, 0.5)).unwrap();
        assert!(center.x > 40.0 && center.x < 80.0);
        assert!(center.y > 40.0 && center.y < 70.0);
    }

    #[test]
    fn invert_round_trips_a_perspective_homography() {
        let src = unit_square();
        let dst = [
            Point::new(12.0, 4.0),
            Point::new(200.0, 30.0),
            Point::new(170.0, 240.0),
            Point::new(3.0, 190.0),
        ];
        let h = solve_homography(src, dst).unwrap();
        let inv = invert_homography(&h).unwrap();
        let back = invert_homography(&inv).unwrap();
        for d in dst {
            let s = apply_homography(&inv, d).unwrap();
            let d2 = apply_homography(&back, s).unwrap();
            assert_close(d2.x, d.x, 1e-6);
            assert_close(d2.y, d.y, 1e-6);
        }
    }

    #[test]
    fn singular_homography_is_rejected() {
        let collapsed = [
            Point::new(0.0, 0.0),
            Point::new(1.0, 0.0),
            Point::new(2.0, 0.0),
            Point::new(3.0, 0.0),
        ];
        assert_eq!(
            solve_homography(unit_square(), collapsed),
            Err(GeometryError::SingularHomography)
        );
        let zero = [[0.0; 3]; 3];
        assert_eq!(
            invert_homography(&zero),
            Err(GeometryError::SingularHomography)
        );
    }

    #[test]
    fn quad_validation_checks_order_and_convexity() {
        let tl = Point::new(10.0, 10.0);
        let tr = Point::new(100.0, 12.0);
        let br = Point::new(98.0, 90.0);
        let bl = Point::new(8.0, 88.0);
        assert_eq!(validate_quad([tl, tr, br, bl]), Ok(()));

        // Reversed winding order.
        assert_eq!(
            validate_quad([tl, bl, br, tr]),
            Err(GeometryError::NonCanonicalOrientation)
        );

        // Bow-tie self-intersection.
        assert_eq!(
            validate_quad([tl, br, tr, bl]),
            Err(GeometryError::DegenerateQuad)
        );

        // Concave dart.
        let dart = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(4.0, 4.0),
            Point::new(0.0, 10.0),
        ];
        assert_eq!(validate_quad(dart), Err(GeometryError::DegenerateQuad));

        // Collinear corner.
        let flat = [
            Point::new(0.0, 0.0),
            Point::new(5.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(0.0, 10.0),
        ];
        assert_eq!(validate_quad(flat), Err(GeometryError::DegenerateQuad));

        // NaN coordinate.
        let nan = [
            Point::new(f64::NAN, 0.0),
            tr,
            br,
            bl,
        ];
        assert_eq!(validate_quad(nan), Err(GeometryError::NonFinite));
    }

    #[test]
    fn inverse_homography_maps_canvas_corners_to_quad() {
        let quad = [
            Point::new(100.0, 40.0),
            Point::new(900.0, 55.0),
            Point::new(880.0, 520.0),
            Point::new(120.0, 505.0),
        ];
        let h = build_inverse_homography(quad, 640, 360).unwrap();
        let canvas = [
            Point::new(0.0, 0.0),
            Point::new(639.0, 0.0),
            Point::new(639.0, 359.0),
            Point::new(0.0, 359.0),
        ];
        for (c, q) in canvas.iter().zip(quad.iter()) {
            let mapped = apply_homography(&h, *c).unwrap();
            assert_close(mapped.x, q.x, 1e-6);
            assert_close(mapped.y, q.y, 1e-6);
        }
        assert_eq!(
            build_inverse_homography(quad, 0, 360),
            Err(GeometryError::InvalidDimensions)
        );
    }

    #[test]
    fn identity_grid_has_expected_layout_and_order() {
        let spec = WarpGridSpec {
            out_width: 4,
            out_height: 3,
            source_width: 4,
            source_height: 3,
            output_to_source: [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            mode: CoordinateMode::Pixel,
            align_corners: false,
        };
        let grid = generate_warp_grid(&spec).unwrap();
        assert_eq!(grid.len(), 4 * 3 * 2);
        // Pixel (u=2, v=1) is row 1, col 2.
        let idx = (1 * 4 + 2) * 2;
        assert_eq!(&grid[idx..idx + 2], &[2.0, 1.0]);
        // Last pixel is (3, 2) for the first channel.
        assert_eq!(&grid[grid.len() - 2..], &[3.0, 2.0]);
    }

    #[test]
    fn grid_normalization_matches_align_corners_conventions() {
        assert_eq!(
            normalize_axis(0.0, 3, CoordinateMode::NormalizedZeroOne, true),
            0.0
        );
        assert_eq!(
            normalize_axis(2.0, 3, CoordinateMode::NormalizedZeroOne, true),
            1.0
        );
        assert_eq!(
            normalize_axis(1.0, 3, CoordinateMode::NormalizedZeroOne, true),
            0.5
        );
        assert_eq!(
            normalize_axis(2.0, 4, CoordinateMode::NormalizedZeroOne, false),
            0.625
        );
        assert_close(
            normalize_axis(0.0, 4, CoordinateMode::NormalizedMinusOneToOne, false),
            -0.75,
            1e-12,
        );
        assert_close(
            normalize_axis(3.0, 4, CoordinateMode::NormalizedMinusOneToOne, false),
            0.75,
            1e-12,
        );
        assert_eq!(
            normalize_axis(0.0, 1, CoordinateMode::NormalizedMinusOneToOne, true),
            0.0
        );
        assert_eq!(normalize_axis(7.0, 0, CoordinateMode::NormalizedZeroOne, true), 7.0);
    }

    #[test]
    fn shift_grid_moves_pixel_coordinates() {
        let spec = WarpGridSpec {
            out_width: 2,
            out_height: 2,
            source_width: 100,
            source_height: 100,
            output_to_source: [
                [1.0, 0.0, 10.0],
                [0.0, 1.0, 20.0],
                [0.0, 0.0, 1.0],
            ],
            mode: CoordinateMode::Pixel,
            align_corners: false,
        };
        let grid = generate_warp_grid(&spec).unwrap();
        assert_eq!(grid, vec![10.0, 20.0, 11.0, 20.0, 10.0, 21.0, 11.0, 21.0]);
    }

    #[test]
    fn grid_rejects_zero_dimensions() {
        let spec = WarpGridSpec {
            out_width: 0,
            out_height: 2,
            source_width: 4,
            source_height: 4,
            output_to_source: [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            mode: CoordinateMode::Pixel,
            align_corners: false,
        };
        assert_eq!(generate_warp_grid(&spec), Err(GeometryError::InvalidDimensions));
    }

    #[test]
    fn hid_mapping_covers_full_range_and_clamps() {
        assert_eq!(canvas_to_hid(0.0, 0.0, 2340, 1080), (0, 0));
        assert_eq!(canvas_to_hid(2339.0, 1079.0, 2340, 1080), (32767, 32767));
        assert_eq!(
            canvas_to_hid(1169.5, 539.5, 2340, 1080),
            (16384, 16384)
        );
        assert_eq!(canvas_to_hid(-50.0, 99999.0, 100, 100), (0, 32767));
        // 5 / (100 - 1) * 32767 = 1654.899... -> 1655.
        assert_eq!(canvas_to_hid(f32::NAN, 5.0, 100, 100), (0, 1655));
        assert_eq!(canvas_to_hid(5.0, 5.0, 1, 1), (0, 0));
    }
}
