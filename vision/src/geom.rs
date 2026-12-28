//! Planar geometry: 2D points, convex quads, and 4-point homographies.

use core::fmt;

/// Relative tolerance used for geometric degeneracy checks.
const REL_EPS: f64 = 1e-12;
/// Relative tolerance used for matrix singularity checks.
const INV_EPS: f64 = 1e-14;

/// A 2D point in a continuous pixel coordinate space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point2 {
    pub x: f64,
    pub y: f64,
}

impl Point2 {
    /// Construct a point.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// Returns `true` if both coordinates are finite.
    pub fn is_finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// Typed geometry errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeometryError {
    /// A coordinate or matrix entry is NaN or infinite.
    NonFinite,
    /// The quad or point configuration is degenerate (zero area, collinear,
    /// coincident vertices, or a singular DLT system).
    Degenerate,
    /// The quad is self-intersecting or has a reflex corner.
    NonConvex,
    /// The quad has negative signed area (not ordered TL, TR, BR, BL in
    /// y-down image coordinates).
    WrongWinding,
    /// The projective matrix is singular or numerically non-invertible.
    NonInvertible,
    /// Perspective division reached the vanishing line (or overflowed).
    PointAtInfinity,
}

impl fmt::Display for GeometryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::NonFinite => "non-finite point or matrix entry",
            Self::Degenerate => "degenerate quad or point configuration",
            Self::NonConvex => "quad is not strictly convex",
            Self::WrongWinding => "quad winding is not TL, TR, BR, BL",
            Self::NonInvertible => "homography matrix is not invertible",
            Self::PointAtInfinity => "point maps to infinity under homography",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for GeometryError {}

/// An ordered four-corner planar quad.
///
/// Canonical order for image coordinates (`x` right, `y` down) is
/// `TL, TR, BR, BL`, which has positive shoelace area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    pub corners: [Point2; 4],
}

impl Quad {
    /// Construct a quad from four corners in `TL, TR, BR, BL` order.
    pub const fn new(corners: [Point2; 4]) -> Self {
        Self { corners }
    }

    /// Shoelace signed area. Positive for canonical image-clockwise winding.
    pub fn signed_area(&self) -> f64 {
        let c = &self.corners;
        let mut sum = 0.0;
        for i in 0..4 {
            let p = c[i];
            let q = c[(i + 1) % 4];
            sum += p.x * q.y - q.x * p.y;
        }
        0.5 * sum
    }

    /// Validate that the quad is finite, non-degenerate, strictly convex, and
    /// ordered with canonical positive winding.
    pub fn validate(&self) -> Result<(), GeometryError> {
        if self.corners.iter().any(|p| !p.is_finite()) {
            return Err(GeometryError::NonFinite);
        }
        for i in 0..4 {
            for j in (i + 1)..4 {
                if self.corners[i] == self.corners[j] {
                    return Err(GeometryError::Degenerate);
                }
            }
        }

        // Center the quad to limit cancellation in area and cross products.
        let mut cx = 0.0f64;
        let mut cy = 0.0f64;
        for p in &self.corners {
            cx += p.x * 0.25;
            cy += p.y * 0.25;
        }
        let mut centered = [Point2::new(0.0, 0.0); 4];
        let mut scale2 = 0.0f64;
        for (i, p) in self.corners.iter().enumerate() {
            let q = Point2::new(p.x - cx, p.y - cy);
            if !q.is_finite() {
                return Err(GeometryError::NonFinite);
            }
            scale2 = scale2.max(q.x * q.x + q.y * q.y);
            centered[i] = q;
        }
        if !scale2.is_finite() {
            return Err(GeometryError::NonFinite);
        }
        if !(scale2 > REL_EPS * REL_EPS) {
            return Err(GeometryError::Degenerate);
        }

        let mut twice_area = 0.0f64;
        for i in 0..4 {
            let p = centered[i];
            let q = centered[(i + 1) % 4];
            twice_area += p.x * q.y - q.x * p.y;
        }
        if !twice_area.is_finite() {
            return Err(GeometryError::NonFinite);
        }
        let area = 0.5 * twice_area;
        let eps = REL_EPS * scale2;
        if area.abs() <= eps {
            return Err(GeometryError::Degenerate);
        }
        if area < 0.0 {
            return Err(GeometryError::WrongWinding);
        }

        for i in 0..4 {
            let a = centered[i];
            let b = centered[(i + 1) % 4];
            let c = centered[(i + 2) % 4];
            let cross = (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x);
            if !cross.is_finite() {
                return Err(GeometryError::NonFinite);
            }
            if cross < -eps {
                return Err(GeometryError::NonConvex);
            }
            if cross <= eps {
                return Err(GeometryError::Degenerate);
            }
        }
        Ok(())
    }
}

