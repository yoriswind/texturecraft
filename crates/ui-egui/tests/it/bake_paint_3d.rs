//! Brush input on two adjacent low-poly faces with a wide gap between their UV islands

use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use texturecraft_engine::{Session, core::BakePaintTarget, geom::glam::Vec2};
use texturecraft_ui_egui::{TextureCraftApp, state::Mode};

const LOW: &[u8] = b"v -1 -1 0
v 0 -1 0
v 1 -1 0
v -1 1 0
v 0 1 0
v 1 1 0
vt 0 0
vt 0.3 0
vt 0.3 1
vt 0 1
vt 0.7 0
vt 1 0
vt 1 1
vt 0.7 1
f 1/1 2/2 5/3 4/4
f 2/5 3/6 6/7 5/8
";

fn harness(target: BakePaintTarget) -> Harness<'static, TextureCraftApp> {
    with_mesh(target, LOW)
}

fn with_mesh(target: BakePaintTarget, mesh: &[u8]) -> Harness<'static, TextureCraftApp> {
    let mut s = Session::from_mesh_bytes("low.obj", mesh, 128, "Bake brush").unwrap();
    s.camera.yaw = 0.0;
    s.camera.pitch = 0.0;
    s.add_high_poly_bytes("high.obj", LOW.to_vec()).unwrap();
    let mut h = Harness::builder()
        .with_size(vec2(1800.0, 1200.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, s));
    let ui = &mut h.state_mut().ui;
    ui.mode = Mode::Baking;
    ui.bake_visualization.map_preview = false;
    ui.bake_paint_brush.on = true;
    ui.bake_paint_brush.target = target;
    // Normal targets the same amount across overlapping pointer updates.
    ui.bake_paint_brush.cage_blend = texturecraft_ui_egui::bake_mode::CagePaintBlend::Normal;
    // Cage takes signed displacement, while Skew takes a 0..1 amount.
    ui.bake_paint_brush.value = if target == BakePaintTarget::Cage { -0.75 } else { 0.25 };
    h.run_steps(4);
    assert!(h.state().ui.bake_paint_brush.on);
    h
}

fn pointer(h: &mut Harness<'_, TextureCraftApp>, pos: Pos2, pressed: Option<bool>) {
    let events = &mut h.input_mut().events;
    events.push(Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.step();
}

fn picked(app: &TextureCraftApp, pos: Pos2) -> Vec2 {
    let at = pos - app.viewport_rect.min;
    app.session.pick(Vec2::new(at.x, at.y), app.session.viewport).unwrap().uv
}

fn start_cage_drag() -> Harness<'static, TextureCraftApp> {
    let mut h = harness(BakePaintTarget::Cage);
    let center = h.state().viewport_rect.center();
    pointer(&mut h, center - vec2(95.0, 0.0), Some(true));
    pointer(&mut h, center - vec2(60.0, 0.0), None);
    assert!(h.state().session.doc.bake_paint.contains_key(&(0, BakePaintTarget::Cage)));
    h
}

fn finish_drag_without_another_edit(h: &mut Harness<'_, TextureCraftApp>) {
    let center = h.state().viewport_rect.center();
    let before = h.state().session.doc.bake_paint.clone();
    pointer(h, center + vec2(40.0, 0.0), None);
    pointer(h, center + vec2(80.0, 0.0), Some(false));
    assert_eq!(h.state().session.doc.bake_paint.len(), before.len());
    for (key, map) in before {
        assert!(map == h.state().session.doc.bake_paint[&key], "a cancelled stroke changed the map");
    }
}

fn command(h: &mut Harness<'_, TextureCraftApp>, id: &str, params: serde_json::Value) {
    let context = h.ctx.clone();
    let request = serde_json::json!({"id": id, "params": params});
    let reply = texturecraft_ui_egui::control::handle(h.state_mut(), &context, "command.run", &request);
    assert_eq!(reply["ok"], true, "{reply}");
}

#[test]
fn losing_focus_requires_a_fresh_bake_brush_press() {
    let mut h = start_cage_drag();
    h.input_mut().events.push(Event::WindowFocused(false));
    h.step();
    h.input_mut().events.push(Event::WindowFocused(true));
    finish_drag_without_another_edit(&mut h);
}

