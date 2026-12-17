use egui::Ui;
use serde::Deserialize;
use serde_json::{Value, json};
use texturecraft_engine::core::{LayerId, PathId};

use crate::TextureCraftApp;
use crate::i18n::tr;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PathList {
    paths: Vec<PathRow>,
    clipboard_ready: bool,
    has_draft: bool,
}

#[derive(Deserialize)]
struct PathRow {
    effect: u64,
    id: PathId,
    index: usize,
    label: Option<String>,
    visible: bool,
    mask: bool,
}

pub(crate) fn stored_path_rows(app: &mut TextureCraftApp, ui: &mut Ui, effect: Option<LayerId>) {
    let params = effect.map_or(Value::Null, |effect| json!({"effect": effect.0}));
    let Ok(list) = texturecraft_engine::execute(&mut app.session, "path.list", &params) else { return };
    let Ok(list) = serde_json::from_value::<PathList>(list) else { return };
    let editing = app.session.tool.path.editing;
    let can_change = !list.has_draft;
    let can_paste = can_change && list.clipboard_ready;

    if list.has_draft {
        ui.label(tr("Apply or cancel the current path to change a stored path."));
    }
    if list.paths.is_empty() {
        ui.label(tr("No stored paths"));
    }
    for row in &list.paths {
        ui.push_id((row.effect, row.id), |ui| {
            ui.horizontal(|ui| {
                let title = row.label.clone().unwrap_or_else(|| format!("{} {}", tr("Path"), row.index + 1));
                let target = json!({"effect": row.effect, "id": row.id});
                let selected = editing == Some((LayerId(row.effect), row.index));
                let row_button = ui.add_enabled_ui(row.visible, |ui| ui.selectable_label(selected, &title)).inner;
                if row_button.clicked() {
                    if selected {
                        app.run("tool.path", json!({"clear": true}));
                    } else {
                        app.run("path.edit", target.clone());
                    }
                }
                if can_change && row.visible {
                    row_button.context_menu(|ui| crate::toolbar::path_strokes(app, ui, Some((LayerId(row.effect), row.index))));
                }
                if effect.is_none() && row.mask {
                    ui.small(tr("Mask"));
                }
                let visibility = if row.visible { tr("Hide path") } else { tr("Show path") };
                let button = ui.add_enabled(can_change, egui::Button::new(visibility));
                if effect.is_none() {
                    let name = if row.visible { tr("Hide path in Paths menu") } else { tr("Show path in Paths menu") };
                    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, can_change, name));
                }
                if button.clicked() {
                    app.run("path.visible", json!({"effect": row.effect, "id": row.id, "visible": !row.visible}));
                }
                ui.menu_button(tr("Path actions"), |ui| {
                    let key = ui.make_persistent_id("path_label");
                    let mut name = ui.data(|data| data.get_temp::<String>(key)).unwrap_or_else(|| title.clone());
                    let label = ui.label(tr("Path name"));
                    if ui.add_enabled(can_change, egui::TextEdit::singleline(&mut name)).labelled_by(label.id).changed() {
                        ui.data_mut(|data| data.insert_temp(key, name.clone()));
                    }
                    if ui.add_enabled(can_change && !name.trim().is_empty() && name != title, egui::Button::new(tr("Rename path"))).clicked()
                        && app.run("path.rename", json!({"effect": row.effect, "id": row.id, "label": name})).is_some()
                    {
                        ui.data_mut(|data| data.remove::<String>(key));
                        ui.close();
                    }
                    for (command, label, enabled) in [
                        ("path.duplicate", "Duplicate path", can_change),
                        ("path.copy", "Copy path", true),
                        ("path.pasteBrush", "Paste brush settings", can_paste),
                        ("path.pastePoints", "Paste points", can_paste),
                        ("path.remove", "Remove path", can_change),
                    ] {
                        if ui.add_enabled(enabled, egui::Button::new(tr(label))).clicked() && app.run(command, target.clone()).is_some() {
                            ui.close();
                        }
                    }
                });
            });
        });
    }
    if ui.add_enabled(can_paste, egui::Button::new(tr("Paste path"))).clicked() {
        app.run("path.paste", params);
    }
}
