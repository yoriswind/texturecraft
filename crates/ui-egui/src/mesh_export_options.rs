//! File > Export Mesh asks for the mesh export options first; Export then leads to the file choice

use craft::behavior::IconId;
use craft::ui::choice::{Checkbox, Radio, RadioGroup, RadioKind};
use craft::ui::contract::{Bind, FieldLayout, GroupHandle, Props as _, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::dialog::Dialog;
use craft::ui::display::Icon;
use craft::ui::form::Field;
use craft::ui::primitives::IconSpec;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::Ui;

use crate::TextureCraftApp;
use crate::i18n::{tr, trf};
use crate::project_form::NOT_AVAILABLE;

/// Index of the Export button in the dialog's `buttons` array, which `DialogOutput::picked` reports.
const EXPORT: usize = 0;

/// The prompt, while File > Export Mesh waits on it
pub(crate) fn show(app: &mut TextureCraftApp, ui: &mut Ui) {
    let project_id = app.session.project_id;
    if app.ui.windows.mesh_export_options != Some(project_id) {
        app.ui.windows.mesh_export_options = None;
        app.ui.windows.mesh_export_draft = None;
        return;
    }

    let has_polygons = app.session.mesh_has_polygons();
    let can_displace = app.session.mesh_has_displacement();
    let draft = app.ui.windows.mesh_export_draft.filter(|draft| draft.project_id == project_id).unwrap_or(crate::state::MeshExportOptionsDraft {
        project_id,
        displaced: app.ui.mesh_export_displaced,
        preserve_polygons: app.ui.mesh_preserve_polygons,
        recompute_normals: app.ui.mesh_recompute_normals,
    });
    let mut displaced = can_displace && draft.displaced;
    let mut triangulate = !has_polygons || !draft.preserve_polygons;
    let mut recompute_normals = draft.recompute_normals;
    let mut open = true;
    let output = Dialog::new(tr("Mesh Export Options"))
        .id_salt(("mesh_export_options", project_id))
        .opened(Bind::bound(&mut open))
        .buttons([FooterButton::new(tr("Export"), DialogRole::Accept), FooterButton::new(tr("Cancel"), DialogRole::Cancel)])
        .show(ui, |ui, _| {
            let displacement_label = tr("With displacement/tessellation");
            RadioGroup::new(tr("Mesh export mode"), Bind::bound(&mut displaced)).show(ui, |ui, cx| {
                let displaced_selected = cx.env.get::<GroupHandle<RadioKind<bool>>>().is(&true);
                Radio::new(false).label(tr("Without displacement/tessellation")).show(ui);
                Radio::new(true)
                    .label(displacement_label)
                    .enabled(can_displace)
                    .tooltip(TooltipSpec::new(displacement_label).disabled_text(tr(NOT_AVAILABLE)))
                    .show(ui);
                option(
                    ui,
                    tr("Apply triangulation"),
                    has_polygons && !displaced_selected,
                    |ui| {
                        Checkbox::new(Bind::bound(&mut triangulate))
                            .enabled(has_polygons && !displaced_selected)
                            .tooltip(TooltipSpec::new(tr("Apply triangulation")).disabled_text(tr(NOT_AVAILABLE)))
                            .show(ui);
                    },
                    &[
                        tr("Splits every face with more than three corners into triangles; triangles stay as they are."),
                        tr("GLB always uses triangles; OBJ and USD preserve source polygons when the format and corner attributes allow it."),
                    ],
                );
                option(
                    ui,
                    tr("Recompute vertex normals"),
                    !displaced_selected,
                    |ui| {
                        Checkbox::new(Bind::bound(&mut recompute_normals))
                            .enabled(!displaced_selected)
                            .tooltip(TooltipSpec::new(tr("Recompute vertex normals")).disabled_text(tr(NOT_AVAILABLE)))
                            .show(ui);
                    },
                    &[
                        tr("Replaces the mesh's vertex normals with newly computed ones in the exported file."),
                        tr("On: smooth area-weighted normals from the exported geometry. Off: the project's stored normals. The project itself is not changed."),
                    ],
                );
            });
        });

    let updated = crate::state::MeshExportOptionsDraft { project_id, displaced, preserve_polygons: !triangulate && has_polygons, recompute_normals };
    if output.picked == Some(EXPORT) {
        app.ui.mesh_export_displaced = updated.displaced;
        app.ui.mesh_preserve_polygons = updated.preserve_polygons;
        app.ui.mesh_recompute_normals = updated.recompute_normals;
        app.ui.windows.mesh_export_options = None;
        app.ui.windows.mesh_export_draft = None;
        let ctx = ui.ctx().clone();
        crate::windows::file_action(app, &ctx, "file.exportMesh");
    } else if output.closed.is_some() || !open {
        app.ui.windows.mesh_export_options = None;
        app.ui.windows.mesh_export_draft = None;
    } else {
        app.ui.windows.mesh_export_draft = Some(updated);
    }
}

/// An option row named `name`: the check box `check` shows, its name after
/// it, and an info icon at the line's end whose tooltip holds the paragraphs `info`,
/// separated by a blank line. The icon is named for its option, so each one is told apart.
fn option(ui: &mut Ui, name: &str, enabled: bool, mut check: impl FnMut(&mut Ui), info: &[&str]) {
    let about = trf("About {option}", &[("option", &name)]);
    let note = info.join("\n\n");
    Field::new(name.to_owned())
        .enabled(enabled)
        .level(1)
        .layout(FieldLayout::After)
        .trailing(move |ui, _| {
            Icon::new(IconSpec::svg(IconId::new("info"))).label(about.clone()).tooltip(TooltipSpec::new(note.clone())).show(ui);
        })
        .show(ui, |ui, _| check(ui));
}
