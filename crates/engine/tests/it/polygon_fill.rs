//! Polygon fill drag transitions preserve already painted targets

use serde_json::json;
use texturecraft_engine::core::Channel;
use texturecraft_engine::geom::glam::{Vec2, Vec3, Vec4};
use texturecraft_engine::geom::{Mesh, SubMesh, primitives};
use texturecraft_engine::texel::from_u16;
use texturecraft_engine::{FillMode, Session, execute};

fn crossing_tile_session(smaller_tile: u32) -> Session {
    let mesh = Mesh {
        positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, 2.0 * Vec3::X, 3.0 * Vec3::X, 2.0 * Vec3::X + Vec3::Y],
        uvs: [[0.8, 0.2], [1.2, 0.2], [0.8, 0.8], [1.6, 0.6], [1.9, 0.6], [1.6, 0.9]].map(Vec2::from_array).to_vec(),
        indices: (0..6).collect(),
        normals: vec![Vec3::Z; 6],
        tangents: vec![Vec4::X; 6],
        submeshes: vec![SubMesh { name: "Adjacent tiles".into(), material: 0, start: 0, count: 6 }],
        materials: vec!["Default".into()],
        ..Mesh::default()
    };
    let mut session = Session::new_project("Crossing", mesh, "builtin:test", None, 256).unwrap();
    execute(&mut session, "textureSet.tile.resolution", &json!({"tile": smaller_tile, "resolution": 128})).unwrap();
    session.tool.polygon_fill.mode = FillMode::Triangle;
    session
}

#[test]
fn a_uv_view_click_fills_the_displayed_triangle_across_the_tile_border() {
    let mut session = crossing_tile_session(1001);
    let layer = session.selected_layer().unwrap();

    let filled = session.polygon_fill_view_uv(Vec2::new(0.55, 0.25)).expect("the click is inside the triangle shown across the tile border");

    let image = session.doc.pixels.layer(layer, Channel::BaseColor).unwrap();
    assert_eq!(filled, 1);
    assert!(image.get((0.275 * 512.0) as u32, (0.125 * 256.0) as u32)[3] > 0);
    assert_eq!(image.get((0.82 * 512.0) as u32, (0.65 * 256.0) as u32)[3], 0);
}

#[test]
fn both_commands_map_packed_uv_boxes_to_the_displayed_triangle() {
    let mut session = crossing_tile_session(1001);
    let layer = session.selected_layer().unwrap();
    let layout = session.doc.project.texture_sets[0].block_scales();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    let history = session.history_labels().len();

    for command in ["tool.click", "tool.fill"] {
        // Left tests endpoint expansion in the smaller tile. Right tests the displayed
        // triangle extending beyond where its packed vertices are stored.
        for u in [0.45, 0.55] {
            let corner = layout.atlas_uv([u - 0.005, 0.24]);
            let opposite = layout.atlas_uv([u + 0.005, 0.26]);
            let result = execute(&mut session, command, &json!({"uv0": corner, "uv1": opposite})).unwrap();
            assert_eq!(result["triangles"], 1, "{command} at view u={u}");
            if command == "tool.fill" {
                assert_eq!(result["changed"], true);
            }
            let image = session.doc.pixels.layer(layer, Channel::BaseColor).unwrap();
            assert!(image.get((0.275 * 512.0) as u32, (0.125 * 256.0) as u32)[3] > 0);
            assert_eq!(image.get((0.82 * 512.0) as u32, (0.65 * 256.0) as u32)[3], 0);
            assert_eq!(session.history_labels().len(), history + 1);
            session.undo().unwrap();
        }
    }
}

#[test]
fn a_uv_view_click_outside_the_displayed_triangle_does_not_fill_it() {
    let mut session = crossing_tile_session(1002);
    let layer = session.selected_layer().unwrap();
    let history = session.history_labels().len();

    let result = session.polygon_fill_view_uv(Vec2::new(0.62, 0.5));

    assert!(result.is_err(), "the background click must miss");
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_none());
    assert_eq!(session.history_labels().len(), history);
    assert_eq!(session.polygon_fill_uv(Vec2::new(0.56, 0.25)).unwrap(), 1, "packed coordinates still select the triangle");
}

