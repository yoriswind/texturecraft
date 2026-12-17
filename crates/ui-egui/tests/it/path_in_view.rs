//! The Path tool in the 2D view: placing previews the path, and points are edited where they are drawn

use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::core::LayerId;
use texturecraft_engine::execute;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::state::ViewLayout;

type AppHarness<'a> = Harness<'a, TextureCraftApp>;

// Three points left to right across the middle of the 2D view's texture
const A: Pos2 = pos2(600.0, 500.0);
const B: Pos2 = pos2(700.0, 500.0);
const C: Pos2 = pos2(800.0, 500.0);

/// A Path tool session whose texture fills the test pointer coordinates in the 2D view
fn harness() -> AppHarness<'static> {
    let mut session = texturecraft_engine::sample_session(256, 64).unwrap();
    execute(&mut session, "layer.add.paint", &serde_json::Value::Null).unwrap();
    execute(&mut session, "tool.select", &json!({"tool": "path"})).unwrap();
    // Tall enough that the 2D view's texture square takes A, B and C
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 1500.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    h.state_mut().ui.layout = ViewLayout::Only2D;
    h.state_mut().ui.prefs.language = "en".into();
    h.run_steps(4);
    h
}

/// Advance one input frame, optionally changing the primary button's state
fn pointer(h: &mut AppHarness<'_>, pos: Pos2, pressed: Option<bool>) {
    let events = &mut h.input_mut().events;
    events.push(Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.step();
}

/// Send a complete pointer click and allow the resulting preview to update
fn click(h: &mut AppHarness<'_>, at: Pos2) {
    pointer(h, at, Some(true));
    pointer(h, at, Some(false));
    h.run_steps(2);
}

/// Reveal a Path toolbar control using the same scroll arrows available to the user.
fn toolbar_click(h: &mut AppHarness<'_>, label: &str) {
    for step in 0..16 {
        let left = h.query_by_label("Scroll left").map(|node| node.rect());
        let right = h.query_by_label("Scroll right").map(|node| node.rect());
        let target = h.query_all_by_label(label).find(|node| {
            let rect = node.rect();
            rect.center().y < 80.0
                && left.is_none_or(|arrow| rect.left() >= arrow.right())
                && right.is_none_or(|arrow| rect.right() <= arrow.left())
                && h.ctx.content_rect().contains_rect(rect)
        });
        if let Some(node) = target {
            node.click();
            h.run_steps(3);
            return;
        }
        assert!(left.is_some() && right.is_some(), "no toolbar scroll arrows for {label}");
        let move_left = h.query_all_by_label(label).any(|node| left.is_some_and(|arrow| node.rect().right() < arrow.right())) || step >= 8;
        let arrow = if move_left { "Scroll left" } else { "Scroll right" };
        h.get_by_label(arrow).click();
        h.run_steps(30);
    }
    panic!("Path toolbar control did not become visible: {label}");
}

/// Move through several frames so the test exercises drag grouping as well as its final position
fn drag(h: &mut AppHarness<'_>, from: Pos2, to: Pos2) {
    pointer(h, from, Some(true));
    for k in 1..=6 {
        pointer(h, from + (to - from) * (k as f32 / 6.0), None);
    }
    pointer(h, to, Some(false));
    h.run_steps(2);
}

#[test]
fn an_automatic_tangent_click_is_neutral_and_a_drag_is_one_undo() {
    let mut h = harness();
    for point in [A, B, C, B] {
        click(&mut h, point);
    }
    let original = h.state().session.tool.path.points.clone();
    let outgoing = B + (C - A) / 6.0;

    click(&mut h, outgoing);
    assert_eq!(h.state().session.tool.path.points, original);
    assert!(h.state().session.tool.path.point_style(1).tangents.is_none());

    drag(&mut h, outgoing, outgoing + egui::vec2(14.0, -30.0));
    let path = &h.state().session.tool.path;
    assert_eq!(path.points, original);
    let tangents = path.point_style(1).tangents.unwrap();
    assert!(tangents.outgoing[1].abs() > 0.001);
    assert_eq!(tangents.incoming(), tangents.outgoing.map(|axis| -axis));

    h.state_mut().session.undo().unwrap();
    assert!(h.state().session.tool.path.point_style(1).tangents.is_none());
    h.state_mut().session.redo().unwrap();
    assert_eq!(h.state().session.tool.path.point_style(1).tangents, Some(tangents));
}

#[test]
fn a_tangent_drag_releases_ownership_when_an_independent_edit_changes_the_style() {
    let mut h = harness();
    for point in [A, B, C, B] {
        click(&mut h, point);
    }
    let outgoing = B + (C - A) / 6.0;
    pointer(&mut h, outgoing, Some(true));
    pointer(&mut h, outgoing + egui::vec2(14.0, -20.0), None);
    let session = &mut h.state_mut().session;
    assert!(session.tool.path.point_style(1).tangents.is_some());
    execute(session, "path.pointStyle", &json!({"index": 1, "opacityScale": 0.5})).unwrap();
    let edited = session.tool.path.point_style(1);

    pointer(&mut h, outgoing + egui::vec2(22.0, -35.0), None);
    pointer(&mut h, outgoing, Some(false));
    assert_eq!(h.state().session.tool.path.point_style(1), edited);
}

#[test]
fn the_mesh_snap_choice_drives_path_placement_in_the_3d_view() {
    use texturecraft_engine::geom::glam::Vec2;
    use texturecraft_engine::paint::path::MeshSnap;
    use texturecraft_engine::path_tool::PathSnapCache;

    let (mut h, center, _) = split_harness();
    toolbar_click(&mut h, "Mesh snap");
    h.run_steps(2);
    h.get_by_label("Snap to vertices").click();
    h.run_steps(2);
    let pointer = center + egui::vec2(21.0, 13.0);
    let view = h.state().viewport_rect;
    let session = &h.state().session;
    let local = Vec2::new(pointer.x - view.left(), pointer.y - view.top());
    let expected = PathSnapCache::default().pick(session, local, session.viewport, MeshSnap::Vertex).unwrap();
    assert_ne!(expected, session.pick(local, session.viewport).unwrap().pos);

    click(&mut h, pointer);
    assert_eq!(h.state().session.tool.path.points, vec![expected]);
}

#[test]
fn the_3d_point_gizmo_moves_a_group_in_one_undo_step() {
    let (mut h, center, _) = split_harness();
    click(&mut h, center);
    click(&mut h, center + egui::vec2(44.0, 0.0));
    assert!(h.state_mut().session.select_path_points([0, 1]));
    toolbar_click(&mut h, "Show point transform gizmo");
    h.run_steps(2);

    let app = h.state();
    let rect = app.viewport_rect;
    let pivot = app.session.path_selection_pivot().unwrap();
    let ndc = app.session.camera.project(pivot, rect.width() / rect.height()).unwrap();
    let handle = rect.center() + egui::vec2(ndc.x * rect.width() * 0.5, -ndc.y * rect.height() * 0.5);
    let original = app.session.tool.path.points.clone();
    click(&mut h, handle);
    assert_eq!(h.state().session.tool.path.points, original, "clicking the gizmo does not insert a point");
    drag(&mut h, handle, handle + egui::vec2(26.0, 18.0));
    let moved = &h.state().session.tool.path.points;
    assert_eq!(moved.len(), 2);
    assert_ne!(*moved, original);
    assert!((moved[0] - original[0]).abs_diff_eq(moved[1] - original[1], 1e-4));
    h.state_mut().session.undo().unwrap();
    assert_eq!(h.state().session.tool.path.points, original);
    assert!(h.state().session.tool.path.display.gizmo.visible, "the drag created one step after the visibility change");

    toolbar_click(&mut h, "Select path points in a rectangle");
    h.run_steps(2);
    drag(&mut h, handle, handle + egui::vec2(1.0, -30.0));
    assert_eq!(h.state().session.tool.path.points, original, "the enabled marquee owns this drag even on the gizmo");
    assert_eq!(h.state().session.tool.path.selected_point_indices().count(), 0);
}

#[test]
fn the_remapped_angle_hold_creates_a_straight_segment_until_release() {
    let mut h = harness();
    h.state_mut().ui.keymap.insert("ui.hold.pathAngle".into(), "K".into());
    h.run_steps(2);
    click(&mut h, A);
    let held = |pressed| Event::Key { key: Key::K, physical_key: Some(Key::K), pressed, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.push(held(true));
    h.step();
    click(&mut h, A + egui::vec2(110.0, 10.0));

    let path = &h.state().session.tool.path;
    assert_eq!(path.points.len(), 2);
    assert!((path.points[1].y - path.points[0].y).abs() < 1e-5);
    assert!(path.point_style(1).straight_in);

    h.input_mut().events.push(held(false));
    h.step();
    click(&mut h, C + egui::vec2(0.0, 35.0));
    let path = &h.state().session.tool.path;
    assert_eq!(path.points.len(), 3);
    assert!(!path.point_style(2).straight_in);
}

#[test]
fn the_selected_3d_path_point_has_independent_size_and_opacity_edits() {
    let mut h = harness();
    h.state_mut().ui.layout = ViewLayout::Only3D;
    let point = h.state_mut().session.append_path_point(texturecraft_engine::geom::glam::Vec3::ZERO, false).unwrap();
    h.run_steps(4);
    let original = h.state().session.tool.path.point_style(point);

    let size = h.get_by_role_and_label(egui::Role::Slider, "Point size (%)").rect();
    drag(&mut h, size.center(), pos2(size.right() - size.width() * 0.2, size.center().y));
    let raised = h.state().session.tool.path.point_style(point);
    assert!(raised.size_scale > original.size_scale);
    assert_eq!(raised.opacity_scale, original.opacity_scale);

    let opacity = h.get_by_role_and_label(egui::Role::Slider, "Point opacity (%)").rect();
    click(&mut h, opacity.center());
    let edited = h.state().session.tool.path.point_style(point);
    assert!(edited.opacity_scale < original.opacity_scale);
    assert_eq!(edited.size_scale, raised.size_scale);

    h.state_mut().session.undo().unwrap();
    assert_eq!(h.state().session.tool.path.point_style(point), raised);
    h.state_mut().session.undo().unwrap();
    assert_eq!(h.state().session.tool.path.point_style(point), original);
}

#[test]
fn select_all_and_marquee_change_the_selection_without_moving_the_path() {
    let mut h = harness();
    for point in [A, B, C] {
        click(&mut h, point);
    }
    let positions = h.state().session.tool.path.points.clone();
    let selection = |h: &AppHarness<'_>| h.state().session.tool.path.selected_point_indices().collect::<Vec<_>>();
    assert_eq!(selection(&h), [2]);

    h.event(Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    h.run_steps(2);
    assert_eq!(selection(&h), [0, 1, 2]);

    toolbar_click(&mut h, "Select path points in a rectangle");
    h.run_steps(2);
    drag(&mut h, A - egui::vec2(20.0, 20.0), B + egui::vec2(20.0, 20.0));
    assert_eq!(selection(&h), [0, 1]);
    assert_eq!(h.state().session.tool.path.points, positions);

    h.state_mut().session.undo().unwrap();
    assert_eq!(selection(&h), [0, 1, 2]);
}

#[test]
fn the_rotated_uv_marquee_selects_points_inside_the_screen_rectangle() {
    let mut h = harness();
    h.state_mut().ui.uv_rotation = std::f32::consts::FRAC_PI_4;
    h.run_steps(2);
    let inside = B + egui::vec2(10.0, -10.0);
    let outside = B + egui::vec2(44.0, -5.0);
    click(&mut h, inside);
    click(&mut h, outside);
    let original = h.state().session.tool.path.points.clone();
    assert_eq!(original.len(), 2);

    toolbar_click(&mut h, "Select path points in a rectangle");
    h.run_steps(2);
    drag(&mut h, B - egui::vec2(20.0, 20.0), B + egui::vec2(20.0, 20.0));
    let path = &h.state().session.tool.path;
    assert_eq!(path.selected_point_indices().collect::<Vec<_>>(), [0]);
    assert_eq!(path.points, original);
}

#[test]
fn the_remove_button_names_the_selection_it_will_delete() {
    let mut h = harness();
    for point in [A, B, C] {
        click(&mut h, point);
    }
    let original = h.state().session.tool.path.points.clone();
    assert!(!h.get_all_by_label("Remove point").next().unwrap().accesskit_node().is_disabled());

    assert!(h.state_mut().session.select_path_points([0, 1]));
    h.run_steps(2);
    let label = "Remove selected points";
    h.get_all_by_label(label).next().unwrap().scroll_to_me();
    h.run_steps(30);
    h.get_all_by_label(label).next().unwrap().click();
    h.run_steps(2);
    assert_eq!(h.state().session.tool.path.points, [original[2]]);

    h.state_mut().session.undo().unwrap();
    assert_eq!(h.state().session.tool.path.points, original);
}

/// Dispatch an unmodified tool key and settle the resulting UI state
fn key(h: &mut AppHarness<'_>, key: Key) {
    h.input_mut().events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

/// The path sublayers of the selected layer: (id, stored paths)
fn path_sublayers(h: &AppHarness<'_>) -> Vec<(LayerId, usize)> {
    let s = &h.state().session;
    let layer = s.doc.project.layer(s.selected_layer().unwrap()).unwrap();
    layer.content_effects.iter().filter_map(|e| s.paths(e.id).map(|p| (e.id, p.len()))).collect()
}

#[test]
fn the_viewport_places_a_favorite_preset_and_escape_preserves_the_draft() {
    use texturecraft_engine::path_tool::PathPreset;

    let (mut h, center, _) = split_harness();
    click(&mut h, center + egui::vec2(-40.0, 28.0));
    click(&mut h, center + egui::vec2(40.0, 28.0));
    let original = h.state().session.tool.path.points.clone();
    toolbar_click(&mut h, "Path presets");
    h.run_steps(2);
    h.get_by_label("Add Arch to Path favorites").click();
    h.run_steps(2);
    assert!(h.state().session.tool.path.display.preset_favorites.contains(PathPreset::Arch));
    assert_eq!(h.state().session.tool.path.points, original);
    assert!(h.get_by_label("Favorite Path presets").rect().is_positive());

    h.get_by_label("Arch").click();
    h.run_steps(2);
    assert_eq!(h.state().session.tool.path.points, original, "choosing a preset waits for placement");
    key(&mut h, Key::Escape);
    assert_eq!(h.state().session.tool.path.points, original, "Escape disarms the picker without canceling the draft");

    toolbar_click(&mut h, "Path presets");
    h.run_steps(2);
    h.get_by_label("Arch").click();
    h.run_steps(2);
    click(&mut h, center);
    assert_eq!(h.state().session.tool.path.points.len(), 5);
    assert_ne!(h.state().session.tool.path.points, original);
    h.state_mut().session.undo().unwrap();
    assert_eq!(h.state().session.tool.path.points, original, "one undo restores the prior 3D curve");
    assert!(h.state().session.tool.path.display.preset_favorites.contains(PathPreset::Arch));
}

#[test]
fn the_toolbar_path_list_hides_a_stored_path_and_undo_restores_it() {
    let mut h = harness();
    for at in [A, B, C] {
        click(&mut h, at);
    }
    toolbar_click(&mut h, "Apply");
    h.run_steps(2);
    assert!(h.state().session.tool.path.points.is_empty(), "Apply commits the draft before listing stored paths");
    let [(effect, 1)] = path_sublayers(&h)[..] else { panic!("expected one applied path") };
    let before = h.state().session.history_labels().len();

    toolbar_click(&mut h, "Paths");
    h.run_steps(2);
    h.get_by_label("Hide path in Paths menu").click();
    h.run_steps(2);
    assert!(h.state().session.paths(effect).unwrap()[0].hidden);
    assert_eq!(h.state().session.history_labels().len(), before + 1);

    h.state_mut().session.undo().unwrap();
    assert!(!h.state().session.paths(effect).unwrap()[0].hidden);
}

/// Channel images painted in path sublayer `eid`
fn painted_channels(h: &AppHarness<'_>, eid: LayerId) -> usize {
    h.state().session.doc.pixels.layers.iter().filter(|((id, _), _)| *id == eid).count()
}

#[test]
fn erase_path_from_the_shelf_activates_the_path_tool() {
    let mut h = harness();
    h.state_mut().run("tool.select", json!({"tool": "paint"}));
    h.run_steps(3);
    h.get_all_by_role(egui::Role::Button)
        .find(|b| b.rect().left() < 40.0 && b.accesskit_node().label().is_some_and(|label| label.starts_with("Path")))
        .expect("Path shelf button")
        .click_secondary();
    h.run_steps(3);
    h.get_by_label("Erase path").click();
    h.run_steps(3);
    assert_eq!(h.state().session.tool.tool, texturecraft_engine::Tool::Path);
    assert!(serde_json::to_value(&h.state().session.tool.path).unwrap()["erase"] == true);
}

#[test]
fn erase_path_from_the_curve_menu_and_switch_back_in_properties() {
    let mut h = harness();
    click(&mut h, A);
    click(&mut h, C);
    let points = h.state().session.tool.path.points.clone();
    key(&mut h, Key::Enter);
    let [(eid, 1)] = path_sublayers(&h)[..] else { panic!("expected one path") };
    let erased = |h: &AppHarness<'_>| h.state().session.stored_path_states(eid)[0].erase;
    open_path_menu(&mut h, B);
    h.query_all_by_label("Erase path").find(|n| n.rect().center().distance(B) < 200.0).expect("curve menu").click();
    h.run_steps(3);
    assert!(erased(&h));
    assert_eq!(h.state().session.tool.path.points, points);
    h.get_by_label("Brush path").click();
    h.run_steps(3);
    assert!(!erased(&h));
    assert_eq!(h.state().session.tool.path.points, points);
    key(&mut h, Key::Escape);
    let row = h.get_by_label("Path 1").rect().center();
    h.get_by_label("Path 1").click_secondary();
    h.run_steps(3);
    h.query_all_by_label("Erase path").find(|n| n.rect().center().distance(row) < 150.0).expect("row menu").click();
    h.run_steps(3);
    assert!(erased(&h));
}

fn open_path_menu(h: &mut AppHarness<'_>, pos: Pos2) {
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerMoved(pos));
        h.input_mut().events.push(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
    assert!(egui::Popup::is_any_open(&h.ctx));
}

fn dismiss_path_menu(h: &mut AppHarness<'_>, center: Pos2) {
    click(h, center - egui::vec2(40.0, 0.0));
    click(h, center + egui::vec2(40.0, 0.0));
    let points = h.state().session.tool.path.points.clone();
    open_path_menu(h, center);

    let outside = center - egui::vec2(0.0, 55.0);
    click(h, outside);

    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert_eq!(h.state().session.tool.path.points, points);
    click(h, outside);
    assert_eq!(h.state().session.tool.path.points.len(), points.len() + 1);
}

#[test]
fn dismissing_the_path_menu_leaves_the_uv_curve_alone() {
    let (mut h, _, center) = split_harness();
    dismiss_path_menu(&mut h, center);
}

#[test]
fn dismissing_the_path_menu_leaves_the_surface_curve_alone() {
    let (mut h, center, _) = split_harness();
    dismiss_path_menu(&mut h, center);
}

#[test]
fn placing_points_previews_the_path_and_enter_applies_it_as_one_step() {
    let mut h = harness();
    let steps = h.state().session.history_labels().len();
    for at in [A, B, C] {
        click(&mut h, at);
    }
    assert_eq!(h.state().session.tool.path.points.len(), 3);
    let [(eid, 1)] = path_sublayers(&h)[..] else { panic!("the preview is a path in a path sublayer: {:?}", path_sublayers(&h)) };
    assert!(painted_channels(&h, eid) > 0, "the preview painted");
    assert_eq!(h.state().session.history_labels().len(), steps, "no undo step while placing");
    key(&mut h, Key::Enter);
    assert_eq!(h.state().session.history_labels().len(), steps + 1);
    assert_eq!(h.state().session.undo_label(), Some("Path"));
    assert!(h.state().session.tool.path.points.is_empty());
    assert_eq!(path_sublayers(&h), vec![(eid, 1)]);
}

/// Applying with the pointer commits the preview without leaving the current texture set
#[test]
fn apply_button_commits_the_path_in_the_current_texture_set() {
    let mut h = harness();
    assert!(h.get_all_by_label("Apply").next().unwrap().accesskit_node().is_disabled());
    let steps = h.state().session.history_labels().len();
    let texture_set = h.state().session.ts();
    for at in [A, B, C] {
        click(&mut h, at);
    }
    let paths = path_sublayers(&h);
    let preview = h.state().session.doc.pixels.layers.clone();

    // Path controls share the horizontally scrolling brush toolbar
    h.get_all_by_label("Apply").next().unwrap().scroll_to_me();
    h.run_steps(30);
    assert!(!h.get_all_by_label("Apply").next().unwrap().accesskit_node().is_disabled());
    h.get_all_by_label("Apply").next().unwrap().click();
    h.run_steps(2);

    assert_eq!(h.state().session.ts(), texture_set);
    assert_eq!(h.state().session.history_labels().len(), steps + 1);
    assert!(h.state().session.tool.path.points.is_empty());
    assert_eq!(path_sublayers(&h), paths);
    assert_eq!(h.state().session.doc.pixels.layers, preview);
    assert!(h.get_all_by_label("Apply").next().unwrap().accesskit_node().is_disabled());
}

#[test]
fn clicking_an_applied_path_edits_it_and_dragging_a_point_changes_it() {
    let mut h = harness();
    for at in [A, B, C] {
        click(&mut h, at);
    }
    key(&mut h, Key::Enter);
    let [(eid, 1)] = path_sublayers(&h)[..] else { panic!("one path") };
    let stored = |h: &AppHarness<'_>| h.state().session.paths(eid).unwrap()[0].points.clone();
    let before = stored(&h);
    let steps = h.state().session.history_labels().len();

    // A click on the path's curve opens it for editing without repainting it
    click(&mut h, A.lerp(B, 0.5));
    assert_eq!(h.state().session.tool.path.editing, Some((eid, 0)));
    assert_eq!(h.state().session.history_labels().len(), steps, "opening a path repaints nothing");

    drag(&mut h, B, B + egui::vec2(0.0, 60.0));
    let after = stored(&h);
    assert_eq!(after.len(), 3);
    assert_eq!((after[0], after[2]), (before[0], before[2]));
    assert!(after[1][1] > before[1][1], "the dragged point moved down: {:?} -> {:?}", before[1], after[1]);
    assert_eq!(h.state().session.history_labels().len(), steps + 1, "the edit is one step");
}

#[test]
fn clicking_the_2d_view_preserves_a_stored_3d_path_being_edited() {
    let mut session =
        texturecraft_engine::Session::new_project("t", texturecraft_engine::geom::primitives::sphere(1.0, 24, 12), "builtin:test", None, 128).unwrap();
    session.camera.yaw = 0.0;
    session.camera.pitch = 0.0;
    session.update();
    let report = execute(&mut session, "tool.path", &json!({"points": [[140, 210], [260, 210]], "viewport": [400, 400], "commit": true})).unwrap();
    execute(&mut session, "path.edit", &json!({"effect": report["committed"]["effect"], "index": 0})).unwrap();
    let before = session.doc.clone();
    let path = session.tool.path.clone();
    let history = session.history_labels();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.layout = ViewLayout::Split;
    harness.run_steps(4);
    let view_3d = harness.state().viewport_rect;
    let view_2d_center = pos2(view_3d.right() + view_3d.width() * 0.5, view_3d.center().y);

    click(&mut harness, view_2d_center);

    assert_eq!(harness.state().session.tool.path, path);
    assert!(harness.state().toasts.iter().any(|t| t.text == "Finish or cancel the path first; it is in the 3D view"), "the click says why it was ignored");
    assert_eq!(harness.state().session.doc.project, before.project);
    assert_eq!(harness.state().session.doc.pixels.layers, before.pixels.layers);
    assert_eq!(harness.state().session.history_labels(), history);
}

#[test]
fn clicking_the_curve_inserts_a_point_and_backspace_removes_the_selected_one() {
    let mut h = harness();
    for at in [A, B, C] {
        click(&mut h, at);
    }
    let path = |h: &AppHarness<'_>| h.state().session.tool.path.clone();
    let before = path(&h).points;
    click(&mut h, B.lerp(C, 0.5));
    let after = path(&h);
    assert_eq!(after.points.len(), 4, "inserted, not appended");
    assert_eq!(after.selected, Some(2));
    assert_eq!((after.points[1], after.points[3]), (before[1], before[2]));
    assert!(after.points[2].x > before[1].x && after.points[2].x < before[2].x);

    // B, not A: clicking the first point closes the path
    click(&mut h, B);
    assert_eq!(path(&h).selected, Some(1));
    key(&mut h, Key::Backspace);
    assert_eq!(path(&h).points, vec![after.points[0], after.points[2], after.points[3]]);

    // Undo brings the point back and keeps the path; again, the inserted point goes
    let undo = |h: &mut AppHarness<'_>| {
        h.input_mut().events.push(Event::Key { key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
        h.run_steps(2);
    };
    undo(&mut h);
    assert_eq!(path(&h).points, after.points);
    undo(&mut h);
    assert_eq!(path(&h).points, before);
    assert!(!path_sublayers(&h).is_empty(), "the path is still there");
}

/// A split view over a sphere with the Path tool, plus the centres of the 3D and the 2D view
fn split_harness() -> (AppHarness<'static>, Pos2, Pos2) {
    let mut session =
        texturecraft_engine::Session::new_project("t", texturecraft_engine::geom::primitives::sphere(1.0, 24, 12), "builtin:test", None, 128).unwrap();
    session.camera.yaw = 0.0;
    session.camera.pitch = 0.0;
    session.update();
    execute(&mut session, "layer.add.paint", &serde_json::Value::Null).unwrap();
    execute(&mut session, "tool.select", &json!({"tool": "path"})).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.layout = ViewLayout::Split;
    harness.run_steps(4);
    let view_3d = harness.state().viewport_rect;
    let center_3d = view_3d.center();
    let center_2d = pos2(view_3d.right() + view_3d.width() * 0.5, view_3d.center().y);
    (harness, center_3d, center_2d)
}

#[test]
fn clicking_the_2d_view_keeps_points_placed_in_3d_and_says_why() {
    let (mut h, center_3d, center_2d) = split_harness();
    click(&mut h, center_3d);
    click(&mut h, center_3d + egui::vec2(40.0, 0.0));
    let path = h.state().session.tool.path.clone();
    assert_eq!((path.points.len(), path.uv), (2, false));
    assert!(h.state().toasts.is_empty());

    click(&mut h, center_2d);

    assert_eq!(h.state().session.tool.path, path, "the placed points stay");
    assert!(h.state().toasts.iter().any(|t| t.text == "Finish or cancel the path first; it is in the 3D view"));

    // Placing in the same view still works afterwards
    click(&mut h, center_3d + egui::vec2(0.0, 40.0));
    assert_eq!(h.state().session.tool.path.points.len(), 3);
}

#[test]
fn clicking_the_3d_view_keeps_points_placed_in_2d_and_says_why() {
    let (mut h, center_3d, center_2d) = split_harness();
    click(&mut h, center_2d);
    click(&mut h, center_2d + egui::vec2(40.0, 0.0));
    let path = h.state().session.tool.path.clone();
    assert_eq!((path.points.len(), path.uv), (2, true));

    click(&mut h, center_3d);

    assert_eq!(h.state().session.tool.path, path, "the placed points stay");
    assert!(h.state().toasts.iter().any(|t| t.text == "Finish or cancel the path first; it is in the 2D view"));
}

#[test]
fn an_empty_path_can_start_in_either_view() {
    let (mut h, center_3d, center_2d) = split_harness();
    click(&mut h, center_3d);
    assert_eq!((h.state().session.tool.path.points.len(), h.state().session.tool.path.uv), (1, false));
    h.state_mut().session.cancel_path();
    click(&mut h, center_2d);
    assert_eq!((h.state().session.tool.path.points.len(), h.state().session.tool.path.uv), (1, true));
    assert!(h.state().toasts.is_empty());
}

/// A primary click with Shift held, in two frames like `click`
fn shift_click(h: &mut AppHarness<'_>, at: Pos2) {
    h.input_mut().events.push(Event::ModifiersChanged(Modifiers::SHIFT));
    for pressed in [true, false] {
        let events = &mut h.input_mut().events;
        events.push(Event::PointerMoved(at));
        events.push(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT });
        h.step();
    }
    h.input_mut().events.push(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
}

#[test]
fn shift_click_places_a_corner_point_in_one_undo_step() {
    let mut h = harness();
    click(&mut h, A);
    shift_click(&mut h, B);
    click(&mut h, C);
    assert_eq!(h.state().session.tool.path.points.len(), 3);
    assert_eq!(h.state().session.tool.path.corner_flags(), vec![false, true, false]);

    // Shift+click on the curve inserts a corner there
    shift_click(&mut h, A.lerp(B, 0.5));
    assert_eq!(h.state().session.tool.path.points.len(), 4);
    assert_eq!(h.state().session.tool.path.corner_flags(), vec![false, true, true, false]);

    // Undo takes the inserted corner back, as a single step
    h.state_mut().session.undo().unwrap();
    assert_eq!(h.state().session.tool.path.corner_flags(), vec![false, true, false]);
}

#[test]
fn corner_button_toggles_the_selected_point_and_is_off_without_one() {
    let mut h = harness();
    let button = "Corner point (Shift+click places one)";
    for at in [A, B, C] {
        click(&mut h, at);
    }

    // The last placed point is selected
    h.get_all_by_label(button).next().unwrap().scroll_to_me();
    h.run_steps(30);
    assert!(!h.get_all_by_label(button).next().unwrap().accesskit_node().is_disabled());
    h.get_all_by_label(button).next().unwrap().click();
    h.run_steps(2);
    assert_eq!(h.state().session.tool.path.corner_flags(), vec![false, false, true]);

    h.get_all_by_label(button).next().unwrap().click();
    h.run_steps(2);
    assert!(h.state().session.tool.path.corner_flags().is_empty());

    // With no point selected the button is disabled
    h.state_mut().session.tool.path.selected = None;
    h.run_steps(2);
    assert!(h.get_all_by_label(button).next().unwrap().accesskit_node().is_disabled());
}
