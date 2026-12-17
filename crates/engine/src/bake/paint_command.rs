use crate::commands::{CommandSpec, always, bad, boolp, f32p, strp, u64p};
use crate::{FillMode, Result, Session, cmd};
use serde_json::{Value, json};
use std::sync::Arc;
use texturecraft_bake::{BakePaintMap, BakeTip, CageBlend, CageBrush};
use texturecraft_core::{BakePaintTarget, BakedMap};
use texturecraft_geom::glam::Vec2;

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("bake.skew.set", "Set Skew Correction", [], None, "{ts?, value?: 0..1 | path: grayscale image}", always, |session, parameters| set(
            session,
            parameters,
            BakePaintTarget::Skew
        )),
        cmd!(
            "bake.skew.paint",
            "Paint Skew Correction",
            [],
            None,
            "{ts?, points: [[u,v],...], radius?: 0.03, value?: 1, spacing?: 0.25, hardness?: 0.5, strength?: 1, size?: 1024, strokeOpacity?: 1, tip?: string, tipAngle?: radians, dabsOnly?: false, symmetry?: false, continue?: false}",
            always,
            |session, parameters| paint(session, parameters, BakePaintTarget::Skew)
        ),
        cmd!("bake.skew.clear", "Remove Skew Correction", [], None, "{ts?}", always, |session, parameters| clear(session, parameters, BakePaintTarget::Skew)),
        cmd!(
            "bake.cage.paint",
            "Paint Cage",
            [],
            None,
            "{ts?, points: [[u,v],...], radius?: 0.03, value?: 1 (legacy multiplier, 0..1), signedStrength?: -1..1, blend?: add|normal|lighten, spacing?: 0.25, hardness?: 0.5, strength?: 1, size?: 1024, strokeOpacity?: 1, tip?: string, tipAngle?: radians, dabsOnly?: false, symmetry?: false, continue?: false}",
            always,
            |session, parameters| paint(session, parameters, BakePaintTarget::Cage)
        ),
        cmd!("bake.cage.reset", "Reset Painted Cage", [], None, "{ts?}", always, |session, parameters| clear(session, parameters, BakePaintTarget::Cage)),
        cmd!("bake.cage.invert", "Invert Cage Paint", [], None, "{ts?}", always, |session, parameters| invert(session, parameters, BakePaintTarget::Cage)),
        cmd!("bake.skew.invert", "Invert Skew Paint", [], None, "{ts?}", always, |session, parameters| invert(session, parameters, BakePaintTarget::Skew)),
        cmd!(
            "bake.cage.fill",
            "Fill Cage Paint",
            [],
            None,
            "{ts?, triangle, scope?: face|island|part, strength: -1..1, adjust?: false}",
            always,
            |session, parameters| fill(session, parameters, BakePaintTarget::Cage)
        ),
        cmd!(
            "bake.skew.fill",
            "Fill Skew Paint",
            [],
            None,
            "{ts?, triangle, scope?: face|island|part, strength: 0..1, adjust?: false}",
            always,
            |session, parameters| fill(session, parameters, BakePaintTarget::Skew)
        ),
    ]
}

fn texture_set(session: &Session, parameters: &Value) -> Result<usize> {
    let index = match parameters.get("ts") {
        None => session.ts(),
        Some(value) => value.as_u64().and_then(|value| usize::try_from(value).ok()).ok_or_else(|| bad("bake.paint", "ts must be a texture set index"))?,
    };
    session.doc.project.texture_set(index)?;
    Ok(index)
}

fn number(parameters: &Value, name: &str, default: f32, minimum: f32, maximum: f32) -> Result<f32> {
    if parameters.get(name).is_none() {
        return Ok(default);
    }

    f32p(parameters, name)
        .filter(|value| (minimum..=maximum).contains(value))
        .ok_or_else(|| bad("bake.paint", format!("{name} must be in {minimum}..={maximum}")))
}

