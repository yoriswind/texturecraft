//! A symmetry manipulator drag in progress, and the handles the 3D view's tool drives

use craft::behavior::{Cursor, CursorIcon};
use egui::{Pos2, Rect};
use texturecraft_engine::geom::glam::Vec3;

use super::symmetry_manipulator::SymmetryManipulator;
use crate::TextureCraftApp;
use crate::move_on_model::MoveOnModel;

/// One manipulator drag, from the press on a handle to its release or cancel
#[derive(Clone, Debug)]
pub(crate) struct SymmetryDrag {
    /// The world axes the grabbed handle moves along
    pub(crate) axes: [bool; 3],
    pub(crate) from: Pos2,
    pub(crate) start_offset: [f32; 3],
    target: Option<MoveOnModel>,
    start_position: [f32; 3],
    project_id: u64,
    mesh_id: u64,
    bounds: (Vec3, Vec3),
    manipulator: SymmetryManipulator,
    revision: Option<u64>,
}

/// The manipulator's handles in the 3D view: the tool hands them its pointer events, and a press on a handle owns the
/// gesture until it is released or cancelled, so nothing paints under it
#[derive(Clone, Debug, Default)]
pub(crate) struct SymmetryHandles {
    /// The drag in progress; `None` between gestures
    pub(crate) drag: Option<SymmetryDrag>,
    /// The axes of the resting handle under the pointer, lit and shown with the move cursor
    pub(crate) hover: Option<[bool; 3]>,
}

impl SymmetryHandles {
    /// Whether `at` is on a handle or a handle is being dragged: the brush cursor hides then
    pub(crate) fn hovered(&self, app: &TextureCraftApp, rect: Rect, at: Pos2) -> bool {
        self.drag.is_some() || SymmetryManipulator::of(app, rect).is_some_and(|manipulator| manipulator.grab(at).is_some())
    }

    /// Remembers the handle under `at` from the tool's pointer-move event; none while a drag runs
    pub(crate) fn hover(&mut self, app: &TextureCraftApp, rect: Rect, at: Pos2) {
        self.hover = if self.drag.is_some() { None } else { SymmetryManipulator::of(app, rect).and_then(|manipulator| manipulator.grab(at)) };
    }

    /// Starts a drag when the press at `at` lands on a handle; true when it does, and the press is the handle's. The
    /// tool calls it for a primary-button press only
    pub(crate) fn press(&mut self, app: &mut TextureCraftApp, rect: Rect, at: Pos2) -> bool {
        self.drag = None;
        let Some(manipulator) = SymmetryManipulator::of(app, rect) else { return false };
        let Some(axes) = manipulator.grab(at) else { return false };
        let Some((symmetry, target)) = super::fill_target::active(app) else { return false };
        let start_position = super::fill_target::selected(app).map_or([0.0; 3], |(_, fill, _)| fill.position);
        self.hover = None;
        self.drag = Some(SymmetryDrag {
            axes,
            from: at,
            start_offset: symmetry.offset,
            target,
            start_position,
            project_id: app.session.project_id,
            mesh_id: app.session.mesh_id,
            bounds: app.viewport_mesh_bounds.get(&app.session.mesh),
            manipulator,
            revision: None,
        });
        true
    }

    /// Moves the planes with the pointer at `at`, kept inside the mesh bounds; runs the brush command only when the
    /// offset changes, so a press with no motion changes nothing
    pub(crate) fn drag(&mut self, app: &mut TextureCraftApp, rect: Rect, at: Pos2) {
        let Some(drag) = self.drag.as_mut() else { return };
        if app.session.project_id != drag.project_id
            || app.session.mesh_id != drag.mesh_id
            || !super::fill_target::active(app).is_some_and(|(_, target)| target == drag.target)
        {
            self.drag = None;
            return;
        }
        let moved = Vec3::from(drag.start_offset) + drag.manipulator.world_delta(drag.axes, at - drag.from);
        if let Some(target) = drag.target {
            let radius = texturecraft_engine::compose::pattern::mesh_frame(drag.bounds).1;
            let mut position = drag.start_position;
            for axis in 0..3 {
                if drag.axes[axis] {
                    position[axis] = (moved[axis] / radius).clamp(-1.0, 1.0);
                }
            }
            if super::fill_target::selected(app).is_some_and(|(_, fill, _)| fill.position != position) {
                let mut params = target.target();
                params["axisPosition"] = serde_json::json!(position);
                crate::projection_gizmo::edit_in_one_step(&mut app.session, "layer.fill.projection", params, &mut drag.revision);
            }
        } else {
            let half_extent = (drag.bounds.1 - drag.bounds.0) * 0.5;
            set_offset(app, moved.clamp(-half_extent, half_extent).to_array());
        }
    }

    /// Ends the drag where the pointer left the planes
    pub(crate) fn release(&mut self, _app: &mut TextureCraftApp) {
        self.drag = None;
    }

    /// Ends the drag and puts the planes back where the press found them
    pub(crate) fn cancel(&mut self, app: &mut TextureCraftApp) {
        if let Some(drag) = self.drag.take()
            && app.session.project_id == drag.project_id
            && app.session.mesh_id == drag.mesh_id
            && super::fill_target::active(app).is_some_and(|(_, target)| target == drag.target)
        {
            if let Some(target) = drag.target {
                let mut params = target.target();
                params["axisPosition"] = serde_json::json!(drag.start_position);
                crate::projection_gizmo::edit_in_one_step(&mut app.session, "layer.fill.projection", params, &mut None);
            } else {
                set_offset(app, drag.start_offset);
            }
        }
    }

    /// The grabbing hand while a handle is dragged, the move cursor over a resting one
    pub(crate) fn cursor(&self) -> Option<Cursor> {
        match (self.drag.as_ref(), self.hover) {
            (Some(_), _) => Some(Cursor::System(CursorIcon::Grabbing)),
            (None, Some(_)) => Some(Cursor::System(CursorIcon::Move)),
            (None, None) => None,
        }
    }
}

/// Moves the planes to `offset` through the brush command scripts and agents use, when it differs
fn set_offset(app: &mut TextureCraftApp, offset: [f32; 3]) {
    if offset != app.session.tool.brush.symmetry.offset {
        app.run("tool.brush", serde_json::json!({"symmetryOffset": offset}));
    }
}
