use egui::{Color32, Id, Painter, PointerButton, Pos2, Rect, Response, Stroke, Ui};
use serde_json::json;
use texturecraft_engine::PathState;
use texturecraft_engine::core::{BlockScales, PathPointStyle, PathTangents};
use texturecraft_engine::geom::glam::{Vec2, Vec3};
use texturecraft_engine::paint::path::{CurveHandles, MeshSnap, spline_segments_with_handles};
use texturecraft_engine::path_tool::PathSnapCache;

use crate::TextureCraftApp;
use crate::i18n::tr;

const GRAB_PADDING: f32 = 3.0;
const RAY_PLANE_TOLERANCE: f32 = 1e-6;

#[derive(Clone, Copy)]
struct HandleDrag {
    index: usize,
    incoming: bool,
    origin: Pos2,
    point: Vec3,
    offset: Vec3,
    start_style: PathPointStyle,
    expected_style: PathPointStyle,
    handles: PathTangents,
    changed: bool,
}

fn uv_layout(app: &TextureCraftApp, uv: bool) -> Option<BlockScales> {
    if !uv {
        return None;
    }

    app.session.doc.project.texture_sets.get(app.session.ts()).map(|set| set.block_scales()).filter(|layout| !layout.layout().2.is_empty())
}

fn handle_endpoint(point: Vec3, offset: Vec3, layout: Option<&BlockScales>) -> Vec3 {
    let end = point + offset;
    let Some(layout) = layout else { return end };
    let view = layout.view_uv(end.truncate().to_array(), point.truncate().to_array());
    Vec2::from_array(layout.atlas_uv(view)).extend(end.z)
}

fn handles_in_view(
    app: &TextureCraftApp,
    uv: bool,
    layout: Option<&BlockScales>,
    show: &impl Fn(&TextureCraftApp, Vec3) -> Option<Pos2>,
) -> Option<(usize, Vec3, Pos2, PathTangents)> {
    let path = &app.session.tool.path;
    let index = path.selected.filter(|&index| index < path.points.len())?;
    if path.uv != uv || path.hidden || !path.display.overlay || !path.display.tangents {
        return None;
    }

    let point = path.points[index];
    Some((index, point, show(app, point)?, path.point_tangent_handles_with_layout(index, layout)?))
}

fn hit(
    app: &TextureCraftApp,
    uv: bool,
    pointer: Pos2,
    show: &impl Fn(&TextureCraftApp, Vec3) -> Option<Pos2>,
) -> Option<(usize, Vec3, bool, Vec3, PathTangents)> {
    let layout = uv_layout(app, uv);
    let (index, point, center, handles) = handles_in_view(app, uv, layout.as_ref(), show)?;
    let radius = app.session.tool.path.display.handle_radius + 1.0 + GRAB_PADDING;
    let nearest = [(true, handles.incoming()), (false, handles.outgoing)]
        .into_iter()
        .filter(|(incoming, _)| tangent_used(&app.session.tool.path, index, *incoming))
        .filter_map(|(incoming, offset)| {
            let offset = Vec3::from_array(offset);
            let end = show(app, handle_endpoint(point, offset, layout.as_ref()))?;
            let distance = end.distance(pointer);
            (end.distance(center) > radius && distance < radius).then_some((distance, incoming, offset))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))?;

    // Keep ordinary point selection when nearby controls overlap
    let path = &app.session.tool.path;
    if path.points.iter().any(|&point| show(app, point).is_some_and(|at| at.distance(pointer) < super::viewport::path_point_grab(path))) {
        return None;
    }

    Some((index, point, nearest.1, nearest.2, handles))
}

pub(crate) fn hovered(app: &TextureCraftApp, uv: bool, pointer: Pos2, show: &impl Fn(&TextureCraftApp, Vec3) -> Option<Pos2>) -> bool {
    hit(app, uv, pointer, show).is_some()
}

