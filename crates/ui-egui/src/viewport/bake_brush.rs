//! Project the bake brush onto the low poly and share its map edits with the UV view

use egui::{PointerButton, Pos2, Response, Ui};
use serde_json::json;
use texturecraft_engine::Session;
use texturecraft_engine::core::BlockScales;
use texturecraft_engine::geom::{
    Mesh,
    glam::{Mat4, Vec2},
};
use texturecraft_engine::paint::SurfaceHit;

use crate::TextureCraftApp;
use crate::state::Mode;

#[derive(Clone, Copy, Default)]
struct BakeDrag {
    owner: u64,
    pointer: Pos2,
    painted: bool,
    terminal: Option<SurfaceHit>,
}

fn paint(app: &mut TextureCraftApp, paths: &[Vec<[f32; 2]>], merge: bool, shared_boundary: bool) -> bool {
    let brush = app.ui.bake_paint_brush;
    let (command, mut params) = brush.stroke_command(Vec::new(), 1.0, (false, app.session.tool.brush.symmetry.any(), 0.0), merge);
    let Some(object) = params.as_object_mut() else { return false };
    if shared_boundary {
        object.insert("sharedBoundary".into(), json!(true));
    }
    if let [points] = paths {
        object.insert("points".into(), json!(points));
    } else {
        object.remove("points");
        object.insert("paths".into(), json!(paths));
    }
    app.run(command, params).is_some()
}

/// A saved pointer position belongs to the picking view that produced it.
pub(super) fn on_model(app: &mut TextureCraftApp, ui: &Ui, response: &Response, free: bool) {
    let brush = app.ui.bake_paint_brush;
    let key = response.id.with("bake_drag");
    let previous = ui.data_mut(|d| d.remove_temp::<BakeDrag>(key));
    if app.ui.mode != Mode::Baking || !brush.on || brush.filling || !free || super::bake_visualization(app).is_some_and(|view| !view.low_poly.shown) {
        return;
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }

    let primary = PointerButton::Primary;
    let Some(end) = response.interact_pointer_pos() else { return };
    let set = app.session.ts();
    let rect = response.rect;
    let viewport = app.session.viewport;
    let projection = app.session.camera.view_proj(viewport.x / viewport.y);
    let screen = [rect.min.x, rect.min.y, viewport.x, viewport.y].map(f32::to_bits);
    let view = key.with((screen, projection.to_cols_array().map(f32::to_bits)));
    let owner = |s: &Session| view.with((s.log_id, set, brush.target as u8, s.steps_added(), s.document_revision())).value();
    let mut drag = if ui.input(|i| i.pointer.button_pressed(primary)) {
        BakeDrag { owner: owner(&app.session), pointer: ui.input(|i| i.pointer.press_origin()).unwrap_or(end), painted: false, terminal: None }
    } else {
        let Some(drag) = previous.filter(|drag| drag.owner == owner(&app.session)) else { return };
        drag
    };

    let clicked = response.clicked_by(primary);
    if !clicked && !response.dragged_by(primary) && !response.drag_stopped_by(primary) {
        // The camera can also move before the pointer crosses the drag threshold
        if response.is_pointer_button_down_on() {
            ui.data_mut(|d| d.insert_temp(key, drag));
        }
        return;
    }

    let start = if clicked { end } else { drag.pointer };
    if start != end || clicked || response.drag_started_by(primary) {
        // Pick along the screen segment to detect gaps, but let the brush set its own dab spacing.
        let steps = start.distance(end).min(rect.size().length()).ceil() as usize;
        let mut paths = Vec::new();
        let mut points = Vec::new();
        let mut first = None;
        let mut last: Option<SurfaceHit> = None;
        let mut trace = Trace::new(projection);
        for i in 0..=steps {
            let at = start.lerp(end, i as f32 / steps.max(1) as f32);
            let local = at - rect.min;
            let hit = rect
                .contains(at)
                .then(|| app.session.pick(Vec2::new(local.x, local.y), viewport))
                .flatten()
                .filter(|hit| app.session.texture_set_of_material(hit.material) == Some(set));

            if i == 0 {
                first = hit;
            }

            // Inside a triangle the screen line is straight in UV space. Keep just
            // the ends and the edge crossings, without noisy intermediate picks.
            match (last, hit) {
                (Some(a), Some(b)) => trace.between(&app.session, a, b, MAX_SUBDIVISIONS),
                (None, Some(b)) => trace.crossings.push(Some(b.uv)),
                (Some(a), None) => trace.crossings.extend([Some(a.uv), None]),
                (None, None) => {}
            }
            if i == steps
                && let Some(b) = hit
            {
                trace.crossings.extend([Some(b.uv), None]);
            }
            for crossing in trace.crossings.drain(..) {
                if let Some(uv) = crossing {
                    push_point(&mut points, uv);
                } else if !points.is_empty() {
                    paths.push(std::mem::take(&mut points));
                }
            }
            last = hit;
        }
        // A straight line on the packed mesh can jump when expanded for the 2D brush.
        if let Some(set) = app.session.doc.project.texture_sets.get(set)
            && set.has_mixed_tile_sizes()
        {
            paths = split_tiles(paths, &set.block_scales());
        }

        // Both sides of the join must reach the same actual hit. Gaps and tile
        // clipping can remove the first or last UV from the painted paths.
        let shared_boundary = drag.terminal.zip(first).is_some_and(|(previous, first)| {
            previous.tri == first.tri && previous.uv == first.uv && paths.first().and_then(|path| path.first()).copied() == Some(first.uv.to_array())
        });
        drag.terminal = None;

        // A single map copy and history edit even when the pointer crosses many islands.
        if !paths.is_empty() {
            if !paint(app, &paths, drag.painted, shared_boundary) {
                return;
            }
            drag.painted = true;
            drag.terminal = last.filter(|hit| paths.last().and_then(|path| path.last()).copied() == Some(hit.uv.to_array()));
        }
    }
    if response.dragged_by(primary) {
        drag.owner = owner(&app.session);
        drag.pointer = end;
        ui.data_mut(|d| d.insert_temp(key, drag));
    }
}