#[test]
fn a_control_camera_move_ends_the_drag_without_reprojecting_its_last_point() {
    let mut h = start_cage_drag();
    let revision = h.state().session.document_revision();
    let last = h.state().viewport_rect.center() - vec2(60.0, 0.0);
    let old = picked(h.state(), last);
    command(&mut h, "camera.set", serde_json::json!({"target":[0.5, 0.0, 0.0]}));
    assert_eq!(h.state().session.document_revision(), revision);
    assert!(old.distance(picked(h.state(), last)) > 0.4);
    finish_drag_without_another_edit(&mut h);
    command(&mut h, "edit.undo", serde_json::json!({}));
    assert!(h.state().session.doc.bake_paint.is_empty());
}

#[test]
fn a_projection_change_before_the_drag_threshold_requires_a_fresh_press() {
    let mut h = harness(BakePaintTarget::Cage);
    let center = h.state().viewport_rect.center();
    pointer(&mut h, center - vec2(60.0, 0.0), Some(true));
    command(&mut h, "camera.orthographic", serde_json::json!({}));
    finish_drag_without_another_edit(&mut h);
    pointer(&mut h, center, Some(true));
    pointer(&mut h, center, Some(false));
    assert!(h.state().session.doc.bake_paint.contains_key(&(0, BakePaintTarget::Cage)));
}

#[test]
fn undo_during_a_drag_preserves_redo_even_after_release() {
    let mut h = start_cage_drag();
    command(&mut h, "edit.undo", serde_json::json!({}));
    finish_drag_without_another_edit(&mut h);
    command(&mut h, "edit.redo", serde_json::json!({}));
    assert!(h.state().session.doc.bake_paint.contains_key(&(0, BakePaintTarget::Cage)));
}

#[test]
fn undo_and_redo_cannot_revive_a_drag_on_the_same_history_entry() {
    let mut h = start_cage_drag();
    command(&mut h, "edit.undo", serde_json::json!({}));
    command(&mut h, "edit.redo", serde_json::json!({}));
    finish_drag_without_another_edit(&mut h);
}

#[test]
fn a_second_cage_command_keeps_its_own_undo_step() {
    let mut h = start_cage_drag();
    let key = (0, BakePaintTarget::Cage);
    let before = h.state().session.doc.bake_paint[&key].clone();
    command(&mut h, "bake.cage.paint", serde_json::json!({"points":[[0.9,0.1]], "value":0.0}));
    finish_drag_without_another_edit(&mut h);
    command(&mut h, "edit.undo", serde_json::json!({}));
    assert_eq!(h.state().session.doc.bake_paint[&key].sample(Vec2::new(0.9, 0.1)), before.sample(Vec2::new(0.9, 0.1)));
    command(&mut h, "edit.undo", serde_json::json!({}));
    assert!(!h.state().session.doc.bake_paint.contains_key(&key));
}

#[test]
fn resuming_a_control_stroke_after_a_viewport_edit_starts_a_separate_undo_step() {
    let mut h = harness(BakePaintTarget::Cage);
    let key = (0, BakePaintTarget::Cage);
    let id = "bake.cage.paint";
    command(&mut h, id, serde_json::json!({"points":[[0.9,0.1]], "value":0.0}));
    let first = h.state().session.doc.bake_paint[&key].clone();
    let center = h.state().viewport_rect.center();
    pointer(&mut h, center - vec2(95.0, 0.0), Some(true));
    pointer(&mut h, center - vec2(60.0, 0.0), None);
    let viewport = h.state().session.doc.bake_paint[&key].clone();
    assert_ne!(first, viewport);

    for x in [0.8, 0.7] {
        command(&mut h, id, serde_json::json!({"points":[[x,0.1]], "value":0.0, "continue":true}));
    }
    let resumed = h.state().session.doc.bake_paint[&key].clone();
    assert_ne!(resumed, viewport);
    finish_drag_without_another_edit(&mut h);
    command(&mut h, "edit.undo", serde_json::json!({}));
    assert!(h.state().session.doc.bake_paint[&key] == viewport);
    command(&mut h, "edit.undo", serde_json::json!({}));
    assert!(h.state().session.doc.bake_paint[&key] == first);
    command(&mut h, "edit.redo", serde_json::json!({}));
    assert!(h.state().session.doc.bake_paint[&key] == viewport);
    command(&mut h, "edit.redo", serde_json::json!({}));
    assert!(h.state().session.doc.bake_paint[&key] == resumed);
}

