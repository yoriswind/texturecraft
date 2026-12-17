//! Path tool geometry: a smooth curve through control points and the antialiased coverage of
//! a closed curve (lasso fill). Works in any 2D space (screen pixels or texels), and the curve
//! also in 3D (world units, along the surface).

use std::ops::{Add, Mul, Sub};

use texturecraft_geom::glam::{Vec2, Vec3};

mod curve_handles;
mod curve_sample;
mod dab_scales;
mod mesh_snap;
mod point_transform;
mod up_axis;
pub use curve_handles::CurveHandles;
pub use curve_sample::CurveSample;
pub use dab_scales::DabScales;
pub use mesh_snap::MeshSnap;
pub use point_transform::transform_point;
pub use up_axis::UpAxis;

/// Most samples per curve segment.
pub const MAX_SEGMENT_SAMPLES: f32 = 1024.0;
/// A cubic Bézier's first control offset is one third of the Catmull–Rom endpoint derivative.
const AUTOMATIC_HANDLE_SCALE: f32 = 1.0 / 6.0;

/// A Catmull-Rom spline through `points`, sampled about every `step` units, starting on the first point (closed curves end there too)
pub fn spline(points: &[Vec2], closed: bool, step: f32) -> Vec<Vec2> {
    spline_with_corners(points, &[], closed, step)
}

/// [`spline`] with corner points: the curve turns sharply at a point whose entry in `corners` is true (a missing entry is smooth).
/// Each run between corners is its own Catmull-Rom spline ending on the corners, so two adjacent corners give a straight segment.
pub fn spline_with_corners(points: &[Vec2], corners: &[bool], closed: bool, step: f32) -> Vec<Vec2> {
    let mut out: Vec<Vec2> = points.first().copied().into_iter().collect();
    for segment in spline_segments_stream(points, corners, closed, step) {
        out.extend(segment);
    }
    out
}

/// [`spline`]'s samples per segment: segment `s` holds those after point `s`, up to and including the next point
pub fn spline_segments(points: &[Vec2], closed: bool, step: f32) -> Vec<Vec<Vec2>> {
    spline_segments_with_corners(points, &[], closed, step)
}

/// [`spline_segments`] with corner points as in [`spline_with_corners`]
pub fn spline_segments_with_corners(points: &[Vec2], corners: &[bool], closed: bool, step: f32) -> Vec<Vec<Vec2>> {
    spline_segments_stream(points, corners, closed, step).map(Iterator::collect).collect()
}

/// [`spline_segments_with_corners`] streamed one segment at a time: a segment's samples are
/// computed only when that segment's iterator is consumed, so a caller that needs just one
/// representation per segment does not build the others
pub fn spline_segments_stream<'a>(
    points: &'a [Vec2],
    corners: &'a [bool],
    closed: bool,
    step: f32,
) -> impl Iterator<Item = impl Iterator<Item = Vec2> + 'a> + 'a {
    spline_segments_with_handles(points, corners, &[], closed, step).map(|samples| samples.map(|sample| sample.position))
}

/// [`spline_segments_stream`] through points in 3D, sampled about every `step` world units
pub fn spline_segments_3d_stream<'a>(
    points: &'a [Vec3],
    corners: &'a [bool],
    closed: bool,
    step: f32,
) -> impl Iterator<Item = impl Iterator<Item = Vec3> + 'a> + 'a {
    spline_segments_3d_with_handles(points, corners, &[], closed, step).map(|samples| samples.map(|sample| sample.position))
}

/// A 2D curve with optional custom handles and the segment parameter for each sample.
pub fn spline_segments_with_handles<'a>(
    points: &'a [Vec2],
    corners: &'a [bool],
    handles: &'a [CurveHandles<Vec2>],
    closed: bool,
    step: f32,
) -> impl Iterator<Item = impl Iterator<Item = CurveSample<Vec2>> + 'a> + 'a {
    segment_samples(points, corners, handles, closed, step)
}

/// A 3D curve with optional custom handles and the segment parameter for each sample.
pub fn spline_segments_3d_with_handles<'a>(
    points: &'a [Vec3],
    corners: &'a [bool],
    handles: &'a [CurveHandles<Vec3>],
    closed: bool,
    step: f32,
) -> impl Iterator<Item = impl Iterator<Item = CurveSample<Vec3>> + 'a> + 'a {
    segment_samples(points, corners, handles, closed, step)
}

