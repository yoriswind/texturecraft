//! Older writers keep an untouched path's paint settings but can redraw it as a brush.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use texturecraft_compose::{PaintTarget, PixelStore};
use texturecraft_core::{BlockScales, Channel, EffectKind, LayerId, PathShape, Project, fingerprint, fingerprint_words};
use texturecraft_geom::glam::Vec2;
use texturecraft_paint::spline_segments_stream;

use super::{PathPaint, STEP_PX, STEP_UV, paint_view, read_paint, state_of, sublayer_images, to_pixels};
use crate::{EngineError, Result, Session};

const ERASE_RASTER: &str = "eraseRaster";
const ERASE_LAYOUT: &str = "eraseLayout";

type Layout = ((u32, u32), u64, u64, Vec<[f32; 2]>);
type Raster<'a> = (Value, Option<(u32, u32)>, Option<&'a BlockScales>);

fn scales_key(scales: Option<&BlockScales>) -> u64 {
    scales.map_or(0, |layout| fingerprint_words(layout.layout().2.iter().map(|scale| u64::from(scale.to_bits()))))
}

fn uv_handles(paths: &[PathShape]) -> impl Iterator<Item = [f32; 2]> {
    paths.iter().filter(|shape| shape.uv).flat_map(|shape| shape.points.iter().map(|&[u, v, _]| [u, v]))
}

/// The old writer repacks UV handles from the full grid when a tile changes size
fn same_handles(paths: &[PathShape], scales: Option<&BlockScales>, saved: Vec<[f32; 2]>) -> bool {
    let Some(layout) = scales else { return saved.is_empty() };

    // Allow roundoff from successive conversions up to 1/64 of a texel at 16K
    const UV_TOLERANCE: f32 = 8.0 * f32::EPSILON;
    let mut actual = uv_handles(paths);
    saved.into_iter().all(|uv| {
        let [u, v] = layout.atlas_uv(uv);
        actual.next().is_some_and(|[x, y]| (x - u).abs() <= UV_TOLERANCE && (y - v).abs() <= UV_TOLERANCE)
    }) && actual.next().is_none()
}

/// Compare paint at renderer precision. For tiled UV paths, check the repacked
/// coordinates separately but still include the point count for each path
fn path_key(paths: &[PathShape], tiled: bool) -> Option<u64> {
    let mut key = 0u64;
    for shape in paths {
        let paint = read_paint(shape).ok()?;
        let points = fingerprint_words(shape.points.iter().flat_map(|&[x, y, z]| {
            let position = if shape.uv && tiled { [0.0, 0.0, z] } else { [x, y, z] };
            position.map(|value| u64::from(value.to_bits()))
        }));
        let data = (points, &shape.corners, shape.uv, shape.closed, shape.fill, shape.viewport, paint);
        key = fingerprint(&serde_json::to_vec(&(key, data)).ok()?);
    }
    Some(key)
}

