use egui::{Context, Id, PointerButton, Pos2, Rect, Response, Ui};
use egui_phosphor::regular as ic;
use serde_json::json;
use texturecraft_engine::core::LayerId;
use texturecraft_engine::geom::glam::Vec3;
use texturecraft_engine::path_tool::PathPreset;
use texturecraft_engine::{StackTarget, Tool};

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::state::Mode;
use crate::widgets::icon_button;

#[derive(Clone, Copy)]
pub(crate) struct Placement {
    preset: PathPreset,
    project: u64,
    mesh: u64,
    revision: u64,
    texture_set: usize,
    target: (Option<LayerId>, StackTarget),
    existing: bool,
}

impl Placement {
    fn new(app: &TextureCraftApp, preset: PathPreset) -> Self {
        let session = &app.session;
        let path = &session.tool.path;
        Self {
            preset,
            project: session.project_id,
            mesh: session.mesh_id,
            revision: session.revision,
            texture_set: session.ts(),
            target: (session.selected_layer(), session.target),
            existing: path.editing.is_some() || !path.points.is_empty(),
        }
    }

    pub(crate) fn instruction(self) -> String {
        let name = tr(self.preset.label());
        if self.existing {
            trf("Click the current path’s view to replace its curve with {name}. Esc cancels placement.", &[("name", &name)])
        } else {
            trf("Click the surface to place {name}. Esc cancels placement.", &[("name", &name)])
        }
    }
}

fn key() -> Id {
    Id::unique("path_preset_placement")
}

pub(crate) fn pending(app: &TextureCraftApp, ctx: &Context) -> Option<Placement> {
    let placement = ctx.data(|data| data.get_temp::<Placement>(key()))?;
    let session = &app.session;
    let view = (session.project_id, session.mesh_id, session.revision, session.ts());
    (app.ui.mode == Mode::Painting
        && session.tool.tool == Tool::Path
        && session.tool_usable(Tool::Path)
        && session.tool.path.display.overlay
        && (placement.project, placement.mesh, placement.revision, placement.texture_set) == view
        && placement.target == (session.selected_layer(), session.target))
        .then_some(placement)
}

pub(crate) fn cancel(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<Placement>(key()));
}

pub(crate) fn picker(app: &mut TextureCraftApp, ui: &mut Ui) {
    if pending(app, ui.ctx()).is_some() {
        if ui.small_button(tr("Cancel preset placement")).clicked() {
            cancel(ui.ctx());
        }
        return;
    }

    let menu = ui.button(tr("Path presets"));
    menu.ctx.accesskit_node_builder(menu.id, |node| node.set_has_popup(egui::accesskit::HasPopup::Menu));
    egui::Popup::menu(&menu).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let favorites = app.session.tool.path.display.preset_favorites;
        if PathPreset::ALL.into_iter().any(|preset| favorites.contains(preset)) {
            ui.strong(tr("Favorite Path presets"));
            for preset in PathPreset::ALL.into_iter().filter(|&preset| favorites.contains(preset)) {
                preset_row(app, ui, preset, true);
            }
            ui.separator();
        }
        for preset in PathPreset::ALL.into_iter().filter(|&preset| !favorites.contains(preset)) {
            preset_row(app, ui, preset, false);
        }
    });
}

fn preset_row(app: &mut TextureCraftApp, ui: &mut Ui, preset: PathPreset, favorite: bool) {
    ui.push_id(preset.id(), |ui| {
        ui.horizontal(|ui| {
            let name = tr(preset.label());
            let placement = Placement::new(app, preset);
            let button = ui.add_enabled(app.session.tool.path.display.overlay, egui::Button::new(name));
            if button.on_hover_text(placement.instruction()).on_disabled_hover_text(tr("Show the path overlay to place a preset.")).clicked() {
                ui.data_mut(|data| data.insert_temp(key(), placement));
                ui.close();
            }
            let label =
                if favorite { trf("Remove {name} from Path favorites", &[("name", &name)]) } else { trf("Add {name} to Path favorites", &[("name", &name)]) };
            if icon_button(ui, ic::STAR, &label, favorite, ui.spacing().interact_size.y).clicked() {
                app.run("path.favoritePreset", json!({"preset": preset.id(), "favorite": !favorite}));
            }
        });
    });
}

/// A preset takes the next viewport click. A missed placement leaves the live curve and picker armed.
pub(crate) fn input(
    app: &mut TextureCraftApp,
    ui: &Ui,
    response: &Response,
    (rect, uv): (Rect, bool),
    place: &impl Fn(&TextureCraftApp, Pos2) -> Option<Vec3>,
) -> bool {
    let Some(placement) = pending(app, ui.ctx()) else { return false };
    if response.clicked_by(PointerButton::Primary)
        && let Some(at) = response.interact_pointer_pos()
    {
        let mut params = if uv {
            let Some(point) = place(app, at) else { return true };
            json!({"uvAt": [point.x, point.y]})
        } else {
            let local = at - rect.min;
            json!({"at": [local.x, local.y], "viewport": app.session.viewport.to_array()})
        };
        params["preset"] = json!(placement.preset.id());
        params["replace"] = json!(placement.existing);
        if app.run("path.applyPreset", params).is_some() {
            cancel(ui.ctx());
        }
    }

    true
}