pub(crate) fn paint(
    app: &TextureCraftApp,
    painter: &Painter,
    uv: bool,
    color: Color32,
    hover: Option<Pos2>,
    show: &impl Fn(&TextureCraftApp, Vec3) -> Option<Pos2>,
) {
    let layout = uv_layout(app, uv);
    let Some((index, point, center, handles)) = handles_in_view(app, uv, layout.as_ref(), show) else { return };
    let marker = app.session.tool.path.display.handle_radius + 1.0;
    let grab = marker + GRAB_PADDING;
    for (incoming, offset) in [(true, handles.incoming()), (false, handles.outgoing)] {
        if !tangent_used(&app.session.tool.path, index, incoming) {
            continue;
        }

        let Some(end) = show(app, handle_endpoint(point, Vec3::from_array(offset), layout.as_ref())) else { continue };
        if end.distance(center) <= grab {
            continue;
        }

        let hovered = hover.is_some_and(|pointer| end.distance(pointer) < grab);
        painter.line_segment([center, end], Stroke::new(1.0, color));
        painter.circle(end, marker, if hovered { color } else { Color32::from_black_alpha(150) }, Stroke::new(1.0, color));
    }
}

fn tangent_used(path: &PathState, index: usize, incoming: bool) -> bool {
    let count = path.points.len();
    if count < 2 || index >= count {
        return false;
    }

    let end = if incoming {
        if index == 0 && !path.closed {
            return false;
        }
        index
    } else if index + 1 < count {
        index + 1
    } else if path.closed {
        0
    } else {
        return false;
    };
    !path.point_style(end).straight_in
}

fn drag_id(app: &TextureCraftApp, resp: &Response) -> Id {
    resp.id.with(("path_tangent_drag", app.session.project_id))
}

pub(crate) fn clear_drag(app: &TextureCraftApp, ui: &Ui, resp: &Response) {
    ui.data_mut(|data| data.remove::<HandleDrag>(drag_id(app, resp)));
}

/// Tangent handles move in their own coordinate space, without picking or snapping to the mesh.
pub(crate) fn input(
    app: &mut TextureCraftApp,
    ui: &Ui,
    resp: &Response,
    (rect, uv): (Rect, bool),
    place: &impl Fn(&TextureCraftApp, Pos2) -> Option<Vec3>,
    show: &impl Fn(&TextureCraftApp, Vec3) -> Option<Pos2>,
) -> bool {
    let key = drag_id(app, resp);
    let mut drag = ui.data(|data| data.get_temp::<HandleDrag>(key));
    if (resp.clicked_by(PointerButton::Primary) || resp.drag_started_by(PointerButton::Primary))
        && let Some(origin) = ui.input(|input| input.pointer.press_origin()).or(resp.interact_pointer_pos())
        && let Some((index, point, incoming, offset, handles)) = hit(app, uv, origin, show)
    {
        if resp.clicked_by(PointerButton::Primary) {
            return true;
        }

        let style = app.session.tool.path.point_style(index);
        drag = Some(HandleDrag { index, incoming, origin, point, offset, start_style: style, expected_style: style, handles, changed: false });
    }
    let Some(mut drag) = drag else { return false };
    let path = &app.session.tool.path;
    if path.uv != uv
        || path.selected != Some(drag.index)
        || path.points.get(drag.index) != Some(&drag.point)
        || path.point_style(drag.index) != drag.expected_style
        || path.is_corner(drag.index)
        || !tangent_used(path, drag.index, drag.incoming)
    {
        clear_drag(app, ui, resp);
        return true;
    }

    if (resp.dragged_by(PointerButton::Primary) || resp.drag_stopped_by(PointerButton::Primary))
        && let Some(pointer) = resp.interact_pointer_pos()
    {
        let layout = uv_layout(app, uv);
        let uv_scale = layout.as_ref().map_or(1.0, |layout| {
            let center = drag.point.truncate().to_array();
            layout.atlas_uv_with_scale(layout.view_uv(center, center)).1
        });
        let position = |at| {
            if uv {
                place(app, at).map(|point| {
                    let Some(layout) = &layout else { return point };
                    let uv = point.truncate().to_array();
                    Vec2::from_array(layout.view_uv(uv, uv)).extend(point.z)
                })
            } else {
                let ray = super::viewport::view_ray(app, rect, at);
                let normal = app.session.camera.forward();
                let denominator = ray.dir.dot(normal);
                (denominator.abs() > RAY_PLANE_TOLERANCE).then(|| ray.origin + ray.dir * ((drag.point + drag.offset - ray.origin).dot(normal) / denominator))
            }
        };
        let next = if pointer == drag.origin {
            Some(drag.start_style)
        } else {
            position(drag.origin).zip(position(pointer)).map(|(from, to)| {
                let mut handles = drag.handles;
                handles.set_handle(drag.incoming, (drag.offset + (to - from) * uv_scale).to_array());
                PathPointStyle { tangents: Some(handles), ..drag.start_style }
            })
        };
        if let Some(style) = next
            && app.session.set_path_point_style(drag.index, style, !drag.changed)
        {
            drag.expected_style = app.session.tool.path.point_style(drag.index);
            drag.changed = true;
        }
    }

    if resp.is_pointer_button_down_on() {
        ui.data_mut(|data| data.insert_temp(key, drag));
    } else {
        ui.data_mut(|data| data.remove::<HandleDrag>(key));
    }
    true
}

