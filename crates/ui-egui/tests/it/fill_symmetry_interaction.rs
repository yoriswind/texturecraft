//! Selected-fill symmetry controls and viewport interaction.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use texturecraft_engine::core::{LayerId, SymmetryKind};
use texturecraft_engine::geom::glam::Vec3;
use texturecraft_ui_egui::TextureCraftApp;

use crate::fill_support::{fill_app, fill_of};
use crate::{BAKE_RESOLUTION, PROPERTIES_WINDOW, SETTLE_FRAMES, STARTUP_FRAMES, TEXTURE_RESOLUTION};

fn screen(harness: &Harness<'_, TextureCraftApp>, point: Vec3) -> Pos2 {
    let rect = harness.state().viewport_rect;
    let ndc = harness.state().session.camera.project(point, rect.width() / rect.height()).unwrap();
    egui::pos2(rect.left() + (ndc.x * 0.5 + 0.5) * rect.width(), rect.top() + (0.5 - ndc.y * 0.5) * rect.height())
}

fn drag_handle(harness: &mut Harness<'_, TextureCraftApp>, from: Pos2, to: Pos2) {
    harness.hover_at(from);
    harness.run_steps(1);
    harness.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    harness.run_steps(2);
    for step in 1..=4 {
        harness.hover_at(from + (to - from) * (step as f32 / 4.0));
        harness.run_steps(1);
    }
    harness.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    harness.run_steps(2);
}

#[test]
fn toolbar_shortcut_and_settings_edit_the_fill_without_changing_the_brush() {
    let (mut harness, layer) = fill_app(json!({}), Some("triplanar"), None, PROPERTIES_WINDOW);
    let brush = harness.state().session.tool.brush.symmetry;
    harness.get_by_role_and_label(Role::Button, "Symmetry").click();
    harness.run_steps(SETTLE_FRAMES);
    assert!(fill_of(&harness, layer).sampling.symmetry.on);
    assert_eq!(harness.state().session.tool.brush.symmetry, brush);

    harness.get_by_label("Symmetry settings").click();
    harness.run_steps(SETTLE_FRAMES);
    assert!(harness.query_by_role_and_label(Role::ComboBox, "Mirror symmetry").is_some());
    harness.key_press(Key::Escape);
    harness.run_steps(SETTLE_FRAMES);
    harness.key_press(Key::L);
    harness.run_steps(SETTLE_FRAMES);
    assert!(!fill_of(&harness, layer).sampling.symmetry.on);
    assert_eq!(harness.state().session.tool.brush.symmetry, brush);
}

#[test]
fn moving_the_selected_fill_handle_is_one_undo_step() {
    let (mut harness, layer): (_, LayerId) = fill_app(json!({}), Some("triplanar"), None, PROPERTIES_WINDOW);
    harness.state_mut().run("layer.fill.projection", json!({"layer": layer.0, "symmetry": true, "symmetryType": "mirror", "symmetryAxis": "x"}));
    harness.run_steps(SETTLE_FRAMES);
    let before = fill_of(&harness, layer).sampling.symmetry;
    let history = harness.state().session.history_labels().len();
    let (lo, hi) = harness.state().session.mesh.bounds();
    let center = (lo + hi) * 0.5;
    let from = screen(&harness, center);
    let to = screen(&harness, center + Vec3::X * (hi - lo).length() * 0.15);
    drag_handle(&mut harness, from, to);
    let moved = fill_of(&harness, layer).sampling.symmetry;
    assert_eq!(moved.kind, SymmetryKind::Mirror);
    assert_ne!(moved.position, before.position);
    assert_eq!(harness.state().session.history_labels().len(), history + 1);
    harness.state_mut().session.undo().unwrap();
    assert_eq!(fill_of(&harness, layer).sampling.symmetry, before);
    harness.state_mut().session.redo().unwrap();
    assert_eq!(fill_of(&harness, layer).sampling.symmetry, moved);
}

#[test]
fn a_uv_fill_cannot_toggle_brush_symmetry_through_the_shortcut() {
    let (mut harness, layer) = fill_app(json!({}), Some("uv"), None, PROPERTIES_WINDOW);
    let brush = harness.state().session.tool.brush.symmetry;
    harness.key_press(Key::L);
    harness.run_steps(SETTLE_FRAMES);
    assert!(!fill_of(&harness, layer).sampling.symmetry.on);
    assert_eq!(harness.state().session.tool.brush.symmetry, brush);
}

#[test]
fn a_selected_mask_fill_has_its_own_symmetry() {
    use texturecraft_engine::core::EffectKind;

    let mut session = texturecraft_engine::sample_session(TEXTURE_RESOLUTION, BAKE_RESOLUTION).unwrap();
    let layer = texturecraft_engine::execute(&mut session, "layer.add.paint", &json!({})).unwrap()["layer"].as_u64().unwrap();
    let effect = texturecraft_engine::execute(&mut session, "effect.add.fill", &json!({"layer": layer, "target": "mask", "projection": "triplanar"})).unwrap()
        ["effect"]
        .as_u64()
        .unwrap();
    texturecraft_engine::execute(&mut session, "layer.select", &json!({"layer": layer, "target": effect})).unwrap();
    let mut harness = Harness::builder()
        .with_size(PROPERTIES_WINDOW)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(STARTUP_FRAMES);
    let brush = harness.state().session.tool.brush.symmetry;

    harness.key_press(Key::L);
    harness.run_steps(SETTLE_FRAMES);
    let (_, found) = harness.state().session.project().effect(LayerId(effect)).unwrap();
    let EffectKind::Fill { sampling, .. } = &found.kind else { panic!("expected a mask fill") };
    assert!(sampling.symmetry.on);
    assert_eq!(harness.state().session.tool.brush.symmetry, brush);
}

#[test]
fn dragging_a_radial_axis_moves_across_it_without_moving_along_it() {
    let (mut harness, layer) = fill_app(json!({}), Some("triplanar"), None, PROPERTIES_WINDOW);
    harness.state_mut().run(
        "layer.fill.projection",
        json!({"layer": layer.0, "symmetry": true, "symmetryType": "radial", "symmetryAxis": "y", "axisPosition": [0.1, 0.2, 0.0]}),
    );
    harness.run_steps(SETTLE_FRAMES);
    let before = fill_of(&harness, layer).sampling.symmetry;
    let (lo, hi) = harness.state().session.mesh.bounds();
    let radius = (hi - lo).length() * 0.5;
    let pivot = (lo + hi) * 0.5 + Vec3::from(before.position) * radius;
    let (from, to) = (screen(&harness, pivot), screen(&harness, pivot + Vec3::new(0.1, 0.0, 0.1) * radius));
    drag_handle(&mut harness, from, to);
    let after = fill_of(&harness, layer).sampling.symmetry;
    assert_eq!(after.position[1], before.position[1]);
    assert_ne!(after.position, before.position);
    assert_eq!(after.count, before.count);
}
