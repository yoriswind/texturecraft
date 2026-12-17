//! Bringing back the asset the user deleted last: `resource.restore` for a project image,
//! `library.restore` for a saved brush, smart material or smart mask, `asset.forget` to let it go

use serde_json::{Value, json};

use crate::asset_trash::TrashedAsset;
use crate::commands::{CommandSpec, always, bad};
use crate::{Result, Session, cmd};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "resource.restore",
            "Restore deleted image",
            [],
            None,
            "{} — the project image removed last comes back under its name, so every fill that used it draws it again; refused while another image has that name",
            always,
            restore_image
        ),
        cmd!(
            "library.restore",
            "Restore deleted saved asset",
            [],
            None,
            "{} — the saved brush, smart material or smart mask deleted last is written again (with a number added when its name is taken), or the brush replaced last goes back over its replacement; returns {name} (and {path} for a file)",
            always,
            restore_library
        ),
        cmd!("asset.forget", "Forget deleted asset", [], None, "{} — the deleted asset can no longer be brought back", always, |s, _| {
            s.asset_trash = None;
            Ok(Value::Null)
        }),
    ]
}

fn restore_image(s: &mut Session, _: &Value) -> Result<Value> {
    const CMD: &str = "resource.restore";
    let Some(TrashedAsset::ProjectImage { name, bytes, source, folder, flattened, svg, text, tile }) = s.asset_trash.clone() else {
        return Err(bad(CMD, "no deleted project image to restore"));
    };

    if let Some(current) = s.doc.resources.get(&name) {
        if *current == bytes && s.doc.project.flattened_resources.contains(&name) == flattened {
            // Undo brought it back already
            s.asset_trash = None;
            return Ok(json!({ "name": name, "alreadyBack": true }));
        }

        return Err(bad(CMD, format!("another image is called `{name}` now; rename it, then restore")));
    }

    s.edit("Assets: Restore image", |s| {
        s.doc.resources.insert(name.clone(), bytes);
        if flattened {
            s.doc.project.flattened_resources.insert(name.clone());
        }
        if let Some(source) = source {
            s.doc.project.resource_sources.insert(name.clone(), source);
        }
        if let Some(folder) = folder {
            s.doc.project.resource_folders.insert(name.clone(), folder);
        }
        if let Some((settings, source)) = svg {
            s.doc.project.svg_resources.insert(name.clone(), settings);
            s.doc.svg_sources.insert(name.clone(), source);
        }
        if let Some(settings) = text {
            s.doc.project.text_resources.insert(name.clone(), *settings);
        }
        if let Some((set, number)) = tile {
            s.doc.project.image_tile_sets.entry(set).or_default().entry(number).or_insert_with(|| name.clone());
        }
        Ok(())
    })?;
    s.asset_trash = None;
    s.sync_images();
    Ok(json!({ "name": name, "alreadyBack": false }))
}

fn restore_library(s: &mut Session, _: &Value) -> Result<Value> {
    const CMD: &str = "library.restore";
    let result = match s.asset_trash.clone() {
        Some(TrashedAsset::SavedBrush { brush, index, replaced }) => {
            let name = crate::brush_preset_cmds::restore(s, *brush, index, replaced).map_err(|error| bad(CMD, error))?;
            json!({ "name": name })
        }
        Some(TrashedAsset::LibraryFile { path, bytes }) => {
            let path = crate::library_cmds::restore(&path, &bytes).map_err(|error| bad(CMD, error))?;
            let name = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
            json!({ "name": name, "path": path.display().to_string() })
        }
        _ => return Err(bad(CMD, "no deleted saved asset to restore")),
    };
    s.asset_trash = None;
    Ok(result)
}
