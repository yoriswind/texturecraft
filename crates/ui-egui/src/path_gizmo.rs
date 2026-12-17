//! The Path selection's gizmo. Its drag transforms only the selected points and their tangents.

use std::sync::Arc;

use egui::{Color32, PointerButton, Pos2, Rect, Response, Stroke, Ui, vec2};
use texturecraft_engine::PathState;
use texturecraft_engine::geom::OrbitCamera;
use texturecraft_engine::geom::glam::{Affine3A, Quat, Vec3};
use texturecraft_engine::path_tool::{PathGizmoMode, PathGizmoSettings};

use crate::TextureCraftApp;
use crate::frame_gizmo::warp_toolbar::to_step;
use crate::frame_gizmo::{arrow_distance, center_distance, handle_dot, move_handles, nearest};
use crate::theme::{AXIS_COLORS, SHAFT_HALO, SHAFT_HALO_EXTRA_WIDTH, SHAFT_WIDTH, Tokens};

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];
const MIN_AXIS_REACH: f32 = 12.0;
const MIN_RAY_SEPARATION: f32 = 1e-5;
const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.05..=20.0;

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    Move,
    Axis(usize),
    Rotate,
    Scale,
}

impl Grab {
    fn cursor(self, active: bool) -> egui::CursorIcon {
        match self {
            Self::Move if active => egui::CursorIcon::Grabbing,
            Self::Move => egui::CursorIcon::Grab,
            Self::Axis(_) | Self::Rotate => egui::CursorIcon::Move,
            Self::Scale => egui::CursorIcon::ResizeNwSe,
        }
    }
}

#[derive(Clone, Copy)]
struct Gizmo {
    pivot: Vec3,
    center: Pos2,
    arrows: [Option<Pos2>; 3],
    settings: PathGizmoSettings,
}

impl Gizmo {
    fn of(app: &TextureCraftApp, uv: bool, show: &impl Fn(&TextureCraftApp, Vec3) -> Option<Pos2>) -> Option<Self> {
        let path = &app.session.tool.path;
        let settings = path.display.gizmo;
        if path.uv != uv || path.hidden || !path.display.overlay || !settings.visible {
            return None;
        }

        let pivot = app.session.path_selection_pivot()?;
        let center = show(app, pivot)?;
        let mut arrows = [None; 3];
        if settings.mode == PathGizmoMode::Move {
            let probe = if uv { 0.01 } else { (pivot.distance(app.session.camera.eye()) * 0.01).max(1e-6) };
            let projected = AXES.map(|axis| {
                if uv && axis == Vec3::Z {
                    return None;
                }
                show(app, pivot + axis * probe).map(|tip| tip - center)
            });
            let largest = projected.iter().flatten().map(|vector| vector.length()).fold(0.0, f32::max);
            if largest > 0.0 {
                arrows = projected.map(|vector| {
                    let delta = vector? * (settings.size / largest);
                    (delta.length() >= MIN_AXIS_REACH).then_some(center + delta)
                });
            }
        }

        Some(Self { pivot, center, arrows, settings })
    }

    fn scale_handle(self) -> Pos2 {
        self.center + vec2(1.0, -1.0).normalized() * self.settings.size
    }