/// One checkpoint per sublayer, inside the first eraser's opaque paint settings
fn erase_rasters(project: &mut Project, pixels: &PixelStore, mut visit: impl FnMut(LayerId, LayerId, &mut [PathShape], usize, Raster<'_>)) {
    let mut layouts = BTreeMap::new();
    for (set, texture) in project.texture_sets.iter().enumerate().filter(|(_, texture)| !texture.uv_tiles.is_empty()) {
        let scales = std::sync::Arc::new(texture.block_scales());
        for (layer, _) in project.walk(set) {
            layouts.insert(layer, scales.clone());
        }
    }

    for layer in project.layers.values_mut() {
        let scales = layouts.get(&layer.id).map(AsRef::as_ref);
        let masks = layer.mask.iter_mut().flat_map(|mask| &mut mask.effects).map(|effect| (PaintTarget::Mask(effect.id), effect));
        let content = layer.content_effects.iter_mut().map(|effect| (PaintTarget::Layer(effect.id), effect));
        for (target, effect) in masks.chain(content) {
            let EffectKind::Path(paths) = &mut effect.kind else { continue };
            let Some(index) = paths.iter().position(PathShape::erases) else { continue };
            let raster = crate::stroke_replay::raster_fingerprints(target, pixels).collect::<Vec<_>>();
            let size = raster
                .first()
                .and_then(|(channel, _)| match channel {
                    Some(channel) => pixels.layer(effect.id, *channel),
                    None => pixels.masks.get(&effect.id),
                })
                .map(|image| (image.width(), image.height()));
            visit(layer.id, effect.id, paths, index, (json!(raster), size, scales));
        }
    }
}

/// Only the archive copy carries the checkpoint. Live paths compare by their paint settings
pub(crate) fn stamp_erase_rasters(project: &mut Project, pixels: &PixelStore) {
    erase_rasters(project, pixels, |_, _, paths, index, (raster, size, scales)| {
        let layout = size.and_then(|size| {
            let key = path_key(paths, scales.is_some())?;
            let handles = scales.map(|layout| uv_handles(paths).map(|uv| layout.view_uv(uv, uv)).collect::<Vec<_>>()).unwrap_or_default();
            Some((size, scales_key(scales), key, handles))
        });
        if let Some(paint) = paths[index].paint.as_object_mut() {
            paint.insert(ERASE_RASTER.into(), raster);
            if let Some(layout) = layout {
                paint.insert(ERASE_LAYOUT.into(), json!(layout));
            }
        }
    });
}

/// Stream the same curve as painting without allocating a polygon for the estimate
fn fill_work(shape: &PathShape, paint: &PathPaint, size: (u32, u32), layout: &BlockScales, remaining: u64) -> u64 {
    let path = state_of(shape);
    let (camera, viewport) = paint_view(shape, paint);
    let aspect = viewport.x / viewport.y;
    let (points, corners): (Vec<_>, Vec<_>) = path
        .points
        .iter()
        .enumerate()
        .filter_map(|(i, point)| {
            let at = if path.uv {
                let uv = point.truncate().to_array();
                Vec2::from_array(layout.view_uv(uv, uv))
            } else {
                to_pixels(camera.project(*point, aspect)?.truncate(), viewport)
            };
            Some((at, path.is_corner(i)))
        })
        .unzip();
    let step = if path.uv { STEP_UV } else { STEP_PX };
    let samples = spline_segments_stream(&points, &corners, true, step).flatten();
    sampled_fill_work(points.first().copied().into_iter().chain(samples), size, path.uv, remaining)
}

/// Charge one alpha scan plus one alpha value per 1,024 edge tests. Both the
/// edge count and the sampled box can only grow, so stop at the first overrun.
fn sampled_fill_work(mut samples: impl Iterator<Item = Vec2>, (width, height): (u32, u32), uv: bool, remaining: u64) -> u64 {
    const EDGE_TESTS_PER_ALPHA: u64 = 1024;
    let texels = u64::from(width) * u64::from(height);
    let size = Vec2::new(width as f32, height as f32);
    let (mut lo, mut hi) = (size, Vec2::ZERO);
    let mut edges = 0u64;
    let mut work = texels.saturating_mul(size_of::<u16>() as u64);
    while work <= remaining {
        let Some(point) = samples.next() else { break };
        edges += 1;

        // Lasso checks a one-texel fringe. A 3D projection has no corresponding UV box
        let tested = if uv {
            lo = lo.min(point * size);
            hi = hi.max(point * size);
            let span = (hi + Vec2::ONE).ceil().min(size) - (lo - Vec2::ONE).floor().max(Vec2::ZERO);
            span.x as u64 * span.y as u64
        } else {
            texels
        };
        let alpha = texels.saturating_add(tested.saturating_mul(edges).div_ceil(EDGE_TESTS_PER_ALPHA));
        work = edges.saturating_mul(size_of::<Vec2>() as u64).saturating_add(alpha.saturating_mul(size_of::<u16>() as u64));
    }
    work
}

/// Work in byte equivalents, not a prediction of resident memory or elapsed time
fn path_work(path: &PathShape, size: (u32, u32), layout: &BlockScales, remaining: u64) -> Result<u64> {
    let paint = read_paint(path)?;
    let fill = path.fill && path.closed;
    let copies = if fill && path.uv { 1 } else { paint.brush.symmetry.transforms().len() as u64 };
    if fill {
        return Ok(fill_work(path, &paint, size, layout, remaining / copies.max(1)).saturating_mul(copies));
    }

    let segments = path.points.len().saturating_sub(usize::from(!path.closed)) as u64;
    let samples = 1u64.saturating_add(segments.saturating_mul(texturecraft_paint::path::MAX_SEGMENT_SAMPLES as u64));
    let (sample_bytes, raster) = if path.uv {
        (size_of::<texturecraft_paint::UvStamp>(), 0)
    } else {
        let (camera, viewport) = paint_view(path, &paint);
        let (w, h) = crate::stroke_view::StrokeView::with_hidden_materials(camera, viewport, paint.hidden_materials).size;
        (size_of::<texturecraft_paint::Stamp>(), u64::from(w) * u64::from(h) * size_of::<f32>() as u64)
    };
    let sampled = samples.saturating_mul(sample_bytes as u64).saturating_mul(copies);
    Ok(sampled.saturating_add(raster))
}

/// Replay and raster storage both address a sublayer by ID alone. Consume its
/// expected owner once, rejecting collisions before any pixels are cleared.
fn check_recovery_ids(project: &Project, stale: &[(LayerId, LayerId)]) -> Result<()> {
    let mut owners: BTreeMap<_, _> = stale.iter().map(|&(owner, id)| (id, Some(owner))).collect();
    for (&owner, layer) in &project.layers {
        let masks = layer.mask.iter().flat_map(|mask| &mask.effects);
        for effect in masks.chain(&layer.content_effects) {
            if let Some(expected) = owners.get_mut(&effect.id)
                && (expected.take() != Some(owner) || project.layers.contains_key(&effect.id))
            {
                return Err(EngineError::Other(format!("Cannot restore erase paths on ambiguous sublayer {}", effect.id.0)));
            }
        }
    }
    Ok(())
}

impl Session {
    /// Run while opening a fresh session, after restoring brush images. Never return an
    /// inconsistent project for export if a stale sublayer cannot be reconstructed
    pub(crate) fn restore_erase_rasters(&mut self, limit: u64) -> Result<()> {
        let mut stale = Vec::new();
        erase_rasters(&mut self.doc.project, &self.doc.pixels, |owner, effect, paths, index, (raster, size, scales)| {
            let Some(paint) = paths[index].paint.as_object_mut() else { return };
            let previous = paint.remove(ERASE_LAYOUT);
            if paint.remove(ERASE_RASTER) == Some(raster) {
                return;
            }

            // Keep resampled pixels only if the ordinary paths also match
            if let Some(size) = size
                && let Some((before, old_scales, key, handles)) = previous.and_then(|value| serde_json::from_value::<Layout>(value).ok())
                && (before != size || old_scales != scales_key(scales))
                && path_key(paths, scales.is_some()) == Some(key)
                && same_handles(paths, scales, handles)
            {
                return;
            }

            stale.push((owner, effect));
        });
        if stale.is_empty() {
            return Ok(());
        }

        // Check the whole recovery before the first replay. Clean and resized rasters cost nothing
        check_recovery_ids(&self.doc.project, &stale)?;
        let mut work = 0u64;
        let mut plan = Vec::with_capacity(stale.len());
        for (owner, effect) in stale {
            let Some((set, _, _)) = self.doc.project.locate(owner) else {
                return Err(EngineError::Other(format!("Cannot restore erase paths outside a texture set on layer {}", owner.0)));
            };
            let texture = self.doc.project.texture_set(set)?;
            let layout = texture.block_scales();
            plan.push((set, owner, effect));
            for image in sublayer_images(&self.doc.pixels, effect).values() {
                work = work.saturating_add(image.bytes() as u64).saturating_add(image.table_bytes() as u64);
            }
            for path in self.paths(effect).unwrap_or_default() {
                work = work.saturating_add(path_work(path, texture.size(), &layout, limit.saturating_sub(work))?);
                if work > limit {
                    return Err(EngineError::Other(format!(
                        "Restoring erase paths exceeds the project open limit of {limit} bytes. Open the original copy or raise the project open limit in Settings and try again."
                    )));
                }
            }
        }

        let selection = (self.active_set, self.selected.clone());
        let revisions = (self.modified, self.revision, self.save_revision);
        for (set, owner, effect) in plan {
            self.active_set = set;
            self.select_one(set, owner);

            // Layer and set channels can be switched off after the last path edit.
            // Repaint the stored raster channels, then put the user's switches back.
            let project = &mut self.doc.project;
            let layer_channels = project.layer(owner)?.channels.clone();
            let set_channels = project.texture_set(set)?.channels.clone();
            let stored = Channel::ALL.into_iter().filter(|&channel| self.doc.pixels.layer(effect, channel).is_some()).collect::<Vec<_>>();
            if !stored.is_empty() {
                project.layer_mut(owner)?.channels.retain(|channel, _| stored.contains(channel));
                for channel in stored {
                    project.layer_mut(owner)?.channels.entry(channel).or_default();
                    project.texture_set_mut(set)?.add_channel(channel);
                }
            }
            self.restore_paths(effect).map_err(|error| EngineError::Other(format!("Cannot restore erase paths on sublayer {}: {error}", effect.0)))?;
            self.doc.project.layer_mut(owner)?.channels = layer_channels;
            self.doc.project.texture_set_mut(set)?.channels = set_channels;
            self.path_cache = None;
            self.log.warn("Project", format!("Rebuilt path sublayer {} from its saved paths to restore erasing.", effect.0));
        }
        self.display_stroke_end = None;
        (self.active_set, self.selected) = selection;
        (self.modified, self.revision, self.save_revision) = revisions;
        self.sync_caches()
    }

    /// Opening a project never needs snapshots for interactive edits. Keep just the
    /// current pixels and discard each temporary undo step as soon as the path is done
    fn restore_paths(&mut self, effect: LayerId) -> Result<()> {
        let Some(EffectKind::Path(paths)) = self.doc.project.effect_mut(effect).map(|effect| &mut effect.kind) else {
            return Err(EngineError::Other(format!("Missing path sublayer {}", effect.0)));
        };
        let paths = std::mem::take(paths);
        self.put_snap(effect, &Default::default());
        let result = self.while_painting_paths(effect, |session| {
            for path in &paths {
                session.paint_shape(path)?;
                session.undo.clear();
                session.path_tiles.clear();
            }
            Ok(())
        });
        if let Some(EffectKind::Path(stored)) = self.doc.project.effect_mut(effect).map(|effect| &mut effect.kind) {
            *stored = paths;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StackTarget, execute};

    #[test]
    fn erase_recovery_charges_the_sampled_fill_edges_and_their_uv_box() {
        let mut session = Session::new_project("paths", texturecraft_geom::primitives::sphere(1.0, 24, 12), "builtin:sphere", None, 128).unwrap();
        let fill = json!({"uvPoints": [[0.45, 0.45], [0.55, 0.45], [0.55, 0.55], [0.45, 0.55]], "closed": true, "fill": true, "commit": true});
        let reply = execute(&mut session, "tool.path", &fill).unwrap();
        let effect = LayerId(reply["committed"]["effect"].as_u64().unwrap());
        let mut shape = session.paths(effect).unwrap()[0].clone();
        shape.corners = vec![true; 4];

        // Estimate a 4K surface without rendering it. The two rectangles have equal perimeter
        let work = |shape: &PathShape| path_work(shape, (4096, 4096), &BlockScales::default(), u64::MAX).unwrap();
        let square = work(&shape);
        shape.points = vec![[0.0, 0.0, 0.0], [0.19, 0.0, 0.0], [0.19, 0.01, 0.0], [0.0, 0.01, 0.0]];
        assert!(work(&shape) < square);

        shape.points = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
        let full = work(&shape);
        assert!(square < full && full < 1 << 30);
        shape.points.swap(1, 2);
        assert!(work(&shape) > full, "longer diagonals add sampled edges inside the same box");
    }

    #[test]
    fn erase_recovery_stops_sampling_when_the_fill_exceeds_the_remaining_work() {
        let points = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y];
        let curve = || spline_segments_stream(&points, &[], true, STEP_UV).flatten();
        let size = (4096, 4096);
        for uv in [true, false] {
            let remaining = sampled_fill_work(curve().take(2), size, uv, u64::MAX);
            let mut samples = curve();

            let work = sampled_fill_work(&mut samples, size, uv, remaining);

            assert!(work > remaining);
            assert!(samples.next().is_some(), "the rejected fill must not consume the rest of the curve");
        }
    }

    #[test]
    fn erase_recovery_rejects_an_aliased_sublayer_before_clearing_its_raster() {
        let mut session = Session::new_project("paths", texturecraft_geom::primitives::sphere(1.0, 24, 12), "builtin:sphere", None, 128).unwrap();
        session.target = StackTarget::Content;
        execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]], "commit": true})).unwrap();
        let reply = execute(&mut session, "tool.path", &json!({"uvPoints": [[0.5, 0.2], [0.5, 0.8]], "erase": true, "commit": true})).unwrap();
        let id = LayerId(reply["committed"]["effect"].as_u64().unwrap());
        let (owner, effect) = session.doc.project.effect(id).unwrap();
        let mut earlier = effect.clone();
        earlier.kind = EffectKind::Path(Vec::new());
        session.doc.project.layer_mut(owner).unwrap().content_effects.insert(0, earlier);
        let raster = |s: &Session| crate::stroke_replay::raster_fingerprints(PaintTarget::Layer(id), &s.doc.pixels).collect::<Vec<_>>();
        let before = raster(&session);
        assert!(!before.is_empty());

        let result = session.restore_erase_rasters(u64::MAX);

        assert_eq!(raster(&session), before);
        assert!(result.unwrap_err().to_string().contains("ambiguous sublayer"));
    }

    #[test]
    fn erase_recovery_charges_all_paths_and_sublayers_before_painting() {
        let mut session = Session::new_project("paths", texturecraft_geom::primitives::sphere(1.0, 24, 12), "builtin:sphere", None, 128).unwrap();
        let mut total = 0;
        for _ in 0..2 {
            session.target = StackTarget::Content;
            let fill = json!({"uvPoints": [[0.45, 0.45], [0.55, 0.45], [0.55, 0.55], [0.45, 0.55]], "closed": true, "fill": true, "commit": true});
            execute(&mut session, "tool.path", &fill).unwrap();
            execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]], "closed": false, "fill": false, "erase": false, "commit": true}))
                .unwrap();
            let reply = execute(&mut session, "tool.path", &json!({"uvPoints": [[0.5, 0.2], [0.5, 0.5], [0.5, 0.8]], "erase": true, "commit": true})).unwrap();
            let effect = LayerId(reply["committed"]["effect"].as_u64().unwrap());
            for path in session.paths(effect).unwrap() {
                total += path_work(path, (128, 128), &BlockScales::default(), u64::MAX).unwrap();
            }
        }

        // Without archived pixels only the path work counts
        session.doc.pixels = PixelStore::default();
        let error = session.restore_erase_rasters(total - 1).unwrap_err();
        assert!(error.to_string().contains("project open limit"));
        assert!(session.doc.pixels.layers.is_empty());
        session.restore_erase_rasters(total).unwrap();
        assert_eq!(session.log.iter().filter(|entry| entry.contains("Rebuilt path sublayer")).count(), 2);

        stamp_erase_rasters(&mut session.doc.project, &session.doc.pixels);
        session.restore_erase_rasters(0).unwrap();
    }
}