#[test]
fn a_gap_smaller_than_the_brush_does_not_get_a_connecting_dab() {
    let obj = std::str::from_utf8(LOW).unwrap().replace("0.3", "0.48").replace("0.7", "0.52");
    let mut h = with_mesh(BakePaintTarget::Cage, obj.as_bytes());
    h.state_mut().ui.bake_paint_brush.radius = 0.05;
    h.state_mut().ui.bake_paint_brush.hardness = 1.0;
    let center = h.state().viewport_rect.center();
    let to = center + vec2(20.5, 0.0);
    pointer(&mut h, center - vec2(20.5, 0.0), Some(true));
    let revision = h.state().session.document_revision();
    pointer(&mut h, to, None);
    assert_eq!(h.state().session.document_revision(), revision.wrapping_add(1), "one pointer update edits the map once across both islands");
    pointer(&mut h, to, Some(false));
    let map = &h.state().session.doc.bake_paint[&(0, BakePaintTarget::Cage)];
    assert!(map.sample(Vec2::new(0.48, 0.5)) < 0.5);
    assert!(map.sample(Vec2::new(0.52, 0.5)) < 0.5);
    assert_eq!(map.sample(Vec2::new(0.5, 0.548)), 1.0, "outside both endpoint footprints");
}

#[test]
fn a_single_triangle_crossing_mixed_tiles_keeps_its_packed_stroke_straight() {
    let map = mixed_tile_stroke(0.8, 1001, 512, Vec2::new(0.49, 0.07), Vec2::new(0.52, 0.1));
    assert!(map.sample(Vec2::new(0.51, 0.09)) < 0.5);
    assert_eq!(map.sample(Vec2::new(0.50875, 0.05875)), 1.0, "the chord between expanded endpoints must stay clear");
}

#[test]
fn crossing_a_small_tiles_unused_space_does_not_paint_the_next_tile() {
    let map = mixed_tile_stroke(0.4, 1002, 256, Vec2::new(0.24, 0.21), Vec2::new(0.52, 0.21));
    assert!(map.sample(Vec2::new(0.245, 0.21)) < 0.5);
    assert!(map.sample(Vec2::new(0.51, 0.21)) < 0.5);
    assert_eq!(map.sample(Vec2::new(0.75, 0.42)), 1.0, "padding expanded into the neighbouring tile");
}

fn mixed_tile_stroke(u: f32, tile: u32, resolution: u32, from: Vec2, to: Vec2) -> std::sync::Arc<texturecraft_engine::bake::BakePaintMap> {
    // The first face belongs to 1002 but reaches into 1001. The second keeps 1001 active.
    let mesh =
        format!("v -1 -1 0\nv 1 -1 0\nv 0 1 0\nv -1 1 0\nvt {u} 0.8\nvt 1.6 0.8\nvt 1.4 0.1\nvt 0 0\nvt 0.5 0\nvt 0 0.5\nf 1/1 2/2 3/3\nf 1/4 3/5 4/6\n");
    let mut h = with_mesh(BakePaintTarget::Cage, mesh.as_bytes());
    command(&mut h, "textureSet.tile.resolution", serde_json::json!({"tile":tile, "resolution":resolution}));
    // Keep the triangle's lower corner inside the paintable viewport.
    h.state_mut().session.camera.distance *= 2.0;
    h.state_mut().ui.bake_paint_brush.radius = 0.004;
    h.state_mut().ui.bake_paint_brush.hardness = 1.0;
    h.run_steps(3);

    let app = h.state();
    let session = &app.session;
    let indices = session.mesh.tri(0).unwrap();
    let [a, b, c] = indices.map(|i| session.mesh.uvs[i]);
    let [p, q, r] = indices.map(|i| session.mesh.positions[i]);
    let screen = |uv: Vec2| {
        let area = (b - a).perp_dot(c - a);
        let point = p + (q - p) * ((uv - a).perp_dot(c - a) / area) + (r - p) * ((b - a).perp_dot(uv - a) / area);
        let ndc = session.camera.project(point, session.viewport.x / session.viewport.y).unwrap();
        app.viewport_rect.center() + vec2(ndc.x * session.viewport.x, -ndc.y * session.viewport.y) * 0.5
    };
    let (start, end) = (screen(from), screen(to));
    assert!(app.viewport_rect.contains(start) && app.viewport_rect.contains(end));
    assert!(picked(app, start).distance(from) < 0.0001);
    assert!(picked(app, end).distance(to) < 0.0001);
    pointer(&mut h, start, Some(true));
    pointer(&mut h, end, None);
    pointer(&mut h, end, Some(false));
    h.state().session.doc.bake_paint[&(0, BakePaintTarget::Cage)].clone()
}

