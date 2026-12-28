//! Sampling-grid generation for homography warps.
//!
//! # Coordinate mapping
//!
//! Output pixel `(u, v)` has its center at continuous output coordinate
//! `(u + 0.5, v + 0.5)`. [`generate_grid`] projects that point through the
//! supplied `output_to_source` homography and stores the resulting source
//! coordinate as `[x as f32, y as f32]`. Source coordinates use the same
//! continuous pixel-center convention, so an identity homography with matching
//! dimensions maps output pixel `(u, v)` to source pixel center
//! `(u + 0.5, v + 0.5)`.
//!
//! [`generate_roi_grid`] maps an axis-aligned rectangle in output-canvas
//! continuous coordinates to an arbitrary `roi_output` raster. ROI pixel
//! `(i, j)` has center:
//!
//! ```text
//! canvas_x = roi.x + (i + 0.5) * roi.width  / roi_output.width
//! canvas_y = roi.y + (j + 0.5) * roi.height / roi_output.height
//! ```
//!
//! which is then projected through `output_to_source`.
//!
//! Grids are stored row-major, top-to-bottom, left-to-right, with two
//! contiguous `f32` values `(x, y)` per pixel and no row padding, matching the
//! Core ML MIL `resample` coordinate tensor shape `[1, H, W, 2]`.

use core::fmt;

use crate::geom::Homography;

/// Integer frame or canvas dimensions in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dimensions {
    pub width: u32,
    pub height: u32,
}

impl Dimensions {
    /// Construct dimensions; the grid generators reject zero-width/zero-height
    /// values with [`GridError::ZeroDimension`].
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// Returns `true` if either dimension is zero.
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// An axis-aligned ROI in output-canvas continuous coordinates.
///
/// The rectangle covers `[x, x + width] x [y, y + height]` in the same
/// pixel-center coordinate space as the output canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Roi {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Roi {
    /// Construct an ROI from continuous canvas coordinates.
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Construct an ROI from integer canvas pixel bounds.
    pub fn from_pixels(x: u32, y: u32, width: u32, height: u32) -> Result<Self, GridError> {
        if width == 0 || height == 0 {
            return Err(GridError::InvalidRoi);
        }
        Ok(Self {
            x: x as f64,
            y: y as f64,
            width: width as f64,
            height: height as f64,
        })
    }

    /// Validate that the ROI is finite, has positive size, and lies inside the
    /// output canvas.
    pub fn validate(&self, output: Dimensions) -> Result<(), GridError> {
        if !(self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite())
        {
            return Err(GridError::InvalidRoi);
        }
        if !(self.width > 0.0 && self.height > 0.0) {
            return Err(GridError::InvalidRoi);
        }
        let x1 = self.x + self.width;
        let y1 = self.y + self.height;
        if !x1.is_finite() || !y1.is_finite() {
            return Err(GridError::InvalidRoi);
        }
        const TOL: f64 = 1e-9;
        let out_w = output.width as f64;
        let out_h = output.height as f64;
        if self.x < -TOL || self.y < -TOL || x1 > out_w + TOL || y1 > out_h + TOL {
            return Err(GridError::RoiOutOfBounds);
        }
        Ok(())
    }
}

/// Typed sampling-grid errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridError {
    /// A source, output, or ROI-output dimension is zero.
    ZeroDimension,
    /// The output pixel or float element count overflows `usize`.
    DimensionOverflow,
    /// The ROI has non-finite or non-positive size.
    InvalidRoi,
    /// The ROI extends outside the output canvas.
    RoiOutOfBounds,
    /// A sample landed on the homography's vanishing line.
    PointAtInfinity,
    /// A projected coordinate is not representable as a finite `f32`.
    NonFiniteCoordinate,
}

impl fmt::Display for GridError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::ZeroDimension => "grid dimension is zero",
            Self::DimensionOverflow => "grid pixel count overflows usize",
            Self::InvalidRoi => "ROI has non-finite or non-positive size",
            Self::RoiOutOfBounds => "ROI lies outside the output canvas",
            Self::PointAtInfinity => "sample maps to infinity under homography",
            Self::NonFiniteCoordinate => "projected coordinate is not a finite f32",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for GridError {}

/// Tensor shape metadata for a sampling grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridShape {
    pub batch: usize,
    pub height: usize,
    pub width: usize,
    pub channels: usize,
}

impl GridShape {
    /// Shape for an `H x W` grid of `(x, y)` pairs.
    pub const fn new(width: u32, height: u32) -> Self {
        Self {
            batch: 1,
            height: height as usize,
            width: width as usize,
            channels: 2,
        }
    }

    /// Shape as `[1, H, W, 2]` for Core ML MIL `resample` coordinates.
    pub const fn as_array(&self) -> [usize; 4] {
        [self.batch, self.height, self.width, self.channels]
    }
}

/// An interleaved `[x, y]` f32 sampling grid with contiguous rows.
#[derive(Debug, Clone, PartialEq)]
pub struct SamplingGrid {
    data: Vec<[f32; 2]>,
    width: u32,
    height: u32,
    source: Dimensions,
}

impl SamplingGrid {
    /// Grid pixels as `[x, y]` pairs in row-major order.
    pub fn data(&self) -> &[[f32; 2]] {
        &self.data
    }

    /// Zero-copy view as interleaved `[x0, y0, x1, y1, ...]` f32 values.
    pub fn f32_slice(&self) -> &[f32] {
        // SAFETY: `[f32; 2]` has size 8 and alignment 4 with no padding, so a
        // slice of `N` `[f32; 2]` values is layout-identical to `2 * N` f32s.
        unsafe { core::slice::from_raw_parts(self.data.as_ptr() as *const f32, self.data.len() * 2) }
    }

