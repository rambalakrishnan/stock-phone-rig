use vision::{
    generate_grid, generate_roi_grid, Dimensions, GridError, Homography, Point2, Quad, Roi,
    SamplingGrid,
};

fn dims(w: u32, h: u32) -> Dimensions {
    Dimensions::new(w, h)
}

fn p(x: f64, y: f64) -> Point2 {
    Point2::new(x, y)
}

fn assert_close(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() <= 1e-5,
        "expected {expected}, got {actual}"
    );
}

fn assert_pixel_close(g: &SamplingGrid, u: u32, v: u32, x: f32, y: f32) {
    let got = g.get(u, v).unwrap();
    assert_close(got[0], x);
    assert_close(got[1], y);
}

#[test]
fn identity_grid_pixel_centers_and_layout() {
    let g = generate_grid(dims(1920, 1080), dims(5, 5), &Homography::identity()).unwrap();
    assert_eq!(g.len(), 25);
    assert!(!g.is_empty());
    assert_eq!(g.width(), 5);
    assert_eq!(g.height(), 5);
    assert_eq!(g.source_dimensions(), dims(1920, 1080));

    let shape = g.shape();
    assert_eq!(shape.batch, 1);
    assert_eq!(shape.height, 5);
    assert_eq!(shape.width, 5);
    assert_eq!(shape.channels, 2);
    assert_eq!(shape.as_array(), [1, 5, 5, 2]);

    // Corners and center in pixel-center coordinates.
    assert_pixel_close(&g, 0, 0, 0.5, 0.5);
    assert_pixel_close(&g, 4, 0, 4.5, 0.5);
    assert_pixel_close(&g, 0, 4, 0.5, 4.5);
    assert_pixel_close(&g, 4, 4, 4.5, 4.5);
    assert_pixel_close(&g, 2, 2, 2.5, 2.5);

    for v in 0..5u32 {
        for u in 0..5u32 {
            assert_pixel_close(&g, u, v, u as f32 + 0.5, v as f32 + 0.5);
        }
    }

    // Rows are contiguous and stored top-to-bottom.
    assert_eq!(g.row(1).len(), 5);
    assert_eq!(g.row(1)[0], [0.5, 1.5]);
    assert_eq!(g.row(4)[4], [4.5, 4.5]);
    assert_eq!(g.row(1), &g.data()[5..10]);
    assert_eq!(g.get(0, 0), Some([0.5, 0.5]));
    assert_eq!(g.get(2, 2), Some([2.5, 2.5]));
    assert_eq!(g.get(5, 0), None);
    assert_eq!(g.get(0, 5), None);

    // Interleaved [x, y, x, y, ...] f32 layout.
    let slice = g.f32_slice();
    assert_eq!(slice.len(), 50);
    for (i, px) in g.data().iter().enumerate() {
        assert_eq!(slice[2 * i], px[0]);
        assert_eq!(slice[2 * i + 1], px[1]);
    }
    assert_eq!(
        slice[0..8],
        [0.5f32, 0.5, 1.5, 0.5, 2.5, 0.5, 3.5, 0.5][..]
    );
}