#[test]
fn a_uv_view_click_near_a_shared_edge_fills_the_triangle_under_the_pointer() {
    // A generated quad in tile 1001 and a separate triangle in tile 1002
    let uvs = [[0.0, 0.0], [1.0, 0.0], [0.0, 0.9], [1.0, 0.9], [1.6, 0.6], [1.9, 0.6], [1.6, 0.9]].map(Vec2::from_array);
    let positions = uvs.iter().map(|uv| uv.extend(0.0)).collect();
    let mesh = Mesh::from_parts(positions, None, uvs.to_vec(), vec![0, 1, 2, 1, 3, 2, 4, 5, 6], "Default").unwrap();
    let mut session = Session::new_project("Shared edge", mesh, "builtin:test", None, 256).unwrap();
    execute(&mut session, "textureSet.tile.resolution", &json!({"tile": 1001, "resolution": 128})).unwrap();
    session.tool.polygon_fill.mode = FillMode::Triangle;
    let layer = session.selected_layer().unwrap();

    // The pointer falls just above the diagonal and the texel center falls just below it
    let filled = session.polygon_fill_view_uv(Vec2::new(0.125, 0.6748)).expect("the shared edge is selectable");

    let image = session.doc.pixels.layer(layer, Channel::BaseColor).unwrap();
    assert_eq!(filled, 1);
    assert!(image.get(32, 32)[3] > 0, "the triangle under the pointer is painted");
    assert_eq!(image.get(96, 96)[3], 0, "the neighboring triangle stays unpainted");
}

#[test]
fn the_first_fill_paints_one_polygon_and_only_base_color() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 1), "test", None, 128).unwrap();
    let layer = session.selected_layer().unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    assert_eq!(execute(&mut session, "tool.fill", &json!({"uv": [0.25, 0.25]})).unwrap()["triangles"], 2);
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_some());
    for channel in [Channel::Roughness, Channel::Metallic, Channel::Normal, Channel::Height] {
        assert!(session.doc.pixels.layer(layer, channel).is_none());
        assert!(session.tool.enabled.contains(&channel), "the brush keeps its original channel defaults");
    }
}

#[test]
fn fill_controls_refuse_a_layer_only_blend_and_a_point_in_partial_loop_mode() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 1), "test", None, 128).unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    for mode in ["Disable", "Passthrough"] {
        assert!(execute(&mut session, "tool.fillBlending", &json!({"mode": mode})).is_err());
    }
    execute(&mut session, "tool.fillSelection", &json!({"shape": "partialLoop"})).unwrap();
    let history = session.history_labels().len();
    assert!(execute(&mut session, "tool.fill", &json!({"x": 100, "y": 100})).is_err());
    assert_eq!(session.history_labels().len(), history);
    assert_eq!(execute(&mut session, "tool.fill", &json!({"uv": [0.25, 0.25]})).unwrap()["triangles"], 2, "UV still fills a polygon");
}