/// Cut each packed segment at grid boundaries before the paint command expands
/// its endpoints. A block can have unused space to the right and below its tile.
fn split_tiles(paths: Vec<Vec<[f32; 2]>>, layout: &BlockScales) -> Vec<Vec<[f32; 2]>> {
    let (_, columns, scales) = layout.layout();
    if scales.is_empty() {
        return paths;
    }

    let grid = Vec2::new(columns as f32, (scales.len() as u32 / columns) as f32);
    let same_hit = |a: Vec2, b: Vec2| {
        let tolerance = 4.0 * f32::EPSILON;
        let expand = |p: Vec2| Vec2::from(layout.view_uv(p.to_array(), p.to_array()));

        a == b || (a.distance(b) <= tolerance && expand(a).distance(expand(b)) <= tolerance)
    };
    let mut result = Vec::new();
    let mut cuts = Vec::new();
    for path in paths {
        let mut piece: Vec<[f32; 2]> = Vec::new();
        // Treat a click as a zero-length segment so padding rejects it too.
        for pair in path.windows(path.len().clamp(1, 2)) {
            let (a, b) = (Vec2::from(pair[0]), Vec2::from(pair[pair.len() - 1]));
            cuts.clear();
            cuts.extend([0.0, 1.0]);
            for axis in 0..2 {
                let cell = |p: Vec2| ((p[axis] * grid[axis]) as u32).min(grid[axis] as u32 - 1);
                let (from, to) = (cell(a), cell(b));
                for boundary in from.min(to) + 1..=from.max(to) {
                    let edge = boundary as f32 / grid[axis];
                    cuts.push(((edge - a[axis]) / (b[axis] - a[axis])).clamp(0.0, 1.0));
                }
            }
            cuts.sort_unstable_by(f32::total_cmp);
            cuts.dedup_by(|a, b| (*a - *b).abs() <= f32::EPSILON);

            for interval in cuts.windows(2) {
                let (start, end) = (a.lerp(b, interval[0]), a.lerp(b, interval[1]));
                let segment = clip_tile(start, end, grid, scales);

                // Padding can separate a valid edge hit from the rest of the interval
                let isolated = |point: Vec2, retained: Option<Vec2>| {
                    if retained == Some(point) {
                        return None;
                    }

                    // Adjacent packed points can expand to different brush positions
                    clip_tile(point, point, grid, scales).filter(|&(hit, _)| !retained.is_some_and(|p| same_hit(p, hit)))
                };
                let first = isolated(start, segment.map(|(from, _)| from));
                let last = isolated(end, segment.map(|(_, to)| to));
                for (from, to) in [first, segment, last].into_iter().flatten() {
                    if let Some(&previous) = piece.last()
                        && !same_hit(Vec2::from(previous), from)
                    {
                        result.push(std::mem::take(&mut piece));
                    }
                    push_point(&mut piece, from);
                    push_point(&mut piece, to);
                }
            }
        }
        if !piece.is_empty() {
            result.push(piece);
        }
    }
    result
}