#[test]
fn grid_matches_homography_projection() {
    let affine =
        Homography::from_matrix([2.0, 0.0, 10.0, 0.0, 0.5, -4.0, 0.0, 0.0, 1.0]).unwrap();
    let g = generate_grid(dims(640, 480), dims(4, 3), &affine).unwrap();
    assert_eq!(g.shape().as_array(), [1, 3, 4, 2]);
    assert_eq!(g.get(0, 0), Some([11.0, -3.75]));
    assert_eq!(g.get(3, 2), Some([17.0, -2.75]));
    for v in 0..3u32 {
        for u in 0..4u32 {
            let expected = affine
                .project(p(u as f64 + 0.5, v as f64 + 0.5))
                .unwrap();
            let got = g.get(u, v).unwrap();
            assert_close(got[0], expected.x as f32);
            assert_close(got[1], expected.y as f32);
        }
    }

    // Perspective warp from a rectified canvas to a camera-view trapezoid.
    let canvas_quad = Quad::new([p(0.0, 0.0), p(160.0, 0.0), p(160.0, 90.0), p(0.0, 90.0)]);
    let camera_quad = Quad::new([
        p(100.0, 50.0),
        p(700.0, 90.0),
        p(800.0, 500.0),
        p(140.0, 540.0),
    ]);
    let persp = Homography::from_quads(&canvas_quad, &camera_quad).unwrap();
    let g2 = generate_grid(dims(1080, 1920), dims(160, 90), &persp).unwrap();
    assert_eq!(g2.shape().as_array(), [1, 90, 160, 2]);
    for v in [0u32, 1, 45, 88, 89] {
        for u in [0u32, 1, 80, 158, 159] {
            let expected = persp
                .project(p(u as f64 + 0.5, v as f64 + 0.5))
                .unwrap();
            let got = g2.get(u, v).unwrap();
            assert_close(got[0], expected.x as f32);
            assert_close(got[1], expected.y as f32);
        }
    }
    // The four canvas corner pixel centers land inside the mapped trapezoid.
    assert_pixel_close(
        &g2,
        0,
        0,
        persp.project(p(0.5, 0.5)).unwrap().x as f32,
        persp.project(p(0.5, 0.5)).unwrap().y as f32,
    );
    assert_pixel_close(
        &g2,
        159,
        89,
        persp.project(p(159.5, 89.5)).unwrap().x as f32,
        persp.project(p(159.5, 89.5)).unwrap().y as f32,
    );
}

#[test]
fn roi_grid_mapping() {
    let identity = Homography::identity();
    let canvas = dims(10, 8);
    let src = dims(100, 100);

    // 2x upsampled ROI covering canvas [2, 6] x [1, 4].
    let roi = Roi::new(2.0, 1.0, 4.0, 3.0);
    let g = generate_roi_grid(src, canvas, &identity, roi, dims(8, 6)).unwrap();
    assert_eq!(g.shape().as_array(), [1, 6, 8, 2]);
    assert_eq!(g.source_dimensions(), src);
    assert_eq!(g.len(), 48);

    assert_pixel_close(&g, 0, 0, 2.25, 1.25);
    assert_pixel_close(&g, 7, 5, 5.75, 3.75);
    assert_pixel_close(&g, 3, 2, 3.75, 2.25);
    for v in 0..6u32 {
        for u in 0..8u32 {
            let cx = 2.0 + (u as f64 + 0.5) * 0.5;
            let cy = 1.0 + (v as f64 + 0.5) * 0.5;
            let got = g.get(u, v).unwrap();
            assert_close(got[0], cx as f32);
            assert_close(got[1], cy as f32);
        }
    }

    // Pixel-aligned 1:1 ROI matches the corresponding full-grid cells exactly.
    let full = generate_grid(src, canvas, &identity).unwrap();
    let g_roi = generate_roi_grid(
        src,
        canvas,
        &identity,
        Roi::from_pixels(2, 1, 4, 3).unwrap(),
        dims(4, 3),
    )
    .unwrap();
    assert_eq!(g_roi.shape().as_array(), [1, 3, 4, 2]);
    assert_pixel_close(&g_roi, 0, 0, 2.5, 1.5);
    for v in 0..3u32 {
        for u in 0..4u32 {
            assert_eq!(g_roi.get(u, v), full.get(u + 2, v + 1));
        }
    }

    // ROI through a perspective homography at arbitrary output size.
    let persp =
        Homography::from_matrix([1.2, 0.1, 3.0, -0.05, 0.9, 2.0, 0.002, -0.001, 1.0]).unwrap();
    let roi2 = Roi::new(1.5, 0.5, 5.0, 4.0);
    let g2 = generate_roi_grid(dims(640, 480), canvas, &persp, roi2, dims(7, 5)).unwrap();
    assert_eq!(g2.shape().as_array(), [1, 5, 7, 2]);
    for v in 0..5u32 {
        for u in 0..7u32 {
            let cx = roi2.x + (u as f64 + 0.5) * (roi2.width / 7.0);
            let cy = roi2.y + (v as f64 + 0.5) * (roi2.height / 5.0);
            let expected = persp.project(p(cx, cy)).unwrap();
            let got = g2.get(u, v).unwrap();
            assert_close(got[0], expected.x as f32);
            assert_close(got[1], expected.y as f32);
        }
    }
}

