//! Destination picker for bitmap assets dropped onto a layer row.

use egui::{Pos2, Response, Ui};
use serde_json::json;
use texturecraft_engine::core::{BlendMode, Channel, LayerId, LayerKind};

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::shelf::{Asset, ShelfDrag};
use crate::widgets::dnd_release;

#[derive(Clone)]
struct BitmapDrop {
    asset: Asset,
    layer: LayerId,
    project: u64,
    revision: u64,
    position: Pos2,
    frame: u64,
}

fn menu_id() -> egui::Id {
    egui::Id::new("stack_bitmap_drop")
}

/// Whether the shelf asset can be placed in a layer's mask or channel.
pub(crate) fn bitmap(asset: &Asset) -> bool {
    matches!(asset, Asset::Texture(_) | Asset::Alpha(_))
}

fn bitmap_params(asset: &Asset, layer: LayerId) -> Option<serde_json::Value> {
    match asset {
        Asset::Texture(image) => Some(json!({"layer": layer.0, "image": image})),
        Asset::Alpha(alpha) => Some(json!({"layer": layer.0, "alpha": alpha})),
        _ => None,
    }
}

/// Wait for the destination choice without editing the document on release.
pub(crate) fn open(app: &TextureCraftApp, ui: &Ui, layer: LayerId, asset: Asset, fallback: Pos2) {
    let position = ui.input(|input| input.pointer.latest_pos()).unwrap_or(fallback);
    let drop = BitmapDrop { asset, layer, project: app.session.project_id, revision: app.session.revision, position, frame: ui.ctx().cumulative_frame_nr() };
    ui.ctx().data_mut(|data| data.insert_temp(menu_id(), drop));
}

/// An empty slot accepts a bitmap or filter directly, creating its own mask.
pub(crate) fn empty_mask(response: &Response) -> bool {
    let accepts = response.dnd_hover_payload::<ShelfDrag>().is_some_and(|drag| bitmap(&drag.asset) || matches!(drag.asset, Asset::Filter(_)));
    if accepts {
        crate::shelf_drag_ghost::accept(&response.ctx);
    }
    accepts
}

/// Handle release on a mask slot with its explicit layer owner.
pub(crate) fn release_mask(app: &mut TextureCraftApp, response: &Response, layer: LayerId) {
    if !empty_mask(response) {
        return;
    }
    let Some(drag) = dnd_release::<ShelfDrag>(response) else { return };
    if let Some(params) = bitmap_params(&drag.asset, layer) {
        app.run("mask.add.bitmap", params);
    } else if let Asset::Filter(filter) = &drag.asset {
        app.run("mask.add.filter", json!({"layer": layer.0, "filter": filter}));
    }
}

/// Show the same destination choices for pointer drops on the row. A changed project or
/// document invalidates the pending target before any command is sent.
pub(crate) fn show(app: &mut TextureCraftApp, ui: &Ui) {
    let Some(mut drop) = ui.ctx().data(|data| data.get_temp::<BitmapDrop>(menu_id())) else { return };
    let frame = ui.ctx().cumulative_frame_nr();
    if drop.project != app.session.project_id || drop.revision != app.session.revision || frame > drop.frame + 1 {
        ui.ctx().data_mut(|data| data.remove::<BitmapDrop>(menu_id()));
        return;
    }
    drop.frame = frame;
    ui.ctx().data_mut(|data| data.insert_temp(menu_id(), drop.clone()));
    let project = &app.session.doc.project;
    let Some(layer) = project.layer(drop.layer).ok() else {
        ui.ctx().data_mut(|data| data.remove::<BitmapDrop>(menu_id()));
        return;
    };
    let channels: Vec<Channel> = if matches!(layer.kind, LayerKind::Paint | LayerKind::Fill(_)) {
        layer.channels.iter().filter_map(|(channel, blend)| (blend.mode != BlendMode::Disable).then_some(*channel)).collect()
    } else {
        Vec::new()
    };
    let mut choice = None;
    let shown = egui::Popup::new(menu_id().with("popup"), ui.ctx().clone(), egui::PopupAnchor::Position(drop.position), ui.layer_id())
        .kind(egui::PopupKind::Menu)
        .layout(egui::Layout::top_down_justified(egui::Align::Min))
        .style(egui::containers::menu::menu_style)
        .open(true)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            if ui.button(tr("Mask")).clicked() {
                choice = Some(None);
            }
            if !channels.is_empty() {
                ui.separator();
                for channel in channels {
                    if ui.button(tr(channel.label())).clicked() {
                        choice = Some(Some(channel));
                    }
                }
            }
        });
    let escaped = crate::framework::escape_pressed(ui.ctx());
    if choice.is_some() || escaped || shown.is_none_or(|menu| menu.response.should_close()) {
        ui.ctx().data_mut(|data| data.remove::<BitmapDrop>(menu_id()));
    }
    if let Some(choice) = choice
        && let Some(mut params) = bitmap_params(&drop.asset, drop.layer)
    {
        if let Some(channel) = choice {
            params["channel"] = json!(channel.id());
            app.run("effect.add.bitmap", params);
        } else {
            app.run("mask.add.bitmap", params);
        }
    }
}