    /// Tensor shape metadata `[1, H, W, 2]`.
    pub fn shape(&self) -> GridShape {
        GridShape::new(self.width, self.height)
    }

    /// Grid width in output pixels.
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Grid height in output pixels.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Source frame dimensions the grid coordinates refer to.
    pub const fn source_dimensions(&self) -> Dimensions {
        self.source
    }

    /// Number of output pixels.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Returns `true` if the grid contains no pixels (never produced by the
    /// generators, which reject zero dimensions).
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// One contiguous output row.
    ///
    /// # Panics
    ///
    /// Panics if `v >= self.height()`.
    pub fn row(&self, v: u32) -> &[[f32; 2]] {
        let w = self.width as usize;
        let start = v as usize * w;
        &self.data[start..start + w]
    }

    /// Fetch the grid coordinate for output pixel `(u, v)`.
    pub fn get(&self, u: u32, v: u32) -> Option<[f32; 2]> {
        if u >= self.width || v >= self.height {
            return None;
        }
        Some(self.data[v as usize * self.width as usize + u as usize])
    }
}

const _: () = assert!(core::mem::size_of::<[f32; 2]>() == core::mem::size_of::<f32>() * 2);

fn validate_dims(d: Dimensions) -> Result<(), GridError> {
    if d.width == 0 || d.height == 0 {
        Err(GridError::ZeroDimension)
    } else {
        Ok(())
    }
}

fn pixel_count(d: Dimensions) -> Result<usize, GridError> {
    validate_dims(d)?;
    let count = (d.width as usize)
        .checked_mul(d.height as usize)
        .ok_or(GridError::DimensionOverflow)?;
    count.checked_mul(2).ok_or(GridError::DimensionOverflow)?;
    Ok(count)
}

/// Generate a full-canvas sampling grid mapping output pixels to source
/// coordinates through `output_to_source`.
///
/// Output pixel `(u, v)` uses pixel-center output coordinate
/// `(u + 0.5, v + 0.5)` and stores the projected source coordinate as an
/// interleaved `[f32; 2]` pair.
pub fn generate_grid(
    source: Dimensions,
    output: Dimensions,
    output_to_source: &Homography,
) -> Result<SamplingGrid, GridError> {
    validate_dims(source)?;
    let count = pixel_count(output)?;
    let mut grid = SamplingGrid {
        data: vec![[0.0f32; 2]; count],
        width: output.width,
        height: output.height,
        source,
    };
    fill_projected(
        &mut grid.data,
        output.width,
        output.height,
        0.5,
        0.5,
        1.0,
        1.0,
        output_to_source,
    )?;
    Ok(grid)
}

/// Generate a sampling grid for an ROI of the output canvas at an arbitrary
/// `roi_output` resolution.
///
/// ROI output pixel `(i, j)` samples canvas coordinate
/// `(roi.x + (i + 0.5) * roi.width / roi_w, roi.y + (j + 0.5) * roi.height / roi_h)`
/// mapped to source coordinates through `output_to_source`. The returned grid
/// has dimensions `roi_output` and shape `[1, roi_h, roi_w, 2]`.
pub fn generate_roi_grid(
    source: Dimensions,
    output: Dimensions,
    output_to_source: &Homography,
    roi: Roi,
    roi_output: Dimensions,
) -> Result<SamplingGrid, GridError> {
    validate_dims(source)?;
    validate_dims(output)?;
    validate_dims(roi_output)?;
    roi.validate(output)?;
    let count = pixel_count(roi_output)?;
    let roi_w = roi_output.width as f64;
    let roi_h = roi_output.height as f64;
    let step_x = roi.width / roi_w;
    let step_y = roi.height / roi_h;
    let x0 = roi.x + 0.5 * step_x;
    let y0 = roi.y + 0.5 * step_y;
    let mut grid = SamplingGrid {
        data: vec![[0.0f32; 2]; count],
        width: roi_output.width,
        height: roi_output.height,
        source,
    };
    fill_projected(
        &mut grid.data,
        roi_output.width,
        roi_output.height,
        x0,
        y0,
        step_x,
        step_y,
        output_to_source,
    )?;
    Ok(grid)
}

#[allow(clippy::too_many_arguments)]
fn fill_projected(
    data: &mut [[f32; 2]],
    width: u32,
    height: u32,
    x0: f64,
    y0: f64,
    dx: f64,
    dy: f64,
    h: &Homography,
) -> Result<(), GridError> {
    let m = h.matrix();
    let (h0, h1, h2) = (m[0], m[1], m[2]);
    let (h3, h4, h5) = (m[3], m[4], m[5]);
    let (h6, h7, h8) = (m[6], m[7], m[8]);
    let w = width as usize;
    let f32_max = f32::MAX as f64;

    for v in 0..height as usize {
        let cy = y0 + v as f64 * dy;
        let bx = h1 * cy + h2;
        let by = h4 * cy + h5;
        let bw = h7 * cy + h8;
        let row = &mut data[v * w..(v + 1) * w];
        for (u, cell) in row.iter_mut().enumerate() {
            let cx = x0 + u as f64 * dx;
            let nx = h0 * cx + bx;
            let ny = h3 * cx + by;
            let nw = h6 * cx + bw;
            if nw == 0.0 || !nw.is_finite() {
                return Err(GridError::PointAtInfinity);
            }
            let sx = nx / nw;
            let sy = ny / nw;
            if !sx.is_finite() || !sy.is_finite() || sx.abs() > f32_max || sy.abs() > f32_max {
                return Err(GridError::NonFiniteCoordinate);
            }
            *cell = [sx as f32, sy as f32];
        }
    }
    Ok(())
}
