//! The fill currently addressed by the symmetry controls and viewport handle.

use serde_json::json;
use texturecraft_engine::core::{EffectKind, FillSymmetry, LayerKind, SymmetryKind};
use texturecraft_engine::geom::glam::Vec3;
use texturecraft_engine::paint::Symmetry;

use crate::TextureCraftApp;
use crate::move_on_model::MoveOnModel;

/// A selected fill layer or fill effect, including a mask fill.
pub(super) fn selected(app: &TextureCraftApp) -> Option<(MoveOnModel, FillSymmetry, bool)> {
    if app.ui.mode != crate::state::Mode::Painting || app.session.quick_mask.editing {
        return None;
    }
    let target = MoveOnModel::selected(app)?;
    if target.effect.is_none() && app.session.selected_layer()? != target.layer {
        return None;
    }
    let project = app.session.project();
    let (projection, symmetry) = if let Some(effect) = target.effect {
        let content = project.content_layer(target.layer)?;
        let mask_owner = project.layer(project.mask_owner(target.layer)).ok()?;
        let effect = mask_owner.mask.iter().flat_map(|mask| &mask.effects).chain(&content.content_effects).find(|item| item.id == effect)?;
        match &effect.kind {
            EffectKind::Material(fill) => (&fill.projection, fill.sampling.symmetry),
            EffectKind::Fill { projection, sampling, .. } => (projection, sampling.symmetry),
            _ => return None,
        }
    } else {
        let layer = project.layers.get(&target.layer)?;
        let LayerKind::Fill(fill) = &layer.kind else { return None };
        (&fill.projection, fill.sampling.symmetry)
    };
    Some((target, symmetry, projection.takes_symmetry()))
}

/// The radius used by the compositor, cached with the viewport bounds.
pub(super) fn radius(app: &TextureCraftApp) -> f32 {
    texturecraft_engine::compose::pattern::mesh_frame(app.viewport_mesh_bounds.get(&app.session.mesh)).1
}

/// Convert the fill's normalized pivot to the world-space geometry used by the guides.
pub(super) fn guide(fill: FillSymmetry, radius: f32) -> Symmetry {
    let axis = fill.axis_index();
    let mirror = fill.kind == SymmetryKind::Mirror;
    Symmetry {
        enabled: fill.on,
        x: mirror && axis == 0,
        y: mirror && axis == 1,
        z: mirror && axis == 2,
        radial: if mirror { 0 } else { fill.count.clamp(2, u32::from(u8::MAX)) as u8 },
        axis: axis as u8,
        offset: (Vec3::from(fill.position) * radius).to_array(),
        angle_span: fill.span,
    }
}

/// The active guide and whether it belongs to a fill rather than the brush.
pub(super) fn active(app: &TextureCraftApp) -> Option<(Symmetry, Option<MoveOnModel>)> {
    if let Some((target, fill, supported)) = selected(app) {
        return (supported && fill.on).then(|| (guide(fill, radius(app)), Some(target)));
    }
    (super::applies_to(app.session.tool.tool)
        && app.ui.mode == crate::state::Mode::Painting
        && app.session.tool_usable(app.session.tool.tool)
        && app.session.tool.brush.symmetry.any())
    .then_some((app.session.tool.brush.symmetry, None))
}

/// Toggle the selected fill without changing brush settings.
pub(crate) fn toggle(app: &mut TextureCraftApp) {
    if let Some((target, fill, supported)) = selected(app) {
        if supported {
            let mut params = target.target();
            params["symmetry"] = json!(!fill.on);
            app.run("layer.fill.projection", params);
        }
    } else {
        super::toggle_brush(app);
    }
}
