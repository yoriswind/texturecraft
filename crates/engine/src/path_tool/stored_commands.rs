use std::collections::BTreeSet;
use std::io::{self, Write};
use std::sync::{Arc, Weak};

use serde_json::{Value, json};
use texturecraft_core::{BlockScales, LayerId, PathShape};

use super::{PathPaint, path_ref, read_paint, remap_uv_path_control, require_applied_path_draft};
use crate::commands::{CommandSpec, always, bad, boolp, strp, u64p};
use crate::{Result, Session, cmd};

const MAX_LABEL_CHARS: usize = 256;
const MAX_COPIED_POINTS: usize = 4096;
const MAX_COPIED_PAINT_BYTES: usize = 64 << 10;
const BRUSH_IMAGE_FIELD: &str = "/brush/alpha_image";
const MASK_IMAGE_FIELD: &str = "/mask_image";

pub(crate) struct PathClipboard {
    shape: PathShape,
    uv_layout: Option<BlockScales>,
    brush_image: Option<Weak<Vec<u8>>>,
    mask_image: Option<Weak<Vec<u8>>>,
}

impl PathClipboard {
    fn paint_for_paste(&self, s: &Session, command: &str, include_mask: bool) -> Result<PathPaint> {
        let mut paint = read_paint(&self.shape)?;
        resolve_image(s, command, &mut paint.brush.alpha_image, self.brush_image.as_ref())?;
        if include_mask {
            resolve_image(s, command, &mut paint.mask_image, self.mask_image.as_ref())?;
        }
        Ok(paint)
    }

    fn remap_uv(&self, s: &Session, shape: &mut PathShape) -> Result<()> {
        let Some(source) = &self.uv_layout else { return Ok(()) };
        let destination = s.doc.project.texture_set(s.ts())?.block_scales();
        let (_, source_columns, source_scales) = source.layout();
        let (_, destination_columns, destination_scales) = destination.layout();
        if (source_columns, source_scales) != (destination_columns, destination_scales) {
            // Keep positions in the normalized full UV view, even across different tile grids
            for (index, point) in shape.points.iter_mut().enumerate() {
                *point = remap_uv_path_control(source, &destination, *point, shape.point_styles.get_mut(index));
            }
        }
        Ok(())
    }
}

fn resolve_image(s: &Session, command: &str, name: &mut Option<String>, identity: Option<&Weak<Vec<u8>>>) -> Result<()> {
    let Some(original_name) = name.as_mut() else { return Ok(()) };
    let missing = || bad(command, "a copied path image is no longer in the project");
    let image = identity.and_then(Weak::upgrade).ok_or_else(missing)?;
    let still_exists = |(key, bytes): (&String, &Arc<Vec<u8>>)| Arc::ptr_eq(bytes, &image) && s.images.contains_key(key);
    let resolved = s
        .doc
        .resources
        .get_key_value(original_name.as_str())
        .filter(|&(key, bytes)| still_exists((key, bytes)))
        .or_else(|| s.doc.resources.iter().find(|&(key, bytes)| still_exists((key, bytes))))
        .ok_or_else(missing)?;
    original_name.clone_from(resolved.0);
    Ok(())
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("path.list", "List stored paths", [], None, "{layer?: selected layer, effect?: one path sublayer}", always, list),
        cmd!("path.rename", "Rename path", [], None, "{effect, id: row id | index: path index, label: string}", always, rename),
        cmd!("path.visible", "Show or hide path", [], None, "{effect, id: row id | index: path index, visible: bool}", always, visible),
        cmd!("path.duplicate", "Duplicate path", [], None, "{effect, id: row id | index: path index}", always, duplicate),
        cmd!("path.copy", "Copy path", [], None, "{effect, id: row id | index: path index}", always, copy),
        cmd!("path.paste", "Paste path", [], None, "{effect?: destination path sublayer} — UV points keep their normalized UV view positions", always, paste),
        cmd!("path.pasteBrush", "Paste path brush settings", [], None, "{effect, id: row id | index: path index}", always, paste_brush),
        cmd!(
            "path.pastePoints",
            "Paste path points",
            [],
            None,
            "{effect, id: row id | index: path index} — UV points keep their normalized UV view positions",
            always,
            paste_points
        ),
    ]
}

