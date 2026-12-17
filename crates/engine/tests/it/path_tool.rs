//! The Path tool (stroked and filled paths, 3D and 2D) and brush symmetry, driven through commands.

use serde_json::{Value, json};
use texturecraft_engine::core::{Channel, EffectKind, LayerId, PathPointStyle};
use texturecraft_engine::geom::glam::{Affine3A, Vec2, Vec3, Vec4};
use texturecraft_engine::geom::{Mesh, primitives};
use texturecraft_engine::{Session, execute};

const RES: f32 = 256.0;

fn session(mesh: Mesh) -> Session {
    let mut s = Session::new_project("t", mesh, "builtin:test", None, 256).unwrap();
    s.viewport = Vec2::new(400.0, 400.0);
    s.camera.yaw = 0.0;
    s.camera.pitch = 0.0;
    s.update();
    execute(&mut s, "tool.material", &json!({"channel": "baseColor", "color": [1.0, 0.0, 0.0]})).unwrap();
    execute(&mut s, "tool.brush", &json!({"size": 6, "hardness": 90})).unwrap();
    s
}

fn red_uv(s: &Session, u: f32, v: f32) -> bool {
    let c = s.caches[0].composite.value(Channel::BaseColor, (u * RES) as u32, (v * RES) as u32);
    c[0] > 0.85 && c[1] < 0.15
}

/// Is the surface under a viewport point painted red?
fn red_at(s: &Session, x: f32, y: f32) -> bool {
    let hit = s.pick(Vec2::new(x, y), s.viewport).unwrap();
    red_uv(s, hit.uv.x, hit.uv.y)
}

#[test]
fn path_stroke_paints_along_the_curve() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let r = execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]]})).unwrap();
    assert_eq!(r["points"], 3);
    assert_eq!(s.tool.tool, texturecraft_engine::Tool::Path);
    assert!(red_at(&s, 200.0, 180.0), "the path is previewed before it is applied");
    let r = execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    assert!(r["committed"]["stamps"].as_u64().unwrap() > 10, "{r}");
    assert_eq!(r["points"], 0, "commit clears the path");
    for (x, y) in [(140.0, 210.0), (200.0, 180.0), (260.0, 210.0), (170.0, 191.0)] {
        assert!(red_at(&s, x, y), "on the curve at {x},{y}");
    }
    assert!(!red_at(&s, 200.0, 240.0), "below the curve");
    assert!(!red_at(&s, 200.0, 130.0), "above the curve");
    // One undo step
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert!(!red_at(&s, 200.0, 180.0));
    // Errors: no points, points off the mesh
    assert!(execute(&mut s, "tool.path", &json!({"commit": true})).is_err());
    assert!(execute(&mut s, "tool.path", &json!({"points": [[2, 2]]})).is_err());
}

#[test]
fn uv_path_strokes_in_texture_space() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.5, 0.45], [0.8, 0.5]], "commit": true})).unwrap();
    assert!(red_uv(&s, 0.5, 0.45) && red_uv(&s, 0.2, 0.5) && red_uv(&s, 0.8, 0.5));
    assert!(!red_uv(&s, 0.5, 0.6));
}

#[test]
fn erase_path_replays_in_order_and_keeps_its_points_after_loading() {
    let mut s = session(wall());
    let first = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, 0.5], [0.9, 0.5]], "commit": true})).unwrap();
    let eid = first["committed"]["effect"].as_u64().unwrap();
    let cut = json!({"uvPoints": [[0.5, 0.2], [0.5, 0.5], [0.5, 0.8]], "corners": [false, true], "erase": true});
    execute(&mut s, "tool.path", &cut).unwrap();
    assert!(!red_uv(&s, 0.5, 0.5), "the preview cuts the crossing");
    assert!(red_uv(&s, 0.2, 0.5), "the rest survives");
    execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    let saved = serde_json::to_string(&s.doc.project).unwrap();
    s.doc.project = serde_json::from_str(&saved).unwrap();
    let edit = json!({"effect": eid, "index": 1});
    execute(&mut s, "path.edit", &edit).unwrap();
    let points = s.tool.path.points.clone();
    assert_eq!(execute(&mut s, "tool.path", &json!({})).unwrap()["erase"], true);
    execute(&mut s, "tool.path", &json!({"erase": false})).unwrap();
    assert!(red_uv(&s, 0.5, 0.5) && red_uv(&s, 0.5, 0.3));
    assert_eq!(s.tool.path.points, points);
    assert!(s.tool.path.is_corner(1));
    execute(&mut s, "tool.path", &json!({"erase": true, "commit": true})).unwrap();
    assert!(!red_uv(&s, 0.5, 0.5));
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.4, 0.5], [0.6, 0.5]], "erase": false, "commit": true})).unwrap();
    assert!(red_uv(&s, 0.5, 0.5), "a later stroke can cover the cut");
    execute(&mut s, "path.remove", &json!({"effect": eid, "index": 2})).unwrap();
    assert!(!red_uv(&s, 0.5, 0.5));
    execute(&mut s, "path.remove", &edit).unwrap();
    assert!(red_uv(&s, 0.5, 0.5), "removing the eraser restores the crossing");
}

#[test]
fn erase_path_survives_an_older_writer_saving_the_untouched_curve() {
    use texturecraft_engine::core::{EffectKind, LayerId};

    let mut s = Session::new_project("Paths", primitives::builtin("sphere").unwrap(), "builtin:sphere", None, 128).unwrap();
    let report = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]], "erase": true, "commit": true})).unwrap();
    let effect = LayerId(report["committed"]["effect"].as_u64().unwrap());
    let mut older = Session::from_project_bytes(&s.to_project_bytes().unwrap()).unwrap();

    // The previous writer emits only the fields it knows and keeps paint as opaque JSON
    let EffectKind::Path(paths) = &mut older.doc.project.effect_mut(effect).unwrap().kind else { panic!("path sublayer") };
    let mut shape = serde_json::to_value(&paths[0]).unwrap();
    shape.as_object_mut().unwrap().retain(|key, _| matches!(key.as_str(), "points" | "corners" | "uv" | "closed" | "fill" | "viewport" | "paint"));
    paths[0] = serde_json::from_value(shape).unwrap();
    let mut reopened = Session::from_project_bytes(&older.to_project_bytes().unwrap()).unwrap();

    execute(&mut reopened, "path.edit", &json!({"effect": effect.0, "index": 0})).unwrap();
    assert!(reopened.tool.path.erase);
}

#[test]
fn erase_path_rebuilds_an_older_writers_brush_pixels_and_keeps_the_neighbour_edit() {
    use texturecraft_engine::core::{EffectKind, LayerId};

    for (mask, disabled) in [(false, None), (true, None), (false, Some("baseColor")), (false, Some("all"))] {
        let mut s = Session::new_project("Paths", primitives::material_ball(), "builtin:material_ball", None, 128).unwrap();
        execute(&mut s, "tool.strokeUv", &json!({"points": [[0.1, 0.1], [0.2, 0.1]]})).unwrap();
        if mask {
            s.active_set = 1;
            execute(&mut s, "mask.add.black", &json!({})).unwrap();
            execute(&mut s, "tool.material", &json!({"maskValue": 1.0})).unwrap();
        }
        execute(&mut s, "tool.brush", &json!({"size": 6, "hardness": 100})).unwrap();
        execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.25], [0.8, 0.25]], "commit": true})).unwrap();
        let report = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.5, 0.2], [0.5, 0.8]], "erase": true, "commit": true})).unwrap();
        let effect = LayerId(report["committed"]["effect"].as_u64().unwrap());
        let mut older = s.project_file();

        // Simulate the older renderer ignoring erase while repainting a changed neighbour.
        // Its writer keeps the untouched eraser's original opaque settings.
        let EffectKind::Path(paths) = &mut s.doc.project.effect_mut(effect).unwrap().kind else { panic!("path sublayer") };
        paths[1].paint.as_object_mut().unwrap().remove("erase");
        execute(&mut s, "path.edit", &json!({"effect": effect.0, "index": 0})).unwrap();
        execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.4], [0.8, 0.4]], "commit": true})).unwrap();
        let EffectKind::Path(paths) = &mut older.project.effect_mut(effect).unwrap().kind else { panic!("path sublayer") };
        paths[0] = s.paths(effect).unwrap()[0].clone();
        older.pixels = s.doc.pixels.clone();
        // A current edit of that same sublayer supplies the reference pixels.
        execute(&mut s, "path.edit", &json!({"effect": effect.0, "index": 1})).unwrap();
        execute(&mut s, "tool.path", &json!({"erase": true, "commit": true})).unwrap();
        assert!(older.pixels.layers != s.doc.pixels.layers || older.pixels.masks != s.doc.pixels.masks);
        let owner = s.selected_layer().unwrap();
        if let Some(channel) = disabled {
            execute(&mut s, "layer.blend", &json!({"channel": channel, "enabled": false})).unwrap();
            execute(&mut s, "textureSet.channel.remove", &json!({"channel": "roughness"})).unwrap();
            older.project.texture_sets[0].channels = s.project().texture_sets[0].channels.clone();
            older.project.layer_mut(owner).unwrap().channels = s.project().layer(owner).unwrap().channels.clone();
        }
        older.project.layer_mut(owner).unwrap().visible = false;
        let bytes = texturecraft_formats::save_project_bytes(&older).unwrap();
        let reopened = Session::from_project_bytes(&bytes).unwrap();
        assert!(reopened.doc.pixels.layers == s.doc.pixels.layers && reopened.doc.pixels.masks == s.doc.pixels.masks, "mask {mask}, disabled {disabled:?}");
        // Compare settings after the same JSON round trip, including brush floats.
        let reference = Session::from_project_bytes(&s.to_project_bytes().unwrap()).unwrap();
        assert_eq!(reopened.paths(effect), reference.paths(effect));
        assert!(!reopened.project().layer(owner).unwrap().visible);
        assert_eq!(reopened.project().layer(owner).unwrap().channels, s.project().layer(owner).unwrap().channels);
        assert_eq!(reopened.project().texture_sets[0].channels, s.project().texture_sets[0].channels);
        assert_eq!(reopened.ts(), 0);
        assert_eq!(reopened.selected, s.selected);
        assert!(!reopened.modified && !reopened.can_undo());
        assert!(reopened.log.iter().any(|message| message.contains("Rebuilt path sublayer")));
        let clean = Session::from_project_bytes(&reopened.to_project_bytes().unwrap()).unwrap();
        assert!(!clean.log.iter().any(|message| message.contains("Rebuilt path sublayer")));
    }
}

#[test]
fn erase_path_preserves_an_older_writers_resize_unless_a_path_changed() {
    use texturecraft_engine::core::{EffectKind, LayerId};

    for mask in [false, true] {
        let mut s = Session::new_project("Paths", primitives::builtin("sphere").unwrap(), "builtin:sphere", None, 128).unwrap();
        if mask {
            execute(&mut s, "mask.add.black", &json!({})).unwrap();
            execute(&mut s, "tool.material", &json!({"maskValue": 1.0})).unwrap();
        }
        execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.3], [0.8, 0.3]], "commit": true})).unwrap();
        let report = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.5, 0.2], [0.5, 0.8]], "erase": true, "commit": true})).unwrap();
        let effect = LayerId(report["committed"]["effect"].as_u64().unwrap());
        let original = s.project_file();

        // The old writer resamples everything and saves the eraser's opaque settings unchanged
        execute(&mut s, "textureSet.resolution", &json!({"resolution": 128, "height": 256})).unwrap();
        let mut resized = s.project_file();
        resized.project.effect_mut(effect).unwrap().kind = original.project.effect(effect).unwrap().1.kind.clone();
        let open =
            |archive: &texturecraft_formats::ProjectFile| Session::from_project_bytes(&texturecraft_formats::save_project_bytes(archive).unwrap()).unwrap();
        let restored = open(&resized);
        assert!(restored.doc.pixels.layers == resized.pixels.layers && restored.doc.pixels.masks == resized.pixels.masks);
        assert!(!restored.log.iter().any(|entry| entry.contains("Rebuilt path sublayer")));

        // The older renderer repaints the untouched eraser as a brush after a neighbour edit
        let EffectKind::Path(paths) = &mut s.doc.project.effect_mut(effect).unwrap().kind else { panic!("path sublayer") };
        paths[1].paint.as_object_mut().unwrap().remove("erase");
        execute(&mut s, "path.edit", &json!({"effect": effect.0, "index": 0})).unwrap();
        execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.6], [0.8, 0.6]], "commit": true})).unwrap();
        let EffectKind::Path(paths) = &mut resized.project.effect_mut(effect).unwrap().kind else { panic!("path sublayer") };
        paths[0] = s.paths(effect).unwrap()[0].clone();
        resized.pixels = s.doc.pixels.clone();
        execute(&mut s, "path.edit", &json!({"effect": effect.0, "index": 1})).unwrap();
        execute(&mut s, "tool.path", &json!({"erase": true, "commit": true})).unwrap();
        let repaired = open(&resized);
        assert!(repaired.doc.pixels.layers == s.doc.pixels.layers && repaired.doc.pixels.masks == s.doc.pixels.masks);
        assert!(repaired.log.iter().any(|entry| entry.contains("Rebuilt path sublayer")));
    }
}