#[test]
fn a_bend_inside_one_pixel_follows_the_uv_edge_instead_of_the_chord() {
    let vertices = std::str::from_utf8(LOW).unwrap().split_once("vt ").unwrap().0;
    let obj = format!("{vertices}vt 0 0.8\nvt 0.5 0.1\nvt 1 0.8\nvt 0 0.9\nvt 0.5 0.2\nvt 1 0.9\nf 1/1 2/2 5/5 4/4\nf 2/2 3/3 6/6 5/5\n");
    let mut h = with_mesh(BakePaintTarget::Cage, obj.as_bytes());
    h.state_mut().session.camera.distance *= 20.0;
    h.state_mut().ui.bake_paint_brush.radius = 0.002;
    h.state_mut().ui.bake_paint_brush.hardness = 1.0;
    let center = h.state().viewport_rect.center();
    let tip = picked(h.state(), center);
    let chord = picked(h.state(), center - vec2(0.5, 0.0)).lerp(picked(h.state(), center + vec2(0.5, 0.0)), 0.5);
    assert!(tip.distance(chord) > 0.01);
    let to = center + vec2(8.5, 0.0);
    pointer(&mut h, center - vec2(8.5, 0.0), Some(true));
    pointer(&mut h, to, None);
    pointer(&mut h, to, Some(false));
    let map = &h.state().session.doc.bake_paint[&(0, BakePaintTarget::Cage)];
    assert!(map.sample(tip) < 0.5, "the shared edge must be painted");
    assert_eq!(map.sample(chord), 1.0, "the straight shortcut must stay clear");
}

#[test]
fn cage_drag_crosses_the_model_without_painting_between_uv_islands() {
    let mut h = harness(BakePaintTarget::Cage);
    let center = h.state().viewport_rect.center();
    let from = center - vec2(50.0, 0.0);
    let to = center + vec2(50.0, 0.0);
    let left = picked(h.state(), from);
    let right = picked(h.state(), to);
    assert!(left.distance(right) > 0.4);
    pointer(&mut h, from, Some(true));
    pointer(&mut h, center - vec2(15.0, 0.0), None);
    pointer(&mut h, center + vec2(15.0, 0.0), None);
    pointer(&mut h, to, Some(false));

    let s = &mut h.state_mut().session;
    let key = (s.ts(), BakePaintTarget::Cage);
    let map = s.doc.bake_paint.get(&key).expect("a 3D cage stroke");
    assert!((map.sample(left) - 0.25).abs() < 0.01);
    assert!((map.sample(right) - 0.25).abs() < 0.01);
    assert_eq!(map.sample(left.lerp(right, 0.5)), 1.0);
    // Ask the archive's version planner independently of the save operation.
    // Until the coverage format is allocated it must refuse this exact data.
    match s.project_snapshot().save_format_version() {
        Ok(_) => {
            let loaded = Session::from_project_bytes(&s.to_project_bytes().unwrap()).unwrap();
            let restored = &loaded.doc.bake_paint[&key];
            assert!(restored.has_cage_overlay());
            assert!((restored.sample(left) - 0.25).abs() < 0.01);
            assert!((restored.sample(right) - 0.25).abs() < 0.01);
            assert_eq!(restored.sample(left.lerp(right, 0.5)), 1.0);
        }
        Err(texturecraft_engine::formats::FormatError::Invalid(message)) => {
            assert_eq!(message, "cage paint with authored coverage requires a newer project format");
            let error = s.to_project_bytes().expect_err("unsupported authored coverage must not be silently discarded");
            assert_eq!(error.to_string(), texturecraft_engine::formats::FormatError::Invalid(message).to_string());
        }
        Err(error) => panic!("unexpected archive capability error: {error}"),
    }
    s.undo().unwrap();
    assert!(!s.doc.bake_paint.contains_key(&key));
    let loaded = Session::from_project_bytes(&s.to_project_bytes().unwrap()).unwrap();
    assert!(!loaded.doc.bake_paint.contains_key(&key));
}