/// A planar projective transform stored row-major.
///
/// Acts on homogeneous points `[x, y, 1]^T` with a perspective divide.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Homography {
    m: [f64; 9],
}

impl Homography {
    /// The identity transform.
    pub const fn identity() -> Self {
        Self {
            m: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Construct from a row-major finite, non-singular `3x3` matrix.
    pub fn from_matrix(m: [f64; 9]) -> Result<Self, GeometryError> {
        if m.iter().any(|v| !v.is_finite()) {
            return Err(GeometryError::NonFinite);
        }
        let max_abs = m.iter().fold(0.0f64, |a, v| a.max(v.abs()));
        if !(max_abs > 0.0) || !max_abs.is_finite() {
            return Err(GeometryError::NonInvertible);
        }
        let s = 1.0 / max_abs;
        let scaled = m.map(|v| v * s);
        let det = det3(&scaled);
        let scale = row_norm_product(&scaled);
        if !det.is_finite() || !scale.is_finite() || scale == 0.0 || det.abs() <= INV_EPS * scale {
            return Err(GeometryError::NonInvertible);
        }
        Ok(Self { m })
    }

    /// Row-major `3x3` matrix entries.
    pub fn matrix(&self) -> &[f64; 9] {
        &self.m
    }

    /// Solve the homography mapping `src` corners to `dst` corners.
    ///
    /// Both quads are validated for finiteness, convexity, non-degeneracy, and
    /// canonical winding.
    pub fn from_corners(src: [Point2; 4], dst: [Point2; 4]) -> Result<Self, GeometryError> {
        Self::from_quads(&Quad::new(src), &Quad::new(dst))
    }

    /// Solve the homography mapping points in `src` to points in `dst` using
    /// normalized 4-point DLT with an f64 linear solve.
    pub fn from_quads(src: &Quad, dst: &Quad) -> Result<Self, GeometryError> {
        src.validate()?;
        dst.validate()?;
        let (sn, t_src) = normalize_points(&src.corners)?;
        let (dn, t_dst) = normalize_points(&dst.corners)?;

        let mut a = [[0.0f64; 9]; 8];
        for i in 0..4 {
            let (x, y) = (sn[i].x, sn[i].y);
            let (u, v) = (dn[i].x, dn[i].y);
            a[2 * i] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u];
            a[2 * i + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v];
        }
        let h = solve8(a)?;
        let hn = [
            [h[0], h[1], h[2]],
            [h[3], h[4], h[5]],
            [h[6], h[7], 1.0],
        ];
        let inv_t_dst = [
            [
                1.0 / t_dst[0][0],
                0.0,
                -t_dst[0][2] / t_dst[0][0],
            ],
            [
                0.0,
                1.0 / t_dst[1][1],
                -t_dst[1][2] / t_dst[1][1],
            ],
            [0.0, 0.0, 1.0],
        ];
        let tmp = mat3_mul(&inv_t_dst, &hn);
        let full = mat3_mul(&tmp, &t_src);
        let flat = [
            full[0][0], full[0][1], full[0][2], full[1][0], full[1][1], full[1][2], full[2][0],
            full[2][1], full[2][2],
        ];
        let m = normalize_scale(flat)?;
        Self::from_matrix(m)
    }

    /// Invert the homography.
    pub fn inverse(&self) -> Result<Self, GeometryError> {
        let max_abs = self.m.iter().fold(0.0f64, |a, v| a.max(v.abs()));
        if !(max_abs > 0.0) || !max_abs.is_finite() {
            return Err(GeometryError::NonInvertible);
        }
        let s = 1.0 / max_abs;
        let a = self.m.map(|v| v * s);
        let adj = [
            a[4] * a[8] - a[5] * a[7],
            a[2] * a[7] - a[1] * a[8],
            a[1] * a[5] - a[2] * a[4],
            a[5] * a[6] - a[3] * a[8],
            a[0] * a[8] - a[2] * a[6],
            a[2] * a[3] - a[0] * a[5],
            a[3] * a[7] - a[4] * a[6],
            a[1] * a[6] - a[0] * a[7],
            a[0] * a[4] - a[1] * a[3],
        ];
        let det = a[0] * adj[0] + a[1] * adj[3] + a[2] * adj[6];
        let scale = row_norm_product(&a);
        if !det.is_finite() || !scale.is_finite() || scale == 0.0 || det.abs() <= INV_EPS * scale {
            return Err(GeometryError::NonInvertible);
        }
        // inv(original) = s * inv(original * s)
        let inv = [
            adj[0] / det * s,
            adj[1] / det * s,
            adj[2] / det * s,
            adj[3] / det * s,
            adj[4] / det * s,
            adj[5] / det * s,
            adj[6] / det * s,
            adj[7] / det * s,
            adj[8] / det * s,
        ];
        let m = normalize_scale(inv)?;
        Self::from_matrix(m)
    }

    /// Project a point through the homography with perspective division.
    pub fn project(&self, p: Point2) -> Result<Point2, GeometryError> {
        if !p.is_finite() {
            return Err(GeometryError::NonFinite);
        }
        let m = &self.m;
        let x = m[0] * p.x + m[1] * p.y + m[2];
        let y = m[3] * p.x + m[4] * p.y + m[5];
        let w = m[6] * p.x + m[7] * p.y + m[8];
        if w == 0.0 || !w.is_finite() {
            return Err(GeometryError::PointAtInfinity);
        }
        let px = x / w;
        let py = y / w;
        if !px.is_finite() || !py.is_finite() {
            return Err(GeometryError::PointAtInfinity);
        }
        Ok(Point2::new(px, py))
    }
}

fn det3(m: &[f64; 9]) -> f64 {
    m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6])
        + m[2] * (m[3] * m[7] - m[4] * m[6])
}