#[test]
fn erase_path_keeps_resampled_mixed_tiles_even_when_atlas_dimensions_stay_fixed() {
    use texturecraft_engine::core::{EffectKind, LayerId};

    for (base, first_tile, resized) in [(512, 256, 128), (128, 256, 512), (128, 512, 256)] {
        let mut s = Session::new_project("Paths", primitives::builtin("udim_plane").unwrap(), "builtin:udim_plane", None, base).unwrap();
        execute(&mut s, "textureSet.tile.resolution", &json!({"tile": 1001, "resolution": first_tile})).unwrap();
        let layout = s.project().texture_sets[0].block_scales();
        let points = |a, b| [layout.atlas_uv(a), layout.atlas_uv(b)];
        execute(&mut s, "tool.path", &json!({"uvPoints": points([0.69, 0.5], [0.9, 0.5]), "commit": true})).unwrap();
        let report = execute(&mut s, "tool.path", &json!({"uvPoints": points([0.75, 0.2], [0.75, 0.8]), "erase": true, "commit": true})).unwrap();
        let effect = LayerId(report["committed"]["effect"].as_u64().unwrap());
        let before = s.project_file();

        execute(&mut s, "textureSet.resolution", &json!({"resolution": resized})).unwrap();
        let mut after = s.project_file();
        let EffectKind::Path(original) = &before.project.effect(effect).unwrap().1.kind else { panic!("path sublayer") };
        let EffectKind::Path(paths) = &mut after.project.effect_mut(effect).unwrap().kind else { panic!("path sublayer") };
        assert_ne!(original[1].points, paths[1].points);
        paths[1].paint = original[1].paint.clone();
        let restored = Session::from_project_bytes(&texturecraft_formats::save_project_bytes(&after).unwrap()).unwrap();
        assert!(restored.doc.pixels.layers == after.pixels.layers);
        assert!(!restored.log.iter().any(|entry| entry.contains("Rebuilt path sublayer")));
    }
}

#[test]
fn erase_path_respects_surface_symmetry_and_undo() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.brush", &json!({"symmetryX": true})).unwrap();
    let square = json!([[230, 160], [270, 160], [270, 240], [230, 240]]);
    execute(&mut s, "tool.path", &json!({"points": square, "closed": true, "fill": true, "commit": true})).unwrap();
    let both = |s: &Session| [red_at(s, 250.0, 200.0), red_at(s, 150.0, 200.0)];
    assert_eq!(both(&s), [true; 2]);
    execute(&mut s, "tool.path", &json!({"points": [[250, 180], [250, 220]], "erase": true, "commit": true})).unwrap();
    assert_eq!(both(&s), [false; 2]);
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert_eq!(both(&s), [true; 2]);
    execute(&mut s, "edit.redo", &Value::Null).unwrap();
    s.update();
    assert_eq!(both(&s), [false; 2]);
}

#[test]
fn erase_path_preserves_the_authored_view_when_switching_after_orbit() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let r = execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "commit": true})).unwrap();
    let eid = texturecraft_engine::core::LayerId(r["committed"]["effect"].as_u64().unwrap());
    let original = s.stored_path_surface(eid, 0).unwrap();
    execute(&mut s, "path.edit", &json!({"effect": eid.0, "index": 0})).unwrap();
    s.camera.yaw += 0.6;
    s.viewport = Vec2::new(600.0, 400.0);
    execute(&mut s, "tool.path", &json!({"erase": true})).unwrap();
    assert!(s.stored_path_surface(eid, 0).unwrap() == original, "preview shifted");
    execute(&mut s, "tool.path", &json!({"erase": false, "commit": true})).unwrap();
    assert!(s.stored_path_surface(eid, 0).unwrap() == original, "commit shifted");
}

#[test]
fn erase_path_undo_preserves_the_preceding_corner_edit() {
    let mut s = session(wall());
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.2], [0.5, 0.8], [0.8, 0.2]]})).unwrap();
    execute(&mut s, "path.corner", &json!({"index": 1, "corner": true})).unwrap();
    execute(&mut s, "path.pointStyle", &json!({"index": 1, "opacityScale": 0.35})).unwrap();
    let styled = s.tool.path.point_style(1);

    execute(&mut s, "tool.path", &json!({"erase": true})).unwrap();
    assert!(s.tool.path.erase);
    assert_eq!(s.tool.path.point_style(1), styled);

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert!(s.tool.path.is_corner(1));
    assert_eq!(s.tool.path.point_style(1), styled);
    assert_eq!(execute(&mut s, "tool.path", &json!({})).unwrap()["erase"], false);
}

#[test]
fn erase_path_is_identified_in_the_project_stack() {
    let mut s = session(wall());
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.2], [0.8, 0.2]], "erase": true, "commit": true})).unwrap();
    let report = execute(&mut s, "project.inspect", &Value::Null).unwrap();
    assert_eq!(report["layers"][0]["contentEffects"][0]["paths"][0]["erase"], true);
}

#[test]
fn erase_path_rejects_ambiguous_modes_before_changing_points() {
    let mut s = session(wall());
    for invalid in [json!({"erase": 1}), json!({"erase": true, "fill": true})] {
        assert!(execute(&mut s, "tool.path", &invalid).is_err());
    }
    assert!(s.tool.path.points.is_empty());
}

#[test]
fn closed_filled_path_fills_the_inside_only() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let square = json!([[160, 160], [240, 160], [240, 240], [160, 240]]);
    execute(&mut s, "tool.path", &json!({"points": square, "closed": true, "fill": true, "commit": true})).unwrap();
    for (x, y) in [(200.0, 200.0), (170.0, 170.0), (230.0, 230.0)] {
        assert!(red_at(&s, x, y), "inside at {x},{y}");
    }
    for (x, y) in [(200.0, 125.0), (275.0, 200.0), (125.0, 200.0), (200.0, 275.0)] {
        assert!(!red_at(&s, x, y), "outside at {x},{y}");
    }
    // The far side of the sphere, hidden from the camera, stays clean.
    s.camera.yaw = std::f32::consts::PI;
    assert!(!red_at(&s, 200.0, 200.0), "hidden back side");

    // A 2D lasso fills the UV region.
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.3, 0.3], [0.7, 0.3], [0.7, 0.7], [0.3, 0.7]], "closed": true, "fill": true, "commit": true})).unwrap();
    assert!(red_uv(&s, 0.5, 0.5) && red_uv(&s, 0.35, 0.65));
    assert!(!red_uv(&s, 0.2, 0.5) && !red_uv(&s, 0.5, 0.85));
    // Options persist between paths; a filled path needs three points.
    assert!(execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, 0.1], [0.2, 0.2]], "closed": false, "commit": true})).is_ok());
    assert!(execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, 0.1], [0.2, 0.2]], "closed": true, "fill": true, "commit": true})).is_err());
}

#[test]
fn closed_filled_path_is_symmetrized() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.brush", &json!({"symmetryX": true})).unwrap();

    let square = json!([[230, 160], [270, 160], [270, 240], [230, 240]]);
    execute(&mut s, "tool.path", &json!({"points": square, "closed": true, "fill": true, "commit": true})).unwrap();

    assert!(red_at(&s, 250.0, 200.0), "the drawn side");
    assert!(red_at(&s, 150.0, 200.0), "the mirrored side");
    assert!(!red_at(&s, 200.0, 200.0), "between the two");
}

#[test]
fn closed_filled_path_copies_from_visible_source_to_backfacing_destination() {
    let mut mesh = wall();
    for (position, normal) in mesh.positions.iter().zip(&mut mesh.normals) {
        *normal = if position.x < 0.0 { Vec3::NEG_Z } else { Vec3::Z };
    }

    let mut s = session(mesh.clone());
    execute(&mut s, "tool.brush", &json!({"symmetryX": true})).unwrap();

    let square = json!([[230, 170], [270, 170], [270, 230], [230, 230]]);
    execute(&mut s, "tool.path", &json!({"points": square, "closed": true, "fill": true, "commit": true})).unwrap();

    assert!(red_at(&s, 250.0, 200.0), "visible source");
    assert!(red_at(&s, 150.0, 200.0), "backfacing symmetry copy");
    assert!(!red_at(&s, 200.0, 200.0), "outside the lasso and its copy");

    let mut s = session(mesh);
    execute(&mut s, "tool.brush", &json!({"symmetryX": true})).unwrap();

    let square = json!([[130, 170], [170, 170], [170, 230], [130, 230]]);
    execute(&mut s, "tool.path", &json!({"points": square, "closed": true, "fill": true, "commit": true})).unwrap();

    assert!(!red_at(&s, 150.0, 200.0), "backfacing source");
    assert!(!red_at(&s, 250.0, 200.0), "no copy from a hidden source");
}

/// A 2×2 wall facing the camera (+Z): v grows downward (world −Y).
fn wall() -> Mesh {
    let mut m = primitives::plane(2.0, 8);
    for p in &mut m.positions {
        *p = Vec3::new(p.x, -p.z, 0.0);
    }
    m.normals.iter_mut().for_each(|n| *n = Vec3::Z);
    m.tangents.iter_mut().for_each(|t| *t = Vec4::new(1.0, 0.0, 0.0, 1.0));
    m
}

#[test]
fn radial_symmetry_paints_copies_around_the_axis() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    assert!(execute(&mut s, "tool.brush", &json!({"symmetryRadial": 2, "symmetryAxis": "w"})).is_err());
    let r = execute(&mut s, "tool.brush", &json!({"symmetryRadial": 2, "symmetryAxis": "y"})).unwrap();
    assert_eq!(r["radialSymmetry"], json!({"copies": 2, "axis": "y"}));
    execute(&mut s, "tool.stroke", &json!({"points": [[200, 200]]})).unwrap();
    s.update();
    assert!(red_at(&s, 200.0, 200.0));
    // Half a turn around Y: the copy faces the other way.
    s.camera.yaw = std::f32::consts::PI;
    assert!(red_at(&s, 200.0, 200.0), "the radial copy on the back");
}

/// The selected layer's content path sublayers: (effect id, stored paths).
fn path_sublayers(s: &Session) -> Vec<(u64, usize)> {
    let l = s.doc.project.layer(s.selected_layer().unwrap()).unwrap();
    l.content_effects.iter().filter_map(|e| s.paths(e.id).map(|p| (e.id.0, p.len()))).collect()
}

#[test]
fn committed_paths_stay_editable_in_a_path_sublayer() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let r = execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "commit": true})).unwrap();
    let eid = r["committed"]["effect"].as_u64().unwrap();
    assert_eq!(r["committed"]["index"], 0);
    assert_eq!(path_sublayers(&s), vec![(eid, 1)]);
    // The next path goes into the same (selected) sublayer.
    let r = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.9], [0.8, 0.9]], "commit": true})).unwrap();
    assert_eq!((r["committed"]["effect"].as_u64(), r["committed"]["index"].as_u64()), (Some(eid), Some(1)));
    assert_eq!(path_sublayers(&s), vec![(eid, 2)]);
    assert!(red_at(&s, 200.0, 180.0) && red_uv(&s, 0.5, 0.9));
    let inspect = execute(&mut s, "project.inspect", &Value::Null).unwrap().to_string();
    assert!(inspect.contains("\"paths\""), "inspect lists the paths");
    // Paths are saved with the project; editing a loaded path repaints only once it changes.
    let saved = serde_json::to_string(&s.doc.project).unwrap();
    s.doc.project = serde_json::from_str(&saved).unwrap();
    assert_eq!(path_sublayers(&s), vec![(eid, 2)]);
    execute(&mut s, "path.edit", &json!({"effect": eid, "index": 0})).unwrap();
    assert!(!s.path_live().unwrap(), "a loaded path matches its settings");
    execute(&mut s, "tool.path", &json!({"clear": true})).unwrap();

    // Manual strokes can't paint over a path sublayer.
    let err = execute(&mut s, "tool.stroke", &json!({"points": [[200, 240]]})).unwrap_err().to_string();
    assert!(err.contains("path sublayer"), "{err}");

    // Edit the first path: moving its points repaints it live, the other path stays.
    let undo_before = s.history_labels().len();
    let r = execute(&mut s, "path.edit", &json!({"effect": eid, "index": 0})).unwrap();
    assert_eq!(r["points"], 3);
    let r = execute(&mut s, "tool.path", &json!({"points": [[140, 250], [200, 230], [260, 250]]})).unwrap();
    assert_eq!(r["editing"]["index"], 0, "{r}");
    assert!(red_at(&s, 200.0, 230.0), "the edited curve shows at once");
    assert!(!red_at(&s, 200.0, 180.0), "the old curve is gone");
    assert!(red_uv(&s, 0.5, 0.9), "the other path is kept");
    // Brush changes repaint too, merged into the same undo step.
    execute(&mut s, "tool.material", &json!({"channel": "baseColor", "color": [0.0, 0.0, 1.0]})).unwrap();
    execute(&mut s, "tool.path", &json!({})).unwrap();
    assert!(!red_at(&s, 200.0, 230.0), "repainted with the new color");
    assert_eq!(s.history_labels().len(), undo_before + 1);
    execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    assert_eq!(s.history_labels().len(), undo_before + 1, "one step for the whole edit");
    assert!(s.tool.path.editing.is_none() && s.tool.path.points.is_empty());
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert!(red_at(&s, 200.0, 180.0) && !red_at(&s, 200.0, 230.0), "undo restores the original path");

    // Remove a path: its paint goes, the sublayer keeps the rest.
    execute(&mut s, "path.remove", &json!({"effect": eid, "index": 0})).unwrap();
    assert_eq!(path_sublayers(&s), vec![(eid, 1)]);
    assert!(!red_at(&s, 200.0, 180.0) && red_uv(&s, 0.5, 0.9));
    assert!(execute(&mut s, "path.edit", &json!({"effect": eid, "index": 5})).is_err());
    assert!(execute(&mut s, "path.remove", &json!({"effect": 999999, "index": 0})).is_err());
}

