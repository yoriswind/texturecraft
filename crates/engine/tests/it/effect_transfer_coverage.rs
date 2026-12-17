use serde_json::{Value, json};
use texturecraft_engine::core::LayerId;
use texturecraft_engine::{Session, execute};

fn session() -> Session {
    let obj = "o Lid\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 0.5 0\nvt 0 0.5\nf 1/1 2/2 3/3\no Body\nv 1 1 0\nv 2 1 0\nv 1 2 0\nvt 0.5 0.5\nvt 1 0.5\nvt 0.5 1\nf 4/4 5/5 6/6\n";
    let mut s = Session::from_mesh_bytes("parts.obj", obj.as_bytes(), 256, "parts").unwrap();
    s.update();
    s
}

fn id(value: Value, key: &str) -> u64 {
    value[key].as_u64().unwrap()
}

#[test]
fn anchor_transfer_requires_enabled_content() {
    for disabled in ["channels", "opacity"] {
        let mut s = session();
        let destination = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
        let source = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
        let anchor = id(execute(&mut s, "effect.add.anchor", &json!({"target": "content"})).unwrap(), "effect");
        let reader = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
        let fill = id(execute(&mut s, "effect.add.fill", &json!({"target": "content"})).unwrap(), "effect");
        execute(&mut s, "layer.fill.set", &json!({"effect": fill, "channel": "roughness", "anchor": anchor})).unwrap();
        assert_eq!(s.doc.project.anchor_readers(LayerId(anchor)), vec![(LayerId(reader), Some(LayerId(fill)))]);
        match disabled {
            "channels" => {
                execute(&mut s, "layer.blend", &json!({"layer": destination, "channel": "all", "enabled": false})).unwrap();
            }
            _ => {
                execute(&mut s, "layer.blend", &json!({"layer": destination, "channel": "all", "opacity": 0.0})).unwrap();
            }
        }
        let before = s.doc.project.clone();
        let history = s.history_labels();
        let selected = s.selected_layer();
        let target = s.target;
        let pixels = s.doc.pixels.clone();
        assert!(execute(&mut s, "effect.transfer", &json!({"effect": anchor, "layer": destination, "target": "content", "index": 0})).is_err());
        assert_eq!(s.doc.project, before);
        assert_eq!(s.doc.pixels.layers, pixels.layers);
        assert_eq!(s.doc.pixels.masks, pixels.masks);
        assert_eq!(s.history_labels(), history);
        assert_eq!(s.selected_layer(), selected);
        assert_eq!(s.target, target);
        assert_eq!(s.doc.project.effect(LayerId(anchor)).unwrap().0, LayerId(source));
        match disabled {
            "channels" => {
                execute(&mut s, "layer.blend", &json!({"layer": destination, "channel": "all", "enabled": true})).unwrap();
            }
            _ => {
                execute(&mut s, "layer.blend", &json!({"layer": destination, "channel": "all", "opacity": 1.0})).unwrap();
            }
        }
        execute(&mut s, "effect.transfer", &json!({"effect": anchor, "layer": destination, "target": "content", "index": 0})).unwrap();
        assert_eq!(s.doc.project.effect(LayerId(anchor)).unwrap().0, LayerId(destination));
    }
}

#[test]
fn mask_anchor_transfer_requires_destination_geometry_coverage() {
    let mut s = session();
    let destination = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "mask.add.white", &json!({"layer": destination})).unwrap();
    let source = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "mask.add.white", &json!({"layer": source})).unwrap();
    let anchor = id(execute(&mut s, "effect.add.anchor", &json!({"layer": source, "target": "mask"})).unwrap(), "effect");
    let reader = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "mask.add.black", &json!({"layer": reader})).unwrap();
    let fill = id(execute(&mut s, "effect.add.fill", &json!({"layer": reader, "target": "mask", "anchor": anchor})).unwrap(), "effect");
    assert_eq!(s.doc.project.anchor_readers(LayerId(anchor)), vec![(LayerId(reader), Some(LayerId(fill)))]);
    execute(&mut s, "layer.set", &json!({"layer": destination, "geometryMask": []})).unwrap();
    let before = s.doc.project.clone();
    let pixels = s.doc.pixels.clone();
    let history = s.history_labels();
    let selected = s.selected_layer();
    let target = s.target;
    let transfer = json!({"effect": anchor, "layer": destination, "target": "mask", "index": 0});
    assert!(execute(&mut s, "effect.transfer", &transfer).is_err());
    assert_eq!(s.doc.project, before);
    assert_eq!(s.doc.pixels.layers, pixels.layers);
    assert_eq!(s.doc.pixels.masks, pixels.masks);
    assert_eq!(s.history_labels(), history);
    assert_eq!(s.selected_layer(), selected);
    assert_eq!(s.target, target);
    execute(&mut s, "layer.set", &json!({"layer": destination, "geometryMask": null})).unwrap();
    execute(&mut s, "effect.transfer", &transfer).unwrap();
    assert_eq!(s.doc.project.effect(LayerId(anchor)).unwrap().0, LayerId(destination));
}

