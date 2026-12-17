//! Physical dimensions are resolved from the original image bytes when a fill is assigned.
//! Rendering continues to use the ordinary projection tiling.
use std::collections::BTreeMap;
use std::sync::Arc;

use texturecraft_compose::tile_length::{MeshSize, tiling_for_length};
use texturecraft_core::{EffectKind, Fill, LayerKind, Projection, ScaleMode, Source};

use crate::Session;
use crate::layer_cmds::{FillTarget, fill_mut};

/// Resolve a single physical size for the image channels of a material.
/// Conflicting image sizes and tiled sources have no single physical size.
pub fn stored_size(fill: &Fill, resources: &BTreeMap<String, Arc<Vec<u8>>>) -> Option<[f32; 2]> {
    let mut size: Option<[f32; 2]> = None;
    for source in fill.sources.values() {
        match source {
            Source::Image { name, .. } => {
                if let Some(found) = resources.get(name).and_then(|bytes| texturecraft_formats::image_physical_size_cm(bytes)) {
                    // PNG stores whole pixels per metre. A packed channel extracted from another
                    // container can round its source resolution slightly without changing its size.
                    if size.is_some_and(|previous| previous.into_iter().zip(found).any(|(a, b)| (a - b).abs() > a.max(b) * 0.001)) {
                        return None;
                    }
                    size = Some(found);
                }
            }
            Source::ImageTiles { .. } => return None,
            _ => {}
        }
    }
    size
}

/// Apply a physical size to the current projection without changing unrelated placement.
fn set_size(fill: &mut Fill, mesh: MeshSize, cm: [f32; 2]) -> bool {
    if !cm.iter().all(|v| v.is_finite() && *v > 0.0) {
        return false;
    }
    let Some(tiling) = tiling_for_length(&fill.projection, mesh, cm.map(|v| v / 100.0)) else { return false };
    if !tiling.iter().all(|v| v.is_finite() && (crate::layer_cmds::MIN_SCALE..=crate::layer_cmds::MAX_PLACEMENT).contains(v)) {
        return false;
    }
    match &mut fill.projection {
        Projection::Uv { scale, .. } => *scale = tiling,
        Projection::Triplanar { uv, .. } | Projection::Planar { uv, .. } | Projection::Cylindrical { uv, .. } | Projection::Warp { uv, .. } => {
            uv.tiling = tiling
        }
        _ => return false,
    }
    fill.sampling.scale = ScaleMode::PhysicalSize;
    true
}

fn mesh_size(session: &Session, target: FillTarget) -> Option<MeshSize> {
    let layer = match target {
        FillTarget::Layer(id) => id,
        FillTarget::Effect(id) | FillTarget::Mask(id) => session.doc.project.effect(id)?.0,
    };
    let set = session.doc.project.locate(layer)?.0;
    let material = session.doc.project.texture_set(set).ok()?.material;
    let fill = fill_ref(session, target)?;
    let density = if matches!(fill.projection, Projection::Uv { .. }) { session.mesh.uv_density(material)? } else { 1.0 };
    Some(MeshSize { radius: session.mesh.radius(), uv_density: density })
}

fn fill_ref(session: &Session, target: FillTarget) -> Option<&Fill> {
    match target {
        FillTarget::Layer(id) => match &session.doc.project.layer(id).ok()?.kind {
            LayerKind::Fill(fill) => Some(fill),
            _ => None,
        },
        FillTarget::Effect(id) => match &session.doc.project.effect(id)?.1.kind {
            EffectKind::Material(fill) => Some(fill),
            _ => None,
        },
        FillTarget::Mask(_) => None,
    }
}

/// Reapply the selected size after assigning a source. Missing metadata leaves the current tiling alone.
pub(crate) fn reapply(session: &mut Session, target: FillTarget) {
    let Some(fill) = fill_ref(session, target) else { return };
    let size = fill.physical_size_cm.or_else(|| session.doc.project.physical_materials.then(|| stored_size(fill, &session.doc.resources)).flatten());
    let Some(size) = size else { return };
    let Some(mesh) = mesh_size(session, target) else { return };
    if let Ok(fill) = fill_mut(session, target) {
        set_size(fill, mesh, size);
    }
}

/// Apply the project preference to each material fill in an inserted subtree.
pub(crate) fn reapply_tree(session: &mut Session, root: texturecraft_core::LayerId) {
    let Some(layer) = session.doc.project.layers.get(&root) else { return };
    let children = layer.children().to_vec();
    let is_fill = matches!(layer.kind, LayerKind::Fill(_));
    let effects: Vec<_> = layer.content_effects.iter().filter(|e| matches!(e.kind, EffectKind::Material(_))).map(|e| e.id).collect();
    if is_fill {
        reapply(session, FillTarget::Layer(root));
    }
    for effect in effects {
        reapply(session, FillTarget::Effect(effect));
    }
    for child in children {
        reapply_tree(session, child);
    }
}