#[test]
fn undo_while_editing_a_path_stops_the_edit() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let r = execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "commit": true})).unwrap();
    let eid = r["committed"]["effect"].as_u64().unwrap();
    execute(&mut s, "path.edit", &json!({"effect": eid, "index": 0})).unwrap();
    execute(&mut s, "tool.path", &json!({"points": [[140, 250], [200, 230], [260, 250]]})).unwrap();
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert!(s.tool.path.editing.is_none());
    assert!(!s.path_live().unwrap(), "nothing repaints over the undone state");
    s.update();
    assert!(red_at(&s, 200.0, 180.0));
}

#[test]
fn each_path_and_each_edit_of_one_is_its_own_undo_step() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let steps = |s: &Session| s.history_labels().len();
    let start = steps(&s);
    let r = execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "commit": true})).unwrap();
    let eid = r["committed"]["effect"].as_u64().unwrap();
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.9], [0.8, 0.9]], "commit": true})).unwrap();
    assert_eq!(steps(&s), start + 2, "two paths, two steps");
    for y in [250, 230] {
        execute(&mut s, "path.edit", &json!({"effect": eid, "index": 0})).unwrap();
        execute(&mut s, "tool.path", &json!({"points": [[140, y], [200, y - 20], [260, y]]})).unwrap();
        execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    }
    assert_eq!(steps(&s), start + 4, "a second edit of the same path doesn't join the first");
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert!(red_at(&s, 200.0, 230.0), "undo brings back the first edit");
}

/// The pixels of every path sublayer of the selected layer, comparable
fn path_pixels(s: &Session) -> Vec<String> {
    let ids: Vec<u64> = path_sublayers(s).into_iter().map(|(id, _)| id).collect();
    let mut v: Vec<String> = s.doc.pixels.layers.iter().filter(|((id, _), _)| ids.contains(&id.0)).map(|(k, img)| format!("{k:?}{img:?}")).collect();
    v.sort();
    v
}

#[test]
fn a_3d_path_preset_repaints_the_draft_and_undo_restores_its_curve_and_pixels() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"points": [[160, 225], [200, 220], [240, 225]]})).unwrap();
    let original = s.tool.path.clone();
    let original_pixels = path_pixels(&s);
    let original_brush = s.tool.brush.clone();

    let first = json!({"preset": "arch", "at": [200, 190]});
    assert!(execute(&mut s, "path.applyPreset", &first).is_err(), "replacement must be explicit");
    assert_eq!(s.tool.path, original);
    assert!(execute(&mut s, "path.applyPreset", &json!({"preset": "arch", "at": [0, 0], "replace": true})).is_err());
    assert_eq!(s.tool.path, original, "a missed control point leaves the old draft alone");
    assert_eq!(path_pixels(&s), original_pixels);

    let result = execute(&mut s, "path.applyPreset", &json!({"preset": "arch", "at": [200, 190], "replace": true})).unwrap();
    assert_eq!(result["points"], 5);
    assert_eq!(s.tool.path.editing, original.editing, "replace repaints the same draft");
    assert_eq!(s.tool.brush, original_brush);
    let preset_points = s.tool.path.points.clone();
    let preset_pixels = path_pixels(&s);
    assert_ne!(preset_pixels, original_pixels);
    assert!(red_at(&s, 200.0, 170.0), "the projected top of the arch is painted");

    assert_eq!(s.undo().unwrap(), "Path");
    assert_eq!(s.tool.path, original);
    assert_eq!(path_pixels(&s), original_pixels);
    assert_eq!(s.redo().unwrap(), "Path");
    assert_eq!(s.tool.path.points, preset_points);
    assert_eq!(path_pixels(&s), preset_pixels);

    s.cancel_path();
    execute(&mut s, "path.applyPreset", &json!({"preset": "diamond", "at": [200, 190]})).unwrap();
    assert!(s.tool.path.closed && s.tool.path.corner_flags().iter().all(|corner| *corner));
    assert_eq!(s.undo().unwrap(), "Path");
    assert!(s.tool.path.points.is_empty() && s.tool.path.editing.is_none());
    assert!(path_pixels(&s).is_empty(), "undo discards the new preset's preview pixels");
}

#[test]
fn path_preset_favorites_are_idempotent_undoable_tool_preferences() {
    use texturecraft_engine::ToolSettings;
    use texturecraft_engine::path_tool::PathPreset;

    let mut s = session(primitives::sphere(1.0, 24, 12));
    execute(&mut s, "tool.path", &json!({})).unwrap();
    let had_undo = s.can_undo();
    let star = json!({"preset": "loop", "favorite": true});
    assert_eq!(execute(&mut s, "path.favoritePreset", &star).unwrap()["changed"], true);
    assert_eq!(execute(&mut s, "path.favoritePreset", &star).unwrap()["changed"], false);
    assert!(s.tool.path.display.preset_favorites.contains(PathPreset::Loop));
    assert!(path_pixels(&s).is_empty());

    assert_eq!(s.undo().unwrap(), "Path");
    assert!(s.tool.path.display.preset_favorites.is_empty());
    assert_eq!(s.can_undo(), had_undo, "the repeated preference command adds no history");
    assert_eq!(s.redo().unwrap(), "Path");
    let saved = serde_json::to_value(ToolSettings::of(&s.tool)).unwrap();
    let mut next = texturecraft_engine::ToolState::default();
    serde_json::from_value::<ToolSettings>(saved.clone()).unwrap().apply(&mut next);
    assert!(next.path.display.preset_favorites.contains(PathPreset::Loop));
    let mut legacy = saved;
    legacy.as_object_mut().unwrap().remove("path_favorites");
    serde_json::from_value::<ToolSettings>(legacy).unwrap().apply(&mut next);
    assert!(next.path.display.preset_favorites.is_empty());
}

#[test]
fn preset_placement_history_retains_the_favorite_and_the_painted_view() {
    use texturecraft_engine::path_tool::PathPreset;

    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &Value::Null).unwrap();
    let history = s.history_labels();
    execute(&mut s, "path.favoritePreset", &json!({"preset": "diamond", "favorite": true})).unwrap();
    execute(&mut s, "path.applyPreset", &json!({"preset": "diamond", "at": [200, 300], "viewport": [400, 600]})).unwrap();
    let (effect, index) = s.tool.path.editing.unwrap();
    let shape = s.paths(effect).unwrap()[index].clone();
    let pixels = s.doc.pixels.layers.clone();
    assert!(!pixels.is_empty());

    s.undo().unwrap();
    assert!(s.tool.path.points.is_empty());
    assert!(s.tool.path.display.preset_favorites.contains(PathPreset::Diamond));
    s.undo().unwrap();
    assert!(!s.tool.path.display.preset_favorites.contains(PathPreset::Diamond));
    assert_eq!(s.history_labels(), history);

    s.redo().unwrap();
    assert!(s.tool.path.display.preset_favorites.contains(PathPreset::Diamond));
    assert!(s.tool.path.points.is_empty());
    s.camera.yaw += 0.3;
    s.redo().unwrap();
    assert_eq!(s.paths(effect).unwrap()[index], shape);
    assert_eq!(s.doc.pixels.layers, pixels);
    assert_eq!(s.history_labels(), history);
}

#[test]
fn styled_uv_path_repaints_and_undoes_one_gesture_then_reopens_with_its_styles() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.45], [0.8, 0.45]]})).unwrap();
    assert!(red_uv(&s, 0.5, 0.45));
    let original = path_pixels(&s);
    let style = PathPointStyle { size_scale: 0.5, opacity_scale: 0.0, ..PathPointStyle::default() };

    assert!(s.set_path_point_style(0, style, true));
    assert!(s.set_path_point_style(1, style, false));
    assert!(s.path_live().unwrap());
    s.update();
    assert!(!red_uv(&s, 0.5, 0.45), "zero opacity leaves the surface clear");
    assert_ne!(path_pixels(&s), original);

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert_eq!(s.tool.path.point_style(0), PathPointStyle::default());
    assert_eq!(s.tool.path.point_style(1), PathPointStyle::default());
    assert_eq!(path_pixels(&s), original);

    execute(&mut s, "edit.redo", &Value::Null).unwrap();
    let committed = execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    let effect = committed["committed"]["effect"].as_u64().unwrap();
    assert!(s.tool.path.point_styles.is_empty());
    let project = serde_json::to_string(&s.doc.project).unwrap();
    s.doc.project = serde_json::from_str(&project).unwrap();
    execute(&mut s, "path.edit", &json!({"effect": effect, "index": 0})).unwrap();

    assert_eq!(s.tool.path.point_styles, vec![style, style]);
    assert!(!s.path_live().unwrap(), "loading a styled path alone does not change its pixels");
    assert!(!red_uv(&s, 0.5, 0.45));
}

#[test]
fn a_custom_tangent_changes_the_3d_preview_and_paint() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [260, 210]]})).unwrap();
    let original = path_pixels(&s);
    let original_surface = s.live_path_surface(&s.tool.path, s.camera, s.viewport);

    let result = execute(&mut s, "path.pointStyle", &json!({"index": 0, "tangents": {"outgoing": [0.0, 0.6, 0.0]}})).unwrap();
    assert_eq!(result["changed"], true);
    assert_ne!(s.live_path_surface(&s.tool.path, s.camera, s.viewport), original_surface);
    assert_ne!(path_pixels(&s), original, "the styled curve paints where its overlay is drawn");

    let styled = path_pixels(&s);
    assert!(execute(&mut s, "path.pointStyle", &json!({"index": 0, "opacityScale": 2.0})).is_err());
    assert_eq!(path_pixels(&s), styled, "an invalid edit leaves the preview intact");

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert_eq!(s.live_path_surface(&s.tool.path, s.camera, s.viewport), original_surface);
    assert_eq!(path_pixels(&s), original);
}

#[test]
fn a_failed_corner_repaint_keeps_custom_handles_and_history() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]]})).unwrap();
    execute(&mut s, "path.pointStyle", &json!({"index": 1, "tangents": {"outgoing": [0.3, 0.2, 0.0]}})).unwrap();
    let applied = execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    let effect = applied["committed"]["effect"].as_u64().unwrap();
    execute(&mut s, "path.edit", &json!({"effect": effect, "index": 0})).unwrap();
    for channel in s.tool.enabled.clone() {
        execute(&mut s, "tool.material", &json!({"channel": channel.id(), "enabled": false})).unwrap();
    }
    let before = s.doc.clone();
    let path = s.tool.path.clone();
    let history = s.history_labels();

    for (command, args) in [("path.corner", json!({"index": 1, "corner": true})), ("tool.path", json!({"corners": [false, true]}))] {
        let error = execute(&mut s, command, &args).unwrap_err();
        assert!(error.to_string().contains("no channel enabled"), "{error}");
        assert_eq!(s.tool.path, path);
        assert_eq!(s.doc.project, before.project);
        assert_eq!(s.doc.pixels.layers, before.pixels.layers);
        assert_eq!(s.history_labels(), history);
    }

    execute(&mut s, "tool.material", &json!({"channel": "baseColor", "enabled": true})).unwrap();
    execute(&mut s, "tool.path", &json!({"corners": [false, true]})).unwrap();
    assert!(s.tool.path.is_corner(1));
    s.undo().unwrap();
    assert_eq!(s.tool.path.point_style(1), path.point_style(1));
}

