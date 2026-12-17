//! Export shader parameters: the project's shader, its settings and the texture sets using it, as JSON

use serde_json::{Value, json};
use texturecraft_core::Project;
use texturecraft_formats::ExportedFile;
use texturecraft_formats::export::{file_name_key, sanitize_file_stem};

use crate::Result;
use crate::commands::bad;

/// Export each selected shader instance with the sets that use it.
pub fn shader_parameters(project: &Project, sets: &[usize]) -> Value {
    let mut groups: Vec<(Option<&str>, Vec<&str>)> = Vec::new();
    for set in sets.iter().filter_map(|index| project.texture_sets.get(*index)) {
        let instance = set.shader.as_deref().filter(|name| project.shaders.contains_key(*name));
        if let Some((_, names)) = groups.iter_mut().find(|(name, _)| *name == instance) {
            names.push(&set.name);
        } else {
            groups.push((instance, vec![&set.name]));
        }
    }
    // Retain the legacy empty export shape when no sets were selected.
    if groups.is_empty() {
        groups.push((None, Vec::new()));
    }
    let shaders: Vec<Value> = groups
        .into_iter()
        .map(|(name, sets)| {
            let settings = name.and_then(|name| project.shaders.get(name)).cloned().unwrap_or_else(|| (&project.display).into());
            let model = if settings.spec_gloss { "specularGlossiness" } else { "metallicRoughness" };
            let mut shader = json!({
                "model": model,
                "parameters": {
                    "aoIntensity": settings.ao_intensity,
                    "ior": settings.ior,
                    "scatterColor": settings.scatter_color,
                    "scatterRadius": settings.scatter_radius,
                    "displacement": settings.displacement,
                    "parallax": settings.parallax,
                },
                "textureSets": sets,
            });
            if let Some(name) = name {
                shader["name"] = json!(name);
            }
            shader
        })
        .collect();
    json!({"shaders": shaders})
}

/// The JSON file's name for project `name`
pub fn shader_parameters_file(name: &str) -> String {
    format!("{}_shaders.json", sanitize_file_stem(name))
}

/// Refuse `name` when it matches one of the export's relative file names or top-level folders.
pub fn check_shader_parameters_name<'a>(name: &str, texture_paths: impl IntoIterator<Item = &'a str>) -> std::result::Result<(), String> {
    let key = file_name_key(name);
    if texture_paths.into_iter().any(|path| file_name_key(path.split_once('/').map_or(path, |(root, _)| root)) == key) {
        return Err(format!("\"{name}\" is already used by a texture file or folder"));
    }

    Ok(())
}

/// Build the download or headless sidecar after checking its name against every texture path.
pub fn shader_parameters_sidecar(project: &Project, sets: &[usize], textures: &[ExportedFile]) -> std::result::Result<ExportedFile, String> {
    let name = shader_parameters_file(&project.name);
    check_shader_parameters_name(&name, textures.iter().map(|texture| texture.name.as_str()))?;

    let bytes = serde_json::to_vec_pretty(&shader_parameters(project, sets)).map_err(|error| error.to_string())?;
    Ok(ExportedFile { name, bytes, width: 0, height: 0, warnings: Vec::new() })
}

/// The texture sets `shaderParameters` asks to list: `true` takes the command's own `sets`, a list gives them all; None when it asks for no file
pub fn shader_parameters_param(project: &Project, params: &Value, sets: &[usize], cmd: &str) -> Result<Option<Vec<usize>>> {
    match params.get("shaderParameters") {
        None | Some(Value::Null | Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some(sets.to_vec())),
        Some(Value::Array(indexes)) => indexes
            .iter()
            .map(|index| {
                index
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .filter(|index| *index < project.texture_sets.len())
                    .ok_or_else(|| bad(cmd, "`shaderParameters` lists texture set indexes"))
            })
            .collect::<Result<Vec<_>>>()
            .map(Some),
        Some(_) => Err(bad(cmd, "`shaderParameters` must be true, false or a list of texture set indexes")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_groups_shared_instances_without_merging_equal_independent_settings() {
        let mut session = crate::sample_session(128, 32).unwrap();
        for (command, params) in [
            ("shader.create", json!({"ts": 0, "name": "Shared"})),
            ("shader.assign", json!({"ts": 1, "name": "Shared"})),
            ("shader.settings", json!({"name": "Shared", "settings": {"spec_gloss": true}})),
        ] {
            crate::execute(&mut session, command, &params).unwrap();
        }
        let project = &mut session.doc.project;
        let mut independent = project.texture_sets[0].clone();
        independent.name = "Independent set".into();
        independent.shader = Some("Independent".into());
        project.shaders.insert("Independent".into(), project.shaders["Shared"].clone());
        project.texture_sets.push(independent);
        let value = shader_parameters(project, &[0, 1, 2]);
        let shaders = value["shaders"].as_array().unwrap();
        assert_eq!(shaders.len(), 2);
        assert_eq!(shaders[0]["name"], "Shared");
        assert_eq!(shaders[0]["model"], "specularGlossiness");
        assert_eq!(shaders[0]["textureSets"].as_array().unwrap().len(), 2);
        assert_eq!(shaders[1]["name"], "Independent");
    }

    #[test]
    fn the_json_names_the_shader_its_settings_and_its_texture_sets() {
        let mut session = crate::sample_session(128, 32).unwrap();
        session.doc.project.display.ior = 1.33;

        let value = shader_parameters(&session.doc.project, &[1]);

        let shader = &value["shaders"][0];

        assert_eq!(shader["model"], "metallicRoughness");
        assert!((shader["parameters"]["ior"].as_f64().unwrap() - 1.33).abs() < 1e-6);
        assert_eq!(shader["textureSets"], json!([session.doc.project.texture_sets[1].name]));
        assert!(shader_parameters_file("Material Ball").ends_with("_shaders.json"));
    }
}