/// Keep an explicit size in sync when the user edits tiling directly.
pub(crate) fn placement_changed(session: &mut Session, target: FillTarget, params: &serde_json::Value) {
    let mode = params.get("scaleMode").and_then(serde_json::Value::as_str);
    let Some(fill) = fill_ref(session, target) else { return };
    if mode == Some("tiling") {
        if let Ok(fill) = fill_mut(session, target) {
            fill.physical_size_cm = None;
        }
        return;
    }
    let stored = (mode == Some("physicalSize") && fill.physical_size_cm.is_none()).then(|| stored_size(fill, &session.doc.resources)).flatten();
    if fill.physical_size_cm.is_none() && stored.is_none() {
        return;
    }
    let Some(mesh) = mesh_size(session, target) else { return };
    let Ok(fill) = fill_mut(session, target) else { return };
    if let Some(size) = stored {
        set_size(fill, mesh, size);
    } else if fill.physical_size_cm.is_some() {
        if params.get("tiling").is_some() {
            if let Some(length) = texturecraft_compose::tile_length::tile_length(&fill.projection, mesh) {
                fill.physical_size_cm = Some(length.map(|v| v * 100.0));
            }
        } else if let Some(size) = fill.physical_size_cm {
            set_size(fill, mesh, size);
        }
    }
}