fn set(session: &mut Session, parameters: &Value, target: BakePaintTarget) -> Result<Value> {
    let texture_set = texture_set(session, parameters)?;
    let map = match strp(parameters, "path") {
        Some(path) => load_image(path)?,
        None => BakePaintMap::constant(number(parameters, "value", 1.0, 0.0, 1.0)?),
    };
    map.validate().map_err(|error| bad("bake.paint", error.to_string()))?;

    session.edit("Set Bake Paint Map", |session| {
        session.doc.bake_paint.insert((texture_set, target), Arc::new(map));
        Ok(())
    })?;
    session.note_bake_paint(texture_set, None);

    Ok(super::meshes_json(session))
}

fn clear(session: &mut Session, parameters: &Value, target: BakePaintTarget) -> Result<Value> {
    let texture_set = texture_set(session, parameters)?;
    if session.doc.bake_paint.contains_key(&(texture_set, target)) {
        session.edit("Clear Bake Paint Map", |session| {
            session.doc.bake_paint.remove(&(texture_set, target));
            Ok(())
        })?;
        session.note_bake_paint(texture_set, None);
    }

    Ok(super::meshes_json(session))
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct BakeFill {
    project_id: u64,
    mesh_id: u64,
    texture_set: usize,
    target: BakePaintTarget,
    triangle: u32,
    mode: FillMode,
    revision: u64,
}

impl Session {
    pub fn finish_bake_paint_gesture(&mut self) {
        self.bake_fill = None;
        self.finish_bake_stroke();
    }

    pub fn finish_bake_stroke(&mut self) {
        self.bake_stroke = None;
    }
}

fn fill(session: &mut Session, parameters: &Value, target: BakePaintTarget) -> Result<Value> {
    let texture_set = texture_set(session, parameters)?;
    let material = session.doc.project.texture_set(texture_set)?.material;
    let triangle = u64p(parameters, "triangle")
        .and_then(|triangle| u32::try_from(triangle).ok())
        .filter(|&triangle| session.mesh.material_of(triangle as usize) == Some(material))
        .ok_or_else(|| bad("bake.fill", "triangle must belong to the target texture set"))?;
    let mode = match parameters.get("scope") {
        None => FillMode::Polygon,
        Some(value) => match value.as_str() {
            Some("face") => FillMode::Polygon,
            Some("island") => FillMode::UvIsland,
            Some("part") => FillMode::Mesh,
            _ => return Err(bad("bake.fill", "scope must be face, island, or part")),
        },
    };
    let cage = target == BakePaintTarget::Cage;
    let strength = number(parameters, "strength", 1.0, if cage { -1.0 } else { 0.0 }, 1.0)?;
    let adjust = boolp(parameters, "adjust") == Some(true);
    let identity = BakeFill { project_id: session.project_id, mesh_id: session.mesh_id, texture_set, target, triangle, mode, revision: session.revision };
    let key = (texture_set, target);
    let label = if cage { "Fill Cage Paint" } else { "Fill Skew Paint" };
    let base = if adjust {
        if session.bake_fill != Some(identity) {
            return Err(bad("bake.fill", "the last fill is no longer available for adjustment"));
        }
        session
            .undo
            .back()
            .filter(|(previous_label, _)| previous_label == label)
            .ok_or_else(|| bad("bake.fill", "the fill's previous map is no longer in undo history"))?
            .1
            .bake_paint
            .get(&key)
            .cloned()
    } else {
        session.doc.bake_paint.get(&key).cloned()
    };
    let mut map = base.as_deref().cloned().unwrap_or_else(|| BakePaintMap::constant(if cage { 1.0 } else { 0.0 }));
    let size = map.cage_overlay_size().unwrap_or(if map.values.len() == 1 { [DEFAULT_PAINT_SIZE_TEXELS as u32; 2] } else { [map.width, map.height] });
    let uv_buffer = texturecraft_geom::UvGBuffer::try_new(&session.mesh, material, size[0], size[1]).map_err(|error| bad("bake.fill", error.to_string()))?;
    let triangles = session.bake_fill_triangles(material, triangle, mode);
    let texels = || uv_buffer.tri.iter().enumerate().filter(|(_, triangle)| triangles.contains(*triangle)).map(|(index, _)| index);
    if texels().next().is_none() {
        return Err(bad("bake.fill", "the selected face has no covered texels"));
    }

    if cage {
        map.fill_cage(size, texels(), strength).map_err(|error| bad("bake.fill", error.to_string()))?;
    } else {
        if [map.width, map.height] != size {
            map = map.resized(size[0], size[1]).map_err(|error| bad("bake.fill", error.to_string()))?;
        }
        for index in texels() {
            if let Some(value) = map.values.get_mut(index) {
                *value = strength;
            }
        }
    }

    session.edit_merging(label, adjust, |session| {
        session.doc.bake_paint.insert(key, Arc::new(map));
        let set = session.doc.project.texture_set_mut(texture_set)?;
        if set.auto_rebake.is_none() {
            set.auto_rebake = Some(BakedMap::Normal);
        }
        Ok(())
    })?;
    session.note_bake_paint(texture_set, None);
    session.bake_fill = Some(BakeFill { revision: session.revision, ..identity });
    Ok(json!({"revision": session.revision, "triangles": triangles.len()}))
}

fn invert(session: &mut Session, parameters: &Value, target: BakePaintTarget) -> Result<Value> {
    let texture_set = texture_set(session, parameters)?;
    let key = (texture_set, target);
    if target == BakePaintTarget::Cage && !session.doc.bake_paint.contains_key(&key) {
        return Ok(super::meshes_json(session));
    }

    session.edit("Invert Bake Paint", |session| {
        let map = session.doc.bake_paint.entry(key).or_insert_with(|| Arc::new(BakePaintMap::constant(0.0)));
        let map = Arc::make_mut(map);
        match target {
            BakePaintTarget::Cage => map.invert_cage(),
            BakePaintTarget::Skew => map.values.iter_mut().for_each(|value| *value = 1.0 - *value),
        }
        Ok(())
    })?;
    session.note_bake_paint(texture_set, None);
    Ok(super::meshes_json(session))
}

/// Brush radius in UV units: the default, and the smallest that still paints
const DEFAULT_RADIUS: f32 = 0.03;
const MIN_RADIUS: f32 = 0.00001;
/// Brush hardness when a call gives none: halfway between a soft and a hard edge
const DEFAULT_HARDNESS: f32 = 0.5;
/// Side of a new paint map in texels: the default, and the range a call may ask for
const DEFAULT_PAINT_SIZE_TEXELS: u64 = 1024;
const PAINT_SIZE_RANGE_TEXELS: std::ops::RangeInclusive<u64> = 16..=4096;

fn parse_path(points: &Value) -> Result<Vec<Vec2>> {
    points
        .as_array()
        .filter(|points| !points.is_empty())
        .ok_or_else(|| bad("bake.paint", "points must contain at least one UV coordinate"))?
        .iter()
        .map(|point| {
            let coordinate = |index| point.get(index).and_then(Value::as_f64).map(|value| value as f32).filter(|value| value.is_finite());
            match (coordinate(0), coordinate(1)) {
                (Some(u), Some(v)) => Ok(Vec2::new(u, v)),
                _ => Err(bad("bake.paint", "each point must contain two finite UV coordinates")),
            }
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
struct CageBoundary {
    point: Vec2,
    brush: CageBrush,
    size: u64,
    opacity: f32,
    alpha: Option<texturecraft_paint::BrushAlpha>,
    angle: f32,
    symmetry: Option<texturecraft_paint::Symmetry>,
}

#[derive(Clone)]
pub(crate) struct BakeStroke {
    key: (usize, BakePaintTarget),
    project_id: u64,
    mesh_id: u64,
    revision: u64,
    base: Arc<BakePaintMap>,
    working: Arc<BakePaintMap>,
    boundary: Option<CageBoundary>,
}

/// Sample in the full view before mapping each dab through the normal-paint surface mirror.
fn mirrored_dabs(
    session: &Session,
    texture_set: usize,
    paths: &[Vec<Vec2>],
    settings: &texturecraft_paint::BrushSettings,
    dabs_only: bool,
    skip_first: bool,
) -> Vec<texturecraft_paint::UvStamp> {
    let Some(set) = session.doc.project.texture_sets.get(texture_set) else { return Vec::new() };
    let Some(cache) = session.caches.get(texture_set) else { return Vec::new() };
    let (low, high) = session.mesh.bounds();
    let Some(mirror) = crate::uv_symmetry::UvMirror::new(&settings.symmetry, (low + high) * 0.5, &session.mesh, &session.bvh, &cache.gbuf, set.material) else {
        return Vec::new();
    };
    let layout = set.block_scales();
    let radius = settings.uv_stamp_radius(1.0);
    let flow = settings.flow;
    let hardness = settings.hardness;
    let (_, columns, scales) = layout.layout();
    let height_over_width = if scales.is_empty() { 1.0 } else { (scales.len() as u32 / columns) as f32 / columns as f32 };
    let mut copies = Vec::new();
    let mut add = |stamp: texturecraft_paint::UvStamp| {
        let (center, scale) = layout.atlas_uv_with_scale(stamp.center.to_array());
        let atlas = texturecraft_paint::UvStamp { center: Vec2::from_array(center), ..stamp };
        let start = copies.len();
        mirror.add_copies(&atlas, radius * scale, &mut copies);
        for copy in &mut copies[start..] {
            copy.center = Vec2::from_array(layout.view_uv(copy.center.to_array(), copy.center.to_array()));
        }
    };
    for (path_index, path) in paths.iter().enumerate() {
        let skip_initial_stamp = path_index == 0 && skip_first;
        let mut progress = crate::uv_stroke_state::UvStrokeState::default();
        let mut last = None;
        for (point_index, &point) in path.iter().enumerate() {
            let view = Vec2::from_array(layout.view_uv(point.to_array(), point.to_array()));
            if dabs_only {
                add(texturecraft_paint::UvStamp { center: view, radius, angle: settings.angle, flow, hardness, seed: 0, source: None, clip: None });
            } else {
                let _ = progress.sample(settings, view, 1.0, height_over_width, |batch| {
                    for &stamp in batch.iter() {
                        last = Some(stamp.center);
                        if !(skip_initial_stamp && point_index == 0 && stamp.center == view) {
                            add(stamp);
                        }
                    }
                    Ok::<_, ()>(())
                });
            }
        }
        if !dabs_only && let Some(&point) = path.last() {
            let view = Vec2::from_array(layout.view_uv(point.to_array(), point.to_array()));
            if last != Some(view) && !(skip_initial_stamp && path.len() == 1) {
                add(texturecraft_paint::UvStamp { center: view, radius, angle: settings.angle, flow, hardness, seed: 0, source: None, clip: None });
            }
        }
    }
    copies
}

fn paint(session: &mut Session, parameters: &Value, target: BakePaintTarget) -> Result<Value> {
    let texture_set = texture_set(session, parameters)?;
    let mut paths = match (parameters.get("points"), parameters.get("paths")) {
        (Some(points), None) => vec![parse_path(points)?],
        (None, Some(Value::Array(paths))) if !paths.is_empty() => paths.iter().map(parse_path).collect::<Result<Vec<_>>>()?,
        _ => return Err(bad("bake.paint", "provide either points or a nonempty list of paths")),
    };

    let value = number(parameters, "value", 1.0, 0.0, 1.0)?;
    let radius = number(parameters, "radius", DEFAULT_RADIUS, MIN_RADIUS, 1.0)?;
    let hardness = number(parameters, "hardness", DEFAULT_HARDNESS, 0.0, 1.0)?;
    let strength = number(parameters, "strength", 1.0, 0.0, 1.0)?;
    let opacity = number(parameters, "strokeOpacity", 1.0, 0.0, 1.0)?;
    if opacity == 0.0 || strength == 0.0 {
        return Ok(super::meshes_json(session));
    }
    let dabs_only = boolp(parameters, "dabsOnly") == Some(true);
    let spacing = number(parameters, "spacing", 0.25, 0.01, 8.0)?;
    let alpha = parameters
        .get("tip")
        .map(|value| value.as_str().and_then(texturecraft_paint::BrushAlpha::parse).ok_or_else(|| bad("bake.paint", "unknown brush tip")))
        .transpose()?;
    let angle = number(parameters, "tipAngle", 0.0, -std::f32::consts::PI, std::f32::consts::PI)?;
    let (sin, cos) = angle.sin_cos();
    let sample_tip =
        |point: Vec2, hardness, seed| alpha.map_or(0.0, |alpha| alpha.sample(point.x * cos + point.y * sin, point.y * cos - point.x * sin, hardness, seed));
    let tip = alpha.filter(|alpha| *alpha != texturecraft_paint::BrushAlpha::Round).map(|_| &sample_tip as BakeTip<'_>);
    let cage_brush = if target == BakePaintTarget::Cage && parameters.get("signedStrength").is_some() {
        let blend = match parameters.get("blend") {
            None => CageBlend::Add,
            Some(blend) => match blend.as_str() {
                Some("add") => CageBlend::Add,
                Some("normal") => CageBlend::Normal,
                Some("lighten") => CageBlend::Lighten,
                _ => return Err(bad("bake.cage.paint", "blend must be add, normal, or lighten")),
            },
        };
        Some(CageBrush { strength: number(parameters, "signedStrength", 0.0, -1.0, 1.0)?, radius, hardness, flow: strength, spacing, dabs_only, blend })
    } else {
        None
    };
    let size = match parameters.get("size") {
        None => DEFAULT_PAINT_SIZE_TEXELS,
        Some(_) => u64p(parameters, "size").ok_or_else(|| bad("bake.paint", "size must be an integer"))?,
    };
    if !PAINT_SIZE_RANGE_TEXELS.contains(&size) {
        return Err(bad("bake.paint", format!("size must be between {} and {}", PAINT_SIZE_RANGE_TEXELS.start(), PAINT_SIZE_RANGE_TEXELS.end())));
    }

    let default = match target {
        BakePaintTarget::Cage => 1.0,
        BakePaintTarget::Skew => 0.0,
    };
    let label = match target {
        BakePaintTarget::Cage => "Paint Cage",
        BakePaintTarget::Skew => "Paint Skew Correction",
    };

    let set = session.doc.project.texture_set(texture_set)?;
    let layout = set.block_scales();
    let has_scaled_tiles = !layout.layout().2.is_empty();
    let to_view = |point: Vec2| {
        if has_scaled_tiles { Vec2::from_array(layout.view_uv(point.to_array(), point.to_array())) } else { point }
    };

    let key = (texture_set, target);
    let continued = boolp(parameters, "continue") == Some(true);
    let previous = session.bake_stroke.clone().filter(|previous| {
        continued
            && previous.key == key
            && previous.project_id == session.project_id
            && previous.mesh_id == session.mesh_id
            && previous.revision == session.revision
    });
    let boundary = |point: Vec2| {
        // A normal, regularly sampled path on the map includes its terminal point.
        // Explicit dab lists and paths outside the map retain their old behavior.
        let point = to_view(point);
        let in_map = (0.0..=1.0).contains(&point.x) && (0.0..=1.0).contains(&point.y);
        cage_brush.filter(|brush| matches!(brush.blend, CageBlend::Add) && !brush.dabs_only && in_map).map(|brush| CageBoundary {
            point,
            brush,
            size,
            opacity,
            alpha,
            angle,
            symmetry: (boolp(parameters, "symmetry") == Some(true)).then(|| session.tool.brush.sanitized().symmetry),
        })
    };
    let initial = paths.first().and_then(|path| path.first()).copied().and_then(boundary);
    let terminal = paths.last().and_then(|path| path.last()).copied().and_then(boundary);
    let skip_first =
        boolp(parameters, "sharedBoundary") == Some(true) && initial.is_some() && previous.as_ref().is_some_and(|stroke| stroke.boundary == initial);
    let copies = if boolp(parameters, "symmetry") == Some(true) {
        let mut settings = session.tool.brush.sanitized();
        settings.size = radius * 0.5;
        settings.size_pressure = false;
        settings.spacing = spacing * 0.5;
        settings.flow = strength;
        settings.hardness = hardness;
        settings.angle = angle.to_degrees();
        settings.follow_path = false;
        mirrored_dabs(session, texture_set, &paths, &settings, dabs_only, skip_first)
    } else {
        Vec::new()
    };

    if has_scaled_tiles {
        for point in paths.iter_mut().flatten() {
            *point = to_view(*point);
        }
    }

    let mut recorded = None;
    let painted = session.edit_if_changed(label, previous.is_some(), |session| {
        let first_stroke = !session.doc.bake_paint.contains_key(&key);
        let map = session.doc.bake_paint.entry(key).or_insert_with(|| Arc::new(BakePaintMap::constant(default)));
        let base = previous.as_ref().map_or_else(|| Arc::clone(map), |stroke| Arc::clone(&stroke.base));
        if let Some(stroke) = &previous {
            *map = Arc::clone(&stroke.working);
        }
        let first_cage_overlay = cage_brush.is_some() && !map.has_cage_overlay();
        let signed = cage_brush.or_else(|| {
            map.has_cage_overlay().then_some(CageBrush {
                strength: value - 1.0,
                radius,
                hardness,
                flow: strength,
                spacing,
                dabs_only,
                blend: CageBlend::Normal,
            })
        });

        let painted = if let Some(brush) = signed {
            let map = Arc::make_mut(map);
            let overlay_size = [map.width.max(size as u32), map.height.max(size as u32)];
            paths
                .iter()
                .enumerate()
                .try_for_each(|(index, points)| map.paint_cage_samples_with_boundary(points, brush, overlay_size, &layout, tip, index == 0 && skip_first))
                .map(|()| map.has_cage_overlay())
        } else {
            if map.values.len() == 1 {
                *map = Arc::new(map.resized(size as u32, size as u32).map_err(|error| bad("bake.paint", error.to_string()))?);
            }
            paths
                .iter()
                .try_for_each(|points| {
                    Arc::make_mut(map).paint_samples(points, radius, [value, hardness, strength], (!dabs_only).then_some(spacing), &layout, tip)
                })
                .map(|()| true)
        }
        .map_err(|error| bad("bake.paint", error.to_string()))?;

        if !painted {
            if first_stroke {
                session.doc.bake_paint.remove(&key);
            }
            return Ok((false, false));
        }

        // Copies are individual, surface-mapped dabs. Never connect their UV centers across islands.
        for copy in &copies {
            let (sin, cos) = copy.angle.to_radians().sin_cos();
            let copy_tip = |point: Vec2, hardness, seed| {
                alpha.map_or(0.0, |alpha| alpha.sample(point.x * cos + point.y * sin, point.y * cos - point.x * sin, hardness, seed))
            };
            let tip = alpha.filter(|alpha| *alpha != texturecraft_paint::BrushAlpha::Round).map(|_| &copy_tip as BakeTip<'_>);
            if let Some(brush) = signed {
                let map = Arc::make_mut(map);
                let size = [map.width.max(size as u32), map.height.max(size as u32)];
                map.paint_cage_samples(&[copy.center], CageBrush { dabs_only: true, ..brush }, size, &layout, tip)
            } else {
                Arc::make_mut(map).paint_samples(&[copy.center], radius, [value, hardness, strength], None, &layout, tip)
            }
            .map_err(|error| bad("bake.paint", error.to_string()))?;
        }

        let working = Arc::clone(map);
        if opacity < 1.0 {
            Arc::make_mut(map).apply_stroke_opacity(&base, opacity).map_err(|error| bad("bake.paint", error.to_string()))?;
        }
        recorded = Some((base, working));

        let set = session.doc.project.texture_set_mut(texture_set)?;
        if (first_stroke || first_cage_overlay) && set.auto_rebake.is_none() {
            set.auto_rebake = Some(BakedMap::Normal);
        }
        Ok((true, true))
    })?;

    if !painted {
        return Ok(super::meshes_json(session));
    }
    session.bake_stroke = recorded.map(|(base, working)| BakeStroke {
        key,
        project_id: session.project_id,
        mesh_id: session.mesh_id,
        revision: session.revision,
        base,
        working,
        boundary: terminal,
    });

    let region = (!has_scaled_tiles).then(|| {
        // Bilinear sampling extends each dab's reach by one paint texel
        let paint_texel = session.doc.bake_paint.get(&(texture_set, target)).map_or(0.0, |map| {
            let [width, height] = map.cage_overlay_size().unwrap_or([map.width, map.height]);
            1.0 / width.min(height).max(1) as f32
        });
        let reach = Vec2::splat(radius + paint_texel);
        let (uv_min, uv_max) = paths.iter().flatten().fold((Vec2::INFINITY, Vec2::NEG_INFINITY), |(min, max), point| (min.min(*point), max.max(*point)));
        (uv_min - reach, uv_max + reach)
    });
    session.note_bake_paint(texture_set, region);

    Ok(super::meshes_json(session))
}

#[cfg(not(target_arch = "wasm32"))]
fn load_image(path: &str) -> Result<BakePaintMap> {
    load_image_within(path, texturecraft_formats::configured_ram_budget())
}

/// The image at `path` as a paint map while the file and its decoded pixels fit in `budget` bytes
/// (Max RAM for file work), checked from the image header before any pixel is decoded
#[cfg(not(target_arch = "wasm32"))]
fn load_image_within(path: &str, budget: u64) -> Result<BakePaintMap> {
    let bytes = crate::resource_cmds::read_resource_file("bake.paint", std::path::Path::new(path), budget)?;
    crate::resource_cmds::check_decode_budget(path, &bytes, budget, size_of::<f32>() as u64)?;
    let image = texturecraft_formats::decode_image(&bytes).map_err(|error| bad("bake.paint", error.to_string()))?;
    drop(bytes);

    let mut values = Vec::new();
    values
        .try_reserve_exact(image.rgba.len())
        .map_err(|_| bad("bake.paint", format!("not enough memory for a {} x {} paint map", image.width, image.height)))?;
    values.extend(image.rgba.iter().map(|pixel| ((pixel[0] + pixel[1] + pixel[2]) / 3.0).clamp(0.0, 1.0)));

    Ok(BakePaintMap::from_values(image.width, image.height, values))
}

#[cfg(target_arch = "wasm32")]
fn load_image(_: &str) -> Result<BakePaintMap> {
    Err(bad("bake.paint", "file paths are unavailable in the browser"))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #[test]
    fn a_paint_map_image_decodes_within_max_ram_for_file_work() {
        let png = texturecraft_formats::rgba16_resource(4, 4, &[u16::MAX; 16 * 4]).unwrap().0;
        let path = std::env::temp_dir().join(format!("texturecraft-paint-map-within-{}.png", std::process::id()));
        std::fs::write(&path, &png).unwrap();

        // RGBA16 samples coexist with float RGBA before the smaller gray map exists
        let fits = png.len() as u64 + 16 * (size_of::<[u16; 4]>() + size_of::<[f32; 4]>()) as u64;

        let refused = super::load_image_within(path.to_str().unwrap(), fits - 1);
        let loaded = super::load_image_within(path.to_str().unwrap(), fits);

        std::fs::remove_file(&path).unwrap();

        assert!(refused.is_err(), "16 texels do not fit in one byte less");
        assert_eq!(loaded.unwrap().values.len(), 16);
    }
}
