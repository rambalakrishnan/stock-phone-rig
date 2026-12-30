//! Pure helper functions for the Asahi capture backend and tests.

/// Convert a single-planar NV12 frame to packed RGB24 for debug snapshots.
///
/// Supports an explicit Y/UV stride (bytes per line). Uses BT.709 limited-range
/// approximation; this is for inspection, not colour-critical work.
pub fn nv12_to_rgb24(
    data: &[u8],
    width: usize,
    height: usize,
    y_stride: usize,
    uv_stride: usize,
) -> Vec<u8> {
    let uv_plane = y_stride * height;
    let needed_uv = uv_plane + uv_stride * (height / 2);
    assert!(data.len() >= needed_uv, "NV12 buffer too small");
    let mut out = Vec::with_capacity(width * height * 3);
    for row in 0..height {
        let y_row = row * y_stride;
        let uv_row = uv_plane + (row / 2) * uv_stride;
        for x in 0..width {
            let y = data[y_row + x] as i32;
            let uv_x = (x / 2) * 2;
            let u = data[uv_row + uv_x] as i32;
            let v = data[uv_row + uv_x + 1] as i32;
            let y_scaled = ((y - 16).max(0) * 298 + 128) >> 8;
            let cr = v - 128;
            let cb = u - 128;
            let r = (y_scaled + ((409 * cr + 128) >> 8)).clamp(0, 255) as u8;
            let g = (y_scaled - ((100 * cb + 208 * cr + 128) >> 8)).clamp(0, 255) as u8;
            let b = (y_scaled + ((516 * cb + 128) >> 8)).clamp(0, 255) as u8;
            out.push(r);
            out.push(g);
            out.push(b);
        }
    }
    out
}

/// Compute mean/min/max luma from the NV12 Y plane.
pub fn nv12_luma_stats(data: &[u8], width: usize, height: usize, y_stride: usize) -> (f64, u8, u8) {
    let needed = y_stride * height;
    assert!(data.len() >= needed, "NV12 Y plane too small");
    let mut sum = 0u64;
    let mut min = 255u8;
    let mut max = 0u8;
    for row in 0..height {
        let start = row * y_stride;
        for &y in &data[start..start + width] {
            sum += y as u64;
            min = min.min(y);
            max = max.max(y);
        }
    }
    let mean = sum as f64 / (width * height) as f64;
    (mean, min, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_tiny_nv12_frame_to_rgb() {
        // 2x2 black-ish/white-ish NV12 with one U/V pair.
        let data = [16, 235, 16, 235, 128, 128];
        let rgb = nv12_to_rgb24(&data, 2, 2, 2, 2);
        assert_eq!(rgb.len(), 12);
        assert_eq!(&rgb[0..3], &[0, 0, 0]);
        assert_eq!(&rgb[3..6], &[255, 255, 255]);
        assert_eq!(&rgb[6..9], &[0, 0, 0]);
        assert_eq!(&rgb[9..12], &[255, 255, 255]);
    }

    #[test]
    fn computes_luma_stats() {
        let data = [16, 235, 16, 235, 128, 128];
        let (mean, min, max) = nv12_luma_stats(&data, 2, 2, 2);
        assert_eq!(min, 16);
        assert_eq!(max, 235);
        assert!((mean - 125.5).abs() < 1e-9);
    }
}