#[test]
fn the_inherited_mask_eyedropper_reads_the_source_at_the_hit_uv() {
    for (instance_resolution, uv_span) in [(128, 1.0), (256, 1.0), (128, 2.0)] {
        let mut source_mesh = primitives::plane(2.0, 2);
        for position in &mut source_mesh.positions {
            position.x -= 1.5;
        }
        let mut instance_mesh = primitives::plane(2.0, 2);
        instance_mesh.materials[0] = "Instance".into();
        for position in &mut instance_mesh.positions {
            position.x += 1.5;
        }
        for uv in &mut instance_mesh.uvs {
            uv.x *= uv_span;
        }
        source_mesh.append(&instance_mesh);

        let mut session = Session::new_project("t", source_mesh, "test", None, 128).unwrap();
        let source = session.selected_layer().unwrap();
        execute(&mut session, "textureSet.resolution", &json!({"ts": 1, "resolution": instance_resolution})).unwrap();
        assert_eq!(session.caches[0].size, (128, 128));
        assert_eq!(session.caches[1].size, (instance_resolution * uv_span as u32, instance_resolution));
        execute(&mut session, "mask.add.black", &json!({"layer": source.0})).unwrap();
        execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
        execute(&mut session, "tool.fillSelection", &json!({"target": "polygonFill", "hitTest": "containedCenter"})).unwrap();
        session.polygon_fill_box_uv(Vec2::new(0.5, 0.0), Vec2::ONE).unwrap();
        let instance = execute(&mut session, "layer.instance", &json!({"layer": source.0, "ts": 1})).unwrap()["layer"].as_u64().unwrap();
        execute(&mut session, "layer.select", &json!({"layer": instance, "target": "mask"})).unwrap();
        session.viewport = Vec2::splat(400.0);
        session.camera.set_angles(0.0, 1.55);
        session.camera.ortho = true;

        let pick = |session: &mut Session, u: f32| {
            let point = Vec3::new(0.5 + 2.0 * u / uv_span, 0.0, -0.25);
            let screen = texturecraft_paint::screen_point(session.camera.view_proj(1.0), point, session.viewport).unwrap();
            execute(session, "tool.fillColorPick", &json!({"x": screen.x, "y": screen.y, "viewport": [400, 400]}))
        };
        let black = pick(&mut session, 0.25).unwrap()["maskValue"].as_f64().unwrap();
        let white = pick(&mut session, 0.75).unwrap()["maskValue"].as_f64().unwrap();
        assert!(black < 0.05 && white > 0.95, "resolution {instance_resolution}, UV span {uv_span}: {black}, {white}");
        if uv_span > 1.0 {
            assert!(pick(&mut session, 1.5).is_err(), "the instance's second UV tile has no inherited source texel");
        }
    }
}

#[test]
fn an_inherited_mask_pick_follows_the_original_uv_across_a_packed_tile_border() {
    let mut source_mesh = primitives::plane(2.0, 4);
    for position in &mut source_mesh.positions {
        position.x -= 2.5;
    }
    for uv in &mut source_mesh.uvs {
        uv.x *= 2.0;
    }
    let instance_mesh = Mesh::from_parts(
        vec![
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 1.0),
            Vec3::new(2.5, 0.0, 0.0),
            Vec3::new(3.5, 0.0, 0.0),
            Vec3::new(2.5, 0.0, 1.0),
        ],
        None,
        [[0.8, 0.2], [1.2, 0.2], [0.8, 0.8], [1.6, 0.6], [1.9, 0.6], [1.6, 0.9]].map(Vec2::from_array).to_vec(),
        vec![0, 2, 1, 3, 5, 4],
        "Instance",
    )
    .unwrap();
    source_mesh.append(&instance_mesh);

    let mut session = Session::new_project("Crossing mask", source_mesh, "test", None, 256).unwrap();
    let source = session.selected_layer().unwrap();
    execute(&mut session, "textureSet.tile.resolution", &json!({"ts": 1, "tile": 1001, "resolution": 128})).unwrap();
    assert_eq!(session.ts(), 0);
    execute(&mut session, "mask.add.black", &json!({"layer": source.0})).unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    execute(&mut session, "tool.fillSelection", &json!({"target": "polygonFill", "hitTest": "containedCenter"})).unwrap();
    session.polygon_fill_box_uv(Vec2::new(0.5, 0.0), Vec2::ONE).unwrap();

    session.viewport = Vec2::splat(400.0);
    session.camera.set_angles(0.0, 1.55);
    session.camera.ortho = true;
    let view_proj = session.camera.view_proj(1.0);
    let viewport = session.viewport;
    let screen = |point| texturecraft_paint::screen_point(view_proj, point, viewport).unwrap();
    let owner_point = screen(Vec3::new(-2.4, 0.0, -0.5));
    let left = screen(Vec3::new(1.25, 0.0, 1.0 / 12.0));
    let right = screen(Vec3::new(1.75, 0.0, 1.0 / 12.0));
    let value = |session: &mut Session, point: Vec2| {
        execute(session, "tool.fillColorPick", &json!({"x": point.x, "y": point.y, "viewport": [400, 400]})).unwrap()["maskValue"].as_f64().unwrap()
    };
    assert!(value(&mut session, owner_point) > 0.95, "same-set sampling still uses packed UV");

    let instance = execute(&mut session, "layer.instance", &json!({"layer": source.0, "ts": 1})).unwrap()["layer"].as_u64().unwrap();
    execute(&mut session, "layer.select", &json!({"layer": instance, "target": "mask"})).unwrap();
    let history = session.history_labels();
    let hit = session.pick(right, session.viewport).unwrap();
    assert_eq!(session.pick(left, session.viewport).unwrap().tri, hit.tri, "both points are on the same triangle");
    assert!((hit.uv.x - 0.275).abs() < 0.001 && (hit.uv.y - 0.125).abs() < 0.001);
    assert!(value(&mut session, left) < 0.05, "original UV on the left of the border reads the black tile");
    assert!(value(&mut session, right) > 0.95, "original UV on the right reads the white owner tile");
    assert_eq!(session.history_labels(), history);
}

