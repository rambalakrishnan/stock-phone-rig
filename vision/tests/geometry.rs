use std::f64::consts::FRAC_PI_6;

use vision::{GeometryError, Homography, Point2, Quad};

fn p(x: f64, y: f64) -> Point2 {
    Point2::new(x, y)
}

fn assert_close(actual: f64, expected: f64, tol: f64) {
    assert!(
        (actual - expected).abs() <= tol,
        "expected {expected}, got {actual} (tol {tol})"
    );
}

fn assert_point_close(actual: Point2, expected: Point2, tol: f64) {
    assert_close(actual.x, expected.x, tol);
    assert_close(actual.y, expected.y, tol);
}

fn assert_projective_eq(actual: &[f64; 9], expected: &[f64; 9], tol: f64) {
    let idx = (0..9)
        .max_by(|&i, &j| expected[i].abs().total_cmp(&expected[j].abs()))
        .unwrap();
    assert!(expected[idx].abs() > 0.0);
    let scale = actual[idx] / expected[idx];
    assert!(scale.is_finite() && scale != 0.0);
    for i in 0..9 {
        assert_close(actual[i], scale * expected[i], tol);
    }
}

fn square() -> Quad {
    Quad::new([p(0.0, 0.0), p(1.0, 0.0), p(1.0, 1.0), p(0.0, 1.0)])
}

