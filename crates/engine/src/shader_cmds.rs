//! Named shader instances and their texture set assignments.

use serde_json::{Value, json};
use texturecraft_core::project::ShaderSettings;

use crate::commands::{CommandSpec, always, bad, strp};
use crate::set_cmds::ts_param;
use crate::{Result, Session, cmd};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("shader.create", "Create shader instance", [], None, "{name, ts?}", always, create),
        cmd!("shader.assign", "Assign shader instance", [], None, "{name: string | null, ts?}", always, assign),
        cmd!("shader.settings", "Set shader instance settings", [], None, "{name, settings}", always, settings),
        cmd!("shader.rename", "Rename shader instance", [], None, "{name, newName}", always, rename),
    ]
}

fn name_param<'a>(p: &'a Value, key: &str, command: &str) -> Result<&'a str> {
    strp(p, key)
        .map(str::trim)
        .filter(|name| !name.is_empty() && name.chars().count() <= 128)
        .ok_or_else(|| bad(command, "shader name must contain 1 to 128 characters"))
}

fn create(s: &mut Session, p: &Value) -> Result<Value> {
    let name = name_param(p, "name", "shader.create")?.to_owned();
    let ts = ts_param(s, p, "shader.create")?;
    if s.doc.project.shaders.contains_key(&name) {
        return Err(bad("shader.create", "shader name already exists"));
    }
    let settings = s.doc.project.shader_settings(ts);
    s.edit("Create shader instance", |s| {
        s.doc.project.shaders.insert(name.clone(), settings);
        s.doc.project.texture_set_mut(ts)?.shader = Some(name);
        Ok(())
    })?;
    Ok(Value::Null)
}

fn assign(s: &mut Session, p: &Value) -> Result<Value> {
    let ts = ts_param(s, p, "shader.assign")?;
    let name = match p.get("name") {
        Some(Value::Null) => None,
        _ => {
            let name = name_param(p, "name", "shader.assign")?;
            if !s.doc.project.shaders.contains_key(name) {
                return Err(bad("shader.assign", "unknown shader instance"));
            }
            Some(name.to_owned())
        }
    };
    s.edit("Assign shader instance", |s| {
        s.doc.project.texture_set_mut(ts)?.shader = name;
        Ok(())
    })?;
    Ok(Value::Null)
}

fn settings(s: &mut Session, p: &Value) -> Result<Value> {
    let name = name_param(p, "name", "shader.settings")?;
    let current = s.doc.project.shaders.get(name).ok_or_else(|| bad("shader.settings", "unknown shader instance"))?;
    let mut value = serde_json::to_value(current).map_err(|e| bad("shader.settings", e.to_string()))?;
    let patch = p.get("settings").and_then(Value::as_object).ok_or_else(|| bad("shader.settings", "settings must be an object"))?;
    let fields = value.as_object_mut().ok_or_else(|| bad("shader.settings", "invalid shader settings"))?;
    for (key, value) in patch {
        let slot = fields.get_mut(key).ok_or_else(|| bad("shader.settings", format!("unknown setting {key}")))?;
        *slot = value.clone();
    }
    let updated: ShaderSettings = serde_json::from_value(value).map_err(|e| bad("shader.settings", e.to_string()))?;
    if !updated.ior.is_finite()
        || !(texturecraft_core::project::MIN_INDEX_OF_REFRACTION..=texturecraft_core::project::MAX_INDEX_OF_REFRACTION).contains(&updated.ior)
        || !(0.0..=1.0).contains(&updated.ao_intensity)
        || !(0.0..=1.0).contains(&updated.scatter_radius)
        || updated.scatter_color.iter().any(|v| !(0.0..=1.0).contains(v))
    {
        return Err(bad("shader.settings", "shader settings are outside their supported ranges"));
    }
    s.edit("Shader instance settings", |s| {
        s.doc.project.shaders.insert(name.to_owned(), updated);
        Ok(())
    })?;
    Ok(Value::Null)
}

fn rename(s: &mut Session, p: &Value) -> Result<Value> {
    let name = name_param(p, "name", "shader.rename")?.to_owned();
    let new_name = name_param(p, "newName", "shader.rename")?.to_owned();
    if !s.doc.project.shaders.contains_key(&name) || s.doc.project.shaders.contains_key(&new_name) {
        return Err(bad("shader.rename", "shader is missing or new name already exists"));
    }
    s.edit("Rename shader instance", |s| {
        if let Some(settings) = s.doc.project.shaders.remove(&name) {
            s.doc.project.shaders.insert(new_name.clone(), settings);
        }
        for set in &mut s.doc.project.texture_sets {
            if set.shader.as_ref() == Some(&name) {
                set.shader = Some(new_name.clone());
            }
        }
        Ok(())
    })?;
    Ok(json!(null))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_shader_edits_and_rename_undo_together() {
        let mut session = crate::sample_session(128, 32).unwrap();
        let run = |s: &mut Session, command: &str, params: Value| crate::execute(s, command, &params).unwrap();
        let legacy = session.doc.project.shader_settings(0);
        run(&mut session, "shader.create", json!({"name": "Surface", "ts": 0}));
        run(&mut session, "shader.assign", json!({"name": "Surface", "ts": 1}));
        run(&mut session, "shader.settings", json!({"name": "Surface", "settings": {"ior": 1.5}}));
        assert_eq!(session.doc.project.shader_settings(0), session.doc.project.shader_settings(1));
        assert_eq!(session.doc.project.shader_settings(1).ior, 1.5);
        session.undo().unwrap();
        assert_eq!(session.doc.project.shader_settings(0), legacy);
        assert_eq!(session.doc.project.shader_settings(1), legacy);
        run(&mut session, "shader.rename", json!({"name": "Surface", "newName": "Renamed"}));
        assert_eq!(session.doc.project.texture_sets[1].shader.as_deref(), Some("Renamed"));
        session.undo().unwrap();
        assert_eq!(session.doc.project.texture_sets[1].shader.as_deref(), Some("Surface"));
        assert!(crate::execute(&mut session, "shader.assign", &json!({"name": "missing", "ts": 1})).is_err());
    }
}