#[test]
fn skew_click_hits_the_low_poly_only_while_visible_and_starts_a_new_undo_step() {
    let mut h = harness(BakePaintTarget::Skew);
    let center = h.state().viewport_rect.center();
    let a = center - vec2(32.0, 0.0);
    let b = center + vec2(32.0, 0.0);
    let uv = picked(h.state(), a);
    let other = picked(h.state(), b);
    h.state_mut().ui.bake_visualization.project_mesh.shown = false;
    pointer(&mut h, a, Some(true));
    pointer(&mut h, a, Some(false));
    assert!(h.state().session.doc.bake_paint.is_empty());
    h.state_mut().ui.bake_visualization.project_mesh.shown = true;
    for at in [a, b] {
        pointer(&mut h, at, Some(true));
        pointer(&mut h, at, Some(false));
    }
    let s = &mut h.state_mut().session;
    let key = (s.ts(), BakePaintTarget::Skew);
    let map = s.doc.bake_paint.get(&key).expect("a 3D skew dab");
    assert!((map.sample(other) - 0.25).abs() < 0.01);
    s.undo().unwrap();
    assert_eq!(s.doc.bake_paint[&key].sample(other), 0.0);
    assert!((s.doc.bake_paint[&key].sample(uv) - 0.25).abs() < 0.01);
}

#[test]
fn cage_drag_from_another_material_starts_on_the_active_set() {
    let obj = std::str::from_utf8(LOW).unwrap().replace("f 1/1", "usemtl Left\nf 1/1").replace("f 2/5", "usemtl Right\nf 2/5");
    let mut h = with_mesh(BakePaintTarget::Cage, obj.as_bytes());
    let center = h.state().viewport_rect.center();
    let a = center - vec2(45.0, 0.0);
    let b = center + vec2(45.0, 0.0);
    let app = h.state();
    let s = &app.session;
    let active = |at: Pos2| {
        let local = at - app.viewport_rect.min;
        s.texture_set_at(Vec2::new(local.x, local.y), s.viewport) == Some(s.ts())
    };
    assert_ne!(active(a), active(b));
    let (from, to) = if active(a) { (b, a) } else { (a, b) };
    let other = picked(app, from);
    let here = picked(app, to);
    pointer(&mut h, from, Some(true));
    pointer(&mut h, from.lerp(center, 0.5), None);
    assert!(h.state().session.doc.bake_paint.is_empty());
    pointer(&mut h, to, None);
    pointer(&mut h, to, Some(false));
    let s = &h.state().session;
    let map = s.doc.bake_paint.get(&(s.ts(), BakePaintTarget::Cage)).expect("a stroke on the active set");
    assert_eq!(s.doc.bake_paint.len(), 1);
    assert_eq!(map.sample(other), 1.0);
    assert!((map.sample(here) - 0.25).abs() < 0.01);
}

#[test]
fn narrow_cage_stroke_crosses_a_continuous_triangle_edge() {
    let square = b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3 4/4\n";
    check_narrow_stroke(square);
}

