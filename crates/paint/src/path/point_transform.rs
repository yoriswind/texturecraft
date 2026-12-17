use texturecraft_core::PathPointStyle;
use texturecraft_geom::glam::{Affine3A, Vec3};

/// Move a point with the gizmo and transform its custom handle offsets with the same linear part.
pub fn transform_point(transform: Affine3A, point: Vec3, mut style: PathPointStyle) -> Option<(Vec3, PathPointStyle)> {
    let point = transform.transform_point3(point);
    if !point.is_finite() {
        return None;
    }

    if let Some(tangents) = &mut style.tangents {
        let outgoing = transform.transform_vector3(Vec3::from_array(tangents.outgoing));
        let incoming = tangents.incoming.map(|offset| transform.transform_vector3(Vec3::from_array(offset)));
        if !outgoing.is_finite() || incoming.is_some_and(|offset| !offset.is_finite()) {
            return None;
        }

        tangents.outgoing = outgoing.to_array();
        tangents.incoming = incoming.map(|offset| offset.to_array());
    }

    Some((point, style))
}

#[cfg(test)]
mod tests {
    use texturecraft_core::PathTangents;
    use texturecraft_geom::glam::Quat;

    use super::*;

    #[test]
    fn a_gizmo_transform_moves_the_point_and_transforms_both_offsets_without_translating_them() {
        let transform = Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), Quat::from_rotation_z(std::f32::consts::FRAC_PI_2), Vec3::X);
        let style = PathPointStyle {
            tangents: Some(PathTangents { outgoing: [1.0, 0.0, 0.0], incoming: Some([0.0, 1.0, 0.0]), aligned: false }),
            ..Default::default()
        };
        let result = transform_point(transform, Vec3::X, style);
        assert!(result.is_some_and(|(point, moved)| {
            point.abs_diff_eq(Vec3::new(1.0, 2.0, 0.0), 1e-6)
                && moved.tangents.is_some_and(|tangents| {
                    Vec3::from_array(tangents.outgoing).abs_diff_eq(Vec3::Y * 2.0, 1e-6)
                        && Vec3::from_array(tangents.incoming()).abs_diff_eq(Vec3::NEG_X * 2.0, 1e-6)
                })
        }));
    }
}
