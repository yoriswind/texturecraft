use egui::{Color32, Ui};
use serde_json::json;
use texturecraft_engine::paint::path::surface_length;
use texturecraft_engine::path_tool::{PathDisplay, PathGizmoMode, PathGizmoSettings};

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::theme::Tokens;

pub(crate) const TOGGLE_PREVIEW: &str = "path.togglePreview";

pub(crate) fn color(preference: Option<[u8; 3]>, fallback: Color32) -> Color32 {
    preference.map_or(fallback, |[r, g, b]| Color32::from_rgb(r, g, b))
}

pub(crate) fn properties(app: &mut TextureCraftApp, ui: &mut Ui) {
    let path = &app.session.tool.path;
    let mut preview = path.display.preview;
    let has_3d_path = !path.uv && !path.points.is_empty();
    if ui.checkbox(&mut preview, tr("Preview next segment")).on_hover_text(app.bindings.tip(tr("Preview the path to the pointer"), TOGGLE_PREVIEW)).changed() {
        app.run(TOGGLE_PREVIEW, json!({}));
    }

    if has_3d_path {
        let samples = crate::viewport::active_surface(app, ui);
        let length = format!("{:.4}", surface_length(&samples));
        ui.label(trf("Path length: {length} world units", &[("length", &length)]))
            .on_hover_text(tr("Measured along the sampled 3D surface. Gaps where the path misses the surface do not count."));
    }

    egui::CollapsingHeader::new(tr("Path display")).show(ui, |ui| appearance(app, ui));
    egui::CollapsingHeader::new(tr("Path snapping and gizmo")).show(ui, |ui| gizmo_properties(app, ui));
}

fn appearance(app: &mut TextureCraftApp, ui: &mut Ui) {
    let original = app.session.tool.path.display;
    let mut display = original;
    let tk = Tokens::get(ui.ctx());

    ui.checkbox(&mut display.overlay, tr("Show path overlay"));
    ui.checkbox(&mut display.normals, tr("Surface normals (3D)"));
    ui.checkbox(&mut display.tangents, tr("Tangent handles"));
    ui.checkbox(&mut display.direction, tr("Direction arrows"));
    ui.add(egui::Slider::new(&mut display.handle_radius, PathDisplay::HANDLE_RADIUS_RANGE).text(tr("Handle size")));
    ui.add(egui::Slider::new(&mut display.line_width, PathDisplay::LINE_WIDTH_RANGE).text(tr("Line width")));
    color_row(ui, tr("Curve color"), &mut display.curve_color, tk.viewport_accent);
    color_row(ui, tr("Handle color"), &mut display.handle_color, tk.viewport_accent);
    apply_settings(app, ui, display, original);
}

fn gizmo_properties(app: &mut TextureCraftApp, ui: &mut Ui) {
    let original = app.session.tool.path.display;
    let mut display = original;
    ui.add(egui::Slider::new(&mut display.angle_step, PathDisplay::ANGLE_STEP_RANGE).text(tr("Segment angle step (°)"))).on_hover_text(app.bindings.tip(
        tr("Hold the angle snap key while adding a point. If mesh snap is active, the mesh feature nearest the snapped ray takes precedence."),
        "ui.hold.pathAngle",
    ));
    ui.checkbox(&mut display.gizmo.visible, tr("Show point transform gizmo"));
    ui.horizontal(|ui| {
        for (mode, label) in [(PathGizmoMode::Move, tr("Move")), (PathGizmoMode::Rotate, tr("Rotate")), (PathGizmoMode::Scale, tr("Scale"))] {
            ui.selectable_value(&mut display.gizmo.mode, mode, label);
        }
    });
    ui.add(egui::Slider::new(&mut display.gizmo.size, PathGizmoSettings::SIZE_RANGE).text(tr("Gizmo size")));
    ui.add(egui::Slider::new(&mut display.gizmo.move_step, PathGizmoSettings::MOVE_STEP_RANGE).text(tr("Move step")).fixed_decimals(3))
        .on_hover_text(tr("World units in 3D, UV units in 2D. Zero allows free movement."));
    ui.add(egui::Slider::new(&mut display.gizmo.turn_step, PathGizmoSettings::TURN_STEP_RANGE).text(tr("Rotate step (°)")))
        .on_hover_text(tr("Zero allows free rotation."));
    ui.add(egui::Slider::new(&mut display.gizmo.scale_step, PathGizmoSettings::SCALE_STEP_RANGE).text(tr("Scale step (%)")))
        .on_hover_text(tr("Zero allows free scaling."));
    apply_settings(app, ui, display, original);
}

fn apply_settings(app: &mut TextureCraftApp, ui: &Ui, display: PathDisplay, original: PathDisplay) {
    // One undo step per pointer gesture, including a drag within a color picker.
    let continuing = ui.scope_id().with(("path_display_drag", app.session.project_id));
    let (down, began) = ui.input(|input| (input.pointer.any_down(), input.pointer.any_pressed()));
    if began {
        ui.data_mut(|data| data.remove::<bool>(continuing));
    }
    if display != original {
        let checkpoint = !ui.data(|data| data.get_temp::<bool>(continuing)).unwrap_or(false);
        if app.session.set_path_display(display, checkpoint) && down {
            ui.data_mut(|data| data.insert_temp(continuing, true));
        }
    }
    if !down {
        ui.data_mut(|data| data.remove::<bool>(continuing));
    }
}

fn color_row(ui: &mut Ui, label: &str, preference: &mut Option<[u8; 3]>, fallback: Color32) {
    ui.horizontal(|ui| {
        ui.label(label);
        let [r, g, b, _] = fallback.to_array();
        let mut choice = preference.unwrap_or([r, g, b]);
        if ui.color_edit_button_srgb(&mut choice).on_hover_text(label).changed() {
            *preference = Some(choice);
        }
        if preference.is_some() && ui.small_button(tr("Use theme")).clicked() {
            *preference = None;
        }
    });
}