/// Suggested outgoing handle for an automatic smooth point in world or UV coordinates.
pub fn automatic_handle_offset(previous: Vec3, next: Vec3) -> Vec3 {
    (next - previous) * AUTOMATIC_HANDLE_SCALE
}

/// A curve point in any space: 2D (screen pixels, texels) or 3D (world units)
trait CurvePoint: Copy + Default + Add<Output = Self> + Sub<Output = Self> + Mul<f32, Output = Self> {
    fn length(self) -> f32;
}

impl CurvePoint for Vec2 {
    fn length(self) -> f32 {
        self.length()
    }
}

impl CurvePoint for Vec3 {
    fn length(self) -> f32 {
        self.length()
    }
}

/// Stream samples so a flat curve does not allocate and retain every segment alongside its output
fn segment_samples<'a, P: CurvePoint>(
    points: &'a [P],
    corners: &'a [bool],
    handles: &'a [CurveHandles<P>],
    closed: bool,
    step: f32,
) -> impl Iterator<Item = impl Iterator<Item = CurveSample<P>> + 'a> + 'a {
    let point_count = points.len() as isize;
    let wrap = move |index: isize| {
        if closed { index.rem_euclid(point_count) } else { index.clamp(0, point_count - 1) }
    };
    let at = move |index: isize| points.get(wrap(index) as usize).copied().unwrap_or_default();
    let corner = move |index: isize| corners.get(wrap(index) as usize).copied().unwrap_or(false);
    let smooth_handles = move |index: isize| {
        if corner(index) { CurveHandles::default() } else { handles.get(wrap(index) as usize).copied().unwrap_or_default() }
    };

    // Small meshes can need tiny world-space steps
    let step = if step.is_finite() && step > 0.0 { step } else { 1.0 };
    let segment_count = if point_count < 2 {
        0
    } else if closed {
        point_count
    } else {
        point_count - 1
    };

    (0..segment_count).map(move |index| {
        let (start, end) = (at(index), at(index + 1));

        // Duplicate the corner in place of the neighbor beyond it to end the smooth run
        let previous = if corner(index) { start } else { at(index - 1) };
        let next = if corner(index + 1) { end } else { at(index + 2) };
        let outgoing = smooth_handles(index).outgoing.filter(|offset| offset.length().is_finite());
        let incoming = smooth_handles(index + 1).incoming.filter(|offset| offset.length().is_finite());
        let straight = handles.get(wrap(index + 1) as usize).is_some_and(|handle| handle.straight_in);
        let custom = (!straight && (outgoing.is_some() || incoming.is_some())).then(|| {
            let first = start + outgoing.unwrap_or_else(|| (end - previous) * AUTOMATIC_HANDLE_SCALE);
            let second = end + incoming.unwrap_or_else(|| (start - next) * AUTOMATIC_HANDLE_SCALE);
            (first, second)
        });

        // The control polygon bounds the length even when the endpoints coincide
        let length =
            custom.map_or_else(|| (end - start).length(), |(first, second)| (first - start).length() + (second - first).length() + (end - second).length());
        let sample_count = (length / step).ceil().clamp(1.0, MAX_SEGMENT_SAMPLES) as usize;

        (1..=sample_count).map(move |sample| {
            let t = sample as f32 / sample_count as f32;
            let position = if straight {
                start + (end - start) * t
            } else if let Some((first, second)) = custom {
                let u = 1.0 - t;
                start * (u * u * u) + first * (3.0 * u * u * t) + second * (3.0 * u * t * t) + end * (t * t * t)
            } else {
                // Preserve the original evaluation and sampling when no handle overrides the segment
                let (t2, t3) = (t * t, t * t * t);
                (start * 2.0 + (end - previous) * t + (previous * 2.0 - start * 5.0 + end * 4.0 - next) * t2 + (start * 3.0 - previous - end * 3.0 + next) * t3)
                    * 0.5
            };
            CurveSample { position, t }
        })
    })
}

/// Sampled path length, excluding breaks where the curve leaves the surface.
pub fn surface_length(segments: &[Vec<Option<Vec3>>]) -> f32 {
    segments.iter().flat_map(|segment| segment.windows(2)).filter_map(|pair| Some(pair[0]?.distance(pair[1]?))).sum()
}

/// A closed polygon's coverage: 1 inside, 0 outside, a one-unit ramp across the edge.
#[derive(Clone, Debug)]
pub struct Lasso {
    poly: Vec<Vec2>,
    lo: Vec2,
    hi: Vec2,
}