#[test]
fn narrow_cage_stroke_crosses_the_center_of_a_triangle_fan() {
    use std::fmt::Write as _;
    let mut fan = String::from("v 0 0 0\nvt 0.5 0.5\n");
    for k in 0..8 {
        let angle = ((k % 4) as f32 + 0.5) * std::f32::consts::FRAC_PI_4;
        let p = Vec2::from_angle(angle) * if k < 4 { 1.0 } else { -1.0 };
        let uv = p * 0.5 + Vec2::splat(0.5);
        writeln!(fan, "v {} {} 0\nvt {} {}", p.x, p.y, uv.x, uv.y).unwrap();
    }
    for i in 2..10 {
        let j = if i == 9 { 2 } else { i + 1 };
        writeln!(fan, "f 1/1 {i}/{i} {j}/{j}").unwrap();
    }
    check_narrow_stroke(fan.as_bytes());
}

#[test]
fn narrow_cage_stroke_crosses_multiple_triangles_per_pixel() {
    check_narrow_stroke(dense_strip().as_bytes());
}

fn dense_strip() -> String {
    use std::fmt::Write as _;
    let mut strip = String::new();
    const COLUMNS: usize = 512;
    for i in 0..=COLUMNS {
        let u = i as f32 / COLUMNS as f32;
        let x = u * 2.0 - 1.0;
        writeln!(strip, "v {x} -1 0\nv {x} 1 0\nvt {u} 0\nvt {u} 1").unwrap();
    }
    for i in 0..COLUMNS {
        let [a, b, c, d] = [1, 2, 3, 4].map(|j| 2 * i + j);
        writeln!(strip, "f {a}/{a} {c}/{c} {d}/{d} {b}/{b}").unwrap();
    }
    strip
}

fn check_narrow_stroke(square: &[u8]) {
    let mut h = with_mesh(BakePaintTarget::Cage, square);
    h.state_mut().session.camera.distance *= 7.0;
    h.state_mut().ui.bake_paint_brush.radius = 0.002;
    h.state_mut().ui.bake_paint_brush.hardness = 1.0;
    let center = h.state().viewport_rect.center();
    let from = center - vec2(12.5, 0.0);
    let to = center + vec2(12.5, 0.0);
    let uv = picked(h.state(), center);
    pointer(&mut h, from, Some(true));
    pointer(&mut h, to, None);
    pointer(&mut h, to, Some(false));
    let s = &h.state().session;
    let map = &s.doc.bake_paint[&(s.ts(), BakePaintTarget::Cage)];
    assert!(map.sample(uv) < 0.5, "a continuous edge must stay painted");
}

#[test]
fn a_straight_drag_uses_the_same_soft_edge_as_the_uv_brush() {
    check_soft_stroke(harness(BakePaintTarget::Cage));
}

#[test]
fn a_dense_strip_does_not_add_dabs_to_a_straight_uv_line() {
    check_soft_stroke(with_mesh(BakePaintTarget::Cage, dense_strip().as_bytes()));
}

fn check_soft_stroke(mut h: Harness<'static, TextureCraftApp>) {
    h.state_mut().ui.bake_paint_brush.radius = 0.08;
    h.state_mut().ui.bake_paint_brush.hardness = 0.0;
    let center = h.state().viewport_rect.center();
    let from = center - vec2(65.0, 0.0);
    let to = center - vec2(12.0, 0.0);
    let points = [picked(h.state(), from).to_array(), picked(h.state(), to).to_array()];
    pointer(&mut h, from, Some(true));
    pointer(&mut h, to, None);
    pointer(&mut h, to, Some(false));
    let s = &mut h.state_mut().session;
    let key = (s.ts(), BakePaintTarget::Cage);
    let on_model = s.doc.bake_paint[&key].clone();
    s.undo().unwrap();
    texturecraft_engine::execute(
        s,
        "bake.cage.paint",
        &serde_json::json!({"points": points, "signedStrength":-0.75, "blend":"normal", "radius":0.08, "hardness":0.0}),
    )
    .unwrap();
    let expected = &s.doc.bake_paint[&key];
    // Signed Cage paint lives in the overlay. Compare the composed samples.
    for y in 0..128 {
        for x in 0..128 {
            let uv = Vec2::new((x as f32 + 0.5) / 128.0, (y as f32 + 0.5) / 128.0);
            assert!((on_model.sample(uv) - expected.sample(uv)).abs() < 0.001, "extra dabs changed brush hardness at {uv:?}");
        }
    }
}