#[test]
fn identity_homography_projects_and_inverts() {
    let h = Homography::identity();
    assert_eq!(
        *h.matrix(),
        [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
    );
    let point = p(3.25, -7.5);
    assert_point_close(h.project(point).unwrap(), point, 1e-12);
    let inv = h.inverse().unwrap();
    assert_projective_eq(inv.matrix(), h.matrix(), 1e-12);

    let q = square();
    let solved = Homography::from_quads(&q, &q).unwrap();
    assert_projective_eq(solved.matrix(), h.matrix(), 1e-9);
    for corner in q.corners {
        assert_point_close(solved.project(corner).unwrap(), corner, 1e-9);
    }
}

#[test]
fn translation_scale_and_rotation() {
    let translation =
        Homography::from_matrix([1.0, 0.0, 10.0, 0.0, 1.0, -5.0, 0.0, 0.0, 1.0]).unwrap();
    let src = p(1.0, 2.0);
    let dst = translation.project(src).unwrap();
    assert_point_close(dst, p(11.0, -3.0), 1e-12);
    assert_point_close(
        translation.inverse().unwrap().project(dst).unwrap(),
        src,
        1e-12,
    );

    let scale =
        Homography::from_matrix([2.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 1.0]).unwrap();
    let dst = scale.project(p(3.0, 4.0)).unwrap();
    assert_point_close(dst, p(6.0, 2.0), 1e-12);
    assert_point_close(scale.inverse().unwrap().project(dst).unwrap(), p(3.0, 4.0), 1e-12);

    // 90 degree rotation: (x, y) -> (-y, x).
    let rotation =
        Homography::from_matrix([0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]).unwrap();
    let dst = rotation.project(p(1.0, 2.0)).unwrap();
    assert_point_close(dst, p(-2.0, 1.0), 1e-12);
    assert_point_close(rotation.inverse().unwrap().project(dst).unwrap(), p(1.0, 2.0), 1e-12);

    // DLT of a rotated + non-uniformly scaled + translated square.
    let theta = FRAC_PI_6;
    let (c, s) = (theta.cos(), theta.sin());
    let src_quad = square();
    let xf = |q: Point2| {
        Point2::new(
            5.0 + 2.0 * (c * q.x - s * q.y),
            3.0 + 4.0 * (s * q.x + c * q.y),
        )
    };
    let dst_quad = Quad::new(src_quad.corners.map(xf));
    let h = Homography::from_quads(&src_quad, &dst_quad).unwrap();
    let inv = h.inverse().unwrap();
    for corner in src_quad.corners {
        let mapped = h.project(corner).unwrap();
        assert_point_close(mapped, xf(corner), 1e-8);
        assert_point_close(inv.project(mapped).unwrap(), corner, 1e-8);
    }
    let center = p(0.5, 0.5);
    let mapped = h.project(center).unwrap();
    assert_point_close(mapped, xf(center), 1e-8);
    assert_point_close(inv.project(mapped).unwrap(), center, 1e-8);
}

#[test]
fn perspective_roundtrip() {
    let src_quad = Quad::new([
        p(120.0, 80.0),
        p(900.0, 120.0),
        p(980.0, 620.0),
        p(150.0, 700.0),
    ]);
    let out_quad = Quad::new([
        p(0.0, 0.0),
        p(1920.0, 0.0),
        p(1920.0, 1080.0),
        p(0.0, 1080.0),
    ]);
    src_quad.validate().unwrap();
    out_quad.validate().unwrap();

    let out_to_src = Homography::from_quads(&out_quad, &src_quad).unwrap();
    let m = out_to_src.matrix();
    assert!(
        m[6].abs() + m[7].abs() > 1e-6,
        "expected a projective, not affine, homography"
    );

    for i in 0..4 {
        assert_point_close(
            out_to_src.project(out_quad.corners[i]).unwrap(),
            src_quad.corners[i],
            1e-8,
        );
    }

    let src_to_out = out_to_src.inverse().unwrap();
    for i in 0..4 {
        assert_point_close(
            src_to_out.project(src_quad.corners[i]).unwrap(),
            out_quad.corners[i],
            1e-6,
        );
    }

    let interior_out = p(960.0, 540.0);
    let interior_src = out_to_src.project(interior_out).unwrap();
    assert!(
        interior_src.x > 150.0
            && interior_src.x < 980.0
            && interior_src.y > 80.0
            && interior_src.y < 700.0
    );
    assert_point_close(
        src_to_out.project(interior_src).unwrap(),
        interior_out,
        1e-6,
    );

    for &(u, v) in &[
        (0.5, 0.5),
        (1919.5, 0.5),
        (1919.5, 1079.5),
        (0.5, 1079.5),
        (300.25, 777.75),
    ] {
        let out_pt = p(u, v);
        let src_pt = out_to_src.project(out_pt).unwrap();
        let back = src_to_out.project(src_pt).unwrap();
        assert_point_close(back, out_pt, 1e-6);
    }

    let direct = Homography::from_quads(&src_quad, &out_quad).unwrap();
    assert_projective_eq(direct.matrix(), src_to_out.matrix(), 1e-7);
}

#[test]
fn known_dlt_example() {
    let src = square();
    // Unit square -> trapezoid: (0,0)->(0,0), (1,0)->(2,0),
    // (1,1)->(1,1), (0,1)->(0,1).
    let dst = Quad::new([p(0.0, 0.0), p(2.0, 0.0), p(1.0, 1.0), p(0.0, 1.0)]);
    dst.validate().unwrap();

    let h = Homography::from_quads(&src, &dst).unwrap();
    let expected = [2.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 1.0, 1.0];
    assert_projective_eq(h.matrix(), &expected, 1e-9);

    let check = |x: f64, y: f64, ex: f64, ey: f64| {
        assert_point_close(h.project(p(x, y)).unwrap(), p(ex, ey), 1e-9);
    };
    check(0.0, 0.0, 0.0, 0.0);
    check(1.0, 0.0, 2.0, 0.0);
    check(1.0, 1.0, 1.0, 1.0);
    check(0.0, 1.0, 0.0, 1.0);
    check(0.25, 0.5, 1.0 / 3.0, 2.0 / 3.0);

    let inv = h.inverse().unwrap();
    assert_point_close(inv.project(p(2.0, 0.0)).unwrap(), p(1.0, 0.0), 1e-9);
    assert_point_close(inv.project(p(1.0, 1.0)).unwrap(), p(1.0, 1.0), 1e-9);
}

#[test]
fn quad_rejections() {
    let nan_quad = Quad::new([
        p(f64::NAN, 0.0),
        p(1.0, 0.0),
        p(1.0, 1.0),
        p(0.0, 1.0),
    ]);
    assert_eq!(nan_quad.validate(), Err(GeometryError::NonFinite));

    let inf_quad = Quad::new([
        p(0.0, 0.0),
        p(f64::INFINITY, 0.0),
        p(1.0, 1.0),
        p(0.0, 1.0),
    ]);
    assert_eq!(inf_quad.validate(), Err(GeometryError::NonFinite));

    assert_eq!(square().validate(), Ok(()));
    assert_close(square().signed_area(), 1.0, 1e-12);

    let reversed = Quad::new([p(0.0, 0.0), p(0.0, 1.0), p(1.0, 1.0), p(1.0, 0.0)]);
    assert_eq!(reversed.validate(), Err(GeometryError::WrongWinding));
    assert_close(reversed.signed_area(), -1.0, 1e-12);

    let concave = Quad::new([p(0.0, 0.0), p(2.0, 0.0), p(0.5, 0.5), p(0.0, 2.0)]);
    assert_eq!(concave.validate(), Err(GeometryError::NonConvex));

    let collinear = Quad::new([p(0.0, 0.0), p(1.0, 0.0), p(2.0, 0.0), p(3.0, 0.0)]);
    assert_eq!(collinear.validate(), Err(GeometryError::Degenerate));

    let duplicate = Quad::new([p(0.0, 0.0), p(1.0, 0.0), p(1.0, 0.0), p(0.0, 1.0)]);
    assert_eq!(duplicate.validate(), Err(GeometryError::Degenerate));

    let edge_point = Quad::new([p(0.0, 0.0), p(1.0, 0.0), p(2.0, 0.0), p(0.0, 1.0)]);
    assert_eq!(edge_point.validate(), Err(GeometryError::Degenerate));
}

#[test]
fn homography_rejections() {
    let q = square();
    let reversed = Quad::new([p(0.0, 0.0), p(0.0, 1.0), p(1.0, 1.0), p(1.0, 0.0)]);
    assert_eq!(
        Homography::from_quads(&q, &reversed).err(),
        Some(GeometryError::WrongWinding)
    );
    let concave = Quad::new([p(0.0, 0.0), p(2.0, 0.0), p(0.5, 0.5), p(0.0, 2.0)]);
    assert_eq!(
        Homography::from_quads(&concave, &q).err(),
        Some(GeometryError::NonConvex)
    );
    let collinear = Quad::new([p(0.0, 0.0), p(1.0, 0.0), p(2.0, 0.0), p(3.0, 0.0)]);
    assert_eq!(
        Homography::from_corners([p(0.0, 0.0); 4], collinear.corners).err(),
        Some(GeometryError::Degenerate)
    );

    assert_eq!(
        Homography::from_matrix([f64::NAN, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]).err(),
        Some(GeometryError::NonFinite)
    );
    assert_eq!(
        Homography::from_matrix([f64::INFINITY, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]).err(),
        Some(GeometryError::NonFinite)
    );
    assert_eq!(
        Homography::from_matrix([0.0; 9]).err(),
        Some(GeometryError::NonInvertible)
    );
    assert_eq!(
        Homography::from_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0]).err(),
        Some(GeometryError::NonInvertible)
    );
    assert_eq!(
        Homography::from_matrix([1.0, 2.0, 3.0, 2.0, 4.0, 6.0, 0.0, 0.0, 1.0]).err(),
        Some(GeometryError::NonInvertible)
    );

    // Vanishing line crosses the first sample point (0.5, 0.5).
    let vanishing =
        Homography::from_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.5]).unwrap();
    assert_eq!(
        vanishing.project(p(0.5, 0.5)),
        Err(GeometryError::PointAtInfinity)
    );
    assert_eq!(
        vanishing.project(p(f64::NAN, 0.0)),
        Err(GeometryError::NonFinite)
    );
    assert_point_close(vanishing.project(p(1.5, 0.5)).unwrap(), p(-1.5, -0.5), 1e-12);
}