/// Clip to the occupied square in this block before scaling any brush points.
fn clip_tile(a: Vec2, b: Vec2, grid: Vec2, scales: &[f32]) -> Option<(Vec2, Vec2)> {
    let block = (a.lerp(b, 0.5) * grid).floor().clamp(Vec2::ZERO, grid - Vec2::ONE);
    let scale = scales[block.y as usize * grid.x as usize + block.x as usize];
    let low = block / grid;
    let high = (block + Vec2::splat(scale)) / grid;
    let (mut enter, mut exit) = (0.0_f32, 1.0_f32);
    for axis in 0..2 {
        let delta = b[axis] - a[axis];
        if delta == 0.0 {
            if a[axis] < low[axis] || a[axis] >= high[axis] {
                return None;
            }
        } else {
            let first = (low[axis] - a[axis]) / delta;
            let last = (high[axis] - a[axis]) / delta;
            enter = enter.max(first.min(last));
            exit = exit.min(first.max(last));
        }
    }
    if enter > exit {
        return None;
    }

    // Sample one-sided limits at block edges. The engine classifies each packed
    // endpoint independently, and an exact upper edge belongs to the next block.
    let inset = Vec2::splat(f32::EPSILON);
    let inside = |t| a.lerp(b, t).clamp(low + inset, high - inset);
    Some((inside(enter), inside(exit)))
}

/// Each segment ends in a dab. Keep bends and reversals but remove straight subdivisions,
/// allowing for rounding when consecutive triangles share the same UV line.
fn push_point(points: &mut Vec<[f32; 2]>, uv: Vec2) {
    if points.last() == Some(&uv.to_array()) {
        return;
    }
    if let [.., start, end] = points.as_mut_slice() {
        let (a, b) = (Vec2::from(*start), Vec2::from(*end));
        if (b - a).dot(uv - b) >= 0.0 && (b - a).perp_dot(uv - b).abs() <= 1e-6 * (uv - a).length() {
            *end = uv.to_array();
            return;
        }
    }
    points.push(uv.to_array());
}

/// A hard normal can split vertices without splitting their UVs.
fn shared_uv_vertices(mesh: &Mesh, a: u32, b: u32) -> Option<(usize, Option<usize>)> {
    let (a, b) = (mesh.tri(a as usize)?, mesh.tri(b as usize)?);
    let mut shared = a.into_iter().filter(|&i| b.iter().any(|&j| mesh.positions[i] == mesh.positions[j] && mesh.uvs[i] == mesh.uvs[j]));
    Some((shared.next()?, shared.next()))
}

// Bound the depth of a subpixel search and the total extra ray casts per pointer update.
const MAX_SUBDIVISIONS: u8 = 12;
const MAX_EXTRA_PICKS: usize = 16_384;
// At the search limit inspect only nearby triangles, sharing this allowance across the drag update.
const MAX_BRIDGE_CANDIDATES: usize = 1024;

struct Trace {
    projection: Mat4,
    picks: usize,
    candidates: usize,
    /// UV corners of the line, with a break at each unconnected interval.
    crossings: Vec<Option<Vec2>>,
}

impl Trace {
    fn new(projection: Mat4) -> Self {
        Self { projection, picks: MAX_EXTRA_PICKS, candidates: MAX_BRIDGE_CANDIDATES, crossings: Vec::new() }
    }

