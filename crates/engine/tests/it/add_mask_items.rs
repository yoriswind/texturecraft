//! The layer toolbar's Add mask items that add a mask with an effect in it, and Add effect's colour selection: one undo step each, the new effect selected

use serde_json::{Value, json};
use texturecraft_engine::core::{BlendMode, Channel, CompareSource, EffectKind, LayerId, MaskBackground, Source};
use texturecraft_engine::fill_alpha::resource_name;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::paint::alphas;
use texturecraft_engine::{Session, StackTarget, execute};

fn fill() -> (Session, LayerId) {
    let mut s = Session::new_project("t", primitives::sphere(1.0, 16, 8), "builtin:sphere", None, 128).unwrap();
    let layer = LayerId(execute(&mut s, "layer.add.fill", &Value::Null).unwrap()["layer"].as_u64().unwrap());
    (s, layer)
}

/// A 2 × 2 mid-gray picture
fn gray_png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([128, 128, 128, 255]));
    let mut bytes = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
    bytes
}

/// The effect `command` added and selected, and its kind
fn added(s: &mut Session, command: &str, params: Value) -> (LayerId, EffectKind) {
    let steps = s.history_labels().len();
    let effect = LayerId(execute(s, command, &params).unwrap()["effect"].as_u64().unwrap());

    assert_eq!(s.history_labels().len(), steps + 1, "{command} is one undo step");
    assert_eq!(s.target, StackTarget::Effect(effect), "{command} selects the effect it adds");

    let kind = s.doc.project.effect(effect).unwrap().1.kind.clone();
    (effect, kind)
}

#[test]
fn a_bitmap_mask_is_a_black_mask_with_a_fill_reading_the_picked_alpha() {
    let (mut s, layer) = fill();
    let name = resource_name(alphas::find("scratches").unwrap());
    let (_, kind) = added(&mut s, "mask.add.bitmap", json!({"layer": layer.0, "alpha": "scratches"}));

    assert!(matches!(kind, EffectKind::Fill { source: Source::Image { name: ref read, .. }, .. } if *read == name), "{kind:?}");

    let mask = s.doc.project.layer(layer).unwrap().mask.clone().unwrap();

    assert_eq!(mask.background, MaskBackground::Black);
    assert!(s.doc.resources.contains_key(&name));

    execute(&mut s, "edit.undo", &Value::Null).unwrap();

    assert!(s.doc.project.layer(layer).unwrap().mask.is_none(), "one undo takes the mask back");
    assert!(!s.doc.resources.contains_key(&name), "and the alpha's picture with it");

    // Without a picture there is nothing to add
    assert!(execute(&mut s, "mask.add.bitmap", &json!({"layer": layer.0})).is_err());
    assert!(execute(&mut s, "mask.add.bitmap", &json!({"layer": layer.0, "image": "missing.png"})).is_err());

    let image = s.import_resource_bytes("gray.png", gray_png()).unwrap();

    assert!(execute(&mut s, "mask.add.bitmap", &json!({"layer": layer.0, "image": image, "alpha": "scratches"})).is_err(), "one picture, not two");
    assert!(s.doc.project.layer(layer).unwrap().mask.is_none());
}

#[test]
fn a_bitmap_channel_effect_changes_only_the_chosen_channel_and_undoes_its_resource() {
    let (mut s, layer) = fill();
    let before = s.doc.project.layer(layer).unwrap().clone();
    let name = resource_name(alphas::find("scratches").unwrap());
    let (_, kind) = added(&mut s, "effect.add.bitmap", json!({"layer": layer.0, "channel": "roughness", "alpha": "scratches"}));

    let EffectKind::Material(fill) = kind else { panic!("expected a channel fill") };
    assert_eq!(fill.sources.len(), 1);
    assert!(matches!(fill.sources.get(&Channel::Roughness), Some(Source::Image { name: read, .. }) if *read == name));
    assert_eq!(s.doc.project.layer(layer).unwrap().mask, before.mask);
    assert!(s.doc.resources.contains_key(&name));

    s.undo().unwrap();
    assert_eq!(s.doc.project.layer(layer).unwrap().content_effects, before.content_effects);
    assert!(!s.doc.resources.contains_key(&name));
    s.redo().unwrap();
    assert!(s.doc.resources.contains_key(&name));
}