#[test]
fn a_map_preview_paints_the_visible_low_poly_even_if_hidden_in_setup() {
    let mut h = harness(BakePaintTarget::Cage);
    h.state_mut().ui.bake_visualization.project_mesh.shown = false;
    h.state_mut().ui.bake_visualization.map_preview = true;
    h.state_mut().ui.bake_visualization.map_preview_size = texturecraft_engine::core::BakeResolution::R256;
    h.state_mut().ui.dock.focus(texturecraft_ui_egui::docking::Panel::MeshMapSettings);
    h.run_steps(3);
    let at = h.state().viewport_rect.center() - vec2(32.0, 0.0);
    pointer(&mut h, at, Some(true));
    assert!(h.state().session.bake_preview_active());
    pointer(&mut h, at, Some(false));
    assert!(h.state().session.doc.bake_paint.contains_key(&(0, BakePaintTarget::Cage)));
}

#[test]
fn additive_cage_stroke_does_not_repeat_a_shared_frame_boundary() {
    fn stroke(split: bool) -> (f32, f32) {
        let mut h = harness(BakePaintTarget::Cage);
        command(&mut h, "camera.orthographic", serde_json::json!({}));
        h.run_steps(3);
        let center = h.state().viewport_rect.center();
        // Stay on the left face and its single UV island.
        let [a, b, c] = [-20.0, 0.0, 20.0].map(|x| center + vec2(x - 100.0, 0.0));
        let [ua, ub, uc] = [a, b, c].map(|p| picked(h.state(), p));
        let brush = &mut h.state_mut().ui.bake_paint_brush;
        brush.cage_blend = texturecraft_ui_egui::bake_mode::CagePaintBlend::Add;
        brush.value = -0.1;
        brush.spacing = 0.5;
        // One interval per half, two intervals for the whole line.
        brush.radius = ua.distance(uc) * 0.505 / brush.spacing;
        brush.hardness = 1.0;
        assert!(ub.distance(ua.lerp(uc, 0.5)) < 0.0001);
        let prior_edits = h.state().session.steps_added();
        pointer(&mut h, a, Some(true));
        if split {
            pointer(&mut h, b, None);
        }
        pointer(&mut h, c, None);
        pointer(&mut h, c, Some(false));
        let session = &mut h.state_mut().session;
        let key = (0, BakePaintTarget::Cage);
        let map = &session.doc.bake_paint[&key];
        let samples = (map.sample(ub), map.sample(uc));
        assert_eq!(session.steps_added(), prior_edits + 1);
        session.undo().unwrap();
        assert!(!session.doc.bake_paint.contains_key(&key));
        samples
    }

    let (whole_middle, whole_end) = stroke(false);
    let (split_middle, split_end) = stroke(true);

    // Distinct overlapping dabs must still accumulate under Add.
    let mut h = harness(BakePaintTarget::Cage);
    let s = &mut h.state_mut().session;
    let params = serde_json::json!({"points":[[0.5,0.5],[0.51,0.5]],"radius":0.05,"hardness":1.0,"signedStrength":-0.1,"blend":"add","dabsOnly":true});
    texturecraft_engine::execute(s, "bake.cage.paint", &params).unwrap();
    let sample = s.doc.bake_paint[&(s.ts(), BakePaintTarget::Cage)].sample(Vec2::new(0.505, 0.5));
    assert!(sample < 0.85, "distinct overlapping dabs must accumulate, got {sample}");

    assert!(whole_middle < 0.99 && whole_end < 0.99, "expected whole-stroke coverage at middle={whole_middle} and end={whole_end}");
    assert!(
        (whole_middle - split_middle).abs() < 0.001 && (whole_end - split_end).abs() < 0.001,
        "stroke samples differ: whole middle={whole_middle}, split middle={split_middle}, whole end={whole_end}, split end={split_end}"
    );
}