#[test]
fn uv_stroke_and_uv_path_report_start_failure_without_touching_the_document() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    for channel in s.tool.enabled.clone() {
        execute(&mut s, "tool.material", &json!({"channel": channel.id(), "enabled": false})).unwrap();
    }
    let before = s.doc.clone();
    let history = s.history_labels();
    let points = json!([[0.2, 0.5], [0.8, 0.5]]);

    for (command, args) in [("tool.strokeUv", json!({"points": points})), ("tool.path", json!({"uvPoints": points, "commit": true}))] {
        let error = execute(&mut s, command, &args).unwrap_err();
        assert!(error.to_string().contains("no channel enabled"), "{error}");
        assert_eq!(s.doc.project, before.project);
        assert_eq!(s.doc.pixels.layers, before.pixels.layers);
        assert_eq!(s.history_labels(), history);
        assert!(!s.stroke_active());
    }
}

#[test]
fn styling_a_short_filled_path_does_not_make_it_paintable() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.25, 0.4], [0.75, 0.4]], "closed": true, "fill": true})).unwrap();
    execute(&mut s, "path.pointStyle", &json!({"index": 1, "sizeScale": 0.5})).unwrap();

    assert!(s.tool.path.closed && s.tool.path.fill);
    assert!(path_sublayers(&s).is_empty());
    assert!(execute(&mut s, "tool.path", &json!({"commit": true})).is_err());
    assert!(path_sublayers(&s).is_empty());

    assert_eq!(s.append_path_point(Vec3::new(0.5, 0.65, 0.0), true), Some(2));
    let applied = execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    assert!(applied["committed"]["filledTiles"].as_u64().is_some_and(|count| count > 0));
    assert!(s.tool.path.point_styles.is_empty());
}

#[test]
fn marquee_and_select_all_use_only_real_points_and_undo_without_repainting() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]]})).unwrap();
    let pixels = path_pixels(&s);
    let result = execute(&mut s, "path.selectMarquee", &json!({"from": [220, 220], "to": [130, 165]})).unwrap();
    assert_eq!(result["indices"], json!([0, 1]));
    assert_eq!(result["primary"], 0);

    assert!(execute(&mut s, "path.selectPoints", &json!({"indices": [0, 9]})).is_err());
    assert_eq!(s.tool.path.selected_point_indices().collect::<Vec<_>>(), vec![0, 1]);
    let all = execute(&mut s, "path.selectAll", &Value::Null).unwrap();
    assert_eq!(all["indices"], json!([0, 1, 2]));
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.selected_point_indices().collect::<Vec<_>>(), vec![0, 1]);
    execute(&mut s, "edit.redo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.selected_point_indices().collect::<Vec<_>>(), vec![0, 1, 2]);

    let history = s.history_labels();
    s.select_path_point(1);
    assert_eq!(s.tool.path.selected_point_indices().collect::<Vec<_>>(), vec![1]);
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.selected_point_indices().collect::<Vec<_>>(), vec![0, 1, 2]);
    assert_eq!(s.history_labels(), history);
    assert_eq!(path_pixels(&s), pixels);
}

#[test]
fn transform_moves_and_rotates_only_the_selected_points_and_their_smooth_handles() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let uvs = json!([[0.2, 0.2], [0.5, 0.25], [0.7, 0.5]]);
    execute(&mut s, "tool.path", &json!({"uvPoints": uvs, "corners": [false, false, true]})).unwrap();
    assert!(s.tool.path.point_tangent_handles(0).is_some());
    assert!(s.tool.path.point_style(0).tangents.is_none(), "an automatic handle is only a suggestion");
    assert!(s.tool.path.point_tangent_handles(2).is_none());
    let tan = json!({"outgoing": [0.12, 0.0, 0.0]});
    execute(&mut s, "path.pointStyle", &json!({"index": 0, "sizeScale": 0.5, "tangents": tan})).unwrap();
    assert!(execute(&mut s, "path.pointStyle", &json!({"index": 2, "tangents": tan})).is_err());
    execute(&mut s, "path.selectPoints", &json!({"indices": [2, 0, 2]})).unwrap();
    let original = s.tool.path.points.clone();
    let transform = json!({"translate": [0.05, 0.05, 0], "rotateDegrees": [0, 0, 90], "scale": [0.5, 0.5, 1], "pivot": [0.5, 0.5, 0]});

    execute(&mut s, "path.transform", &transform).unwrap();
    let moved = s.tool.path.points.clone();
    let moved_style = s.tool.path.point_style(0);
    assert!(moved[0].abs_diff_eq(Vec3::new(0.70, 0.40, 0.0), 1e-5));
    assert_eq!(moved[1], original[1]);
    assert!(moved[2].abs_diff_eq(Vec3::new(0.55, 0.65, 0.0), 1e-5));
    assert_eq!(moved_style.size_scale, 0.5);
    assert!(Vec3::from_array(moved_style.tangents.unwrap().outgoing).abs_diff_eq(Vec3::Y * 0.06, 1e-5));
    assert!(s.tool.path.is_corner(2));

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.points, original);
    assert_eq!(s.tool.path.selected_point_indices().collect::<Vec<_>>(), vec![0, 2]);
    execute(&mut s, "edit.redo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.points, moved);

    assert!(!s.transform_path_selection(Affine3A::IDENTITY, true).unwrap());
    assert!(s.transform_path_selection(Affine3A::from_translation(Vec3::X * 0.02), true).unwrap());
    assert!(s.transform_path_selection(Affine3A::from_translation(Vec3::Y * 0.03), false).unwrap());
    s.path_live().unwrap();
    let dragged = s.tool.path.points.clone();
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.points, moved, "one undo restores the whole drag");
    execute(&mut s, "edit.redo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.points, dragged);

    execute(&mut s, "path.corner", &json!({"index": 0, "corner": true})).unwrap();
    assert!(s.tool.path.point_tangent_handles(0).is_none());
    assert!(s.tool.path.point_style(0).tangents.is_none());
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.points, dragged);
    assert_eq!(s.tool.path.point_style(0), moved_style);
}

#[test]
fn deleting_the_selected_draft_restores_and_removes_it_in_one_step_each_way() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.45], [0.8, 0.45]], "corners": [true]})).unwrap();
    execute(&mut s, "path.pointStyle", &json!({"index": 1, "sizeScale": 0.5})).unwrap();
    execute(&mut s, "path.selectAll", &Value::Null).unwrap();

    execute(&mut s, "path.removeSelectedPoints", &Value::Null).unwrap();
    assert!(path_sublayers(&s).is_empty());
    assert!(s.tool.path.points.is_empty());
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.selected_point_indices().collect::<Vec<_>>(), vec![0, 1]);
    assert!(s.tool.path.is_corner(0));
    assert_eq!(s.tool.path.point_style(1).size_scale, 0.5);
    assert_eq!(path_sublayers(&s).len(), 1);
    execute(&mut s, "edit.redo", &Value::Null).unwrap();
    assert!(path_sublayers(&s).is_empty());
    assert!(s.tool.path.points.is_empty());
}

#[test]
fn deleting_a_3d_draft_then_undoing_replays_its_original_painted_view() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]]})).unwrap();
    let (effect, index) = s.tool.path.editing.unwrap();
    let shape = s.paths(effect).unwrap()[index].clone();
    let pixels = s.doc.pixels.layers.clone();
    let history = s.history_labels();

    s.viewport = Vec2::new(600.0, 360.0);
    s.camera.yaw += 0.2;
    assert!(!s.path_live().unwrap(), "the viewport change keeps the painted draft");
    execute(&mut s, "path.selectAll", &Value::Null).unwrap();
    execute(&mut s, "path.removeSelectedPoints", &Value::Null).unwrap();
    assert!(s.paths(effect).is_none());

    s.undo().unwrap();
    assert_eq!(s.paths(effect).unwrap()[index], shape);
    assert_eq!(s.doc.pixels.layers, pixels);
    assert_eq!(s.viewport, Vec2::new(600.0, 360.0));
    assert!((s.camera.yaw - 0.2).abs() < 1e-6);
    assert_eq!(s.history_labels(), history);

    s.redo().unwrap();
    assert!(s.paths(effect).is_none());
    assert_eq!(s.history_labels(), history);
}

#[test]
fn a_picked_source_quad_snaps_to_its_real_features() {
    let mut mesh = Mesh::from_parts(
        vec![Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, -1.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(-1.0, 1.0, 0.0)],
        Some(vec![Vec3::Z; 4]),
        vec![Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y],
        vec![0, 1, 2, 0, 2, 3],
        "Quad",
    )
    .unwrap();
    mesh.diagonals = vec![0b100, 0b001];
    let mut s = session(mesh);
    let project = |point| {
        let ndc = s.camera.project(point, 1.0).unwrap();
        [(ndc.x * 0.5 + 0.5) * s.viewport.x, (0.5 - ndc.y * 0.5) * s.viewport.y]
    };
    let start = Vec3::new(0.2, 0.15, 0.0);
    let at = project(start);
    execute(&mut s, "tool.path", &json!({"points": [at]})).unwrap();

    let targets = [("edge", Vec3::new(1.0, 0.15, 0.0)), ("edgeCenter", Vec3::X), ("vertex", Vec3::new(1.0, 1.0, 0.0))];
    for (mode, expected) in targets {
        execute(&mut s, "path.snapPoint", &json!({"index": 0, "at": at, "mode": mode})).unwrap();
        assert!(s.tool.path.points[0].abs_diff_eq(expected, 1e-4), "{mode}");
    }

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert!(s.tool.path.points[0].abs_diff_eq(Vec3::X, 1e-4));
}

#[test]
fn legacy_list_ids_survive_renaming_removing_an_earlier_row_and_reopening() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let first = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.26], [0.8, 0.26]], "commit": true})).unwrap();
    let eid = LayerId(first["committed"]["effect"].as_u64().unwrap());
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.74], [0.8, 0.74]], "commit": true})).unwrap();
    if let EffectKind::Path(paths) = &mut s.doc.project.effect_mut(eid).unwrap().kind {
        for path in paths {
            path.id = None;
        }
    }

    let list = execute(&mut s, "path.list", &Value::Null).unwrap();
    let first = &list["paths"][0]["id"];
    let second = &list["paths"][1]["id"];
    assert_ne!(first, second);
    assert_eq!(list["paths"][1]["visible"], true);
    let pixels = path_pixels(&s);
    let history = s.history_labels().len();

    execute(&mut s, "path.rename", &json!({"effect": eid.0, "id": second, "label": "Upper stitch"})).unwrap();
    assert_eq!(path_pixels(&s), pixels, "rename does not repaint the stored curves");
    assert_eq!(s.history_labels().len(), history + 1);
    execute(&mut s, "path.remove", &json!({"effect": eid.0, "id": first})).unwrap();

    let saved = serde_json::to_string(&s.doc.project).unwrap();
    s.doc.project = serde_json::from_str(&saved).unwrap();
    let rows = execute(&mut s, "path.list", &json!({"effect": eid.0})).unwrap();
    assert_eq!(&rows["paths"][0]["id"], second);
    assert_eq!(rows["paths"][0]["index"], 0);
    assert_eq!(rows["paths"][0]["label"], "Upper stitch");
    assert!(execute(&mut s, "path.rename", &json!({"effect": eid.0, "id": first, "label": "Stale row"})).is_err());
}

#[test]
fn hiding_one_stored_path_hides_its_paint_without_replacing_a_neighbor() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let first = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.22], [0.8, 0.22]], "commit": true})).unwrap();
    let eid = LayerId(first["committed"]["effect"].as_u64().unwrap());
    let id = &first["committed"]["id"];
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.78], [0.8, 0.78]], "commit": true})).unwrap();
    assert!(red_uv(&s, 0.5, 0.22) && red_uv(&s, 0.5, 0.78));

    execute(&mut s, "path.visible", &json!({"effect": eid.0, "id": id, "visible": false})).unwrap();
    assert!(!red_uv(&s, 0.5, 0.22) && red_uv(&s, 0.5, 0.78));
    assert!(s.stored_path_states(eid)[0].hidden);
    assert!(!s.stored_path_states(eid)[1].hidden);
    assert!(execute(&mut s, "path.edit", &json!({"effect": eid.0, "id": id})).is_err());

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert!(red_uv(&s, 0.5, 0.22));
    execute(&mut s, "edit.redo", &Value::Null).unwrap();
    s.update();
    assert!(!red_uv(&s, 0.5, 0.22));
    execute(&mut s, "path.visible", &json!({"effect": eid.0, "id": id, "visible": true})).unwrap();
    assert!(red_uv(&s, 0.5, 0.22) && red_uv(&s, 0.5, 0.78));
}

