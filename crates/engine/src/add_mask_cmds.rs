//! The layer toolbar's Add mask items that add a mask with an effect in it (a bitmap, a height combination) and Add effect's colour selection

use serde_json::{Value, json};
use texturecraft_core::{BlendMode, Channel, EffectKind, Fill, Sampling, Source};
use texturecraft_paint::alphas;

use crate::commands::{CommandSpec, bad, channel_param, content_param, has_layer, layer_param, strp};
use crate::mask_cmds::{color_selection, mask_target, new_compare, push_effect_as, push_own_mask_effect};
use crate::{Result, Session, cmd};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mask.add.filter",
            "Add filter to empty mask slot",
            ["Layers", "Mask"],
            None,
            "{layer?, filter: id from filter.list} — creates a mask with the filter; refuses a layer that already has a mask",
            has_layer,
            add_mask_filter
        ),
        cmd!(
            "effect.add.bitmap",
            "Add bitmap to channel",
            ["Layers", "Effects"],
            None,
            "{layer?, channel: enabled channel id, image: image resource name | alpha: library alpha id or name, projection?} — adds a fill to that content channel in one undo step",
            has_layer,
            add_content_bitmap
        ),
        cmd!(
            "mask.add.bitmap",
            "Add bitmap mask",
            ["Layers", "Mask"],
            None,
            "{layer?, image: image resource name | alpha: library alpha id or name (its picture becomes the image resource alpha_<id>.png), projection? (see effect.add.fill)} → {effect} — a mask fill reading the image's gray, in the layer's mask (a new black one if it has none); selected",
            has_layer,
            add_bitmap
        ),
        cmd!(
            "mask.add.heightCombination",
            "Add mask with height combination",
            ["Layers", "Mask"],
            None,
            "{layer?} → {effect} — a compare mask (this layer's height greater than the layers below it, hardness 0.9) in the layer's mask (a new one if it has none); selected. The layer's height channel, if it has one, blends Normal",
            has_layer,
            |s, p| push_own_mask_effect(s, p, new_compare(), "Add mask with height combination", |s| height_blends_normal(s, p))
        ),
        cmd!(
            "effect.add.colorSelection",
            "Add color selection",
            ["Layers", "Effects"],
            None,
            "{layer?, color?: a first ID color as [r,g,b] linear or \"#rrggbb\" sRGB (default: none), tolerance?} → {effect} — in the layer's mask (a new black one if it has none; colour selections go on masks only); selected",
            has_layer,
            |s, p| push_effect_as(s, &mask_target(p), color_selection("effect.add.colorSelection", p)?, BlendMode::Normal, "Add color selection")
        ),
    ]
}

/// Create an independent mask only when the destination still has no mask.
fn add_mask_filter(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "mask.add.filter";
    let layer = layer_param(s, CMD, p)?;
    let owner = s.doc.project.mask_owner(layer);
    if s.doc.project.layer(owner)?.mask.is_some() {
        return Err(bad(CMD, "the layer already has a mask"));
    }
    let filter = strp(p, "filter").ok_or_else(|| bad(CMD, "`filter` is required"))?;
    let kind = crate::filter_lib::build_for(CMD, filter, p)?;
    push_own_mask_effect(s, p, kind, "Add filter to mask", |_| Ok(()))
}

/// Where a height-combination mask shows the layer, the layer's height replaces the height below instead of mixing with it
fn height_blends_normal(s: &mut Session, p: &Value) -> Result<()> {
    let id = content_param(s, "mask.add.heightCombination", p)?;
    if let Some(blend) = s.doc.project.layers.get_mut(&id).and_then(|layer| layer.channels.get_mut(&Channel::Height)) {
        blend.mode = BlendMode::Normal;
    }

    Ok(())
}

/// A mask fill reading an image resource or a library alpha, in one undo step with the alpha's resource
fn add_bitmap(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "mask.add.bitmap";
    let (name, library) = match (strp(p, "image"), strp(p, "alpha")) {
        (Some(_), Some(_)) => return Err(bad(CMD, "give `image` or `alpha`, not both")),
        (Some(image), None) => {
            if !s.images.contains_key(image) {
                return Err(bad(CMD, format!("no image resource `{image}` (import it first)")));
            }

            (image.to_owned(), None)
        }
        (None, Some(alpha)) => {
            let alpha = alphas::find(alpha).ok_or_else(|| bad(CMD, format!("unknown alpha `{alpha}`")))?;
            (s.library_alpha_name(alpha), Some(alpha))
        }
        (None, None) => return Err(bad(CMD, "`image` or `alpha` is required")),
    };

    let projection = crate::layer_cmds::projection_from(p, CMD, None, || crate::warp_cmds::fitted_frame(&s.mesh))?;
    let kind = EffectKind::Fill { source: Source::Image { name, normal_format: Default::default() }, projection, sampling: Sampling::default() };
    let add_library = |s: &mut Session| library.map_or(Ok(()), |alpha| s.add_library_alpha(alpha).map(|_| ()));

    push_own_mask_effect(s, p, kind, "Add bitmap mask", add_library)
}

/// Add a bitmap to exactly one enabled channel without changing the layer's other sources.
fn add_content_bitmap(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "effect.add.bitmap";
    let layer = layer_param(s, CMD, p)?;
    let target = s.doc.project.layer(layer)?;
    if target.is_group() || matches!(target.kind, texturecraft_core::LayerKind::Instance { .. }) {
        return Err(bad(CMD, "choose a paint or fill layer with its own content"));
    }

    let channel = channel_param(CMD, p, "channel")?.ok_or_else(|| bad(CMD, "`channel` is required"))?;
    if target.blend(channel).is_none_or(|blend| blend.mode == BlendMode::Disable) {
        return Err(bad(CMD, "the channel is disabled on this layer"));
    }

    let (name, library) = match (strp(p, "image"), strp(p, "alpha")) {
        (Some(image), None) => {
            if !s.images.contains_key(image) {
                return Err(bad(CMD, format!("no image resource `{image}` (import it first)")));
            }
            (image.to_owned(), None)
        }
        (None, Some(alpha)) => {
            let alpha = alphas::find(alpha).ok_or_else(|| bad(CMD, format!("unknown alpha `{alpha}`")))?;
            (s.library_alpha_name(alpha), Some(alpha))
        }
        _ => return Err(bad(CMD, "give exactly one of `image` or `alpha`")),
    };

    let projection = crate::layer_cmds::projection_from(p, CMD, None, || crate::warp_cmds::fitted_frame(&s.mesh))?;
    let mut fill = Fill { projection, ..Fill::default() };
    fill.sources.insert(channel, Source::image(name));
    let mut params = p.clone();
    params["target"] = json!("content");
    let effect = EffectKind::Material(fill);
    crate::mask_cmds::push_effect_in(
        s,
        &params,
        effect,
        BlendMode::Normal,
        "Add bitmap to channel",
        |s| library.map_or(Ok(()), |alpha| s.add_library_alpha(alpha).map(|_| ())),
        crate::mask_owner::MaskOwner::Own,
    )
}