impl Lasso {
    /// Fewer than three finite points cover nothing.
    pub fn new(poly: Vec<Vec2>) -> Lasso {
        let poly: Vec<Vec2> = if poly.len() >= 3 && poly.iter().all(|p| p.is_finite()) { poly } else { Vec::new() };
        let lo = poly.iter().fold(Vec2::splat(f32::MAX), |a, p| a.min(*p)) - 1.0;
        let hi = poly.iter().fold(Vec2::splat(f32::MIN), |a, p| a.max(*p)) + 1.0;
        Lasso { poly, lo, hi }
    }

    pub fn coverage(&self, p: Vec2) -> f32 {
        if !(p.x >= self.lo.x && p.y >= self.lo.y && p.x <= self.hi.x && p.y <= self.hi.y) {
            return 0.0;
        }

        let mut inside = false;
        let mut d2 = f32::MAX;
        for (a, b) in self.poly.iter().zip(self.poly.iter().cycle().skip(1)) {
            if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
                inside = !inside;
            }
            let e = *b - *a;
            let t = ((p - *a).dot(e) / e.length_squared().max(1e-12)).clamp(0.0, 1.0);
            d2 = d2.min((*a + e * t).distance_squared(p));
        }
        let d = d2.sqrt();
        (if inside { 0.5 + d } else { 0.5 - d }).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3D curve on a small mesh samples at its tiny world-space step instead of one sample
    #[test]
    fn a_tiny_world_step_still_samples_the_curve() {
        let points = [Vec3::ZERO, Vec3::new(2e-5, 1e-5, 0.0), Vec3::new(4e-5, 0.0, 0.0)];
        let step = 1e-7;

        let samples_per_segment: Vec<_> = spline_segments_3d_stream(&points, &[], false, step).map(Iterator::count).collect();

        assert_eq!(samples_per_segment.len(), points.len() - 1);
        assert!(samples_per_segment.iter().all(|&count| count > 1), "each segment is refined: {samples_per_segment:?}");
    }

    #[test]
    fn spline_passes_through_the_points() {
        let pts = [Vec2::new(0.0, 0.0), Vec2::new(10.0, 5.0), Vec2::new(20.0, 0.0)];
        let c = spline(&pts, false, 1.0);
        for p in pts {
            assert!(c.iter().any(|q| q.distance(p) < 1e-4), "{p}");
        }
        assert_eq!(c.last().copied(), Some(pts[2]));
        let closed = spline(&pts, true, 1.0);
        assert!(closed.last().is_some_and(|q| q.distance(pts[0]) < 1e-4));
        assert!(closed.len() > c.len());
        assert_eq!(spline(&pts[..1], false, f32::NAN), vec![pts[0]]);
    }

    #[test]
    fn absent_handles_keep_legacy_samples_and_report_the_segment_parameter() {
        let points = [Vec2::ZERO, Vec2::new(8.0, 0.0)];
        let samples: Vec<_> = spline_segments_with_handles(&points, &[], &[], false, 2.0).flatten().collect();
        let expected = [(1.625, 0.25), (4.0, 0.5), (6.375, 0.75), (8.0, 1.0)];
        assert_eq!(samples.len(), expected.len());
        for (sample, (x, t)) in samples.iter().zip(expected) {
            assert_eq!(sample.position, Vec2::new(x, 0.0));
            assert_eq!(sample.t, t);
        }
    }

    #[test]
    fn custom_handles_bend_the_segment_in_its_sampling_space() {
        let points = [Vec3::ZERO, Vec3::new(8.0, 0.0, 0.0)];
        let offset = Vec3::new(0.0, 0.0, 4.0);
        let handles = [CurveHandles { outgoing: Some(offset), ..Default::default() }, CurveHandles { incoming: Some(offset), ..Default::default() }];
        let samples: Vec<_> = spline_segments_3d_with_handles(&points, &[], &handles, false, 8.0).flatten().collect();
        assert!(samples.iter().any(|sample| sample.position.z > 0.0));
        assert_eq!(samples.last().map(|sample| sample.position), Some(points[1]));

        let corners: Vec<_> = spline_segments_3d_with_handles(&points, &[true; 2], &handles, false, 8.0).flatten().collect();
        assert!(corners.iter().all(|sample| sample.position.z == 0.0));
    }

