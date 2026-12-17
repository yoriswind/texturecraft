use serde::{Deserialize, Serialize};

use crate::PathTangents;

/// Optional changes to the brush and the automatic curve at a path point.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PathPointStyle {
    pub size_scale: f32,
    pub opacity_scale: f32,
    /// The segment arriving at this point uses straight interpolation.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub straight_in: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tangents: Option<PathTangents>,
}

impl Default for PathPointStyle {
    fn default() -> Self {
        Self { size_scale: 1.0, opacity_scale: 1.0, straight_in: false, tangents: None }
    }
}

impl PathPointStyle {
    /// Largest point diameter relative to the selected brush.
    pub const MAX_SIZE_SCALE: f32 = 8.0;

    pub fn is_valid(self) -> bool {
        (0.0..=Self::MAX_SIZE_SCALE).contains(&self.size_scale)
            && (0.0..=1.0).contains(&self.opacity_scale)
            && self.tangents.is_none_or(|tangents| {
                (!tangents.aligned || tangents.incoming.is_some())
                    && tangents.outgoing.iter().chain(tangents.incoming().iter()).all(|offset| offset.is_finite())
            })
    }

    /// Independent brush size and opacity multipliers at the segment parameter.
    pub fn stroke_scales(self, end: Self, t: f32) -> (f32, f32) {
        let mix = |from, to| if from == to { from } else { from * (1.0 - t) + to * t };
        let size = |scale: f32| if scale.is_finite() { scale.clamp(0.0, Self::MAX_SIZE_SCALE) } else { 1.0 };
        let opacity = |scale: f32| if scale.is_finite() { scale.clamp(0.0, 1.0) } else { 1.0 };

        (mix(size(self.size_scale), size(end.size_scale)), mix(opacity(self.opacity_scale), opacity(end.opacity_scale)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::PathShape;

    #[test]
    fn old_paths_round_trip_without_point_overrides() -> Result<(), serde_json::Error> {
        let old = json!({
            "points": [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]], "uv": false, "closed": false, "fill": false,
            "viewport": [400.0, 400.0], "paint": {}
        });
        let mut path: PathShape = serde_json::from_value(old.clone())?;
        assert!(path.point_styles.is_empty());
        assert_eq!(serde_json::to_value(&path)?, old);

        path.point_styles = vec![PathPointStyle {
            size_scale: 0.5,
            opacity_scale: 0.25,
            straight_in: true,
            tangents: Some(PathTangents { outgoing: [0.0, 0.5, 0.0], incoming: Some([-0.25, 0.0, 0.0]), aligned: false }),
        }];
        assert_eq!(serde_json::from_value::<PathShape>(serde_json::to_value(&path)?)?, path);
        Ok(())
    }

    #[test]
    fn the_two_brush_scales_interpolate_independently() {
        let start = PathPointStyle { size_scale: 2.0, ..PathPointStyle::default() };
        let end = PathPointStyle { size_scale: 0.0, opacity_scale: 0.5, ..PathPointStyle::default() };
        assert_eq!(start.stroke_scales(end, 0.25), (1.5, 0.875));
        assert_eq!(start.stroke_scales(end, 1.0), (0.0, 0.5));
    }

    #[test]
    fn dragging_one_handle_moves_its_partner_only_while_linked() {
        let mut tangents = PathTangents { outgoing: [1.0, 0.0, 0.0], incoming: None, aligned: false };

        tangents.set_handle(true, [-2.0, 1.0, 0.0]);
        assert_eq!(tangents.outgoing, [2.0, -1.0, 0.0]);

        tangents.set_linked(false);
        tangents.set_handle(true, [-1.0, 3.0, 0.0]);
        assert_eq!(tangents.outgoing, [2.0, -1.0, 0.0]);
        assert_eq!(tangents.incoming(), [-1.0, 3.0, 0.0]);

        tangents.set_aligned();
        let previous_length = tangents.incoming().iter().map(|axis| axis * axis).sum::<f32>().sqrt();
        tangents.set_handle(false, [0.0, 4.0, 0.0]);
        let aligned = tangents.incoming();
        assert_eq!(aligned[0], 0.0);
        assert!((aligned[1] + previous_length).abs() < 1e-5);

        tangents.set_handle(false, [2.0, -1.0, 0.0]);
        tangents.set_linked(true);
        assert_eq!(tangents.incoming(), [-2.0, 1.0, 0.0]);
    }
}