fn list(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.list";
    let project = &s.doc.project;
    let report = |rows: Vec<Value>| json!({ "paths": rows, "clipboardReady": s.path_clipboard.is_some(), "hasDraft": s.path_draft.is_some() });
    let effects: Vec<_> = if p.get("effect").is_some() {
        let eid = LayerId(u64p(p, "effect").ok_or_else(|| bad(CMD, "expected a path sublayer id"))?);
        let (owner, _) = project.effect(eid).ok_or_else(|| bad(CMD, "no such effect"))?;
        s.paths(eid).ok_or_else(|| bad(CMD, "the effect has no paths"))?;
        let layer = project.layer(owner)?;
        vec![(eid, !layer.content_effects.iter().any(|effect| effect.id == eid))]
    } else {
        let selected =
            if p.get("layer").is_some() { Some(LayerId(u64p(p, "layer").ok_or_else(|| bad(CMD, "expected a layer id"))?)) } else { s.selected_layer() };
        let Some(selected) = selected else { return Ok(report(Vec::new())) };
        let layer = project.layer(selected)?;
        let content = project.content_layer(selected).unwrap_or(layer);
        let mask = project.layer(project.mask_owner(selected))?.mask.as_ref();
        content
            .content_effects
            .iter()
            .map(|effect| (effect.id, false))
            .chain(mask.into_iter().flat_map(|mask| mask.effects.iter().map(|effect| (effect.id, true))))
            .filter(|&(eid, _)| s.paths(eid).is_some())
            .collect()
    };

    let mut rows = Vec::new();
    for (eid, mask) in effects {
        let mut ids = BTreeSet::new();
        for (index, shape) in s.paths(eid).unwrap_or_default().iter().enumerate() {
            if is_draft(s, eid, index) {
                continue;
            }

            let id = shape.path_id(index);
            if !ids.insert(id) {
                return Err(bad(CMD, "ambiguous path row id"));
            }
            rows.push(json!({
                "effect": eid.0, "id": id, "index": index, "label": shape.label, "visible": !shape.hidden,
                "mask": mask, "points": shape.points.len(),
            }));
        }
    }
    Ok(report(rows))
}

fn is_draft(s: &Session, eid: LayerId, index: usize) -> bool {
    s.path_draft.is_some() && s.tool.path.editing == Some((eid, index))
}

fn committed_path<'a>(s: &'a Session, cmd: &str, p: &Value) -> Result<(LayerId, usize, &'a PathShape)> {
    let (eid, index, shape) = path_ref(s, cmd, p)?;
    if is_draft(s, eid, index) {
        return Err(bad(cmd, "apply the path before editing its stored row"));
    }

    Ok((eid, index, shape))
}

fn ensure_replay_target(s: &Session, cmd: &str, eid: LayerId) -> Result<()> {
    require_applied_path_draft(s, cmd)?;
    let project = &s.doc.project;
    let current = project.effect(eid).and_then(|(owner, _)| project.locate(owner)).is_some_and(|(ts, _, _)| ts == s.ts());
    if !current || s.selected_layer().is_none() || s.quick_mask.editing {
        return Err(bad(cmd, "select the path's texture set outside the quick mask"));
    }

    Ok(())
}

fn rename(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.rename";
    let (eid, index, shape) = committed_path(s, CMD, p)?;
    let label = strp(p, "label").map(str::trim).filter(|label| !label.is_empty()).ok_or_else(|| bad(CMD, "a path label is required"))?;
    if label.chars().count() > MAX_LABEL_CHARS {
        return Err(bad(CMD, "label is longer than 256 characters"));
    }

    let id = shape.path_id(index);
    let changed = shape.label.as_deref() != Some(label);
    if changed {
        require_applied_path_draft(s, CMD)?;
        s.edit_merging("Rename path", false, |s| {
            s.path_shapes_mut(eid)?[index].label = Some(label.to_owned());
            Ok(())
        })?;
    }
    Ok(json!({ "effect": eid.0, "id": id, "label": label, "changed": changed }))
}