fn row_norm_product(m: &[f64; 9]) -> f64 {
    let r0 = m[0].hypot(m[1]).hypot(m[2]);
    let r1 = m[3].hypot(m[4]).hypot(m[5]);
    let r2 = m[6].hypot(m[7]).hypot(m[8]);
    r0 * r1 * r2
}

fn normalize_scale(mut m: [f64; 9]) -> Result<[f64; 9], GeometryError> {
    if m.iter().any(|v| !v.is_finite()) {
        return Err(GeometryError::NonFinite);
    }
    let max = m.iter().fold(0.0f64, |acc, v| acc.max(v.abs()));
    if !(max > 0.0) || !max.is_finite() {
        return Err(GeometryError::Degenerate);
    }
    if m[8].abs() > 1e-8 * max {
        let inv = 1.0 / m[8];
        for v in &mut m {
            *v *= inv;
        }
    } else {
        for v in &mut m {
            *v /= max;
        }
    }
    if m.iter().any(|v| !v.is_finite()) {
        return Err(GeometryError::NonFinite);
    }
    Ok(m)
}

fn normalize_points(pts: &[Point2; 4]) -> Result<([Point2; 4], [[f64; 3]; 3]), GeometryError> {
    let mut cx = 0.0f64;
    let mut cy = 0.0f64;
    for p in pts {
        cx += p.x * 0.25;
        cy += p.y * 0.25;
    }
    let mut mean = 0.0f64;
    for p in pts {
        mean += (p.x - cx).hypot(p.y - cy) * 0.25;
    }
    if !mean.is_finite() || mean <= REL_EPS {
        return Err(GeometryError::Degenerate);
    }
    let s = std::f64::consts::SQRT_2 / mean;
    if !s.is_finite() {
        return Err(GeometryError::Degenerate);
    }
    let mut out = [Point2::new(0.0, 0.0); 4];
    for (i, p) in pts.iter().enumerate() {
        out[i] = Point2::new((p.x - cx) * s, (p.y - cy) * s);
        if !out[i].is_finite() {
            return Err(GeometryError::NonFinite);
        }
    }
    let t = [[s, 0.0, -s * cx], [0.0, s, -s * cy], [0.0, 0.0, 1.0]];
    if t.iter().flatten().any(|v| !v.is_finite()) {
        return Err(GeometryError::NonFinite);
    }
    Ok((out, t))
}

fn mat3_mul(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.0f64; 3]; 3];
    for (r, row) in out.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            *cell = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
        }
    }
    out
}

/// Solve an 8x8 system stored as an augmented `[8][9]` matrix via Gaussian
/// elimination with partial pivoting.
fn solve8(mut a: [[f64; 9]; 8]) -> Result<[f64; 8], GeometryError> {
    for col in 0..8 {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for (row, r) in a.iter().enumerate().skip(col + 1) {
            let v = r[col].abs();
            if v > best {
                best = v;
                pivot = row;
            }
        }
        if !best.is_finite() || !(best > 1e-12) {
            return Err(GeometryError::Degenerate);
        }
        if pivot != col {
            a.swap(pivot, col);
        }
        let pv = a[col][col];
        for row in (col + 1)..8 {
            let factor = a[row][col] / pv;
            if factor != 0.0 {
                a[row][col] = 0.0;
                for k in (col + 1)..9 {
                    a[row][k] -= factor * a[col][k];
                }
            }
        }
    }
    let mut x = [0.0f64; 8];
    for i in (0..8).rev() {
        let mut sum = a[i][8];
        for k in (i + 1)..8 {
            sum -= a[i][k] * x[k];
        }
        let diag = a[i][i];
        if diag == 0.0 || !diag.is_finite() {
            return Err(GeometryError::Degenerate);
        }
        x[i] = sum / diag;
        if !x[i].is_finite() {
            return Err(GeometryError::Degenerate);
        }
    }
    Ok(x)
}