    /// Resolve a chain of adjacent triangles. Never infer connectivity from brush size.
    fn between(&mut self, session: &Session, a: SurfaceHit, b: SurfaceHit, depth: u8) {
        if a.tri == b.tri {
            return;
        }
        if let Some(vertices) = shared_uv_vertices(&session.mesh, a.tri, b.tri)
            && let Some((_, uv)) = self.crossing(session, a.screen, b.screen, vertices)
        {
            self.crossings.push(Some(uv));
            return;
        }
        let screen = a.screen.lerp(b.screen, 0.5);
        if depth > 0 && self.picks > 0 && screen != a.screen && screen != b.screen {
            self.picks -= 1;
            if let Some(mid) = session.pick(screen, session.viewport).filter(|mid| mid.material == a.material) {
                self.between(session, a, mid, depth - 1);
                self.between(session, mid, b, depth - 1);
                return;
            }
        } else if let Some([enter, leave]) = self.bridge(session, a, b) {
            self.crossings.extend([Some(enter), Some(leave)]);
            return;
        }

        // Keep both pieces up to their last known surface points without bridging the gap.
        self.crossings.extend([Some(a.uv), None, Some(b.uv)]);
    }

    /// A thin face can fall between the final picks. Accept it only if the pointer
    /// crosses both of its shared UV edges in order, never just because the UVs are close.
    fn bridge(&mut self, session: &Session, a: SurfaceHit, b: SurfaceHit) -> Option<[Vec2; 2]> {
        if self.candidates == 0 {
            return None;
        }

        let mesh = &session.mesh;
        let mut found = None;
        session.bvh.query_box_until(a.pos.min(b.pos), a.pos.max(b.pos), |tri| {
            self.candidates -= 1;
            if tri != a.tri
                && tri != b.tri
                && let Some(left @ (_, Some(_))) = shared_uv_vertices(mesh, a.tri, tri)
                && let Some(right @ (_, Some(_))) = shared_uv_vertices(mesh, tri, b.tri)
                && let Some((from, enter)) = self.crossing(session, a.screen, b.screen, left)
                && let Some((to, leave)) = self.crossing(session, a.screen, b.screen, right)
                && from < to
                && mesh.material_of(tri as usize) == Some(a.material)
            {
                found = Some([enter, leave]);
                return false;
            }
            self.candidates > 0
        });
        found
    }