fn visible(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.visible";
    let (eid, index, shape) = committed_path(s, CMD, p)?;
    let visible = boolp(p, "visible").ok_or_else(|| bad(CMD, "`visible` must be a boolean"))?;
    let id = shape.path_id(index);
    let changed = shape.hidden == visible;
    if changed {
        ensure_replay_target(s, CMD, eid)?;
        let label = if visible { "Show path" } else { "Hide path" };
        s.edit_merging(label, false, |s| {
            s.path_shapes_mut(eid)?[index].hidden = !visible;
            s.render_paths(eid)?;
            Ok(())
        })?;
        close_changed_path(s, eid, index);
        s.update();
    }
    Ok(json!({ "effect": eid.0, "id": id, "visible": visible, "changed": changed }))
}

fn duplicate(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.duplicate";
    let (eid, _, shape) = committed_path(s, CMD, p)?;
    ensure_replay_target(s, CMD, eid)?;
    validate_copy(shape)?;

    let copy = shape.clone();
    ensure_images(s, CMD, &copy)?;
    let report = s.edit_merging("Duplicate path", false, |s| append(s, eid, copy))?;
    s.update();
    Ok(report)
}

fn copy(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.copy";
    let (eid, index, shape) = committed_path(s, CMD, p)?;
    validate_copy(shape)?;

    let project = &s.doc.project;
    let uv_layout = if shape.uv {
        let set = project
            .effect(eid)
            .and_then(|(owner, _)| project.locate(owner))
            .map(|(set, _, _)| set)
            .ok_or_else(|| bad(CMD, "the UV path has no texture set"))?;
        Some(project.texture_set(set)?.block_scales())
    } else {
        None
    };
    let id = shape.path_id(index);
    let identity = |field| shape.paint.pointer(field).and_then(Value::as_str).and_then(|name| s.doc.resources.get(name)).map(Arc::downgrade);
    s.path_clipboard = Some(PathClipboard {
        shape: shape.clone(),
        uv_layout,
        brush_image: identity(BRUSH_IMAGE_FIELD),
        mask_image: identity(MASK_IMAGE_FIELD),
    });
    Ok(json!({ "effect": eid.0, "id": id }))
}

fn paste(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.paste";
    require_applied_path_draft(s, CMD)?;
    let clipboard = clipboard(s, CMD)?;
    let paint = clipboard.paint_for_paste(s, CMD, true)?;
    let mut copy = clipboard.shape.clone();
    if let Some(name) = paint.brush.alpha_image {
        copy.paint["brush"]["alpha_image"] = json!(name);
    }
    if let Some(name) = paint.mask_image {
        copy.paint["mask_image"] = json!(name);
    }
    if s.quick_mask.editing || s.selected_layer().is_none() {
        return Err(bad(CMD, "select a destination layer outside the quick mask"));
    }

    let effect = if p.get("effect").is_some() {
        let eid = LayerId(u64p(p, "effect").ok_or_else(|| bad(CMD, "expected a path sublayer id"))?);
        s.paths(eid).ok_or_else(|| bad(CMD, "the destination is not a path sublayer"))?;
        ensure_replay_target(s, CMD, eid)?;
        Some(eid)
    } else {
        None
    };

    clipboard.remap_uv(s, &mut copy)?;
    let (eid, report) = s.edit_merging("Paste path", false, |s| {
        let eid = match effect {
            Some(eid) => eid,
            None => s.path_effect()?,
        };
        ensure_replay_target(s, CMD, eid)?;
        Ok((eid, append(s, eid, copy)?))
    })?;
    if effect.is_none() && s.tool.path.editing.is_none() {
        s.target = crate::session::StackTarget::Effect(eid);
    }
    s.update();
    Ok(report)
}

fn paste_brush(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.pasteBrush";
    let source = clipboard(s, CMD)?.paint_for_paste(s, CMD, false)?;
    let (eid, index, target) = committed_path(s, CMD, p)?;
    ensure_replay_target(s, CMD, eid)?;
    validate_copy(target)?;
    let mut next = target.clone();
    let target = read_paint(target)?;
    let changed = target.brush != source.brush || target.up_axis != source.up_axis;
    if changed {
        next.paint["brush"] = serde_json::to_value(source.brush).map_err(|error| bad(CMD, error.to_string()))?;
        match source.up_axis {
            Some(axis) => next.paint["upAxis"] = json!(axis),
            None => {
                if let Some(settings) = next.paint.as_object_mut() {
                    settings.remove("upAxis");
                }
            }
        }
    }
    replace(s, eid, index, next, "Paste path brush settings", changed)
}