#[test]
fn a_fixed_brush_up_axis_is_undoable_and_reopens_with_its_path() {
    use texturecraft_engine::paint::path::UpAxis;

    let mut s = session(primitives::sphere(1.0, 48, 24));
    let viewport = json!([400, 400]);
    execute(&mut s, "tool.path", &json!({"points": [[180, 200], [220, 200]], "viewport": viewport})).unwrap();
    execute(&mut s, "path.upAxis", &json!({"axis": "negativeX"})).unwrap();
    assert_eq!(s.tool.path.up_axis, Some(UpAxis::NegativeX));
    s.undo().unwrap();
    assert_eq!(s.tool.path.up_axis, None);
    s.redo().unwrap();
    assert_eq!(s.tool.path.up_axis, Some(UpAxis::NegativeX));
    let committed = execute(&mut s, "tool.path", &json!({"commit": true, "viewport": viewport})).unwrap();
    let effect = LayerId(committed["committed"]["effect"].as_u64().unwrap());
    let id = &committed["committed"]["id"];
    let saved = serde_json::to_string(&s.doc.project).unwrap();
    s.doc.project = serde_json::from_str(&saved).unwrap();
    assert_eq!(s.paths(effect).unwrap()[0].paint["upAxis"], "negativeX");
    execute(&mut s, "path.edit", &json!({"effect": effect.0, "id": id})).unwrap();
    assert_eq!(s.tool.path.up_axis, Some(UpAxis::NegativeX));
}

#[test]
fn stored_path_mutation_waits_until_a_preview_is_applied_or_canceled() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let first = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.26], [0.8, 0.26]], "commit": true})).unwrap();
    let target = json!({"effect": first["committed"]["effect"], "id": first["committed"]["id"]});
    let history = s.history_labels().len();
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.74], [0.8, 0.74]]})).unwrap();
    let draft = execute(&mut s, "path.list", &Value::Null).unwrap();
    assert_eq!(draft["hasDraft"], true);
    assert_eq!(draft["paths"].as_array().unwrap().len(), 1);
    assert!(execute(&mut s, "path.remove", &target).is_err());
    assert!(execute(&mut s, "path.duplicate", &target).is_err());
    assert_eq!(s.history_labels().len(), history);

    execute(&mut s, "tool.path", &json!({"clear": true})).unwrap();
    let list = execute(&mut s, "path.list", &Value::Null).unwrap();
    assert_eq!(list["hasDraft"], false);
    assert_eq!(list["paths"][0]["id"], target["id"]);
    execute(&mut s, "path.remove", &target).unwrap();
    assert_eq!(s.history_labels().len(), history + 1);
}

#[test]
fn removing_the_loaded_path_or_an_earlier_row_clears_the_edit_without_retargeting() {
    for removed in [0, 1] {
        let mut s = session(primitives::sphere(1.0, 48, 24));
        let reports = [0.2, 0.5, 0.8].map(|y| execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, y], [0.8, y]], "commit": true})).unwrap());
        let effect = LayerId(reports[0]["committed"]["effect"].as_u64().unwrap());
        let original = s.doc.clone();
        let rows = s.paths(effect).unwrap().to_vec();
        let history = s.history_labels().len();

        execute(&mut s, "path.edit", &json!({"effect": effect.0, "id": reports[1]["committed"]["id"]})).unwrap();
        assert_eq!(s.tool.path.editing, Some((effect, 1)));
        assert_eq!(execute(&mut s, "path.list", &json!({"effect": effect.0})).unwrap()["hasDraft"], false);
        assert_eq!(s.history_labels().len(), history);

        execute(&mut s, "path.remove", &json!({"effect": effect.0, "id": reports[removed]["committed"]["id"]})).unwrap();
        assert!(s.tool.path.editing.is_none() && s.tool.path.points.is_empty());
        assert_eq!(s.paths(effect).unwrap(), &[rows[1 - removed].clone(), rows[2].clone()]);
        assert_eq!(s.history_labels().len(), history + 1);
        let after = s.doc.clone();

        assert!(execute(&mut s, "tool.path", &json!({"commit": true})).is_err(), "the old active curve cannot replace a surviving row");
        assert_eq!(s.doc.project, after.project);
        assert_eq!(s.doc.pixels.layers, after.pixels.layers);
        assert_eq!(s.history_labels().len(), history + 1);

        assert_eq!(s.undo().unwrap(), "Remove path");
        assert_eq!(s.doc.project, original.project);
        assert_eq!(s.doc.pixels.layers, original.pixels.layers);
        assert!(s.tool.path.editing.is_none());
        assert_eq!(s.redo().unwrap(), "Remove path");
        assert_eq!(s.doc.project, after.project);
        assert_eq!(s.doc.pixels.layers, after.pixels.layers);
        assert!(s.tool.path.editing.is_none());
    }
}

#[test]
fn the_path_clipboard_keeps_selective_pastes_separate_and_allocates_fresh_rows() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.32], [0.5, 0.25], [0.8, 0.32]]})).unwrap();
    execute(&mut s, "path.pointStyle", &json!({"index": 1, "sizeScale": 0.5, "opacityScale": 0.4})).unwrap();
    let first = execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    let eid = LayerId(first["committed"]["effect"].as_u64().unwrap());
    let first_id = &first["committed"]["id"];
    execute(&mut s, "path.rename", &json!({"effect": eid.0, "id": first_id, "label": "Stitch"})).unwrap();
    execute(&mut s, "path.copy", &json!({"effect": eid.0, "id": first_id})).unwrap();

    execute(&mut s, "tool.brush", &json!({"size": 2})).unwrap();
    execute(&mut s, "tool.material", &json!({"channel": "baseColor", "color": [0.0, 1.0, 0.0]})).unwrap();
    let second = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.72], [0.8, 0.72]], "commit": true})).unwrap();
    let second_id = &second["committed"]["id"];
    let source = s.paths(eid).unwrap()[0].clone();
    let target = s.paths(eid).unwrap()[1].clone();
    assert_ne!(source.paint["brush"], target.paint["brush"]);
    assert_ne!(source.paint["values"], target.paint["values"]);

    let history = s.history_labels().len();
    execute(&mut s, "path.pasteBrush", &json!({"effect": eid.0, "id": second_id})).unwrap();
    let result = &s.paths(eid).unwrap()[1];
    assert_eq!(result.paint["brush"], source.paint["brush"]);
    assert_eq!(result.paint["values"], target.paint["values"]);
    assert_eq!(result.points, target.points);
    assert_eq!(result.id, target.id);
    assert_eq!(s.history_labels().len(), history + 1);
    execute(&mut s, "edit.undo", &Value::Null).unwrap();

    execute(&mut s, "path.pastePoints", &json!({"effect": eid.0, "id": second_id})).unwrap();
    let result = &s.paths(eid).unwrap()[1];
    assert_eq!(result.points, source.points);
    assert_eq!(result.corners, source.corners);
    assert_eq!(result.point_styles, source.point_styles);
    assert_eq!(result.paint, target.paint);
    assert_eq!(result.id, target.id);
    assert_eq!(s.history_labels().len(), history + 1);

    let duplicate = execute(&mut s, "path.duplicate", &json!({"effect": eid.0, "id": first_id})).unwrap();
    let pasted = execute(&mut s, "path.paste", &json!({"effect": eid.0})).unwrap();
    assert_ne!(&duplicate["id"], first_id);
    assert_ne!(&pasted["id"], &duplicate["id"]);
    let paths = s.paths(eid).unwrap();
    assert_eq!(paths[2].label.as_deref(), Some("Stitch copy"));
    assert_eq!(paths[3].label.as_deref(), Some("Stitch copy 2"));
    assert_eq!(paths[3].point_styles, source.point_styles);
    assert_eq!(paths[3].paint, source.paint);
}

#[test]
fn the_path_clipboard_keeps_uv_points_and_handles_in_view_when_tiles_change() {
    let mut s = session(primitives::builtin("udim_plane").unwrap());
    let uv = json!([[0.65, 0.25], [0.80, 0.25], [0.85, 0.5]]);
    execute(&mut s, "tool.path", &json!({"uvPoints": uv})).unwrap();
    execute(&mut s, "path.pointStyle", &json!({"index": 1, "tangents": {"incoming": [-0.06, 0.01, 0.0], "outgoing": [0.03, 0.05, 0.0]}})).unwrap();
    let source = execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    let effect = LayerId(source["committed"]["effect"].as_u64().unwrap());
    let effect_arg = json!({"effect": effect.0});
    let source_row = json!({"effect": effect.0, "index": 0});
    let target_row = json!({"effect": effect.0, "index": 1});
    let original = s.paths(effect).unwrap()[0].clone();
    execute(&mut s, "path.copy", &source_row).unwrap();

    execute(&mut s, "tool.brush", &json!({"size": 12})).unwrap();
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.15, 0.6], [0.3, 0.6]], "commit": true})).unwrap();
    execute(&mut s, "textureSet.tile.resolution", &json!({"tile": 1002, "resolution": 128})).unwrap();
    let resized = s.paths(effect).unwrap()[0].clone();
    let target = s.paths(effect).unwrap()[1].clone();
    assert_ne!(original.points, resized.points);
    assert_ne!(original.point_styles, resized.point_styles);
    execute(&mut s, "path.visible", &json!({"effect": effect.0, "index": 0, "visible": false})).unwrap();

    let painted = |s: &Session| {
        let [u, v, _] = resized.points[1];
        let image = s.doc.pixels.layer(effect, Channel::BaseColor).unwrap();
        image.get((u * image.width() as f32) as u32, (v * image.height() as f32) as u32)[3] > 0
    };
    assert!(!painted(&s));
    execute(&mut s, "path.pasteBrush", &target_row).unwrap();
    let brush_only = &s.paths(effect).unwrap()[1];
    assert_eq!(brush_only.paint["brush"], original.paint["brush"]);
    assert_eq!(brush_only.points, target.points);
    assert_eq!(brush_only.point_styles, target.point_styles);
    s.undo().unwrap();

    execute(&mut s, "path.paste", &effect_arg).unwrap();
    let pasted = &s.paths(effect).unwrap()[2];
    assert_eq!(pasted.points, resized.points);
    assert_eq!(pasted.point_styles, resized.point_styles);
    assert!(painted(&s));
    s.undo().unwrap();
    assert!(!painted(&s));

    execute(&mut s, "path.pastePoints", &target_row).unwrap();
    let pasted = &s.paths(effect).unwrap()[1];
    assert_eq!(pasted.points, resized.points);
    assert_eq!(pasted.point_styles, resized.point_styles);
    assert_eq!(pasted.paint, target.paint);
    assert!(painted(&s));
    s.undo().unwrap();
    assert_eq!(s.paths(effect).unwrap()[1], target);
    assert!(!painted(&s));

    // A classic set has one full tile. The copied curve keeps its relative location in the view.
    execute(&mut s, "path.copy", &source_row).unwrap();
    execute(&mut s, "textureSet.uvTiles", &json!({"enabled": false})).unwrap();
    execute(&mut s, "path.pastePoints", &target_row).unwrap();
    let pasted = &s.paths(effect).unwrap()[1];
    for (point, expected) in pasted.points.iter().zip(&original.points) {
        assert!(Vec3::from_array(*point).abs_diff_eq(Vec3::from_array(*expected), 1e-6));
    }
    let handles = pasted.point_styles[1].tangents.unwrap();
    let expected = original.point_styles[1].tangents.unwrap();
    assert!(Vec3::from_array(handles.outgoing).abs_diff_eq(Vec3::from_array(expected.outgoing), 1e-6));
    assert!(Vec3::from_array(handles.incoming.unwrap()).abs_diff_eq(Vec3::from_array(expected.incoming.unwrap()), 1e-6));
}

#[test]
fn the_path_clipboard_follows_the_original_image_through_rename_and_rejects_a_replacement() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let png = |value| texturecraft_engine::formats::gray16_png(2, 2, [value; 4].into_iter()).unwrap();
    let original = s.import_resource_bytes("tip.png", png(1.0)).unwrap();
    execute(&mut s, "tool.brush", &json!({"alpha": {"image": original}})).unwrap();
    let source = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.32], [0.8, 0.32]], "commit": true})).unwrap();
    let effect = LayerId(source["committed"]["effect"].as_u64().unwrap());
    execute(&mut s, "path.copy", &json!({"effect": effect.0, "index": 0})).unwrap();

    execute(&mut s, "tool.brush", &json!({"alpha": "round"})).unwrap();
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.72], [0.8, 0.72]], "commit": true})).unwrap();
    let renamed = execute(&mut s, "resource.rename", &json!({"name": original, "to": "renamed.png"})).unwrap();
    assert_eq!(s.import_resource_bytes("tip.png", png(0.0)).unwrap(), original);
    let target = json!({"effect": effect.0, "index": 1});
    execute(&mut s, "path.pasteBrush", &target).unwrap();
    assert_eq!(s.paths(effect).unwrap()[1].paint["brush"]["alpha_image"], renamed["name"]);
    s.undo().unwrap();
    execute(&mut s, "path.paste", &json!({"effect": effect.0})).unwrap();
    assert_eq!(s.paths(effect).unwrap()[2].paint["brush"]["alpha_image"], renamed["name"]);

    execute(&mut s, "resource.remove", &renamed).unwrap();
    let before = s.doc.clone();
    let history = s.history_labels();
    for (command, args) in [("path.paste", json!({"effect": effect.0})), ("path.pasteBrush", target.clone())] {
        let error = execute(&mut s, command, &args).unwrap_err();
        assert!(error.to_string().contains("copied path image"), "{error}");
        assert_eq!(s.doc.project, before.project);
        assert_eq!(s.doc.pixels.layers, before.pixels.layers);
        assert_eq!(s.history_labels(), history);
    }
    execute(&mut s, "path.pastePoints", &target).unwrap();
    assert_eq!(s.paths(effect).unwrap()[1].points, s.paths(effect).unwrap()[0].points);
}