#[test]
fn a_resized_drag_keeps_its_initial_paint_and_the_next_drag_uses_the_edits() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
    let layer = session.selected_layer().unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "channel": "baseColor", "color": [0.8, 0.8, 0.8]})).unwrap();
    execute(&mut session, "tool.fillSelection", &json!({"target": "polygonFill", "hitTest": "containedCenter"})).unwrap();
    session.polygon_fill_box_uv(Vec2::ZERO, Vec2::ONE).unwrap();
    let history = session.history_labels().len();
    let value = |session: &Session, x| from_u16(session.doc.pixels.layer(layer, Channel::BaseColor).unwrap().get(x, 16)[0]);

    execute(&mut session, "tool.fillBlending", &json!({"mode": "multiply", "opacity": 0.5})).unwrap();
    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "channel": "baseColor", "color": [0.5, 0.5, 0.5]})).unwrap();
    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.25, 1.0)).unwrap();
    let first_preview = value(&session, 16);
    assert!((first_preview - 0.6).abs() < 0.01);
    execute(&mut session, "tool.fillBlending", &json!({"mode": "normal", "opacity": 1.0})).unwrap();
    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "channel": "baseColor", "color": [0.2, 0.2, 0.2]})).unwrap();
    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "channel": "roughness", "value": 0.4})).unwrap();
    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.25, 1.0)).unwrap();
    assert!((value(&session, 16) - first_preview).abs() < 0.01, "an unchanged endpoint keeps that same preview");
    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.5, 1.0)).unwrap();
    assert!((value(&session, 16) - first_preview).abs() < 0.01, "the existing preview keeps its original paint");
    assert!((value(&session, 48) - first_preview).abs() < 0.01, "newly reached polygons get the same paint");
    assert!(session.doc.pixels.layer(layer, Channel::Roughness).is_none());
    assert_eq!(session.history_labels().len(), history);
    session.end_polygon_fill_box();
    assert_eq!(session.history_labels().len(), history + 1);
    session.undo().unwrap();
    assert!((value(&session, 48) - 0.8).abs() < 0.01);

    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.5, 1.0)).unwrap();
    session.end_polygon_fill_box();
    assert!((value(&session, 48) - 0.2).abs() < 0.01);
    assert!(session.doc.pixels.layer(layer, Channel::Roughness).is_some());
}

