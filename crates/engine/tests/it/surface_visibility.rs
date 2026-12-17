use serde_json::json;
use texturecraft_engine::{core::DisplaySettings, execute, sample_session, shader_parameters::shader_parameters};

#[test]
fn older_projects_show_both_sides_and_keep_continuous_opacity() {
    let old: DisplaySettings = serde_json::from_value(json!({"ior": 1.4})).unwrap();
    assert_eq!(serde_json::to_value(old).unwrap()["visibility"], json!({"singleSided": false, "cutout": false, "threshold": 0.5, "softness": 0.0}));
}

#[test]
fn partial_visibility_edits_survive_reopening_and_shader_export() {
    let mut session = sample_session(128, 32).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("visibility.tcraft");
    for edit in [json!({"cutout": true}), json!({"threshold": 0.75}), json!({"softness": 0.25}), json!({"singleSided": true})] {
        session.modified = false;
        let reply = execute(&mut session, "display.set", &json!({"visibility": edit})).unwrap();
        for (key, value) in edit.as_object().unwrap() {
            assert_eq!(&reply["visibility"][key], value);
        }
        assert!(session.modified, "{edit}");
    }
    execute(&mut session, "file.saveAs", &json!({"path": path})).unwrap();
    execute(&mut session, "project.new", &json!({})).unwrap();
    execute(&mut session, "file.open", &json!({"path": path})).unwrap();
    let params = shader_parameters(&session.doc.project, &[0]);
    assert_eq!(params["shaders"][0]["parameters"]["visibility"], json!({"singleSided": true, "cutout": true, "threshold": 0.75, "softness": 0.25}));
}

#[test]
fn bad_visibility_edits_are_atomic() {
    let mut session = sample_session(128, 32).unwrap();
    let before = session.doc.project.display.clone();
    for edit in [json!({"cutout": true, "threshold": 1.1}), json!({"softness": -1}), json!({"singleSided": 1}), json!({"unknown": false}), json!(false)] {
        assert!(execute(&mut session, "display.set", &json!({"exposure": 2, "visibility": edit})).is_err());
        assert_eq!(session.doc.project.display, before);
    }
}
