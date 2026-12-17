use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use texturecraft_geom::glam::{Affine3A, EulerRot, Quat, Vec2, Vec3};
use texturecraft_paint::path::{MeshSnap, UpAxis};

use super::{PathSnapCache, Tool};
use crate::commands::{CommandSpec, bad};
use crate::tool_cmds::viewport_of;
use crate::{Result, Session, cmd};

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("path.selectAll", "Select all path points", [], None, "{} — selects all active path points", path_active, select_all),
        cmd!("path.selectPoints", "Select path points", [], None, "{indices: [point index, ...]} — replaces the selection", path_active, select_points),
        cmd!(
            "path.selectMarquee",
            "Select path points in a rectangle",
            [],
            None,
            "{from: [x,y], to: [x,y], viewport?: [w,h]} — selects points inside the rectangle in 3D viewport pixels, or UV coordinates for a 2D path",
            path_active,
            select_marquee
        ),
        cmd!(
            "path.transform",
            "Transform selected path points",
            [],
            None,
            "{translate: [x,y,z]} | {rotateDegrees: [x,y,z]} | {scale: [x,y,z]} — combine fields and optionally specify pivot: [x,y,z]",
            path_active,
            transform
        ),
        cmd!(
            "path.snapPoint",
            "Snap a path point",
            [],
            None,
            "{at: [x,y] in 3D viewport pixels, mode: vertex|edge|edgeCenter, index?: point (default: primary), viewport?: [w,h]}",
            path_active,
            snap_point
        ),
        cmd!(
            "path.removeSelectedPoints",
            "Remove selected path points",
            [],
            None,
            "{} — removes the selected points, or the last point if none is selected",
            path_active,
            remove_selected
        ),
        cmd!(
            "path.upAxis",
            "Set path brush up axis",
            [],
            None,
            "{axis: x|y|z|negativeX|negativeY|negativeZ|null} (null uses the viewport up direction)",
            path_active,
            up_axis
        ),
    ]
}

fn path_active(s: &Session) -> std::result::Result<(), String> {
    if s.tool.tool == Tool::Path && !s.quick_mask.editing { Ok(()) } else { Err("use the Path tool outside the quick mask".into()) }
}

fn field<T: DeserializeOwned>(p: &Value, cmd: &str, key: &str) -> Result<Option<T>> {
    p.get(key).map(|value| serde_json::from_value(value.clone()).map_err(|error| bad(cmd, format!("invalid `{key}`: {error}")))).transpose()
}

fn required<T: DeserializeOwned>(p: &Value, cmd: &str, key: &str) -> Result<T> {
    field(p, cmd, key)?.ok_or_else(|| bad(cmd, format!("`{key}` is required")))
}

fn up_axis(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.upAxis";
    let axis = required::<Option<UpAxis>>(p, CMD, "axis")?;
    let path = &s.tool.path;
    if path.uv || path.points.is_empty() {
        return Err(bad(CMD, "add or select a 3D path first"));
    }
    let changed = path.up_axis != axis
        && s.edit_live_path_points(|s| {
            s.path_checkpoint();
            s.tool.path.up_axis = axis;
            Ok(true)
        })?;
    Ok(json!({"axis": axis, "changed": changed}))
}

fn selection_report(s: &Session, changed: bool) -> Value {
    json!({
        "indices": s.tool.path.selected_point_indices().collect::<Vec<_>>(),
        "primary": s.tool.path.selected,
        "changed": changed,
    })
}

fn select_all(s: &mut Session, _: &Value) -> Result<Value> {
    let changed = s.select_path_points(0..s.tool.path.points.len());
    Ok(selection_report(s, changed))
}

fn select_points(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.selectPoints";
    let indices: Vec<usize> = required(p, CMD, "indices")?;
    if indices.iter().any(|&i| i >= s.tool.path.points.len()) {
        return Err(bad(CMD, "the selection contains a point that does not exist"));
    }

    let changed = s.select_path_points(indices);
    Ok(selection_report(s, changed))
}

fn select_marquee(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.selectMarquee";
    let from = Vec2::from_array(required(p, CMD, "from")?);
    let to = Vec2::from_array(required(p, CMD, "to")?);
    if !from.is_finite() || !to.is_finite() {
        return Err(bad(CMD, "rectangle corners must be finite"));
    }

    let indices = s.path_points_in_marquee(from, to, viewport_of(s, p));
    let changed = s.select_path_points(indices);
    Ok(selection_report(s, changed))
}

fn transform(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.transform";
    let translate = field::<[f32; 3]>(p, CMD, "translate")?;
    let rotate = field::<[f32; 3]>(p, CMD, "rotateDegrees")?;
    let scale = field::<[f32; 3]>(p, CMD, "scale")?;
    if translate.is_none() && rotate.is_none() && scale.is_none() {
        return Err(bad(CMD, "supply translate, rotateDegrees or scale"));
    }

    let translate = translate.map_or(Vec3::ZERO, Vec3::from_array);
    let rotate = rotate.unwrap_or([0.0; 3]);
    let scale = scale.map_or(Vec3::ONE, Vec3::from_array);
    let center = s.path_selection_pivot().ok_or_else(|| bad(CMD, "select path points first"))?;
    let pivot = field::<[f32; 3]>(p, CMD, "pivot")?.map_or(center, Vec3::from_array);
    if !translate.is_finite() || !pivot.is_finite() || !rotate.iter().all(|angle| angle.is_finite()) || !scale.is_finite() || scale.min_element() <= 0.0 {
        return Err(bad(CMD, "the transform must be finite, with positive scale"));
    }

    let [x, y, z] = rotate.map(f32::to_radians);
    let rotation = Quat::from_euler(EulerRot::XYZ, x, y, z);
    let mut transform = Affine3A::from_scale_rotation_translation(scale, rotation, Vec3::ZERO);
    transform.translation = (pivot - transform.transform_vector3(pivot) + translate).into();
    let changed = s.transform_path_selection_live(transform, true)?;
    Ok(selection_report(s, changed))
}

fn snap_point(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.snapPoint";
    let path = &s.tool.path;
    if path.uv {
        return Err(bad(CMD, "mesh snapping needs a 3D path"));
    }

    let at = Vec2::from_array(required(p, CMD, "at")?);
    let mode: MeshSnap = required(p, CMD, "mode")?;
    let index = field::<usize>(p, CMD, "index")?
        .or(path.selected)
        .filter(|&index| index < path.points.len())
        .ok_or_else(|| bad(CMD, "no such point: pass index or select a control point"))?;
    let point = PathSnapCache::default().pick(s, at, viewport_of(s, p), mode).ok_or_else(|| bad(CMD, "no matching mesh feature under the cursor"))?;
    let changed = s.edit_live_path_points(|s| Ok(s.move_path_point(index, point, true)))?;
    Ok(json!({ "index": index, "point": point.to_array(), "changed": changed }))
}

fn remove_selected(s: &mut Session, _: &Value) -> Result<Value> {
    let count = s.tool.path.points.len();
    let changed = s.edit_live_path_points(|s| {
        s.remove_selected_path_point();
        Ok(s.tool.path.points.len() != count)
    })?;
    Ok(json!({ "count": s.tool.path.points.len(), "changed": changed }))
}