#[test]
fn grid_errors() {
    let identity = Homography::identity();
    let canvas = dims(10, 10);

    assert_eq!(
        generate_grid(dims(0, 10), dims(2, 2), &identity).err(),
        Some(GridError::ZeroDimension)
    );
    assert_eq!(
        generate_grid(dims(10, 10), dims(2, 0), &identity).err(),
        Some(GridError::ZeroDimension)
    );
    assert_eq!(
        generate_grid(dims(10, 10), dims(u32::MAX, u32::MAX), &identity).err(),
        Some(GridError::DimensionOverflow)
    );

    let roi = Roi::new(1.0, 1.0, 2.0, 2.0);
    assert_eq!(
        generate_roi_grid(dims(10, 10), canvas, &identity, roi, dims(0, 2)).err(),
        Some(GridError::ZeroDimension)
    );
    assert_eq!(
        generate_roi_grid(dims(10, 10), canvas, &identity, Roi::new(1.0, 1.0, 0.0, 2.0), dims(2, 2))
            .err(),
        Some(GridError::InvalidRoi)
    );
    assert_eq!(
        generate_roi_grid(
            dims(10, 10),
            canvas,
            &identity,
            Roi::new(1.0, 1.0, -1.0, 2.0),
            dims(2, 2)
        )
        .err(),
        Some(GridError::InvalidRoi)
    );
    assert_eq!(
        generate_roi_grid(
            dims(10, 10),
            canvas,
            &identity,
            Roi::new(f64::NAN, 1.0, 2.0, 2.0),
            dims(2, 2)
        )
        .err(),
        Some(GridError::InvalidRoi)
    );
    assert_eq!(
        generate_roi_grid(
            dims(10, 10),
            canvas,
            &identity,
            Roi::new(8.0, 1.0, 3.0, 2.0),
            dims(2, 2)
        )
        .err(),
        Some(GridError::RoiOutOfBounds)
    );
    assert_eq!(
        generate_roi_grid(
            dims(10, 10),
            canvas,
            &identity,
            Roi::new(-0.5, 1.0, 2.0, 2.0),
            dims(2, 2)
        )
        .err(),
        Some(GridError::RoiOutOfBounds)
    );
    assert_eq!(
        Roi::from_pixels(0, 0, 0, 5).err(),
        Some(GridError::InvalidRoi)
    );

    // Exact canvas edges are allowed.
    assert!(generate_roi_grid(
        dims(10, 10),
        canvas,
        &identity,
        Roi::new(0.0, 0.0, 10.0, 10.0),
        dims(4, 4)
    )
    .is_ok());

    // Vanishing line crosses the first sample point (0.5, 0.5).
    let vanishing =
        Homography::from_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.5]).unwrap();
    assert_eq!(
        generate_grid(dims(10, 10), dims(2, 2), &vanishing).err(),
        Some(GridError::PointAtInfinity)
    );

    // Projected source coordinate exceeds f32::MAX.
    let huge =
        Homography::from_matrix([1e40, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]).unwrap();
    assert_eq!(
        generate_grid(dims(10, 10), dims(2, 2), &huge).err(),
        Some(GridError::NonFiniteCoordinate)
    );
}