#[test]
fn a_filter_mask_refuses_an_existing_mask_and_invalid_filters_leave_no_history() {
    let (mut s, layer) = fill();
    let steps = s.history_labels().len();
    assert!(execute(&mut s, "mask.add.filter", &json!({"layer": layer.0, "filter": "unknown"})).is_err());
    assert_eq!(s.history_labels().len(), steps);
    let (_, kind) = added(&mut s, "mask.add.filter", json!({"layer": layer.0, "filter": "invert"}));
    assert!(matches!(kind, EffectKind::Filter(_)));
    let mask = s.doc.project.layer(layer).unwrap().mask.clone();
    let steps = s.history_labels().len();
    assert!(execute(&mut s, "mask.add.filter", &json!({"layer": layer.0, "filter": "blur"})).is_err());
    assert_eq!(s.doc.project.layer(layer).unwrap().mask, mask);
    assert_eq!(s.history_labels().len(), steps);
}

#[test]
fn a_filter_mask_on_an_instance_never_changes_its_source_mask() {
    let (mut s, source) = fill();
    let instance = LayerId(execute(&mut s, "layer.instance", &json!({"layer": source.0})).unwrap()["layer"].as_u64().unwrap());
    added(&mut s, "mask.add.filter", json!({"layer": instance.0, "filter": "invert"}));
    assert!(s.doc.project.layer(instance).unwrap().mask.is_some());
    assert!(s.doc.project.layer(source).unwrap().mask.is_none());
    s.undo().unwrap();
    execute(&mut s, "mask.add.black", &json!({"layer": source.0})).unwrap();
    let steps = s.history_labels().len();
    assert!(execute(&mut s, "mask.add.filter", &json!({"layer": instance.0, "filter": "invert"})).is_err());
    assert!(s.doc.project.layer(instance).unwrap().mask.is_none());
    assert_eq!(s.history_labels().len(), steps);
}

#[test]
fn bitmap_channel_rejects_disabled_channels_and_missing_images_without_editing() {
    let (mut s, layer) = fill();
    execute(&mut s, "layer.blend", &json!({"layer": layer.0, "channel": "roughness", "enabled": false})).unwrap();
    let steps = s.history_labels().len();
    assert!(execute(&mut s, "effect.add.bitmap", &json!({"layer": layer.0, "channel": "roughness", "alpha": "scratches"})).is_err());
    assert!(execute(&mut s, "effect.add.bitmap", &json!({"layer": layer.0, "channel": "baseColor", "image": "missing.png"})).is_err());
    assert_eq!(s.history_labels().len(), steps);

    execute(&mut s, "layer.blend", &json!({"layer": layer.0, "channel": "roughness", "enabled": true, "mode": "disable"})).unwrap();
    let steps = s.history_labels().len();
    assert!(execute(&mut s, "effect.add.bitmap", &json!({"layer": layer.0, "channel": "roughness", "alpha": "scratches"})).is_err());
    assert_eq!(s.history_labels().len(), steps);
}

#[test]
fn a_library_alpha_drop_preserves_an_unrelated_resource_with_the_preferred_name() {
    for command in ["mask.add.bitmap", "effect.add.bitmap"] {
        let (mut s, layer) = fill();
        let preferred = resource_name(alphas::find("scratches").unwrap());
        let original = std::sync::Arc::new(gray_png());
        s.doc.resources.insert(preferred.clone(), original.clone());
        let (_, kind) = added(&mut s, command, json!({"layer": layer.0, "channel": "roughness", "alpha": "scratches"}));
        let source = match kind {
            EffectKind::Fill { source, .. } => source,
            EffectKind::Material(fill) => fill.sources[&Channel::Roughness].clone(),
            _ => panic!("expected a bitmap source"),
        };
        let Source::Image { name, .. } = source else { panic!("expected an image") };
        assert_ne!(name, preferred);
        assert_eq!(s.doc.resources.get(&preferred), Some(&original));
        assert!(s.doc.resources.contains_key(&name));
        assert_eq!(s.library_alpha(&name).map(|alpha| alpha.id), Some("scratches"));
    }
}

#[test]
fn a_height_combination_is_a_mask_comparing_this_layers_height_with_the_layers_below() {
    let (mut s, layer) = fill();
    let (_, kind) = added(&mut s, "mask.add.heightCombination", json!({"layer": layer.0}));

    match kind {
        EffectKind::Compare { left, right, channel, hardness, .. } => {
            assert_eq!((left, right, channel, hardness), (CompareSource::ThisLayer, CompareSource::LayersBelow, Channel::Height, 0.9));
        }
        other => panic!("not a compare mask: {other:?}"),
    }
    assert_eq!(s.history_labels().last().map(String::as_str), Some("Add mask with height combination"));
}