#[test]
fn clipboard_rejects_incompatible_points_and_oversized_copies_without_an_edit() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let source = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.32], [0.8, 0.32]], "commit": true})).unwrap();
    let eid = LayerId(source["committed"]["effect"].as_u64().unwrap());
    execute(&mut s, "path.copy", &json!({"effect": eid.0, "index": 0})).unwrap();
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [260, 210]], "commit": true})).unwrap();

    let before = s.paths(eid).unwrap()[1].clone();
    let history = s.history_labels().len();
    assert!(execute(&mut s, "path.pastePoints", &json!({"effect": eid.0, "index": 1})).is_err());
    assert_eq!(&s.paths(eid).unwrap()[1], &before);
    assert_eq!(s.history_labels().len(), history);

    if let EffectKind::Path(paths) = &mut s.doc.project.effect_mut(eid).unwrap().kind {
        paths[1].points.resize(4097, [0.0; 3]);
    }
    assert!(execute(&mut s, "path.copy", &json!({"effect": eid.0, "index": 1})).is_err());
    if let EffectKind::Path(paths) = &mut s.doc.project.effect_mut(eid).unwrap().kind {
        paths[1] = before;
    }
    let pasted = execute(&mut s, "path.paste", &json!({"effect": eid.0})).unwrap();
    let index = pasted["index"].as_u64().unwrap() as usize;
    let paths = s.paths(eid).unwrap();
    assert_eq!(paths[index].points, paths[0].points, "a failed copy retains the previous clipboard");
}

#[test]
fn placing_points_previews_the_path_with_no_undo_step_until_it_is_applied() {
    let points = json!([[140, 210], [200, 180], [260, 210]]);
    let mut direct = session(primitives::sphere(1.0, 48, 24));
    execute(&mut direct, "tool.path", &json!({"points": points, "commit": true})).unwrap();

    let mut s = session(primitives::sphere(1.0, 48, 24));
    let start = s.history_labels();
    execute(&mut s, "tool.path", &json!({"points": [[140, 280], [260, 280]]})).unwrap();
    assert!(red_at(&s, 200.0, 280.0));
    execute(&mut s, "tool.path", &json!({"points": points})).unwrap();
    assert!(red_at(&s, 200.0, 180.0) && !red_at(&s, 200.0, 280.0), "the preview follows the points");
    assert_eq!(s.history_labels(), start, "no undo step while placing");
    execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    assert_eq!(s.history_labels().len(), start.len() + 1, "applying is one undo step");
    assert_eq!(s.undo_label(), Some("Path"));
    assert_eq!(path_pixels(&s), path_pixels(&direct), "the same pixels as applying without a preview");

    // Cancelling removes the preview
    execute(&mut s, "tool.path", &json!({"points": [[140, 260], [200, 250], [260, 260]]})).unwrap();
    assert!(red_at(&s, 200.0, 250.0));
    execute(&mut s, "tool.path", &json!({"clear": true})).unwrap();
    s.update();
    assert!(!red_at(&s, 200.0, 250.0) && red_at(&s, 200.0, 180.0));
    assert_eq!(s.history_labels().len(), start.len() + 1);
}

#[test]
fn undo_while_placing_removes_the_preview_only() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "commit": true})).unwrap();
    let steps = s.history_labels().len();
    execute(&mut s, "tool.path", &json!({"points": [[140, 260], [200, 250], [260, 260]]})).unwrap();
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert!(!red_at(&s, 200.0, 250.0), "the preview is gone");
    assert!(red_at(&s, 200.0, 180.0), "the applied path stays");
    assert_eq!(s.history_labels().len(), steps);
    assert!(s.tool.path.points.is_empty() && s.tool.path.editing.is_none());
}

#[test]
fn another_change_while_placing_makes_the_path_its_own_step_first() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let steps = s.history_labels().len();
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]]})).unwrap();
    execute(&mut s, "layer.add.paint", &Value::Null).unwrap();
    let labels = s.history_labels();
    assert_eq!(labels.len(), steps + 2);
    assert_eq!(labels.get(steps).map(String::as_str), Some("Path"));
    // Undoing the other change keeps the path; undoing again removes it
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert!(red_at(&s, 200.0, 180.0));
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    s.update();
    assert!(!red_at(&s, 200.0, 180.0));
}

#[test]
fn editing_another_path_while_placing_applies_the_new_one() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let r = execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "commit": true})).unwrap();
    let eid = r["committed"]["effect"].as_u64().unwrap();
    execute(&mut s, "tool.path", &json!({"points": [[140, 260], [200, 250], [260, 260]]})).unwrap();
    execute(&mut s, "path.edit", &json!({"effect": eid, "index": 0})).unwrap();
    assert_eq!(path_sublayers(&s), vec![(eid, 2)], "the new path was applied");
    assert_eq!(s.undo_label(), Some("Path"));
    assert_eq!(s.tool.path.editing, Some((texturecraft_engine::core::LayerId(eid), 0)));
}

#[test]
fn the_next_path_starts_open_after_a_closed_one() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "closed": true, "commit": true})).unwrap();
    assert!(!s.tool.path.closed, "applying a closed path leaves the tool open for the next one");
    execute(&mut s, "tool.path", &json!({"points": [[140, 260], [200, 250], [260, 260]], "closed": true})).unwrap();
    execute(&mut s, "tool.path", &json!({"clear": true})).unwrap();
    assert!(!s.tool.path.closed, "cancelling does too");
}

/// A short path's repaint marks under 1/N of a 1024-texel set's 256 tiles
const SHORT_PATH_TILE_SHARE_DIVISOR: usize = 4;

/// Move the middle point of the Path tool's curve down to viewport row `y` and repaint, returning the (dirty, all) tile counts
fn move_middle_point(s: &mut Session, y: f32) -> (usize, usize) {
    s.tool.path.points[1] = s.pick(Vec2::new(200.0, y), s.viewport).unwrap().pos;
    assert!(s.path_live().unwrap());
    (s.caches[0].dirty.len(), s.caches[0].covered_tiles.len())
}

#[test]
fn moving_a_point_recomposites_only_the_paths_tiles() {
    // 1024 texels: 256 tiles, so a short path covers few of them
    let mut s = Session::new_project("t", primitives::sphere(1.0, 48, 24), "builtin:test", None, 1024).unwrap();
    s.viewport = Vec2::new(400.0, 400.0);
    (s.camera.yaw, s.camera.pitch) = (0.0, 0.0);
    execute(&mut s, "tool.brush", &json!({"size": 6})).unwrap();
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]]})).unwrap();
    s.update();

    let (dirty, all) = move_middle_point(&mut s, 190.0);
    assert!(dirty > 0 && dirty * SHORT_PATH_TILE_SHARE_DIVISOR < all, "a new path: {dirty} of {all} tiles to recomposite");
    s.update();

    let r = execute(&mut s, "tool.path", &json!({"commit": true})).unwrap();
    execute(&mut s, "path.edit", &json!({"effect": r["committed"]["effect"], "index": 0})).unwrap();
    s.update();
    // Another row than the applied one, so the edit changes the path
    let (dirty, all) = move_middle_point(&mut s, 200.0);
    assert!(dirty > 0 && dirty * SHORT_PATH_TILE_SHARE_DIVISOR < all, "an applied path being edited: {dirty} of {all} tiles to recomposite");
}

#[test]
fn moving_a_mask_path_refreshes_the_blur_outside_its_old_tile() {
    let mut s = session(primitives::plane(1.0, 1));
    let layer = execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 1.0, 1.0]})).unwrap()["layer"].clone();
    execute(&mut s, "mask.add.black", &json!({})).unwrap();
    execute(&mut s, "layer.select", &json!({"layer": layer, "target": "mask"})).unwrap();
    execute(&mut s, "tool.brush", &json!({"size": 2.0, "hardness": 100})).unwrap();
    execute(&mut s, "tool.material", &json!({"maskValue": 1.0})).unwrap();
    let clear = s.caches[0].composite.value(Channel::BaseColor, 64, 38);
    let u = 60.5 / RES;
    let original = json!([[u, 32.5 / RES], [u, 44.5 / RES]]);
    let result = execute(&mut s, "tool.path", &json!({"uvPoints": original, "commit": true})).unwrap();
    let effect = result["committed"]["effect"].clone();
    execute(&mut s, "effect.add.filter", &json!({"target": "mask", "filter": "blur", "radius": 32})).unwrap();
    s.update();
    assert_ne!(s.caches[0].composite.value(Channel::BaseColor, 64, 38), clear, "blur crosses the boundary");

    execute(&mut s, "path.edit", &json!({"effect": effect, "index": 0})).unwrap();
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.8, 0.8], [0.85, 0.8]]})).unwrap();
    assert_eq!(s.caches[0].composite.value(Channel::BaseColor, 64, 38), clear, "the halo at the old location clears");
}

#[test]
fn another_change_ends_the_point_undo_of_an_edited_path() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    let r = execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "commit": true})).unwrap();
    let eid = texturecraft_engine::core::LayerId(r["committed"]["effect"].as_u64().unwrap());
    execute(&mut s, "path.edit", &json!({"effect": eid.0, "index": 0})).unwrap();
    s.path_checkpoint();
    s.tool.path.points[1] = s.pick(Vec2::new(200.0, 230.0), s.viewport).unwrap().pos;
    assert!(s.path_live().unwrap());
    let moved: Vec<[f32; 3]> = s.tool.path.points.iter().map(|p| p.to_array()).collect();
    let layers = s.doc.project.layers.len();

    execute(&mut s, "layer.add.paint", &Value::Null).unwrap();
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert_eq!(s.doc.project.layers.len(), layers, "undo removes the new layer");
    assert_eq!(s.paths(eid).unwrap()[0].points, moved, "the path keeps its moved point");
}

#[test]
fn placing_a_path_ends_redo() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "commit": true})).unwrap();
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert!(s.can_redo());
    execute(&mut s, "tool.path", &json!({"points": [[140, 260], [200, 250], [260, 260]]})).unwrap();
    assert!(!s.can_redo(), "redo would throw the path being placed away");
}

#[test]
fn switching_texture_sets_applies_the_path_being_placed() {
    let mut s = texturecraft_engine::sample_session(256, 64).unwrap();
    execute(&mut s, "layer.add.paint", &Value::Null).unwrap();
    let steps = s.history_labels().len();
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.5, 0.45], [0.8, 0.5]]})).unwrap();

    execute(&mut s, "textureSet.select", &json!({"ts": 1})).unwrap();
    assert_eq!(s.history_labels().len(), steps + 1);
    assert_eq!(s.undo_label(), Some("Path"));
    assert!(s.tool.path.points.is_empty() && s.tool.path.editing.is_none(), "the path no longer paints into the other set");
}

#[test]
fn applying_after_orbit_preserves_preview_pixels_and_storage() {
    let mut session = session(primitives::sphere(1.0, 48, 24));
    execute(&mut session, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]]})).unwrap();
    let preview = session.doc.clone();
    let steps = session.history_labels().len();
    session.camera.yaw += 0.6;
    session.viewport = Vec2::new(600.0, 400.0);
    assert!(!session.path_live().unwrap());

    execute(&mut session, "tool.path", &json!({"commit": true})).unwrap();

    assert_eq!(session.doc.project, preview.project, "apply must keep the preview's camera and viewport");
    assert_eq!(session.doc.pixels.layers, preview.pixels.layers, "apply must keep the preview pixels");
    for (key, image) in &preview.pixels.layers {
        for (x, y) in image.allocated() {
            assert!(std::sync::Arc::ptr_eq(image.tile_handle(x, y).unwrap(), session.doc.pixels.layers[key].tile_handle(x, y).unwrap()));
        }
    }
    assert_eq!(session.history_labels().len(), steps + 1);
}

