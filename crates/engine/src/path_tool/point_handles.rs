use texturecraft_core::PathPointStyle;
use texturecraft_geom::glam::{Vec2, Vec3};
use texturecraft_paint::path::CurveHandles;

pub(super) fn projected_handles(points: &[Vec3], styles: &[PathPointStyle], project: impl Fn(Vec3) -> Option<Vec2>) -> Vec<CurveHandles<Vec2>> {
    if styles.iter().all(|style| style.tangents.is_none() && !style.straight_in) {
        return Vec::new();
    }

    points
        .iter()
        .zip(styles)
        .map(|(&point, style)| {
            let Some((tangents, origin)) = style.tangents.and_then(|tangents| project(point).map(|origin| (tangents, origin))) else {
                return CurveHandles { straight_in: style.straight_in, ..CurveHandles::default() };
            };
            let offset = |offset| project(point + Vec3::from_array(offset)).map(|projected| projected - origin);
            CurveHandles { incoming: offset(tangents.incoming()), outgoing: offset(tangents.outgoing), straight_in: style.straight_in }
        })
        .collect()
}

pub(super) fn world_handles(styles: &[PathPointStyle]) -> Vec<CurveHandles<Vec3>> {
    if styles.iter().all(|style| style.tangents.is_none() && !style.straight_in) {
        return Vec::new();
    }

    styles
        .iter()
        .map(|style| CurveHandles {
            incoming: style.tangents.map(|tangents| Vec3::from_array(tangents.incoming())),
            outgoing: style.tangents.map(|tangents| Vec3::from_array(tangents.outgoing)),
            straight_in: style.straight_in,
        })
        .collect()
}
