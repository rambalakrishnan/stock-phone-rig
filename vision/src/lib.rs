//! Screen-geometry math and sampling-grid generation for the optical/HID rig.
//!
//! Pure `std` Rust with no platform or third-party dependencies.
//!
//! # Coordinate conventions
//!
//! * Continuous pixel coordinates put the center of pixel `(u, v)` at
//!   `(u + 0.5, v + 0.5)`; a `W x H` frame covers `[0, W] x [0, H]`.
//! * [`Quad`] corners are ordered `TL, TR, BR, BL` in image coordinates
//!   (`x` right, `y` down), which has positive signed area.
//! * [`Homography`] stores a row-major `3x3` projective matrix acting on
//!   continuous coordinates.
//! * [`SamplingGrid`] stores one interleaved `[x, y]` `f32` pair per output
//!   pixel in row-major order (rows top-to-bottom, contiguous), matching the
//!   Core ML MIL `resample` coordinate tensor shape `[1, H, W, 2]`.
//!   Grid coordinates are source-frame continuous pixel coordinates in the
//!   same pixel-center convention.

mod geom;
mod grid;

pub use geom::{GeometryError, Homography, Point2, Quad};
pub use grid::{
    generate_grid, generate_roi_grid, Dimensions, GridError, GridShape, Roi, SamplingGrid,
};