#[test]
fn applying_an_unchanged_stored_path_after_orbit_adds_no_history() {
    let mut session = session(primitives::sphere(1.0, 48, 24));
    let report = execute(&mut session, "tool.path", &json!({"points": [[140, 210], [200, 180], [260, 210]], "commit": true})).unwrap();
    execute(&mut session, "path.edit", &json!({"effect": report["committed"]["effect"], "index": 0})).unwrap();
    let before = session.doc.clone();
    let history = session.history_labels();
    session.camera.yaw += 0.6;
    assert!(!session.path_live().unwrap());

    execute(&mut session, "tool.path", &json!({"commit": true})).unwrap();

    assert_eq!(session.history_labels(), history, "accepting an unchanged path is not an edit");
    assert_eq!(session.doc.project, before.project);
    assert_eq!(session.doc.pixels.layers, before.pixels.layers);
    assert!(session.tool.path.editing.is_none());
}

#[test]
fn removing_the_final_preview_point_removes_its_pixels() {
    let mut session = session(wall());
    let before = session.doc.clone();
    let history = session.history_labels();
    execute(&mut session, "tool.path", &json!({"uvPoints": [[0.5, 0.5]]})).unwrap();
    assert!(!path_sublayers(&session).is_empty());

    session.path_checkpoint();
    session.tool.path.remove_selected();
    assert!(session.path_live().unwrap());
    session.update();

    assert_eq!(session.doc.project, before.project);
    assert_eq!(session.doc.pixels.layers, before.pixels.layers);
    assert_eq!(session.history_labels(), history);
    assert!(session.tool.path.editing.is_none());
}

#[test]
fn preview_uses_the_commands_explicit_viewport() {
    let mut session = session(primitives::sphere(1.0, 48, 24));
    let params = json!({"points": [[170, 210], [200, 180], [230, 210]], "viewport": [400, 600]});
    execute(&mut session, "tool.path", &params).unwrap();
    let preview = path_pixels(&session);
    let (effect, index) = session.tool.path.editing.unwrap();

    let mut direct = self::session(primitives::sphere(1.0, 48, 24));
    let mut params = params;
    params["commit"] = json!(true);
    execute(&mut direct, "tool.path", &params).unwrap();

    assert_eq!(session.paths(effect).unwrap()[index].viewport, [400.0, 600.0]);
    assert_eq!(preview, path_pixels(&direct));
}

/// An opposite-view placement must preserve the stored curve, painted pixels and point redo
#[test]
fn stored_paths_ignore_point_placement_from_the_other_view() {
    for uv in [false, true] {
        let mut session = session(wall());
        let params =
            if uv { json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]], "commit": true}) } else { json!({"points": [[140, 210], [260, 210]], "commit": true}) };
        let report = execute(&mut session, "tool.path", &params).unwrap();
        execute(&mut session, "path.edit", &json!({"effect": report["committed"]["effect"], "index": 0})).unwrap();
        let (effect, index) = session.tool.path.editing.unwrap();
        let uv_point = Vec3::new(0.5, 0.6, 0.0);
        let world_point = session.pick(Vec2::new(200.0, 240.0), session.viewport).unwrap().pos;
        assert_eq!(session.append_path_point(if uv { uv_point } else { world_point }, uv), Some(2));
        session.path_live().unwrap();
        let extended = session.tool.path.points.clone();
        session.undo().unwrap();
        let before = session.doc.clone();
        let path = session.tool.path.clone();
        let history = session.history_labels();

        let placed = session.append_path_point(if uv { world_point } else { uv_point }, !uv);
        session.path_live().unwrap();

        assert_eq!(session.paths(effect).unwrap()[index].uv, uv, "the stored path must keep its coordinate space");
        assert_eq!(placed, None);
        assert_eq!(session.tool.path, path);
        assert_eq!(session.doc.project, before.project);
        assert_eq!(session.doc.pixels.layers, before.pixels.layers);
        assert_eq!(session.doc.pixels.masks, before.pixels.masks);
        assert_eq!(session.history_labels(), history);
        assert!(session.can_redo(), "ignored placement must preserve point redo");

        session.redo().unwrap();
        assert_eq!(session.tool.path.points, extended);
    }
}

/// A new, uncommitted curve can still switch views and cancel without changing the document
#[test]
fn draft_paths_can_switch_to_the_other_view() {
    for uv in [false, true] {
        let mut session = session(wall());
        let before = session.doc.clone();
        let history = session.history_labels();
        let params = if uv { json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]]}) } else { json!({"points": [[140, 210], [260, 210]]}) };
        execute(&mut session, "tool.path", &params).unwrap();
        let point = if uv { session.pick(Vec2::new(200.0, 240.0), session.viewport).unwrap().pos } else { Vec3::new(0.5, 0.6, 0.0) };

        assert_eq!(session.append_path_point(point, !uv), Some(0));
        session.path_live().unwrap();

        assert_eq!(session.tool.path.points, vec![point]);
        assert_eq!(session.tool.path.uv, !uv);
        assert_eq!(session.history_labels(), history);
        session.cancel_path();
        assert_eq!(session.doc.project, before.project);
        assert_eq!(session.doc.pixels.layers, before.pixels.layers);
    }
}

/// Headless history commands must restore geometry and pixels before any frame or subsequent edit
#[test]
fn stored_point_edits_undo_and_redo_in_order_without_selection_steps() {
    let mut session = session(wall());
    let report = execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]], "commit": true})).unwrap();
    let effect = texturecraft_engine::core::LayerId(report["committed"]["effect"].as_u64().unwrap());
    execute(&mut session, "path.edit", &json!({"effect": effect.0, "index": 0})).unwrap();
    let original = session.tool.path.points.clone();
    let original_pixels = session.doc.pixels.clone();
    let history = session.history_labels().len();
    session.insert_path_point(1, Vec3::new(0.5, 0.5, 0.0));
    session.path_live().unwrap();
    let inserted = session.tool.path.points.clone();
    let inserted_pixels = session.doc.pixels.clone();
    session.move_path_point(1, Vec3::new(0.5, 0.6, 0.0), true);
    session.move_path_point(1, Vec3::new(0.5, 0.7, 0.0), false);
    session.path_live().unwrap();
    let moved = session.tool.path.points.clone();
    let moved_pixels = session.doc.pixels.clone();
    session.remove_selected_path_point();
    session.path_live().unwrap();
    let removed = session.tool.path.points.clone();
    let removed_pixels = session.doc.pixels.clone();

    for (expected, pixels) in [(&moved, &moved_pixels), (&inserted, &inserted_pixels), (&original, &original_pixels)] {
        execute(&mut session, "edit.undo", &Value::Null).unwrap();
        assert_eq!(&session.tool.path.points, expected);
        assert_eq!(session.paths(effect).unwrap()[0].points, expected.iter().map(|point| point.to_array()).collect::<Vec<_>>());
        assert_eq!(session.doc.pixels.layers, pixels.layers);
        assert_eq!(session.doc.pixels.masks, pixels.masks);
    }

    session.select_path_point(0);
    assert!(session.can_redo(), "selection must preserve point redo");
    for (expected, pixels) in [(&inserted, &inserted_pixels), (&moved, &moved_pixels), (&removed, &removed_pixels)] {
        execute(&mut session, "edit.redo", &Value::Null).unwrap();
        assert_eq!(&session.tool.path.points, expected);
        assert_eq!(session.paths(effect).unwrap()[0].points, expected.iter().map(|point| point.to_array()).collect::<Vec<_>>());
        assert_eq!(session.doc.pixels.layers, pixels.layers);
        assert_eq!(session.doc.pixels.masks, pixels.masks);
    }
    assert_eq!(session.history_labels().len(), history + 1, "all point edits share one document step");

    execute(&mut session, "edit.undo", &Value::Null).unwrap();
    execute(&mut session, "layer.add.paint", &Value::Null).unwrap();
    execute(&mut session, "edit.undo", &Value::Null).unwrap();
    assert_eq!(session.paths(effect).unwrap()[0].points, moved.iter().map(|point| point.to_array()).collect::<Vec<_>>());
    assert_eq!(session.doc.pixels.layers, moved_pixels.layers, "a subsequent command keeps the undone path pixels");
}

/// A bad path above the edited one must not consume undo or redo when repainting fails
#[test]
fn point_history_repaint_errors_preserve_the_edit_and_can_be_retried() {
    use texturecraft_engine::core::{EffectKind, LayerId};

    let mut session = session(wall());
    let report = execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]], "commit": true})).unwrap();
    let effect = LayerId(report["committed"]["effect"].as_u64().unwrap());
    execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.8], [0.8, 0.8]], "commit": true})).unwrap();
    let paint = session.paths(effect).unwrap()[1].paint.clone();
    execute(&mut session, "path.edit", &json!({"effect": effect.0, "index": 0})).unwrap();
    let original = session.tool.path.points.clone();
    session.move_path_point(0, Vec3::new(0.2, 0.3, 0.0), true);
    session.path_live().unwrap();
    let moved = session.tool.path.points.clone();

    for (command, expected) in [("edit.undo", &original), ("edit.redo", &moved)] {
        let EffectKind::Path(paths) = &mut session.doc.project.effect_mut(effect).unwrap().kind else { panic!("path sublayer") };
        paths[1].paint = Value::Null;
        let before = session.doc.clone();
        let path = session.tool.path.clone();
        let history = (session.history_labels(), session.redo_labels());

        let error = execute(&mut session, command, &Value::Null).unwrap_err();

        assert!(error.to_string().contains("unreadable path settings"), "{error}");
        assert_eq!(session.tool.path, path);
        assert_eq!(session.doc.project, before.project);
        assert_eq!(session.doc.pixels.layers, before.pixels.layers);
        assert_eq!((session.history_labels(), session.redo_labels()), history);

        let EffectKind::Path(paths) = &mut session.doc.project.effect_mut(effect).unwrap().kind else { panic!("path sublayer") };
        paths[1].paint = paint.clone();
        execute(&mut session, command, &Value::Null).unwrap();
        assert_eq!(&session.tool.path.points, expected, "the failed step remains available");
        assert_eq!(session.paths(effect).unwrap()[0].points, expected.iter().map(|point| point.to_array()).collect::<Vec<_>>());
    }
}

/// Point history repaints an uncommitted preview without creating document undo steps
#[test]
fn draft_point_history_repaints_immediately_and_undoing_all_points_cancels() {
    let mut session = session(wall());
    execute(&mut session, "tool.select", &json!({"tool": "path"})).unwrap();
    let before = session.doc.clone();
    let history = session.history_labels();
    session.append_path_point(Vec3::new(0.2, 0.5, 0.0), true);
    session.path_live().unwrap();
    let one_point = session.doc.clone();
    session.append_path_point(Vec3::new(0.8, 0.5, 0.0), true);
    session.path_live().unwrap();
    let two_points = session.doc.clone();

    for (command, expected) in [("edit.undo", &one_point), ("edit.redo", &two_points), ("edit.undo", &one_point), ("edit.undo", &before)] {
        execute(&mut session, command, &Value::Null).unwrap();

        assert_eq!(session.doc.project, expected.project);
        assert_eq!(session.doc.pixels.layers, expected.pixels.layers);
        assert_eq!(session.history_labels(), history);
    }
    assert!(session.tool.path.points.is_empty());
    assert!(session.tool.path.editing.is_none());
}

#[test]
fn removing_the_final_stored_point_removes_the_path_and_undo_restores_it() {
    let mut session = session(wall());
    let report = execute(&mut session, "tool.path", &json!({"uvPoints": [[0.5, 0.5]], "commit": true})).unwrap();
    let effect = texturecraft_engine::core::LayerId(report["committed"]["effect"].as_u64().unwrap());
    execute(&mut session, "path.edit", &json!({"effect": effect.0, "index": 0})).unwrap();
    let before = session.doc.clone();

    session.remove_selected_path_point();
    assert!(session.path_live().unwrap());

    assert!(session.paths(effect).unwrap().is_empty());
    assert!(session.doc.pixels.layers.keys().all(|(id, _)| *id != effect));
    assert!(session.tool.path.editing.is_none());
    session.undo().unwrap();
    assert_eq!(session.doc.project, before.project);
    assert_eq!(session.doc.pixels.layers, before.pixels.layers);
}

const SQUARE_UV: [[f32; 2]; 4] = [[0.2, 0.2], [0.8, 0.2], [0.8, 0.8], [0.2, 0.8]];