#[test]
fn creating_an_instance_mask_preserves_inherited_anchor_reads() {
    let mut s = session();
    let paint_layer = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "mask.add.black", &json!({"layer": paint_layer})).unwrap();
    let paint = id(execute(&mut s, "effect.add.paint", &json!({"layer": paint_layer, "target": "mask"})).unwrap(), "effect");
    let provider = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "mask.add.white", &json!({"layer": provider})).unwrap();
    let anchor = id(execute(&mut s, "effect.add.anchor", &json!({"layer": provider, "target": "mask"})).unwrap(), "effect");
    let reader = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "mask.add.black", &json!({"layer": reader})).unwrap();
    let read = id(execute(&mut s, "effect.add.fill", &json!({"layer": reader, "target": "mask", "anchor": anchor})).unwrap(), "effect");
    assert_eq!(s.doc.project.anchor_readers(LayerId(anchor)), vec![(LayerId(reader), Some(LayerId(read)))]);
    let instance = id(execute(&mut s, "layer.instance", &json!({"layer": provider})).unwrap(), "layer");
    execute(&mut s, "layer.move", &json!({"layer": instance, "above": paint_layer})).unwrap();
    let reader_instance = id(execute(&mut s, "layer.instance", &json!({"layer": reader})).unwrap(), "layer");
    execute(&mut s, "layer.move", &json!({"layer": reader_instance, "above": instance})).unwrap();
    execute(&mut s, "layer.select", &json!({"layer": paint_layer, "target": paint})).unwrap();
    let before = s.doc.project.clone();
    let pixels = s.doc.pixels.clone();
    let history = s.history_labels();
    let selected = s.selected_layer();
    let target = s.target;
    assert!(execute(&mut s, "effect.transfer", &json!({"effect": paint, "layer": instance, "target": "mask", "index": 0})).is_err());
    assert_eq!(s.doc.project, before);
    assert_eq!(s.doc.pixels.layers, pixels.layers);
    assert_eq!(s.doc.pixels.masks, pixels.masks);
    assert_eq!(s.history_labels(), history);
    assert_eq!(s.selected_layer(), selected);
    assert_eq!(s.target, target);
}

#[test]
fn creating_a_mask_retargets_a_different_selected_inherited_paint() {
    let mut s = Session::new_project("t", texturecraft_engine::geom::primitives::sphere(1.0, 48, 24), "builtin:sphere", None, 256).unwrap();
    s.update();
    let source = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "mask.add.black", &json!({"layer": source})).unwrap();
    let moved = id(execute(&mut s, "effect.add.paint", &json!({"layer": source, "target": "mask"})).unwrap(), "effect");
    let owner = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "mask.add.black", &json!({"layer": owner})).unwrap();
    let inherited = id(execute(&mut s, "effect.add.paint", &json!({"layer": owner, "target": "mask"})).unwrap(), "effect");
    let instance = id(execute(&mut s, "layer.instance", &json!({"layer": owner})).unwrap(), "layer");
    execute(&mut s, "layer.select", &json!({"layer": instance, "target": inherited})).unwrap();
    execute(&mut s, "effect.transfer", &json!({"effect": moved, "layer": instance, "target": "mask", "index": 0})).unwrap();
    assert_eq!(s.target, texturecraft_engine::StackTarget::Mask);
    assert_eq!(s.selected_layer(), Some(LayerId(instance)));
    s.begin_stroke_uv([0.5, 0.5].into(), 1.0).unwrap();
    s.end_stroke().unwrap();
    assert!(s.doc.pixels.masks.contains_key(&LayerId(moved)));
    s.undo().unwrap();
    s.undo().unwrap();
    assert!(s.doc.project.layer(LayerId(instance)).unwrap().mask.is_none());
    s.redo().unwrap();
    assert_eq!(s.target, texturecraft_engine::StackTarget::Mask);
    s.begin_stroke_uv([0.5, 0.5].into(), 1.0).unwrap();
    s.cancel_stroke();
}

#[test]
fn excluded_folder_still_visits_descendant_anchor_providers() {
    let mut s = session();
    let folder = id(execute(&mut s, "layer.add.group", &json!({})).unwrap(), "layer");
    id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    let anchor = id(execute(&mut s, "effect.add.anchor", &json!({"target": "content"})).unwrap(), "effect");
    let reader = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "layer.move", &json!({"layer": reader, "above": folder})).unwrap();
    let fill = id(execute(&mut s, "effect.add.fill", &json!({"layer": reader, "target": "content"})).unwrap(), "effect");
    execute(&mut s, "layer.fill.set", &json!({"effect": fill, "channel": "roughness", "anchor": anchor})).unwrap();
    let late = id(execute(&mut s, "layer.add.fill", &json!({})).unwrap(), "layer");
    execute(&mut s, "layer.set", &json!({"layer": folder, "geometryMask": []})).unwrap();
    let before = s.doc.project.clone();
    let history = s.history_labels();
    assert!(execute(&mut s, "effect.transfer", &json!({"effect": anchor, "layer": late, "target": "content", "index": 0})).is_err());
    assert_eq!(s.doc.project, before);
    assert_eq!(s.history_labels(), history);
}