#[test]
fn a_live_fill_and_its_history_keep_intervening_display_settings() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
    let layer = session.selected_layer().unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    execute(&mut session, "tool.fillSelection", &json!({"target": "polygonFill", "hitTest": "containedCenter"})).unwrap();
    let history = session.history_labels().len();

    let quarter = session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.25, 1.0)).unwrap();
    assert!(quarter > 0);
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_some());
    execute(&mut session, "display.set", &json!({"opacity": 0.25, "rotation": 25.0})).unwrap();
    let preview_settings = session.doc.project.display.clone();
    let half = session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.5, 1.0)).unwrap();
    assert!(half > quarter);
    assert_eq!(session.doc.project.display, preview_settings);

    execute(&mut session, "display.set", &json!({"opacity": 0.75})).unwrap();
    let released_settings = session.doc.project.display.clone();
    session.end_polygon_fill_box();
    assert_eq!(session.history_labels().len(), history + 1);
    assert_eq!(session.doc.project.display, released_settings);

    session.undo().unwrap();
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_none());
    assert_eq!(session.doc.project.display, released_settings);
    session.redo().unwrap();
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_some());
    assert_eq!(session.doc.project.display, released_settings);
}

#[test]
fn mask_drags_capture_gray_and_restore_quick_mask_coverage_when_shrunk() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
    let layer = session.selected_layer().unwrap();
    execute(&mut session, "mask.add.black", &json!({})).unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    execute(&mut session, "tool.fillSelection", &json!({"target": "polygonFill", "hitTest": "containedCenter"})).unwrap();
    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "maskValue": 0.75})).unwrap();

    let half = Vec2::new(0.5, 1.0);
    let quarter = Vec2::new(0.25, 1.0);
    session.drag_polygon_fill_box_uv(Vec2::ZERO, quarter).unwrap();
    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "maskValue": 0.25})).unwrap();
    session.drag_polygon_fill_box_uv(Vec2::ZERO, half).unwrap();
    session.end_polygon_fill_box();
    assert!(session.mask_at(layer, &[(16, 16), (48, 16)]).unwrap().iter().all(|gray| (gray - 0.75).abs() < 0.01));
    session.drag_polygon_fill_box_uv(Vec2::new(0.5, 0.0), Vec2::ONE).unwrap();
    session.end_polygon_fill_box();
    assert!((session.mask_at(layer, &[(80, 16)]).unwrap()[0] - 0.25).abs() < 0.01);

    execute(&mut session, "viewport.quickMask.toggleEdit", &json!({})).unwrap();
    execute(&mut session, "tool.fillBlending", &json!({"mode": "multiply", "opacity": 0.5})).unwrap();
    let history = session.history_labels().len();
    session.drag_polygon_fill_box_uv(Vec2::ZERO, half).unwrap();
    execute(&mut session, "tool.fillBlending", &json!({"opacity": 1.0})).unwrap();
    session.drag_polygon_fill_box_uv(Vec2::ZERO, quarter).unwrap();
    session.end_polygon_fill_box();
    let mask = session.quick_mask_image(0, (128, 128));
    assert!((from_u16(mask.get(16, 16)[0]) - 0.5).abs() < 0.01);
    assert_eq!(mask.get(48, 16)[0], 0, "the abandoned polygon restores its previous coverage");
    assert_eq!(session.history_labels().len(), history, "quick mask fills do not enter undo history");
    execute(&mut session, "viewport.quickMask.toggleEdit", &json!({})).unwrap();
    assert_eq!(session.tool.polygon_fill.blend, texturecraft_engine::core::BlendMode::Multiply);
}

#[test]
fn changing_layers_during_a_box_drag_preserves_the_first_fill() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
    let first = session.selected_layer().unwrap();
    execute(&mut session, "layer.add.paint", &json!({})).unwrap();
    let second = session.selected_layer().unwrap();
    execute(&mut session, "layer.select", &json!({"layer": first.0})).unwrap();
    let history = session.history_labels().len();

    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::ONE).unwrap();
    execute(&mut session, "layer.select", &json!({"layer": second.0})).unwrap();
    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.4, 1.0)).unwrap();
    session.end_polygon_fill_box();

    assert!(session.doc.pixels.layer(first, Channel::BaseColor).is_some(), "the first layer keeps its fill");
    assert!(session.doc.pixels.layer(second, Channel::BaseColor).is_some(), "the new target receives the next fill");
    assert_eq!(session.history_labels().len(), history + 2, "each target has its own undo step");
    session.undo().unwrap();
    assert!(session.doc.pixels.layer(first, Channel::BaseColor).is_some());
    assert!(session.doc.pixels.layer(second, Channel::BaseColor).is_none());
}