    #[test]
    fn a_straight_incoming_segment_does_not_change_its_neighbors() {
        let points = [Vec2::ZERO, Vec2::X, Vec2::new(2.0, 0.0), Vec2::new(2.0, 1.0)];
        let mut handles = [CurveHandles::default(); 4];
        handles[1].outgoing = Some(Vec2::Y);
        let ordinary: Vec<Vec<_>> = spline_segments_with_handles(&points, &[], &handles, false, 0.25).map(Iterator::collect).collect();
        handles[2].straight_in = true;
        let snapped: Vec<Vec<_>> = spline_segments_with_handles(&points, &[], &handles, false, 0.25).map(Iterator::collect).collect();
        assert!(ordinary[1].iter().any(|sample| sample.position.y != 0.0));
        assert!(snapped[1].iter().all(|sample| sample.position == Vec2::new(1.0 + sample.t, 0.0)));
        assert_eq!(snapped[0], ordinary[0]);
        assert_eq!(snapped[2], ordinary[2]);
    }

    #[test]
    fn surface_length_does_not_bridge_a_missed_surface() {
        let segments = [vec![Some(Vec3::ZERO), Some(Vec3::X), None, Some(Vec3::splat(10.0))], vec![Some(Vec3::ZERO), Some(Vec3::Y * 2.0)]];
        assert_eq!(surface_length(&segments), 3.0);
    }

    fn square() -> [Vec2; 4] {
        [Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), Vec2::new(10.0, 10.0), Vec2::new(0.0, 10.0)]
    }

    /// Distance from `p` to the closed polygon `poly`
    fn edge_distance(poly: &[Vec2], p: Vec2) -> f32 {
        poly.iter()
            .zip(poly.iter().cycle().skip(1))
            .map(|(a, b)| {
                let e = *b - *a;
                (*a + e * ((p - *a).dot(e) / e.length_squared()).clamp(0.0, 1.0)).distance(p)
            })
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn all_corner_closed_path_is_the_straight_edged_quadrilateral() {
        let pts = square();
        let curve = spline_with_corners(&pts, &[true; 4], true, 0.5);
        assert!(curve.len() > 40);
        for p in &curve {
            assert!(edge_distance(&pts, *p) < 1e-3, "{p} left the edges");
        }
        for corner in pts {
            assert!(curve.iter().any(|q| q.distance(corner) < 1e-4), "{corner}");
        }
        let smooth = spline(&pts, true, 0.5);
        assert!(smooth.iter().any(|q| edge_distance(&pts, *q) > 0.5), "the smooth curve bulges off the edges");
    }

    #[test]
    fn mixed_corners_split_the_spline_into_runs() {
        let pts = [Vec2::new(0.0, 0.0), Vec2::new(10.0, 8.0), Vec2::new(20.0, 0.0), Vec2::new(30.0, 8.0), Vec2::new(40.0, 0.0)];
        let corners = [false, false, true, false, false];
        let mixed = spline_segments_with_corners(&pts, &corners, false, 0.5);
        let smooth = spline_segments(&pts, false, 0.5);

        // The segments next to the corner differ; the corner point itself is still reached
        assert_ne!(mixed[1], smooth[1]);
        assert_ne!(mixed[2], smooth[2]);
        assert_eq!(mixed[1].last().copied(), Some(pts[2]));

        // Neither side of the corner overshoots past it: the turn is a cusp, not a loop
        let before = mixed[1][mixed[1].len() - 2];
        let after = mixed[2][0];
        assert!(before.x < 20.0 && after.x > 20.0);

        // Pure smooth input is unchanged, and a short or missing flag list means smooth
        assert_eq!(spline_segments_with_corners(&pts, &[], false, 0.5), smooth);
        assert_eq!(spline_segments_with_corners(&pts, &[false; 5], false, 0.5), smooth);
        assert_eq!(spline_with_corners(&pts, &[false, false], false, 0.5), spline(&pts, false, 0.5));
    }

    #[test]
    fn lasso_covers_the_inside_with_a_soft_edge() {
        let sq = Lasso::new(vec![Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), Vec2::new(10.0, 10.0), Vec2::new(0.0, 10.0)]);
        assert_eq!(sq.coverage(Vec2::new(5.0, 5.0)), 1.0);
        assert_eq!(sq.coverage(Vec2::new(12.0, 5.0)), 0.0);
        assert!((sq.coverage(Vec2::new(10.0, 5.0)) - 0.5).abs() < 1e-4);
        assert_eq!(Lasso::new(vec![Vec2::ZERO, Vec2::ONE]).coverage(Vec2::ZERO), 0.0);
    }
}