    fn hit(self, at: Pos2) -> Option<Grab> {
        match self.settings.mode {
            PathGizmoMode::Move => {
                let center = (Grab::Move, center_distance(self.center, at));
                let shafts = self.arrows.into_iter().enumerate().filter_map(|(axis, tip)| Some((Grab::Axis(axis), arrow_distance(at, self.center, tip?))));
                nearest(std::iter::once(center).chain(shafts))
            }
            PathGizmoMode::Rotate => nearest([(Grab::Rotate, (at.distance(self.center) - self.settings.size).abs())]),
            PathGizmoMode::Scale => nearest([(Grab::Scale, at.distance(self.scale_handle()))]),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Mesh(OrbitCamera),
    Uv { zoom: f32, rotation: f32, pan: [f32; 2] },
}

impl View {
    fn of(app: &TextureCraftApp, uv: bool) -> Self {
        if uv { Self::Uv { zoom: app.ui.uv_zoom, rotation: app.ui.uv_rotation, pan: app.ui.uv_pan } } else { Self::Mesh(app.session.camera) }
    }

    fn normal(self) -> Vec3 {
        match self {
            Self::Mesh(camera) => camera.forward(),
            Self::Uv { .. } => Vec3::Z,
        }
    }
}

#[derive(Clone)]
struct Drag {
    start: Gizmo,
    grab: Grab,
    from: Pos2,
    rect: Rect,
    view: View,
    revision: u64,
    expected: Arc<PathState>,
    applied: Affine3A,
    turned_degrees: f32,
    changed: bool,
}

impl Drag {
    fn owns(&self, app: &TextureCraftApp, rect: Rect, view: View) -> bool {
        self.rect == rect && self.view == view && self.revision == app.session.revision && *self.expected == app.session.tool.path
    }

    fn desired(&mut self, app: &TextureCraftApp, pointer: Pos2, uv_point: &impl Fn(&TextureCraftApp, Pos2) -> Option<Vec3>) -> Option<Affine3A> {
        if pointer == self.from && self.grab != Grab::Rotate {
            return Some(Affine3A::IDENTITY);
        }

        let settings = self.start.settings;
        let pivot = self.start.pivot;
        let normal = self.view.normal();
        let point = |at| match self.view {
            View::Uv { .. } => uv_point(app, at),
            View::Mesh(_) => {
                let ray = crate::viewport::view_ray(app, self.rect, at);
                let denominator = normal.dot(ray.dir);
                (denominator.abs() > MIN_RAY_SEPARATION).then(|| ray.origin + ray.dir * ((pivot - ray.origin).dot(normal) / denominator))
            }
        };

        let transform = match self.grab {
            Grab::Move => {
                let delta = point(pointer)? - point(self.from)?;
                let translation = match self.view {
                    View::Uv { .. } => Vec3::new(to_step(delta.x, settings.move_step), to_step(delta.y, settings.move_step), 0.0),
                    View::Mesh(camera) => {
                        let right = normal.cross(camera.up()).normalize();
                        let up = right.cross(normal);
                        right * to_step(delta.dot(right), settings.move_step) + up * to_step(delta.dot(up), settings.move_step)
                    }
                };
                Affine3A::from_translation(translation)
            }
            Grab::Axis(index) => {
                let axis = AXES[index];
                let along = |at| match self.view {
                    View::Uv { .. } => Some((uv_point(app, at)? - pivot).dot(axis)),
                    View::Mesh(_) => {
                        let ray = crate::viewport::view_ray(app, self.rect, at);
                        let relative = ray.origin - pivot;
                        let cosine = ray.dir.dot(axis);
                        let denominator = 1.0 - cosine * cosine;
                        (denominator > MIN_RAY_SEPARATION).then(|| (relative.dot(axis) - cosine * relative.dot(ray.dir)) / denominator)
                    }
                };
                Affine3A::from_translation(axis * to_step(along(pointer)? - along(self.from)?, settings.move_step))
            }
            Grab::Rotate => {
                let from = (point(self.from)? - pivot).try_normalize()?;
                let to = (point(pointer)? - pivot).try_normalize()?;
                let arc = normal.dot(from.cross(to)).atan2(from.dot(to)).to_degrees();
                self.turned_degrees = unwrap_path_turn(self.turned_degrees, arc);
                let rotation = Quat::from_axis_angle(normal, to_step(self.turned_degrees, settings.turn_step).to_radians());
                around(pivot, Vec3::ONE, rotation)
            }
            Grab::Scale => {
                let ratio = pointer.distance(self.start.center) / self.from.distance(self.start.center).max(1.0);
                let scale = (1.0 + to_step((ratio - 1.0) * 100.0, settings.scale_step) * 0.01).clamp(*SCALE_RANGE.start(), *SCALE_RANGE.end());
                around(pivot, Vec3::splat(scale), Quat::IDENTITY)
            }
        };
        transform.is_finite().then_some(transform)
    }

    fn apply(&mut self, app: &mut TextureCraftApp, desired: Affine3A) -> texturecraft_engine::Result<bool> {
        if desired == self.applied {
            return Ok(false);
        }
        let increment = desired * self.applied.inverse();
        let changed = app.session.transform_path_selection_live(increment, !self.changed)?;
        // A successful no-op can be acknowledged too, e.g. rotating a lone point without custom handles.
        self.applied = desired;
        if changed {
            self.changed = true;
            self.revision = app.session.revision;
            self.expected = Arc::new(app.session.tool.path.clone());
        }
        Ok(changed)
    }
}

/// Choose the equivalent angle nearest the last pointer sample before snapping it.
fn unwrap_path_turn(previous: f32, wrapped: f32) -> f32 {
    const TURN_DEGREES: f32 = 360.0;
    wrapped + ((previous - wrapped) / TURN_DEGREES).round() * TURN_DEGREES
}

fn around(pivot: Vec3, scale: Vec3, rotation: Quat) -> Affine3A {
    let mut transform = Affine3A::from_scale_rotation_translation(scale, rotation, Vec3::ZERO);
    transform.translation = (pivot - transform.transform_vector3(pivot)).into();
    transform
}

fn drag_id(response: &Response) -> egui::Id {
    response.id.with("path_gizmo_drag")
}

pub(crate) fn clear(ui: &Ui, response: &Response) {
    ui.data_mut(|data| data.remove::<Drag>(drag_id(response)));
}

pub(crate) fn input(
    app: &mut TextureCraftApp,
    ui: &Ui,
    response: &Response,
    (rect, uv): (Rect, bool),
    place: &impl Fn(&TextureCraftApp, Pos2) -> Option<Vec3>,
    show: &impl Fn(&TextureCraftApp, Vec3) -> Option<Pos2>,
) -> bool {
    if crate::viewport::focus_lost(ui.ctx()) {
        clear(ui, response);
        return false;
    }

    let view = View::of(app, uv);
    let gizmo = Gizmo::of(app, uv, show);
    let id = drag_id(response);
    let mut drag = ui.data(|data| data.get_temp::<Drag>(id));
    let start = response.drag_started_by(PointerButton::Primary);
    let release = response.drag_stopped_by(PointerButton::Primary);
    if start || response.clicked_by(PointerButton::Primary) {
        let from = ui.input(|input| input.pointer.press_origin()).or(response.interact_pointer_pos());
        if let Some((gizmo, from, grab)) = gizmo.zip(from).and_then(|(gizmo, from)| Some((gizmo, from, gizmo.hit(from)?))) {
            if !start {
                return true;
            }
            drag = Some(Drag {
                start: gizmo,
                grab,
                from,
                rect,
                view,
                revision: app.session.revision,
                expected: Arc::new(app.session.tool.path.clone()),
                applied: Affine3A::IDENTITY,
                turned_degrees: 0.0,
                changed: false,
            });
        }
    }

    let Some(mut drag) = drag else { return false };
    if gizmo.is_none() || !drag.owns(app, rect, view) || !(response.is_pointer_button_down_on() || release) {
        clear(ui, response);
        return true;
    }

    ui.ctx().set_cursor_icon(drag.grab.cursor(true));
    if let Some(pointer) = response.interact_pointer_pos()
        && let Some(desired) = drag.desired(app, pointer, place)
    {
        match drag.apply(app, desired) {
            Ok(true) => ui.ctx().request_repaint(),
            Ok(false) => {}
            Err(error) => {
                app.toast(error.to_string(), true);
                clear(ui, response);
                return true;
            }
        }
    }

    if release {
        clear(ui, response);
    } else {
        ui.data_mut(|data| data.insert_temp(id, drag));
    }
    true
}

pub(crate) struct Overlay {
    gizmo: Gizmo,
    highlight: Option<Grab>,
    dragging: bool,
}

impl Overlay {
    pub(crate) fn of(
        app: &TextureCraftApp,
        ui: &Ui,
        response: &Response,
        (rect, uv): (Rect, bool),
        show: &impl Fn(&TextureCraftApp, Vec3) -> Option<Pos2>,
    ) -> Option<Self> {
        let gizmo = Gizmo::of(app, uv, show)?;
        let active = ui.data(|data| data.get_temp::<Drag>(drag_id(response))).filter(|drag| drag.owns(app, rect, View::of(app, uv)));
        let hovered = response.hover_pos().and_then(|at| gizmo.hit(at));
        Some(Self { gizmo, highlight: active.as_ref().map(|drag| drag.grab).or(hovered), dragging: active.is_some() })
    }

    pub(crate) fn owns_pointer(&self) -> bool {
        self.highlight.is_some()
    }

    pub(crate) fn paint(self, ui: &Ui, rect: Rect) {
        let Self { gizmo, highlight, dragging } = self;
        let tk = Tokens::get(ui.ctx());
        let painter = ui.painter_at(rect);
        let color = |grab, fallback| if highlight == Some(grab) { tk.viewport_accent } else { fallback };
        match gizmo.settings.mode {
            PathGizmoMode::Move => {
                move_handles(&painter, gizmo.center, gizmo.arrows, |axis| color(Grab::Axis(axis), AXIS_COLORS[axis]), color(Grab::Move, Color32::WHITE))
            }
            PathGizmoMode::Rotate => {
                painter.circle_stroke(gizmo.center, gizmo.settings.size, Stroke::new(SHAFT_WIDTH + SHAFT_HALO_EXTRA_WIDTH, SHAFT_HALO));
                painter.circle_stroke(gizmo.center, gizmo.settings.size, Stroke::new(SHAFT_WIDTH, color(Grab::Rotate, tk.viewport_text)));
            }
            PathGizmoMode::Scale => {
                let at = gizmo.scale_handle();
                painter.line_segment([gizmo.center, at], Stroke::new(SHAFT_WIDTH + SHAFT_HALO_EXTRA_WIDTH, SHAFT_HALO));
                painter.line_segment([gizmo.center, at], Stroke::new(SHAFT_WIDTH, tk.viewport_text));
                handle_dot(&painter, at, 5.0, color(Grab::Scale, Color32::WHITE));
            }
        }

        if let Some(grab) = highlight {
            ui.ctx().set_cursor_icon(grab.cursor(dragging));
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::Pos2;
    use serde_json::json;
    use texturecraft_engine::{Session, execute, geom::primitives};

    use super::*;

    #[test]
    fn a_stepped_rotation_stays_continuous_past_a_half_turn_in_either_direction() {
        for sign in [1.0, -1.0] {
            let before = unwrap_path_turn(120.0 * sign, 179.0 * sign);
            let after = unwrap_path_turn(before, -179.0 * sign);
            assert!(((after - before) * sign - 2.0).abs() < 1e-4);
            assert!((to_step(before, 100.0) - to_step(after, 100.0)).abs() < 1e-4);
            assert!(unwrap_path_turn(1.0 * sign, 0.0).abs() < 1e-4, "reversing to the origin restores the start angle");
        }
    }

    #[test]
    fn world_gizmo_drag_uses_acknowledged_increments_and_one_undo_step() {
        let _language = crate::i18n::TEST_LANGUAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut session = Session::new_project("Path gizmo", primitives::sphere(1.0, 48, 24), "builtin:sphere", None, 128).unwrap();
        session.camera.set_angles(0.0, 0.0);
        session.viewport = texturecraft_engine::geom::glam::Vec2::splat(400.0);
        execute(&mut session, "tool.path", &json!({"points": [[140, 200], [260, 200]]})).unwrap();
        assert!(session.select_path_points([0, 1]));
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_eframe(|context| TextureCraftApp::new(context, session));
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 400.0));
        let app = harness.state_mut();
        let original = app.session.tool.path.points.clone();
        let show = |app: &TextureCraftApp, point| crate::viewport::project(app, rect, point);
        let no_uv_pick = |_: &TextureCraftApp, _| None;

        for mode in [PathGizmoMode::Move, PathGizmoMode::Rotate, PathGizmoMode::Scale] {
            app.session.tool.path.display.gizmo = PathGizmoSettings { visible: true, mode, ..PathGizmoSettings::default() };
            let gizmo = Gizmo::of(app, false, &show).unwrap();
            let (from, middle, end, grab) = match mode {
                PathGizmoMode::Move => (gizmo.center, gizmo.center + vec2(8.0, 4.0), gizmo.center + vec2(16.0, 8.0), Grab::Move),
                PathGizmoMode::Rotate => {
                    let ring = gizmo.settings.size;
                    (gizmo.center + vec2(ring, 0.0), gizmo.center + vec2(ring, ring), gizmo.center + vec2(0.0, ring), Grab::Rotate)
                }
                PathGizmoMode::Scale => {
                    let diagonal = gizmo.scale_handle() - gizmo.center;
                    (gizmo.scale_handle(), gizmo.center + diagonal * 1.1, gizmo.center + diagonal * 1.3, Grab::Scale)
                }
            };
            assert!(gizmo.hit(from) == Some(grab));
            let mut drag = Drag {
                start: gizmo,
                grab,
                from,
                rect,
                view: View::of(app, false),
                revision: app.session.revision,
                expected: Arc::new(app.session.tool.path.clone()),
                applied: Affine3A::IDENTITY,
                turned_degrees: 0.0,
                changed: false,
            };
            assert!(!drag.apply(app, Affine3A::IDENTITY).unwrap(), "a click without movement creates no edit");
            assert!(!drag.changed);
            for pointer in [middle, end] {
                let desired = drag.desired(app, pointer, &no_uv_pick).unwrap();
                assert!(drag.apply(app, desired).unwrap());
                assert!(drag.owns(app, rect, View::of(app, false)));
                for (&point, &before) in app.session.tool.path.points.iter().zip(&original) {
                    assert!(point.abs_diff_eq(desired.transform_point3(before), 1e-4), "the current points follow the absolute drag");
                }
            }
            assert!(!drag.apply(app, drag.applied).unwrap(), "an identical release adds no second change");
            app.session.undo().unwrap();
            assert_eq!(app.session.tool.path.points, original, "one Undo reverts the entire gesture");
            assert!(!drag.owns(app, rect, View::of(app, false)), "a stale drag cannot continue after Undo");
        }
    }
}