#[test]
fn changing_from_content_to_mask_during_a_box_drag_preserves_content() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
    let layer = session.selected_layer().unwrap();
    execute(&mut session, "mask.add.black", &json!({})).unwrap();
    execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": "content"})).unwrap();
    let history = session.history_labels().len();

    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::ONE).unwrap();
    execute(&mut session, "layer.select", &json!({"layer": layer.0, "target": "mask"})).unwrap();
    session.drag_polygon_fill_box_uv(Vec2::ZERO, Vec2::new(0.4, 1.0)).unwrap();
    session.end_polygon_fill_box();

    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_some(), "switching to the mask keeps the content fill");
    assert_eq!(session.history_labels().len(), history + 2);
    session.undo().unwrap();
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_some());
    assert!(session.doc.project.layer(layer).unwrap().mask.as_ref().unwrap().effects.is_empty());
}

#[test]
#[ignore = "release performance measurement"]
fn benchmark_live_box_fill() {
    use std::hint::black_box;
    use std::time::Instant;

    for (name, mesh) in [("ball", primitives::material_ball()), ("sphere", primitives::sphere(1.0, 512, 256))] {
        let triangles = mesh.triangle_count();
        let mut session = Session::new_project("benchmark", mesh, "test", None, 1024).unwrap();
        let viewport = Vec2::new(1920.0, 1080.0);
        let start = Instant::now();
        session.drag_polygon_fill_box(viewport * 0.4, viewport * 0.6, viewport).unwrap();
        let first_ms = start.elapsed().as_secs_f64() * 1000.0;
        let mut times = Vec::new();
        for step in 1..=12 {
            let radius = 0.1 + step as f32 * 0.02;
            let start = Instant::now();
            black_box(session.drag_polygon_fill_box(viewport * (0.5 - radius), viewport * (0.5 + radius), viewport).unwrap());
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let (corner, opposite) = (viewport * 0.16, viewport * 0.84);
        session.drag_polygon_fill_box(corner, opposite, viewport).unwrap();
        let start = Instant::now();
        for _ in 0..1000 {
            black_box(session.drag_polygon_fill_box(corner, opposite, viewport).unwrap());
        }
        let unchanged_us = start.elapsed().as_secs_f64() * 1000.0;
        session.end_polygon_fill_box();
        let start = Instant::now();
        session.update();
        let composite_ms = start.elapsed().as_secs_f64() * 1000.0;
        times.sort_by(f64::total_cmp);
        let memory = session.memory();
        eprintln!(
            "{name}: {triangles} triangles, first={first_ms:.3} ms, growing median={:.3} ms max={:.3} ms, unchanged mean={unchanged_us:.3} us, composite={composite_ms:.3} ms, pixels={} bytes composites={} bytes cache={} bytes",
            times[6], times[11], memory.pixels, memory.composites, memory.cache
        );
    }
}

#[test]
fn a_legacy_click_uses_explicit_shared_opacity_channels_and_mask_gray() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 1), "test", None, 128).unwrap();
    let layer = session.selected_layer().unwrap();
    let independent = session.tool.polygon_fill.clone();
    execute(&mut session, "tool.brush", &json!({"opacity": 50})).unwrap();
    execute(&mut session, "tool.material", &json!({"channel": "roughness", "value": 0.8, "solo": true, "maskValue": 0.0})).unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();

    let at = json!({"uv": [0.125, 0.375]});
    assert_eq!(execute(&mut session, "tool.click", &at).unwrap(), json!({"triangles": 1}));
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_none());
    let rough = session.doc.pixels.layer(layer, Channel::Roughness).unwrap().get(16, 48);
    assert!((from_u16(rough[0]) - 0.4).abs() < 0.01);
    assert!((from_u16(rough[1]) - 0.5).abs() < 0.01);

    execute(&mut session, "mask.add.white", &json!({})).unwrap();
    execute(&mut session, "tool.click", &at).unwrap();
    let gray = |session: &Session| session.mask_at(layer, &[(16, 48)]).unwrap()[0];
    assert!((gray(&session) - 0.5).abs() < 0.01);

    session.undo().unwrap();
    execute(&mut session, "tool.material", &json!({"maskValue": 0.25})).unwrap();
    execute(&mut session, "tool.click", &at).unwrap();
    assert!((gray(&session) - 0.625).abs() < 0.01);
    assert_eq!(session.tool.polygon_fill, independent);
    for params in [json!({"target": "polygonFill", "material": "copper"}), json!({"target": "polygonFill", "maskImage": null})] {
        assert!(execute(&mut session, "tool.material", &params).is_err());
    }

    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "maskValue": 0.75})).unwrap();
    assert_eq!(execute(&mut session, "tool.fill", &at).unwrap(), json!({"triangles": 2, "changed": true}));
    assert!((gray(&session) - 0.75).abs() < 0.01);
    assert_eq!(session.tool.mask_value, 0.25);
    assert_eq!(session.tool.brush.opacity, 0.5);
    assert_eq!(session.tool.enabled, [Channel::Roughness].into_iter().collect());

    let invert = execute(&mut session, "tool.swapMaskValue", &json!({})).unwrap();
    assert_eq!(invert, json!({"maskValue": 0.75}));
    assert_eq!(session.tool.polygon_fill.mask_value, 0.75);
    let invert = execute(&mut session, "tool.swapMaskValue", &json!({"target": "polygonFill"})).unwrap();
    assert_eq!(invert, json!({"maskValue": 0.25}));
    assert_eq!(session.tool.mask_value, 0.75);
    execute(&mut session, "tool.fill", &at).unwrap();
    assert!((gray(&session) - 0.25).abs() < 0.01);
}

