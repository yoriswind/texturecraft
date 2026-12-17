//! A shelf image or procedural pattern dropped on the 3D view waits for a menu pick at the drop point: a mask, or a channel of the texture set under it

use egui::{Id, Pos2, Ui, Vec2};
use serde_json::json;
use texturecraft_engine::geom::OrbitCamera;

use crate::TextureCraftApp;
use crate::i18n::tr;
use crate::shelf::Asset;

/// What the menu offers besides the texture set's channels: a new fill layer masked by source luminance
const MASK_CHOICE: &str = "mask";

/// The most of the window's height the channel list takes before it scrolls
const MENU_MAX_HEIGHT_SHARE: f32 = 0.6;

/// An image or procedural pattern dropped on the 3D view, placed as a decal once the menu at the drop point is picked
#[derive(Clone)]
pub struct DecalDrop {
    /// The image or procedural pattern being placed
    pub asset: Asset,
    /// The texture set under the drop point
    pub texture_set: usize,
    /// The mesh material paired with the release-time texture set
    pub texture_material: usize,
    /// The project and mesh the drop was picked through
    pub project_id: u64,
    pub mesh_id: u64,
    /// The drop point in view pixels
    pub view_position: Vec2,
    /// The 3D view's size in pixels
    pub view_size: Vec2,
    /// The camera used to pick the drop point
    pub camera: OrbitCamera,
    /// The drop point on screen, where the menu opens
    pub screen_position: Pos2,
}

/// Paint the default decal frame under a shelf drag, clipped to the 3D view.
pub(crate) fn show_decal_footprint(app: &TextureCraftApp, ui: &Ui, response: &egui::Response, asset: &Asset) -> bool {
    let Some(pointer) = ui.input(|input| input.pointer.interact_pos()) else { return false };
    let rect = response.rect;
    let point = pointer - rect.min;
    let size = rect.size();
    let point = texturecraft_engine::geom::glam::Vec2::new(point.x, point.y);
    let size = texturecraft_engine::geom::glam::Vec2::new(size.x, size.y);
    let frame = match asset {
        Asset::Texture(image) => texturecraft_engine::decal_cmds::preview_decal(&app.session, image, point, size),
        Asset::Procedural(_) => texturecraft_engine::decal_cmds::preview_procedural_decal(&app.session, point, size),
        _ => None,
    };
    let Some(frame) = frame else { return false };
    let Some(corners) = texturecraft_engine::compose::pattern::decal_corners(&frame) else { return true };
    let [a, b, c, d] = corners.map(|corner| crate::viewport::project(app, rect, corner).filter(|position| position.x.is_finite() && position.y.is_finite()));
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    if let (Some(a), Some(b), Some(c), Some(d)) = (a, b, c, d) {
        crate::frame_gizmo::dashed_outline(&painter, &[a, b, c, d, a]);
    } else {
        for &[from, to] in [a, b, c, d, a].array_windows() {
            if let (Some(from), Some(to)) = (from, to) {
                crate::frame_gizmo::dashed_outline(&painter, &[from, to]);
            }
        }
    }
    true
}

impl DecalDrop {
    fn same_origin(&self, session: &texturecraft_engine::Session) -> bool {
        self.camera == session.camera && self.project_id == session.project_id && self.mesh_id == session.mesh_id
    }

    /// Where the waiting drop and its menu's state are kept
    fn menu_id() -> Id {
        Id::unique("decal_drop_menu")
    }

    /// Open the menu for this drop (replacing any other waiting drop): it stays open while the drop waits
    pub fn open(self, ui: &Ui) {
        let frame = ui.ctx().cumulative_frame_nr();
        ui.ctx().data_mut(|data| data.insert_temp(Self::menu_id(), (self, frame)));
    }

    /// Keep input out of both views while the menu waits and for the rest of its closing frame
    pub fn blocks_input(ctx: &egui::Context) -> bool {
        Self::current(ctx).is_some() || ctx.data(|data| data.get_temp::<u64>(Self::menu_id().with("closed_frame"))) == Some(ctx.cumulative_frame_nr())
    }