/// Project the curve and custom offsets together, optionally adding a provisional endpoint in the view.
pub(crate) fn projected_segments(
    app: &TextureCraftApp,
    path: &PathState,
    step: f32,
    preview: Option<Pos2>,
    show: &impl Fn(&TextureCraftApp, Vec3) -> Option<Pos2>,
) -> Vec<Vec<Pos2>> {
    let Some(mut points) = path.points.iter().map(|&point| show(app, point)).collect::<Option<Vec<_>>>() else { return Vec::new() };
    points.extend(preview);
    let screen: Vec<_> = points.iter().map(|p| Vec2::new(p.x, p.y)).collect();
    let layout = uv_layout(app, path.uv);
    let handles: Vec<_> = path
        .point_styles
        .iter()
        .zip(path.points.iter().zip(&points))
        .map(|(style, (&point, &center))| {
            let offset = |offset| {
                let endpoint = handle_endpoint(point, Vec3::from_array(offset), layout.as_ref());
                show(app, endpoint).map(|end| Vec2::new(end.x - center.x, end.y - center.y))
            };
            CurveHandles {
                incoming: style.tangents.and_then(|tangent| offset(tangent.incoming())),
                outgoing: style.tangents.and_then(|tangent| offset(tangent.outgoing)),
                straight_in: style.straight_in,
            }
        })
        .collect();
    spline_segments_with_handles(&screen, &path.corners, &handles, path.closed && preview.is_none(), step)
        .zip(points.iter().copied())
        .map(|(samples, first)| std::iter::once(first).chain(samples.map(|sample| egui::pos2(sample.position.x, sample.position.y))).collect())
        .collect()
}

fn snap_id(app: &TextureCraftApp) -> Id {
    Id::unique(("path_mesh_snap", app.session.project_id))
}

pub(crate) fn mesh_pick(app: &TextureCraftApp, ctx: &egui::Context, screen: Vec2, viewport: Vec2) -> Option<Vec3> {
    let id = snap_id(app);
    let Some(mode) = ctx.data(|data| data.get_temp::<MeshSnap>(id)) else {
        return app.session.pick(screen, viewport).map(|hit| hit.pos);
    };

    let key = id.with("source_polygon");
    let mut cache = ctx.data(|data| data.get_temp::<PathSnapCache>(key)).unwrap_or_default();
    let point = cache.pick(&app.session, screen, viewport, mode);
    ctx.data_mut(|data| data.insert_temp(key, cache));
    point
}

pub(crate) fn snap_control(app: &TextureCraftApp, ui: &mut Ui) {
    let id = snap_id(app);
    let current = ui.data(|data| data.get_temp::<MeshSnap>(id));
    let label = |mode| match mode {
        None => tr("Mesh snap off"),
        Some(MeshSnap::Vertex) => tr("Snap to vertices"),
        Some(MeshSnap::Edge) => tr("Snap to edges"),
        Some(MeshSnap::EdgeCenter) => tr("Snap to edge centers"),
    };
    let response = egui::ComboBox::from_id_salt("path_mesh_snap")
        .selected_text(label(current))
        .show_ui(ui, |ui| {
            for mode in [None, Some(MeshSnap::Vertex), Some(MeshSnap::Edge), Some(MeshSnap::EdgeCenter)] {
                if ui.selectable_label(current == mode, label(mode)).clicked() {
                    ui.data_mut(|data| {
                        if let Some(mode) = mode {
                            data.insert_temp(id, mode);
                        } else {
                            data.remove::<MeshSnap>(id);
                            data.remove::<PathSnapCache>(id.with("source_polygon"));
                        }
                    });
                }
            }
        })
        .response;
    response.widget_info(|| egui::WidgetInfo {
        current_text_value: Some(label(current).to_string()),
        ..egui::WidgetInfo::labeled(egui::Role::ComboBox, true, tr("Mesh snap"))
    });
    response.on_hover_text(tr("Snap path points in the 3D view"));
}