/// Set or clear an explicit override. Clearing uses the stored image size when available.
pub(crate) fn override_size(session: &mut Session, target: FillTarget, size: Option<[f32; 2]>) -> bool {
    let Some(fill) = fill_ref(session, target) else { return false };
    let resolved = size.or_else(|| stored_size(fill, &session.doc.resources));
    let mesh = mesh_size(session, target);
    let Ok(fill) = fill_mut(session, target) else { return false };
    if let Some(resolved) = resolved {
        let applied = mesh.is_some_and(|mesh| set_size(fill, mesh, resolved));
        if !applied && size.is_some() {
            return false;
        }
    }
    fill.physical_size_cm = size;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    // A 2 x 3 PNG with pHYs = 100 x 200 pixels/metre.
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 3, 8, 2, 0, 0, 0, 54, 136, 73, 214, 0, 0, 0, 9, 112, 72, 89, 115, 0,
        0, 0, 100, 0, 0, 0, 200, 1, 122, 35, 6, 174, 0, 0, 0, 11, 73, 68, 65, 84, 120, 156, 99, 96, 192, 2, 0, 0, 21, 0, 1, 170, 101, 151, 196, 0, 0, 0, 0, 73,
        69, 78, 68, 174, 66, 96, 130,
    ];

    #[test]
    fn extracted_channel_keeps_the_original_physical_dimensions() {
        let (png, _) = texturecraft_formats::gray16_resource_with_resolution(2, 3, [0.0; 6].into_iter(), PNG).unwrap();
        let original = texturecraft_formats::image_physical_size_cm(PNG).unwrap();
        let extracted = texturecraft_formats::image_physical_size_cm(&png).unwrap();
        assert!((original[0] - extracted[0]).abs() < 0.01 && (original[1] - extracted[1]).abs() < 0.01);
    }

    #[test]
    fn image_resolution_drives_assignment_and_explicit_override_is_undoable() {
        use serde_json::json;
        use texturecraft_geom::primitives;
        let mut s = Session::new_project("physical", primitives::builtin("plane").unwrap(), "builtin:plane", None, 128).unwrap();
        assert!(!s.doc.project.physical_materials);
        let name = s.import_resource_bytes("sized.png", PNG.to_vec()).unwrap();
        let id = crate::execute(&mut s, "layer.add.fill", &json!({})).unwrap()["layer"].as_u64().unwrap();
        let assign = json!({"layer": id, "channel": "baseColor", "image": name});
        crate::execute(&mut s, "layer.fill.set", &assign).unwrap();
        let target = FillTarget::Layer(texturecraft_core::LayerId(id));
        let before = fill_ref(&s, target).unwrap().projection.clone();
        crate::execute(&mut s, "project.settings", &json!({"physicalMaterials": true})).unwrap();
        crate::execute(&mut s, "layer.fill.set", &assign).unwrap();
        let fill = fill_ref(&s, target).unwrap();
        let size = stored_size(fill, &s.doc.resources).unwrap();
        assert!((size[0] - 2.0).abs() < 0.001 && (size[1] - 1.5).abs() < 0.001);
        assert_ne!(fill.projection, before);
        let auto = fill.projection.clone();
        crate::execute(&mut s, "layer.fill.projection", &json!({"layer": id, "physicalSizeCm": [25.0, 50.0]})).unwrap();
        assert_eq!(fill_ref(&s, target).unwrap().physical_size_cm, Some([25.0, 50.0]));
        crate::execute(&mut s, "edit.undo", &json!({})).unwrap();
        assert_eq!(fill_ref(&s, target).unwrap().projection, auto);
        assert_eq!(fill_ref(&s, target).unwrap().physical_size_cm, None);
        crate::execute(&mut s, "edit.redo", &json!({})).unwrap();
        crate::execute(&mut s, "layer.fill.projection", &json!({"layer": id, "physicalSizeCm": null})).unwrap();
        assert_eq!(fill_ref(&s, target).unwrap().projection, auto);
        assert!(crate::execute(&mut s, "layer.fill.projection", &json!({"layer": id, "physicalSizeCm": [0, 2]})).is_err());

        // An explicit override survives a change of source, including one without resolution metadata.
        crate::execute(&mut s, "layer.fill.projection", &json!({"layer": id, "physicalSizeCm": [25.0, 50.0]})).unwrap();
        let custom = fill_ref(&s, target).unwrap().projection.clone();
        let mut no_resolution = PNG.to_vec();
        no_resolution.drain(33..54);
        let other = s.import_resource_bytes("plain.png", no_resolution).unwrap();
        crate::execute(&mut s, "layer.fill.set", &json!({"layer": id, "channel": "baseColor", "image": other})).unwrap();
        assert_eq!(fill_ref(&s, target).unwrap().projection, custom);
        assert_eq!(fill_ref(&s, target).unwrap().physical_size_cm, Some([25.0, 50.0]));
        assert!(stored_size(fill_ref(&s, target).unwrap(), &s.doc.resources).is_none());

        // The preference and a per-fill override must both survive an archive round trip.
        let bytes = texturecraft_formats::save_project_bytes(&s.project_file()).unwrap();
        let reopened = Session::from_project_bytes(&bytes).unwrap();
        assert!(reopened.doc.project.physical_materials);
        assert_eq!(reopened.doc.project.format_version, texturecraft_core::project::PHYSICAL_FILL_SIZE_VERSION);
        let fill = fill_ref(&reopened, target).unwrap();
        assert_eq!(fill.physical_size_cm, Some([25.0, 50.0]));
        assert_eq!(fill.projection, custom);

        // Smart materials use the same archive format. An explicit override travels with
        // the fill and uses the destination mesh, while the project preference stays local.
        let material = reopened.smart_material_bytes(texturecraft_core::LayerId(id), "Sized material").unwrap();
        let archived = texturecraft_formats::load_project_bytes(&material).unwrap();
        assert_eq!(archived.project.format_version, texturecraft_core::project::PHYSICAL_FILL_SIZE_VERSION);
        assert!(!archived.project.physical_materials);
        let mut destination = Session::new_project("other", primitives::builtin("sphere").unwrap(), "builtin:sphere", None, 128).unwrap();
        let imported = FillTarget::Layer(destination.add_smart_material_bytes(&material).unwrap());
        assert!(!destination.doc.project.physical_materials);
        let fill = fill_ref(&destination, imported).unwrap();
        assert_eq!(fill.physical_size_cm, Some([25.0, 50.0]));
        let mesh = mesh_size(&destination, imported).unwrap();
        let expected = tiling_for_length(&fill.projection, mesh, [0.25, 0.5]).unwrap();
        assert!(matches!(fill.projection, Projection::Uv { scale, .. } if scale == expected));
    }
    #[test]
    fn physical_size_preserves_independent_axes_and_rejects_unsupported() {
        let mesh = MeshSize { radius: 2.0, uv_density: 3.0 };
        let mut fill = Fill::default();
        assert!(set_size(&mut fill, mesh, [150.0, 75.0]));
        assert!(matches!(fill.projection, Projection::Uv { scale: [2.0, 4.0], .. }));
        let before = fill.clone();
        assert!(!set_size(&mut fill, mesh, [f32::NAN, 1.0]));
        assert_eq!(fill, before);
        fill.projection = Projection::UvTile;
        assert!(!set_size(&mut fill, mesh, [1.0, 1.0]));

        fill.projection = Projection::Triplanar {
            scale: 1.0,
            sharpness: Projection::TRIPLANAR_SHARPNESS,
            offset: [0.0; 3],
            uv: Default::default(),
            projector: Default::default(),
        };
        assert!(set_size(&mut fill, mesh, [100.0, 200.0]));
        let length = texturecraft_compose::tile_length::tile_length(&fill.projection, mesh).unwrap();
        assert!((length[0] - 1.0).abs() < 0.0001 && (length[1] - 2.0).abs() < 0.0001);
    }
}