    /// Intersect the screen line with the edge in homogeneous coordinates. The parameter
    /// along the edge then interpolates the UV correctly even with perspective.
    fn crossing(&self, session: &Session, start: Vec2, end: Vec2, (i, other): (usize, Option<usize>)) -> Option<(f32, Vec2)> {
        let direction = end - start;
        let relative = |index: usize| {
            let p = self.projection * session.mesh.positions[index].extend(1.0);
            let xy = Vec2::new(p.w + p.x, p.w - p.y) * session.viewport * 0.5 - start * p.w;
            (xy, p.w)
        };
        let (a, wa) = relative(i);
        // At a fan's centre the next face may share only the vertex itself.
        // Accept it only if the pointer segment actually passes through it.
        let Some(j) = other else {
            let along = (a / wa).dot(direction) / direction.length_squared();
            return (wa > 0.0 && (0.0..=1.0).contains(&along) && (a / wa - direction * along).length() <= 0.0001)
                .then_some((along * direction.length(), session.mesh.uvs[i]));
        };
        let (b, wb) = relative(j);
        let t = direction.perp_dot(a) / direction.perp_dot(a - b);
        if !(0.0..=1.0).contains(&t) {
            return None;
        }

        // Overlapping projected faces can share an edge outside the pointer segment.
        let w = wa + t * (wb - wa);
        let distance = a.lerp(b, t).dot(direction.normalize()) / w;
        if w <= 0.0 || !(-0.001..=direction.length() + 0.001).contains(&distance) {
            return None;
        }
        Some((distance, session.mesh.uvs[i].lerp(session.mesh.uvs[j], t)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use texturecraft_engine::geom::glam::Vec3;

    fn mixed_tiles(smaller_tile: u32) -> BlockScales {
        let mut set = texturecraft_engine::core::TextureSet::new("Mixed", 0, 512);
        set.uv_tiles = vec![1001, 1002];
        set.tile_resolutions.insert(smaller_tile, 128);
        set.block_scales()
    }

    #[test]
    fn a_valid_tile_edge_touching_only_padding_survives_once() {
        let layout = mixed_tiles(1001);
        let split = |path| split_tiles(vec![path], &layout);
        let edge = [0.5, 0.5];
        let padding = [0.4, 0.5];
        let inside = [0.6, 0.5];
        let click = split(vec![edge]);
        assert_eq!(click.len(), 1);
        assert_eq!(click[0].len(), 1);
        assert!(split(vec![padding]).is_empty());
        assert_eq!(split(vec![edge, padding]), click);
        assert_eq!(split(vec![padding, edge]), click);
        assert_eq!(split(vec![padding, edge, inside]), split(vec![edge, inside]));
        assert_eq!(split(vec![inside, edge, padding]), split(vec![inside, edge]));
    }

    #[test]
    fn a_drag_ending_on_a_smaller_tile_keeps_the_click_without_a_connecting_line() {
        let layout = mixed_tiles(1002);
        let edge = [0.5, 0.1];
        let left = [0.4, 0.1];
        let click = split_tiles(vec![vec![edge]], &layout);

        for (path, edge_index) in [(vec![left, edge], 1), (vec![edge, left], 0)] {
            let segments = split_tiles(vec![path], &layout);

            assert_eq!(segments.len(), 2);
            assert_eq!(segments[edge_index], click[0]);
            assert!(segments[1 - edge_index].iter().all(|p| p[0] < edge[0]));
        }
    }

    #[test]
    fn a_partial_segment_keeps_the_isolated_edge_across_padding() {
        let layout = mixed_tiles(1001);
        let split = |path| split_tiles(vec![path], &layout);
        let left = [0.1, 0.1];
        let padding = [0.4, 0.1];
        let edge = [0.5, 0.1];
        let click = split(vec![edge]);
        for path in [vec![left, edge], vec![left, padding, edge]] {
            let forward = split(path.clone());
            let backward = split(path.into_iter().rev().collect());
            for (segments, edge_index) in [(forward, 1), (backward, 0)] {
                assert_eq!(segments.len(), 2);
                assert_eq!(segments[edge_index], click[0]);
                let retained = &segments[1 - edge_index];
                assert_eq!(retained.len(), 2);
                assert!(retained.iter().all(|p| p[0] <= 0.125));
            }
        }
    }

    #[test]
    fn last_midpoint_keeps_a_thin_connected_face_but_never_bridges_a_uv_gap() {
        for gap in [0.0, 0.02] {
            let left = 0.5 - gap;
            let right = 0.5 + gap;
            let obj = format!(
                "v -1 -1 0\nv 0 -1 0\nv 1 -1 0\nv -1 1 0\nv 0 1 0\nv 1 1 0\n\
                vt 0 0\nvt {left} 0\nvt {left} 1\nvt 0 1\nvt {right} 0\nvt 1 0\nvt 1 1\nvt {right} 1\n\
                f 1/1 2/2 5/3\nf 1/1 5/3 4/4\nf 2/5 3/6 6/7\nf 2/5 6/7 5/8\n"
            );
            let mut session = Session::from_mesh_bytes("strip.obj", obj.as_bytes(), 128, "Strip").unwrap();
            session.camera.yaw = 0.0;
            session.camera.pitch = 0.0;
            session.camera.distance = 1500.0;
            session.viewport = Vec2::splat(500.0);
            let pick = |x| {
                let ndc = session.camera.project(Vec3::new(x, 0.0, 0.0), 1.0).unwrap();
                let screen = (Vec2::ONE + Vec2::new(ndc.x, -ndc.y)) * session.viewport * 0.5;
                session.pick(screen, session.viewport).unwrap()
            };
            let (a, b) = (pick(-0.9), pick(0.7));
            assert!(a.screen.distance(b.screen) < 1.0);

            // Four faces cross the pixel. One midpoint leaves one face unsampled.
            for (picks, depth) in [(1, MAX_SUBDIVISIONS), (MAX_EXTRA_PICKS, 1)] {
                let mut trace = Trace::new(session.camera.view_proj(session.viewport.x / session.viewport.y));
                trace.picks = picks;
                trace.between(&session, a, b, depth);
                assert_eq!(trace.picks, picks - 1);
                assert_eq!(trace.crossings.contains(&None), gap > 0.0);
                if gap == 0.0 {
                    let edges: Vec<_> = trace.crossings.into_iter().flatten().map(|uv| uv.x).collect();
                    assert!(edges.windows(2).all(|pair| pair[0] < pair[1]));
                    assert!(edges.iter().any(|u| (u - 0.5).abs() < 0.001), "the middle edge must survive the search limit");
                }
            }
        }
    }
}