fn paste_points(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.pastePoints";
    let clipboard = clipboard(s, CMD)?;
    let source = &clipboard.shape;
    let (eid, index, target) = committed_path(s, CMD, p)?;
    ensure_replay_target(s, CMD, eid)?;
    validate_copy(target)?;
    if source.uv != target.uv {
        return Err(bad(CMD, "the paths must use the same 3D or UV coordinate space"));
    }
    if target.closed && target.fill && source.points.len() < 3 {
        return Err(bad(CMD, "a filled path needs at least three points"));
    }

    let mut next = target.clone();
    next.points.clone_from(&source.points);
    next.corners.clone_from(&source.corners);
    next.point_styles.clone_from(&source.point_styles);
    clipboard.remap_uv(s, &mut next)?;
    let changed = target.points != next.points || target.corners != next.corners || target.point_styles != next.point_styles;
    replace(s, eid, index, next, "Paste path points", changed)
}

fn append(s: &mut Session, eid: LayerId, mut shape: PathShape) -> Result<Value> {
    if let Some(label) = &shape.label {
        let labels: BTreeSet<_> = s.paths(eid).unwrap_or_default().iter().filter_map(|path| path.label.as_deref()).collect();
        if labels.contains(label.as_str()) {
            // Leave room for " copy" and a decimal sequence number.
            let base: String = label.chars().take(MAX_LABEL_CHARS - 26).collect();
            let first = format!("{base} copy");
            shape.label = Some(if !labels.contains(first.as_str()) {
                first
            } else {
                (2..=labels.len() + 1).map(|number| format!("{first} {number}")).find(|candidate| !labels.contains(candidate.as_str())).unwrap_or(first)
            });
        }
    }
    s.put_path(eid, usize::MAX, shape)
}

fn replace(s: &mut Session, eid: LayerId, index: usize, shape: PathShape, label: &str, changed: bool) -> Result<Value> {
    let id = shape.path_id(index);
    if changed {
        s.edit_merging(label, false, |s| s.put_path(eid, index, shape))?;
        close_changed_path(s, eid, index);
        s.update();
    }
    Ok(json!({ "effect": eid.0, "id": id, "index": index, "changed": changed }))
}

fn close_changed_path(s: &mut Session, eid: LayerId, index: usize) {
    if s.tool.path.editing == Some((eid, index)) {
        s.stop_path_edit();
    }
}

fn clipboard<'a>(s: &'a Session, cmd: &str) -> Result<&'a PathClipboard> {
    s.path_clipboard.as_ref().ok_or_else(|| bad(cmd, "copy a path in this project first"))
}

fn ensure_images(s: &Session, cmd: &str, shape: &PathShape) -> Result<()> {
    let paint = read_paint(shape)?;
    let missing = |name: &String| !s.images.contains_key(name);
    if paint.brush.alpha_image.as_ref().is_some_and(missing) || paint.mask_image.as_ref().is_some_and(missing) {
        return Err(bad(cmd, "a copied path image is no longer in the project"));
    }

    Ok(())
}

fn validate_copy(shape: &PathShape) -> Result<()> {
    let count = shape.points.len();
    if count == 0 || count > MAX_COPIED_POINTS || shape.corners.len() > count || shape.point_styles.len() > count {
        return Err(bad("path clipboard", "expected a bounded, complete curve"));
    }
    if shape.label.as_ref().is_some_and(|label| label.chars().take(MAX_LABEL_CHARS + 1).count() > MAX_LABEL_CHARS) {
        return Err(bad("path clipboard", "path label is too long"));
    }
    if !shape.points.iter().flatten().all(|value| value.is_finite()) || !shape.point_styles.iter().all(|style| style.is_valid()) {
        return Err(bad("path clipboard", "the path contains an invalid point or brush scale"));
    }
    serde_json::to_writer(ByteBudget(MAX_COPIED_PAINT_BYTES), &shape.paint).map_err(|_| bad("path clipboard", "path paint settings are too large"))
}

/// Check the serialized payload size without cloning it or building a second copy.
struct ByteBudget(usize);

impl Write for ByteBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.checked_sub(bytes.len()).ok_or_else(|| io::Error::other("path clipboard size limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