#[test]
fn a_legacy_point_and_box_ignore_the_polygon_fill_loop_setting() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    session.camera.set_angles(0.0, 1.55);
    session.camera.ortho = true;
    session.viewport = Vec2::splat(400.0);
    let project = session.camera.view_proj(1.0);
    let screen = |x| texturecraft_paint::screen_point(project, Vec3::new(x, 0.0, -0.7), Vec2::splat(400.0)).unwrap();
    let start = screen(-0.92);
    let end = screen(0.06);
    let point = json!({"x": start.x, "y": start.y});
    let span = json!({"x0": start.x, "y0": start.y - 1.0, "x1": end.x, "y1": end.y + 1.0});
    let layer = session.selected_layer().unwrap();
    let far_coverage = |session: &Session| session.doc.pixels.layer(layer, Channel::BaseColor).map_or(0, |image| image.get(112, 16)[3]);

    execute(&mut session, "tool.fillSelection", &json!({"shape": "wholeLoop"})).unwrap();
    execute(&mut session, "tool.fillMode", &json!({"mode": "mesh"})).unwrap();
    execute(&mut session, "tool.fillMode", &json!({})).unwrap();
    assert_eq!(execute(&mut session, "tool.click", &point).unwrap(), json!({"triangles": 1}));
    assert_eq!(far_coverage(&session), 0);

    session.undo().unwrap();
    execute(&mut session, "tool.fillSelection", &json!({"shape": "partialLoop"})).unwrap();
    let selected = execute(&mut session, "tool.click", &span).unwrap();
    assert!(selected["triangles"].as_u64().unwrap() > 1);
    assert!(selected.get("polygons").is_none());
    assert_eq!(far_coverage(&session), 0);
    session.undo().unwrap();

    let explicit = json!({"shape": "wholeLoop", "x": start.x, "y": start.y});
    assert_eq!(execute(&mut session, "tool.fill", &explicit).unwrap(), json!({"triangles": 8, "polygons": 4, "changed": true}));
    assert!(far_coverage(&session) > 0);
}