pub(crate) fn mode_control(app: &mut TextureCraftApp, ui: &mut Ui, index: usize) {
    let path = &app.session.tool.path;
    let layout = uv_layout(app, path.uv);
    let Some(seed) = path.point_tangent_handles_with_layout(index, layout.as_ref()) else { return };
    let style = path.point_style(index);
    let uv = path.uv;
    let current = match style.tangents {
        None => 0,
        Some(t) if t.incoming.is_none() => 1,
        Some(t) if t.aligned => 2,
        Some(_) => 3,
    };
    let labels = ["Automatic tangents", "Mirrored tangents", "Aligned tangents", "Broken tangents"];
    egui::ComboBox::new("path_tangent_mode", tr("Tangent mode")).selected_text(tr(labels[current])).show_ui(ui, |ui| {
        for (mode, label) in labels.into_iter().enumerate() {
            if ui.selectable_label(current == mode, tr(label)).clicked() && current != mode {
                let mut handles = seed;
                match mode {
                    1 => handles.set_linked(true),
                    2 => handles.set_aligned(),
                    3 => handles.set_linked(false),
                    _ => {}
                }
                app.run("path.pointStyle", json!({"index": index, "tangents": (mode != 0).then_some(handles)}));
            }
        }
    });

    // The same handles are editable from the keyboard once a custom mode is selected.
    let Some(mut handles) = app.session.tool.path.point_style(index).tangents else { return };
    let project = app.session.project_id;
    for (incoming, labels) in [(true, ["Incoming X", "Incoming Y", "Incoming Z"]), (false, ["Outgoing X", "Outgoing Y", "Outgoing Z"])] {
        if !tangent_used(&app.session.tool.path, index, incoming) {
            continue;
        }

        for (axis, label) in labels.into_iter().enumerate().take(if uv { 2 } else { 3 }) {
            let mut offset = if incoming { handles.incoming() } else { handles.outgoing };
            ui.push_id((project, index, incoming, axis), |ui| {
                ui.horizontal(|ui| {
                    let label = ui.label(tr(label));
                    let response = ui.add(egui::DragValue::new(&mut offset[axis]).speed(0.005).max_decimals(5)).labelled_by(label.id);
                    let key = response.id.with("tangent_checkpoint");
                    if response.changed() {
                        let begin = !ui.data(|data| data.get_temp::<bool>(key)).unwrap_or(false);
                        let mut next = handles;
                        next.set_handle(incoming, offset);
                        let style = app.session.tool.path.point_style(index);
                        if app.session.set_path_point_style(index, PathPointStyle { tangents: Some(next), ..style }, begin) {
                            handles = next;
                            ui.data_mut(|data| data.insert_temp(key, true));
                        }
                    }
                    if !response.is_pointer_button_down_on() {
                        ui.data_mut(|data| data.remove::<bool>(key));
                    }
                });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tangent_handles_are_editable_only_where_a_curved_segment_uses_them() {
        let mut path = PathState { points: vec![Vec3::ZERO, Vec3::X], ..PathState::default() };
        assert!(!tangent_used(&path, 0, true));
        assert!(tangent_used(&path, 0, false));
        assert!(tangent_used(&path, 1, true));
        assert!(!tangent_used(&path, 1, false));

        path.closed = true;
        assert!(tangent_used(&path, 0, true));
        assert!(tangent_used(&path, 1, false));
        path.point_styles = vec![PathPointStyle { straight_in: true, ..PathPointStyle::default() }];
        assert!(!tangent_used(&path, 0, true));
        assert!(!tangent_used(&path, 1, false));
        assert!(tangent_used(&path, 0, false));
        assert!(tangent_used(&path, 1, true));
    }
}