#[test]
fn a_height_combination_makes_the_layers_height_blend_normal_in_the_same_step() {
    let (mut s, layer) = fill();
    execute(&mut s, "layer.blend", &json!({"layer": layer.0, "channel": "height", "enabled": true, "mode": "linearDodge"})).unwrap();
    let height_mode = |s: &Session| s.doc.project.layer(layer).unwrap().channels.get(&Channel::Height).map(|blend| blend.mode);
    let before = height_mode(&s);
    assert!(before.is_some_and(|mode| mode != BlendMode::Normal), "the height starts out blending another way");

    execute(&mut s, "mask.add.heightCombination", &json!({"layer": layer.0})).unwrap();
    assert_eq!(height_mode(&s), Some(BlendMode::Normal));

    execute(&mut s, "edit.undo", &Value::Null).unwrap();
    assert_eq!(height_mode(&s), before, "one undo takes the mask and the blend back");
}

#[test]
fn an_instances_height_combination_sets_its_shared_height_blend_and_owns_its_mask() {
    let (mut session, source) = fill();
    execute(&mut session, "layer.blend", &json!({"layer": source.0, "channel": "height", "enabled": true, "mode": "linearDodge"})).unwrap();
    let instance = execute(&mut session, "layer.instance", &json!({"layer": source.0})).unwrap()["layer"].as_u64().map(LayerId).unwrap();
    let original_height_mode = session.doc.project.layer(source).unwrap().blend(Channel::Height).unwrap().mode;

    execute(&mut session, "mask.add.heightCombination", &json!({"layer": instance.0})).unwrap();

    let source_layer = session.doc.project.layer(source).unwrap();
    assert_eq!(source_layer.blend(Channel::Height).unwrap().mode, BlendMode::Normal);
    assert!(source_layer.mask.is_none(), "the source keeps its own mask state");
    assert!(session.doc.project.layer(instance).unwrap().mask.is_some());

    execute(&mut session, "edit.undo", &Value::Null).unwrap();

    assert_eq!(session.doc.project.layer(source).unwrap().blend(Channel::Height).unwrap().mode, original_height_mode);
    assert!(session.doc.project.layer(instance).unwrap().mask.is_none());
}

#[test]
fn color_selections_go_in_the_mask_and_are_selected() {
    let (mut s, layer) = fill();
    let (first, kind) = added(&mut s, "mask.add.colorSelection", json!({"layer": layer.0}));

    assert!(matches!(kind, EffectKind::ColorSelection(_)));
    assert_eq!(s.doc.project.layer(layer).unwrap().mask.as_ref().unwrap().background, MaskBackground::Black, "as colour selection masks were");

    // Add effect's item adds another to the same mask, whatever target it is given
    let (second, kind) = added(&mut s, "effect.add.colorSelection", json!({"layer": layer.0, "target": "content"}));
    assert!(matches!(kind, EffectKind::ColorSelection(_)));

    let mask: Vec<LayerId> = s.doc.project.layer(layer).unwrap().mask.as_ref().unwrap().effects.iter().map(|effect| effect.id).collect();

    assert_eq!(mask, vec![first, second]);
    assert!(s.doc.project.layer(layer).unwrap().content_effects.is_empty());
}

/// An instance with no mask of its own: the Add mask items start one on the instance and leave the source's mask (or its lack of one) alone
#[test]
fn add_mask_on_an_instance_starts_its_own_mask() {
    for source_mask in [None, Some("mask.add.white")] {
        for (command, params) in [
            ("mask.add.heightCombination", json!({})),
            ("mask.add.colorSelection", json!({"color": [1.0, 0.0, 0.0]})),
            ("mask.add.bitmap", json!({"alpha": "scratches"})),
        ] {
            let (mut s, source) = fill();
            if let Some(add) = source_mask {
                execute(&mut s, add, &json!({"layer": source.0})).unwrap();
            }
            let before = s.doc.project.layer(source).unwrap().mask.clone();
            let instance = LayerId(execute(&mut s, "layer.instance", &json!({"layer": source.0})).unwrap()["layer"].as_u64().unwrap());

            let mut params = params;
            params["layer"] = json!(instance.0);
            let (effect, _) = added(&mut s, command, params);

            assert_eq!(s.doc.project.layer(source).unwrap().mask, before, "{command} left the source's mask as it was");

            let own = s.doc.project.layer(instance).unwrap().mask.as_ref().map(|mask| mask.effects.iter().map(|effect| effect.id).collect::<Vec<_>>());

            assert_eq!(own, Some(vec![effect]), "{command} started the instance's own mask");
        }
    }
}