/// A closed path of corner points runs straight along its edges; the smooth one bulges past them
#[test]
fn corner_points_make_a_path_with_straight_edges() {
    let mut s = session(wall());
    execute(&mut s, "tool.path", &json!({"uvPoints": SQUARE_UV, "closed": true, "commit": true})).unwrap();
    assert!(red_uv(&s, 0.5, 0.125), "a smooth closed path bulges outside the square's edge");
    assert!(!red_uv(&s, 0.5, 0.2));

    let mut s = session(wall());
    execute(&mut s, "tool.path", &json!({"uvPoints": SQUARE_UV, "corners": [true, true, true, true], "closed": true, "commit": true})).unwrap();
    assert!(red_uv(&s, 0.5, 0.2) && red_uv(&s, 0.8, 0.5) && red_uv(&s, 0.5, 0.8) && red_uv(&s, 0.2, 0.5), "the edges are straight");
    assert!(!red_uv(&s, 0.5, 0.125) && !red_uv(&s, 0.875, 0.5), "no bulge past the edges");

    // The fill of a corner path is the quadrilateral too
    let mut s = session(wall());
    execute(&mut s, "tool.path", &json!({"uvPoints": SQUARE_UV, "corners": [true, true, true, true], "closed": true, "fill": true, "commit": true})).unwrap();
    assert!(red_uv(&s, 0.5, 0.21) && !red_uv(&s, 0.5, 0.15));

    assert!(execute(&mut s, "tool.path", &json!({"corners": [true, 3]})).is_err());
}

#[test]
fn invalid_corner_flags_leave_the_current_curve_unchanged() {
    let mut session = session(wall());
    execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.2], [0.5, 0.8], [0.8, 0.2]], "corners": [true, false, true]})).unwrap();
    let before = session.tool.path.clone();

    assert!(execute(&mut session, "tool.path", &json!({"uvPoints": SQUARE_UV, "corners": [true, 3]})).is_err());
    assert_eq!(session.tool.path, before, "malformed flags leave the curve intact");

    assert!(execute(&mut session, "tool.path", &json!({"corners": [true, true, true, true]})).is_err());
    assert_eq!(session.tool.path, before, "extra flags cannot outlive their points");
}

/// Toggling a corner repaints the edited path, is one undo step that also restores the pixels, and is saved with the project
#[test]
fn toggling_a_corner_is_one_undo_step_and_is_saved() {
    let mut s = session(wall());
    let report = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.2], [0.5, 0.8], [0.8, 0.2]], "commit": true})).unwrap();
    let effect = texturecraft_engine::core::LayerId(report["committed"]["effect"].as_u64().unwrap());
    execute(&mut s, "path.edit", &json!({"effect": effect.0, "index": 0})).unwrap();
    let smooth_pixels = s.doc.pixels.clone();
    let history = s.history_labels().len();
    assert!(s.paths(effect).unwrap()[0].corners.is_empty());
    assert!(execute(&mut s, "path.corner", &json!({"index": 3})).is_err(), "no such point");
    assert!(execute(&mut s, "path.corner", &json!({})).is_err(), "no point selected");

    let report = execute(&mut s, "path.corner", &json!({"index": 1})).unwrap();
    assert_eq!(report["corner"], true);
    assert_eq!(s.paths(effect).unwrap()[0].corners, vec![false, true, false]);
    assert_ne!(s.doc.pixels.layers, smooth_pixels.layers, "the sharp turn repaints the path");
    let corner_pixels = s.doc.pixels.clone();
    assert_eq!(s.history_labels().len(), history + 1);

    // Saved: the flags survive a project round trip
    let saved = serde_json::to_string(&s.doc.project).unwrap();
    let loaded: texturecraft_engine::core::Project = serde_json::from_str(&saved).unwrap();
    s.doc.project = loaded;
    assert_eq!(s.paths(effect).unwrap()[0].corners, vec![false, true, false]);

    // One undo returns to the smooth curve and its pixels, one redo to the corner
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert!(s.tool.path.corners.is_empty() && !s.tool.path.is_corner(1));
    assert!(s.paths(effect).unwrap()[0].corners.is_empty());
    assert_eq!(s.doc.pixels.layers, smooth_pixels.layers);
    execute(&mut s, "edit.redo", &Value::Null).unwrap();
    assert_eq!(s.paths(effect).unwrap()[0].corners, vec![false, true, false]);
    assert_eq!(s.doc.pixels.layers, corner_pixels.layers);

    // The selected point toggles back to smooth; the stored flags are empty again
    s.select_path_point(1);
    let report = execute(&mut s, "path.corner", &json!({})).unwrap();
    assert_eq!(report["corner"], false);
    assert!(s.paths(effect).unwrap()[0].corners.is_empty(), "an all-smooth path is stored like an old one");
    assert_eq!(s.doc.pixels.layers, smooth_pixels.layers);
}

/// Inserting and removing points keeps the corner flags on their points
#[test]
fn corner_flags_follow_their_points_when_points_are_inserted_or_removed() {
    let mut s = session(wall());
    execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.2], [0.5, 0.8], [0.8, 0.2]], "corners": [false, true, false]})).unwrap();
    s.insert_path_corner(1, Vec3::new(0.35, 0.5, 0.0)).unwrap();
    assert_eq!(s.tool.path.corner_flags(), vec![false, true, true, false]);
    s.insert_path_point(0, Vec3::new(0.1, 0.1, 0.0)).unwrap();
    assert_eq!(s.tool.path.corner_flags(), vec![false, false, true, true, false]);
    s.select_path_point(2);
    s.remove_selected_path_point();
    assert_eq!(s.tool.path.corner_flags(), vec![false, false, true, false]);
    s.append_path_point(Vec3::new(0.9, 0.9, 0.0), true).unwrap();
    assert_eq!(s.tool.path.corner_flags(), vec![false, false, true, false, false]);
    assert!(s.toggle_selected_path_corner(), "the appended point is selected");
    assert_eq!(s.tool.path.corner_flags(), vec![false, false, true, false, true]);

    // Undo steps through each change with its flags
    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert_eq!(s.tool.path.corner_flags(), vec![false, false, true, false, false]);
}

/// A path saved before corner points existed has no `corners` key: it loads smooth and unchanged
#[test]
fn paths_saved_without_corner_flags_load_smooth() {
    let mut s = session(wall());
    let report = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.2, 0.2], [0.5, 0.8], [0.8, 0.2]], "commit": true})).unwrap();
    let effect = texturecraft_engine::core::LayerId(report["committed"]["effect"].as_u64().unwrap());
    let stored = s.paths(effect).unwrap()[0].clone();
    let mut json = serde_json::to_value(&stored).unwrap();
    assert!(json.get("corners").is_none(), "a smooth path writes the same JSON as before");
    json.as_object_mut().unwrap().remove("corners");
    let old: texturecraft_engine::core::PathShape = serde_json::from_value(json).unwrap();
    assert_eq!(old, stored);

    let pixels = s.doc.pixels.clone();
    execute(&mut s, "path.edit", &json!({"effect": effect.0, "index": 0})).unwrap();
    assert!(s.tool.path.corners.is_empty());
    assert!(!s.path_live().unwrap(), "a loaded smooth path matches what is stored");
    assert_eq!(s.doc.pixels.layers, pixels.layers);
}

/// Reproduction for #552: dragging one point of a 3D path must not re-project the other points
#[test]
fn dragging_one_point_keeps_the_other_points_where_they_are_stored() {
    let mut s = session(primitives::sphere(1.0, 48, 24));
    execute(&mut s, "tool.path", &json!({"points": [[200, 200], [150, 200]]})).unwrap();

    // The far point is behind the near side of the sphere
    let far = Vec3::new(-0.53, 0.0, -0.848);
    assert!((far.length() - 1.0).abs() < 0.01, "the far point is on the sphere");
    s.tool.path.points = vec![Vec3::new(0.0, 0.0, 1.0), Vec3::new(-0.707, 0.0, 0.707), far];
    s.path_live().unwrap();

    // Drag the first point the way the 3D view does: pick under the pointer, move that point only
    let before = s.tool.path.points.clone();
    let pointer = Vec2::new(230.0, 200.0);
    let target = s.pick(pointer, s.viewport).unwrap().pos;
    assert!(s.move_path_point(0, target, true), "the drag moved the point");
    s.path_live().unwrap();
    s.update();

    assert_eq!(&s.tool.path.points[1..], &before[1..], "the other points stay where they are stored");
    assert_ne!(s.tool.path.points[0], before[0], "the dragged point changed");
    assert!((s.tool.path.points[0].length() - 1.0).abs() < 0.02, "the dragged point lies on the surface: {:?}", s.tool.path.points[0]);

    // Verify the rendered curve and paint against the same stored far point
    let surface = s.path_surface(&s.tool.path.points, false, s.camera, s.viewport);
    let painted_far = surface.last().and_then(|segment| segment.last().copied()).flatten();
    assert!(painted_far.is_some_and(|p| p.distance(far) < 0.05), "the untouched far point is drawn at {painted_far:?}, stored at {far:?}");

    s.camera.yaw = std::f32::consts::PI;
    let ndc = s.camera.project(far, 1.0).unwrap();
    let screen = Vec2::new((ndc.x * 0.5 + 0.5) * s.viewport.x, (0.5 - ndc.y * 0.5) * s.viewport.y);
    assert!(red_at(&s, screen.x, screen.y), "the far point is painted where it is stored");
}

/// Two camera-facing sheets with separate UV regions for the visible and occluded paint.
fn two_sheets(separation: f32) -> Mesh {
    let front = [Vec3::new(-1.0, -1.0, 0.05), Vec3::new(1.0, -1.0, 0.05), Vec3::new(1.0, 1.0, 0.05), Vec3::new(-1.0, 1.0, 0.05)];
    let back = front.map(|p| p - Vec3::Z * separation);
    let uv = |half: f32, p: Vec3| Vec2::new(half + (p.x + 1.0) * 0.25, (p.y + 1.0) * 0.5);
    let uvs = front.iter().map(|p| uv(0.0, *p)).chain(back.iter().map(|p| uv(0.5, *p))).collect();
    let positions = front.into_iter().chain(back).collect();
    let normals = [Vec3::Z; 8].to_vec();
    let quad = [0u32, 1, 2, 0, 2, 3];
    let indices = quad.iter().copied().chain(quad.iter().map(|i| i + 4)).collect();
    Mesh::from_parts(positions, Some(normals), uvs, indices, "two sheets").unwrap()
}

/// A path the view can see entirely must paint exactly like a pointer stroke: with backface
/// culling on, the sheet hidden behind the painted one (within the brush radius) stays clean
#[test]
fn a_visible_3d_path_does_not_paint_the_surface_hidden_behind_it() {
    let mut s = session(two_sheets(0.1));
    execute(&mut s, "tool.brush", &json!({"size": 60, "backfaceCulling": true})).unwrap();

    // Both points lie on the front sheet
    execute(&mut s, "tool.path", &json!({"points": [[170, 200], [230, 200]], "commit": true})).unwrap();

    assert!(red_uv(&s, 0.25, 0.5), "the visible sheet is painted where the path runs");
    assert!(!red_uv(&s, 0.75, 0.5), "the sheet hidden behind it, within the brush radius, stays clean");
}

#[test]
fn a_thin_occluder_does_not_take_over_the_stored_path() {
    let separation = 0.006;
    let mut session = session(two_sheets(separation));
    execute(&mut session, "tool.brush", &json!({"size": 2, "stampDepth": 0.05})).unwrap();
    execute(&mut session, "tool.path", &json!({})).unwrap();
    let back_z = 0.05 - separation;
    session.tool.path.points = vec![Vec3::new(-0.3, 0.0, back_z), Vec3::new(0.3, 0.0, back_z)];

    execute(&mut session, "tool.path", &json!({"commit": true})).unwrap();

    assert!(red_uv(&session, 0.75, 0.5), "the stored path paints its own sheet");
    assert!(!red_uv(&session, 0.25, 0.5), "the closer sheet remains clean");
}

#[test]
fn a_filled_world_path_preview_still_follows_its_lasso_projection() {
    let mut session = session(two_sheets(0.1));
    execute(&mut session, "tool.path", &json!({"closed": true, "fill": true})).unwrap();
    session.tool.path.points = vec![Vec3::new(-0.4, -0.4, -0.05), Vec3::new(0.4, -0.4, -0.05), Vec3::new(0.0, 0.4, -0.05)];
    let live = session.live_path_surface(&session.tool.path, session.camera, session.viewport);

    let result = execute(&mut session, "tool.path", &json!({"commit": true})).unwrap();
    let effect = texturecraft_engine::core::LayerId(result["committed"]["effect"].as_u64().unwrap());
    let stored = session.stored_path_surface(effect, 0).unwrap();

    for curve in [live, stored] {
        let points = curve.into_iter().flatten().flatten().collect::<Vec<_>>();
        assert!(!points.is_empty());
        assert!(points.iter().all(|point| point.z > 0.0), "the outline follows the visible lasso surface");
    }
    assert!(red_uv(&session, 0.25, 0.5));
    assert!(!red_uv(&session, 0.75, 0.5));
}