    /// The waiting drop; one whose menu went undrawn for a frame (the 3D view was hidden) is dropped instead of blocking the views
    fn current(ctx: &egui::Context) -> Option<DecalDrop> {
        let frame = ctx.cumulative_frame_nr();
        let (drop, menu_frame) = ctx.data(|data| data.get_temp::<(DecalDrop, u64)>(Self::menu_id()))?;
        if frame > menu_frame + 1 {
            ctx.data_mut(|data| data.remove::<(DecalDrop, u64)>(Self::menu_id()));
            return None;
        }

        Some(drop)
    }

    /// Close the menu and consume the rest of this frame's input
    fn close(ctx: &egui::Context) {
        let id = Self::menu_id();
        let frame = ctx.cumulative_frame_nr();

        // The 2D view reads input after this menu closes in the 3D view
        ctx.data_mut(|data| {
            data.remove::<(DecalDrop, u64)>(id);
            data.insert_temp(id.with("closed_frame"), frame);
        });
    }

    /// Show the waiting drop's menu over the 3D view `response`; a pick places the decal, a click or a drag elsewhere drops nothing
    pub fn show_menu(app: &mut TextureCraftApp, ui: &Ui, response: &egui::Response) {
        let id = Self::menu_id();
        let Some(drop) = Self::current(ui.ctx()) else { return };

        // Saved view pixels belong to the original project, mesh and camera
        if !drop.same_origin(&app.session) {
            Self::close(ui.ctx());
            return;
        }

        let frame = ui.ctx().cumulative_frame_nr();
        ui.ctx().data_mut(|data| data.insert_temp(id, (drop.clone(), frame)));

        let Ok(set) = app.session.doc.project.texture_set(drop.texture_set) else {
            Self::close(ui.ctx());
            return;
        };
        if set.material != drop.texture_material {
            Self::close(ui.ctx());
            return;
        }
        let channels = set.channel_list();
        let mut picked = None;
        let shown = egui::Popup::new(id, ui.ctx().clone(), egui::PopupAnchor::Position(drop.screen_position), response.layer_id)
            .kind(egui::PopupKind::Menu)
            .layout(egui::Layout::top_down_justified(egui::Align::Min))
            .style(egui::containers::menu::menu_style)
            .open(true)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                if ui.button(tr("Mask")).clicked() {
                    picked = Some(MASK_CHOICE);
                }
                ui.separator();

                // Many channels scroll instead of running off the window
                let max_height = ui.ctx().content_rect().height() * MENU_MAX_HEIGHT_SHARE;
                egui::ScrollArea::vertical().max_height(max_height).show(ui, |ui| {
                    for channel in channels {
                        if ui.button(tr(channel.label())).clicked() {
                            picked = Some(channel.id());
                        }
                    }
                });
            });

        if picked.is_some() || shown.is_none_or(|menu| menu.response.should_close()) || crate::popup_drag::drag_outside_popups(ui.ctx()) {
            Self::close(ui.ctx());
        }

        let Some(channel) = picked else { return };

        let mut params = json!({
            "channel": channel,
            "expectedTarget": { "index": drop.texture_set, "material": drop.texture_material },
            "x": drop.view_position.x,
            "y": drop.view_position.y,
            "viewport": [drop.view_size.x, drop.view_size.y],
        });
        match drop.asset {
            Asset::Texture(image) => params["image"] = json!(image),
            Asset::Procedural(kind) => params["procedural"] = json!(kind.label()),
            _ => return,
        }
        app.run("layer.add.decal", params);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use texturecraft_engine::{Session, geom::primitives};

    #[test]
    fn waiting_drop_rejects_a_changed_project_or_mesh() {
        let session = Session::new_project("drop", primitives::sphere(1.0, 48, 24), "builtin:sphere", None, 128).unwrap();
        let mut drop = DecalDrop {
            asset: Asset::Texture("image".into()),
            texture_set: 0,
            texture_material: 0,
            project_id: session.project_id,
            mesh_id: session.mesh_id,
            camera: session.camera,
            view_position: Vec2::ZERO,
            view_size: Vec2::splat(100.0),
            screen_position: Pos2::ZERO,
        };
        assert!(drop.same_origin(&session));
        drop.project_id = session.project_id.wrapping_add(1);
        assert!(!drop.same_origin(&session));
        drop.project_id = session.project_id;
        drop.mesh_id = session.mesh_id.wrapping_add(1);
        assert!(!drop.same_origin(&session));
    }
}