#[test]
fn a_quantized_no_op_fill_preserves_a_differently_sized_layer_image() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 1), "test", None, 128).unwrap();
    let layer = session.selected_layer().unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    let image = session.doc.pixels.layer_mut(layer, Channel::BaseColor, (64, 64));
    image.set(16, 16, &[u16::MAX, 0, 0, u16::MAX]);
    let before = image.clone();
    let history = session.history_labels().len();

    // Positive coverage enters the commit path but rounds to zero at 16-bit precision.
    execute(&mut session, "tool.fillBlending", &json!({"opacity": 1e-10})).unwrap();
    let fill = execute(&mut session, "tool.fill", &json!({"uv": [0.125, 0.375]})).unwrap();

    assert_eq!(fill, json!({"triangles": 2, "changed": false}));
    assert_eq!(session.doc.pixels.layer(layer, Channel::BaseColor), Some(&before));
    assert_eq!(session.history_labels().len(), history);
}

#[test]
fn a_quantized_no_op_fill_preserves_a_differently_sized_mask_image() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 1), "test", None, 128).unwrap();
    let layer = session.selected_layer().unwrap();
    execute(&mut session, "mask.add.black", &json!({})).unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    let point = json!({"uv": [0.125, 0.375]});
    assert_eq!(execute(&mut session, "tool.fill", &point).unwrap()["changed"], true);
    let effect = session.doc.project.layer(layer).unwrap().mask.as_ref().unwrap().effects[0].id;
    let image = session.doc.pixels.mask_mut(effect, (64, 64));
    image.set(16, 16, &[u16::MAX; 2]);
    let before = image.clone();
    let history = session.history_labels().len();

    execute(&mut session, "tool.fillBlending", &json!({"opacity": 1e-10})).unwrap();
    let fill = execute(&mut session, "tool.fill", &point).unwrap();

    assert_eq!(fill, json!({"triangles": 2, "changed": false}));
    assert_eq!(session.doc.pixels.masks.get(&effect), Some(&before));
    assert_eq!(session.history_labels().len(), history);
}

#[test]
fn an_unchanged_fill_reports_selection_without_creating_paint_or_history() {
    let mut session = Session::new_project("t", primitives::plane(2.0, 4), "test", None, 128).unwrap();
    execute(&mut session, "tool.polygonFill", &json!({})).unwrap();
    session.camera.set_angles(0.0, 1.55);
    session.camera.ortho = true;
    session.viewport = Vec2::splat(400.0);
    let start = texturecraft_paint::screen_point(session.camera.view_proj(1.0), Vec3::new(-0.92, 0.0, -0.7), session.viewport).unwrap();
    let fill = json!({"shape": "wholeLoop", "x": start.x, "y": start.y});
    let layer = session.selected_layer().unwrap();
    let history = session.history_labels().len();

    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "channel": "baseColor", "enabled": false})).unwrap();
    assert_eq!(execute(&mut session, "tool.fill", &fill).unwrap(), json!({"triangles": 8, "polygons": 4, "changed": false}));
    assert!(!session.doc.project.texture_set(0).unwrap().has_channel(Channel::SheenColor));
    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "channel": "sheenColor", "color": [0.4, 0.4, 0.4], "solo": true})).unwrap();
    assert_eq!(execute(&mut session, "tool.fill", &fill).unwrap()["changed"], false);

    execute(&mut session, "tool.material", &json!({"target": "polygonFill", "channel": "baseColor", "solo": true})).unwrap();
    execute(&mut session, "tool.fillBlending", &json!({"opacity": 0.0})).unwrap();
    assert_eq!(execute(&mut session, "tool.fill", &fill).unwrap()["changed"], false);
    assert_eq!(session.history_labels().len(), history);
    assert!(session.doc.pixels.layer(layer, Channel::BaseColor).is_none());

    execute(&mut session, "tool.fillBlending", &json!({"opacity": 1.0})).unwrap();
    assert_eq!(execute(&mut session, "tool.fill", &fill).unwrap()["changed"], true);
    assert_eq!(execute(&mut session, "tool.fill", &fill).unwrap()["changed"], false);
    assert_eq!(session.history_labels().len(), history + 1);
}
