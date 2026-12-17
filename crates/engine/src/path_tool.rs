//! The Path tool: control points placed on the surface (3D view) or in texture space (2D view)
//! and a smooth curve through them, painted with the brush, or, when closed and filled, as an
//! antialiased lasso fill of the visible surface (3D) or of the UV region (2D).
//!
//! Paths are non-destructive: a committed path is stored in a path sublayer
//! ([`EffectKind::Path`]) that is repainted from its paths whenever one is added, edited
//! (`path.edit`, live while the points, brush or material change) or removed (`path.remove`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use texturecraft_compose::cache_budget::LedgerShare;
use texturecraft_compose::{ImageRes, PaintTarget, PixelStore};
use texturecraft_core::{Channel, Effect, EffectKind, LayerId, LayerKind, Mask, MaskBackground, PathId, PathPointStyle, PathShape};
use texturecraft_geom::glam::{Mat3, Vec2, Vec3};
use texturecraft_geom::{OrbitCamera, surface_at};
use texturecraft_paint::path::{DabScales, UpAxis, spline_segments_with_handles};
use texturecraft_paint::{BrushSettings, Lasso, PickCtx, fill_coverage, fill_coverage_surfaces, pick_filtered};
use texturecraft_texel::TileImage;

use crate::commands::{CommandSpec, always, bad, boolp, has_layer, u64p};
use crate::path_draft::PathDraft;
use crate::session::{StackTarget, Tool};
use crate::stroke_view::{StrokeView, visible_bvh};
use crate::tool_cmds::{points_param, set_tool, viewport_of};
use crate::{Document, EngineError, Result, Session, cmd};

mod archive;
mod display;
mod path_snap_cache;
mod point_commands;
mod point_handles;
mod point_selection;
mod presets;
mod stored_commands;
mod surface_path;
mod surface_sample;

pub(crate) use archive::stamp_erase_rasters;
pub use display::{PathDisplay, PathGizmoMode, PathGizmoSettings};
pub use path_snap_cache::PathSnapCache;
use point_handles::projected_handles;
pub use presets::{PathPreset, PathPresetFavorites};
pub(crate) use stored_commands::PathClipboard;
use surface_path::SurfacePath;
pub(crate) use surface_sample::SurfaceSample;
/// The undo step that adds a new path
pub(crate) const NEW_PATH_LABEL: &str = "Path";
/// Curve sampling step in viewport pixels (3D view) and texture units (2D view).
const STEP_PX: f32 = 2.0;
const STEP_UV: f32 = 0.001;
/// A stored path's viewport is clamped to this range (pixels per side) before painting from it
const MIN_PAINT_VIEWPORT_PX: f32 = 16.0;
const MAX_PAINT_VIEWPORT_PX: f32 = 16384.0;
/// Sampling step of a 3D path's curve on the mesh for the views, in its paint viewport pixels
const SURFACE_STEP_PX: f32 = 4.0;
const MIN_PROJECTIVE_W: f32 = 1e-6;
// Match the minimum world-space scale used by brush stamps
const MIN_BRUSH_SCALE: f32 = 1e-4;
// Allow ray hits to differ slightly from transformed texel positions
const RAY_HIT_RELATIVE_TOLERANCE: f32 = 0.001;

/// The curve being edited with the Path tool
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PathState {
    /// View settings stay in the editing session and never change the path's painted result.
    #[serde(skip)]
    pub display: PathDisplay,
    /// Control points: surface positions (3D view) or texture coordinates with z = 0 (2D view)
    pub points: Vec<Vec3>,
    /// Per control point: the curve turns sharply there (a corner). Empty or shorter than `points` means smooth;
    /// read it through [`PathState::is_corner`] and [`PathState::corner_flags`]
    #[serde(default)]
    pub corners: Vec<bool>,
    /// Same-index point overrides, with neutral entries omitted at the end.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub point_styles: Vec<PathPointStyle>,
    /// The points are texture coordinates (placed in the 2D view)
    pub uv: bool,
    /// The curve loops back to its first point
    pub closed: bool,
    /// A closed path fills its interior instead of stroking the curve
    pub fill: bool,
    /// The fixed brush up vector in 3D. Older paths use the view's up direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_axis: Option<UpAxis>,
    /// Visibility read from a stored path. Hidden entries keep their original index.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Erase earlier paths in this sublayer along the curve
    #[serde(default)]
    pub erase: bool,
    /// The stored path being edited: (path sublayer, index). Changes repaint it live
    #[serde(default)]
    pub editing: Option<(LayerId, usize)>,
    /// This edit has already repainted: later changes join its undo step, not an earlier edit's
    #[serde(default)]
    pub edited: bool,
    /// The primary control point, also used by single-point actions and Properties.
    #[serde(default)]
    pub selected: Option<usize>,
    /// Explicit group selection, including the primary point. Empty for an ordinary single-point click.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub group_selection: BTreeSet<usize>,
    /// An empty draft after a group deletion can still be restored through point history.
    #[serde(skip)]
    pub group_deleted: bool,
}

impl PathState {
    /// Append a control point; a point placed in the other view starts a new path.
    pub fn push(&mut self, point: Vec3, uv: bool) {
        if uv != self.uv {
            self.points.clear();
            self.corners.clear();
            self.point_styles.clear();
            self.select_only(None);
            self.uv = uv;
        }
        self.group_deleted = false;
        self.points.push(point);
        if !self.corners.is_empty() {
            self.corners.resize(self.points.len(), false);
        }
    }

    /// Does the curve turn sharply at point `i`?
    pub fn is_corner(&self, i: usize) -> bool {
        self.corners.get(i).copied().unwrap_or(false)
    }

    /// One flag per point for the curve and storage: empty when no point is a corner, so smooth paths look like old ones
    pub fn corner_flags(&self) -> Vec<bool> {
        if self.points.iter().enumerate().any(|(i, _)| self.is_corner(i)) { (0..self.points.len()).map(|i| self.is_corner(i)).collect() } else { Vec::new() }
    }

    /// Make point `i` a corner or smooth; false when there is no such point or it already is
    pub fn set_corner(&mut self, i: usize, corner: bool) -> bool {
        if i >= self.points.len() || self.is_corner(i) == corner {
            return false;
        }

        self.corners.resize(self.points.len(), false);
        self.corners[i] = corner;
        if corner && let Some(style) = self.point_styles.get_mut(i) {
            style.tangents = None;
            self.trim_point_styles();
        }
        true
    }

    pub fn point_style(&self, index: usize) -> PathPointStyle {
        let mut style = self.point_styles.get(index).copied().unwrap_or_default();
        if self.is_corner(index) {
            style.tangents = None;
        }
        style
    }

    fn clear_corner_tangents(&mut self) {
        for (style, &corner) in self.point_styles.iter_mut().zip(&self.corners) {
            if corner {
                style.tangents = None;
            }
        }
        self.trim_point_styles();
    }

    fn stored_point_styles(&self) -> &[PathPointStyle] {
        let styles = &self.point_styles[..self.point_styles.len().min(self.points.len())];
        let end = styles.iter().rposition(|style| *style != PathPointStyle::default()).map_or(0, |index| index + 1);
        &styles[..end]
    }

    fn trim_point_styles(&mut self) {
        let len = self.stored_point_styles().len();
        self.point_styles.truncate(len);
    }

    /// Insert a control point before point `at` (on the segment ending there) and select it; None when it can't
    pub fn insert(&mut self, at: usize, point: Vec3) -> Option<usize> {
        if at > self.points.len() {
            return None;
        }

        let next = if self.closed && at == self.points.len() { 0 } else { at };
        let straight_in = self.point_style(next).straight_in;
        self.group_deleted = false;
        self.points.insert(at, point);
        if !self.corners.is_empty() {
            self.corners.resize(self.points.len() - 1, false);
            self.corners.insert(at, false);
        }
        let style = PathPointStyle { straight_in, ..PathPointStyle::default() };
        if at < self.point_styles.len() {
            self.point_styles.insert(at, style);
        } else if straight_in {
            self.point_styles.resize(at + 1, PathPointStyle::default());
            self.point_styles[at] = style;
        }
        self.select_inserted_point(at);
        self.selected
    }

    /// Compare sampled geometry independently of selection, brush and display preferences.
    pub fn same_curve(&self, other: &PathState) -> bool {
        (&self.points, self.closed, self.fill, self.uv) == (&other.points, other.closed, other.fill, other.uv)
            && (0..self.points.len()).all(|index| self.is_corner(index) == other.is_corner(index))
            && self.stored_point_styles() == other.stored_point_styles()
    }

    /// Point history includes deliberate group selection, while an ordinary click remains transient.
    fn same_point_edit(&self, other: &Self) -> bool {
        self.same_point_content(other) && self.display == other.display
    }

    fn same_point_content(&self, other: &Self) -> bool {
        self.same_curve(other)
            && self.erase == other.erase
            && self.up_axis == other.up_axis
            && self.group_selection == other.group_selection
            && self.group_deleted == other.group_deleted
    }

    /// Empty the tool for the next path: no points, open, nothing selected or edited
    pub fn clear(&mut self) {
        self.points.clear();
        self.corners.clear();
        self.point_styles.clear();
        self.closed = false;
        self.select_only(None);
        self.group_deleted = false;
        self.editing = None;
        self.edited = false;
    }

    /// Remove the selected points, or the last one when none is selected.
    pub fn remove_selected(&mut self) {
        let count = self.points.len();
        let mut removed: BTreeSet<_> = self.selected_point_indices().collect();
        if removed.is_empty()
            && let Some(last) = count.checked_sub(1)
        {
            removed.insert(last);
        }

        self.group_deleted = !self.group_selection.is_empty() && count > 0 && removed.len() == count;
        retain_unselected(&mut self.points, count, &removed);
        retain_unselected(&mut self.corners, count, &removed);
        retain_unselected(&mut self.point_styles, count, &removed);
        self.trim_point_styles();
        self.select_only(None);
        if self.closed && self.points.len() < 3 {
            self.closed = false;
        }
    }
}

fn retain_unselected<T>(values: &mut Vec<T>, count: usize, removed: &BTreeSet<usize>) {
    let mut index = 0;
    values.retain(|_| {
        let keep = index < count && !removed.contains(&index);
        index += 1;
        keep
    });
}

/// Mesh id, texture size, owner layer channels, texture set channels.
type CacheKey = (u64, Option<(u32, u32)>, Vec<Channel>, Vec<Channel>);
/// A path sublayer's images: its mask (`None`) and each channel.
type Snap = BTreeMap<Option<Channel>, TileImage>;
/// A stored path and the brush alpha image it was painted with.
type Painted = (PathShape, Option<Arc<ImageRes>>);

/// A path sublayer as last painted for `key`: its paths, its images after each path
/// (`snaps[k]` after the first k; tiles are shared, so a snapshot costs only the tiles that
/// path changed; None once [`evict`]ed) and the tiles each path painted.
#[derive(Clone)]
pub(crate) struct PathCache {
    pub(crate) eid: LayerId,
    key: CacheKey,
    shapes: Vec<Painted>,
    snaps: Vec<Option<Snap>>,
    tiles: Vec<BTreeSet<(u32, u32)>>,
    /// The snapshots' bytes in the cache ledger, which drops them when memory gets tight
    pub(crate) ledger: LedgerShare,
}

/// The identities of the tile buffers and tile tables `snap` holds, added to `seen`; returns the
/// bytes of those not already there. A table (one pointer per tile slot) is shared by clones until
/// one writes, so a snapshot that diverged from the live image holds its own.
fn charge(snap: &Snap, seen: &mut BTreeSet<usize>) -> usize {
    let mut bytes = 0;
    for img in snap.values() {
        if seen.insert(img.table_id()) {
            bytes += img.table_bytes();
        }
        for ty in 0..img.tiles_y() {
            for tx in 0..img.tiles_x() {
                if let Some(t) = img.tile_handle(tx, ty)
                    && seen.insert(Arc::as_ptr(t) as usize)
                {
                    bytes += t.len() * 2;
                }
            }
        }
    }
    bytes
}

/// Drop the snapshots past `budget` bytes, oldest first, so adding a path and editing recent
/// ones stay cheap, but keep snapshot `edited` (below the path being edited, so its next live
/// repaint starts there). Tiles are shared between snapshots and with the live pixels (the last
/// snapshot) and snapshot k holds every tile as it was after k paths, so each snapshot, newest
/// first, is charged for the tile buffers no live pixels, kept newer snapshot or `edited` already
/// hold: what freeing it would release at most. The first (empty) and the last cost nothing.
/// Returns the bytes the kept snapshots are charged.
fn evict(snaps: &mut [Option<Snap>], budget: usize, edited: usize) -> usize {
    let mut seen = BTreeSet::new();
    for k in [snaps.len().saturating_sub(1), edited] {
        if let Some(Some(snap)) = snaps.get(k) {
            charge(snap, &mut seen);
        }
    }
    let mut bytes = 0;
    for k in (1..snaps.len().saturating_sub(1)).rev().filter(|&k| k != edited) {
        let Some(Some(snap)) = snaps.get(k) else { continue };
        // Count into a copy: an evicted snapshot's tiles are not retained by it any more.
        let mut with = seen.clone();
        let cost = charge(snap, &mut with);
        if bytes + cost > budget {
            snaps[k] = None;
        } else {
            bytes += cost;
            seen = with;
        }
    }
    bytes
}

mod evict_pacer;

use evict_pacer::EvictPacer;

fn same_handle<T>(a: Option<&Arc<T>>, b: Option<&Arc<T>>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        (x, y) => x.is_none() && y.is_none(),
    }
}

fn same_path(a: &Painted, b: &Painted) -> bool {
    let (left, right) = (&a.0, &b.0);
    if left.hidden || right.hidden {
        return left.hidden == right.hidden;
    }

    left.points == right.points
        && left.point_styles == right.point_styles
        && left.corners == right.corners
        && left.uv == right.uv
        && left.closed == right.closed
        && left.fill == right.fill
        && left.viewport == right.viewport
        && left.paint == right.paint
        && same_handle(a.1.as_ref(), b.1.as_ref())
}

/// Whether `a` and `b` hold the same tiles at `tiles`, by shared handle (painting a tile always
/// gives it a new one); a missing image reads as empty.
fn same_tiles(a: &Snap, b: &Snap, tiles: &BTreeSet<(u32, u32)>) -> bool {
    a.keys().chain(b.keys()).all(|k| {
        let (x, y) = (a.get(k), b.get(k));
        let dims = |i: &TileImage| (i.width(), i.height(), i.comps());
        x.zip(y).is_none_or(|(x, y)| dims(x) == dims(y))
            && tiles.iter().all(|&(tx, ty)| same_handle(x.and_then(|i| i.tile_handle(tx, ty)), y.and_then(|i| i.tile_handle(tx, ty))))
    })
}

/// Copy `from`'s tiles at `tiles` into `to`.
fn copy_tiles(to: &mut Snap, from: &Snap, tiles: &BTreeSet<(u32, u32)>) {
    for (k, src) in from {
        to.entry(*k).or_insert_with(|| TileImage::new(src.width(), src.height(), src.comps()));
    }
    for (k, dst) in to.iter_mut() {
        let src = from.get(k);
        for &(x, y) in tiles {
            dst.set_tile(x, y, src.and_then(|i| i.tile_handle(x, y)).cloned());
        }
    }
}

impl PathCache {
    /// The image resources the cached paths painted their mask with
    pub(crate) fn images(&self) -> impl Iterator<Item = &str> + '_ {
        self.shapes.iter().filter_map(|(shape, _)| shape.paint.get("mask_image")?.as_str())
    }
}

/// What a stored path is painted with ([`PathShape::paint`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PathPaint {
    // Older writers preserve the paint object when saving an untouched path
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    erase: bool,
    brush: BrushSettings,
    #[serde(default, rename = "upAxis", skip_serializing_if = "Option::is_none")]
    up_axis: Option<UpAxis>,
    values: BTreeMap<Channel, [f32; 3]>,
    enabled: BTreeSet<Channel>,
    mask_value: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mask_image: Option<String>,
    camera: OrbitCamera,
    // Older paths were painted with every material available
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    hidden_materials: BTreeSet<usize>,
}

#[derive(Clone)]
struct PathReplayView {
    camera: OrbitCamera,
    viewport: Vec2,
    hidden_materials: BTreeSet<usize>,
}

#[derive(Clone)]
pub(crate) struct PathHistoryStep {
    path: PathState,
    view: Option<PathReplayView>,
}

pub fn specs() -> Vec<CommandSpec> {
    let mut specs = vec![
        cmd!(
            "tool.path",
            "Path",
            ["Tools"],
            None,
            "{points?: [[x,y],...] viewport pixels on the mesh | uvPoints?: [[u,v],...], corners?: [bool,...] up to one per point (true: the curve turns sharply there; missing entries are smooth; applies to supplied points or the current curve), viewport?: [w,h], closed?, fill?, erase?: bool, commit?: bool, clear?: bool} — selects the Path tool and edits its curve; commit adds the path to the selected path sublayer (or a new one), painted with the current brush, erased over earlier paths in that sublayer (erase), or filled when closed and filled. Enabling erase turns off fill and vice versa. While a stored path is edited (path.edit), changes repaint it at once",
            always,
            path
        ),
        cmd!(
            "path.corner",
            "Toggle path corner",
            ["Tools"],
            None,
            "{index?: point (default: the selected point), corner?: bool (default: toggle)} — makes a control point of the Path tool's curve a corner (the curve turns sharply there) or smooth again; one undo step per change, repainting the edited path at once",
            always,
            path_corner
        ),
        cmd!(
            "path.pointStyle",
            "Set path point style",
            ["Tools"],
            None,
            "{index?: point (default: selected), sizeScale?: diameter multiplier, opacityScale?: 0..1, straightIn?: bool, tangents?: null or {outgoing: [x,y,z], incoming?: [x,y,z], aligned?: bool}} — changes the point in one undoable edit; null restores automatic tangents, absent incoming mirrors the handles",
            always,
            path_point_style
        ),
        cmd!(
            "path.edit",
            "Edit path",
            ["Tools"],
            None,
            "{effect: path sublayer id, id: row id | index: path index} — loads a stored path into the Path tool (with its brush and material); changes to it repaint the sublayer live until commit or clear",
            has_layer,
            edit_path
        ),
        cmd!(
            "path.remove",
            "Remove path",
            ["Tools"],
            None,
            "{effect: path sublayer id, id: row id | index: path index} — removes a stored path and repaints its sublayer",
            has_layer,
            remove_path
        ),
    ];
    specs.extend(display::specs());
    specs.extend(point_commands::specs());
    specs.extend(presets::specs());
    specs.extend(stored_commands::specs());
    specs
}

/// Set the curve from command parameters, then preview or commit it in the supplied viewport
fn path(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "tool.path";
    let viewport = viewport_of(s, p);
    let clear = boolp(p, "clear") == Some(true);
    let erase = p.get("erase").map(|v| v.as_bool().ok_or_else(|| bad(CMD, "`erase` must be a boolean"))).transpose()?;
    let fill = boolp(p, "fill");
    if erase == Some(true) && fill == Some(true) {
        return Err(bad(CMD, "choose either erase or fill"));
    }

    let placed = match (points_param(CMD, p, "points")?, points_param(CMD, p, "uvPoints")?) {
        (Some(pixels), _) => Some((
            pixels
                .iter()
                .enumerate()
                .map(|(i, pixel)| s.pick(*pixel, viewport).map(|hit| hit.pos).ok_or_else(|| bad(CMD, format!("point {i} misses the mesh"))))
                .collect::<Result<Vec<_>>>()?,
            false,
        )),
        (None, Some(uvs)) => Some((uvs.iter().map(|uv| uv.clamp(Vec2::ZERO, Vec2::ONE).extend(0.0)).collect(), true)),
        (None, None) => None,
    };
    let point_count = placed.as_ref().map_or(if clear { 0 } else { s.tool.path.points.len() }, |(points, _)| points.len());
    let corners = match p.get("corners") {
        Some(value) => {
            let flags = value.as_array().ok_or_else(|| bad(CMD, "`corners` must be an array of booleans"))?;
            if flags.len() > point_count {
                return Err(bad(CMD, "`corners` has more flags than control points"));
            }

            Some(flags.iter().map(Value::as_bool).collect::<Option<Vec<_>>>().ok_or_else(|| bad(CMD, "`corners` must be an array of booleans"))?)
        }
        None => None,
    };
    let closed = boolp(p, "closed");
    let commit = boolp(p, "commit") == Some(true);
    let will_fill = fill.unwrap_or(s.tool.path.fill) && erase != Some(true);
    if commit && point_count < 3 && closed.unwrap_or(!clear && s.tool.path.closed) && will_fill {
        return Err(bad(CMD, "a filled path needs at least three points"));
    }

    if s.tool.tool != Tool::Path {
        set_tool(s, Tool::Path)?;
    }
    if clear {
        s.cancel_path();
    }
    let edits_corners = corners.is_some();
    let keep_mode_step = placed.is_none() && !edits_corners && !clear && !commit;
    let change = |s: &mut Session| {
        if corners
            .as_ref()
            .is_some_and(|flags| placed.is_some() || (0..point_count).any(|i| flags.get(i).copied().unwrap_or(false) != s.tool.path.is_corner(i)))
        {
            s.path_checkpoint();
        }
        let fill = fill.unwrap_or(s.tool.path.fill) && erase != Some(true);
        let erase = erase.unwrap_or(s.tool.path.erase) && !fill;
        s.set_path_mode(fill, erase, keep_mode_step);
        let path = &mut s.tool.path;
        if let Some((points, uv)) = placed {
            path.points = points;
            path.corners.clear();
            path.point_styles.clear();
            path.select_only(None);
            path.group_deleted = false;
            path.uv = uv;
        }
        if let Some(flags) = corners {
            path.corners = flags;
            path.clear_corner_tangents();
        }
        if let Some(closed) = closed {
            path.closed = closed;
        }
    };

    if commit && !edits_corners {
        change(s);
        s.revision = s.revision.wrapping_add(1);
    } else {
        s.edit_live_path_points_in_view(viewport, |s| {
            change(s);
            Ok(true)
        })?;
    }

    let committed = if commit {
        let report = s.commit_path(viewport)?;
        s.update();
        report
    } else {
        Value::Null
    };

    let path = &s.tool.path;
    let editing = path.editing.map(|(e, i)| json!({ "effect": e.0, "index": i }));

    Ok(
        json!({ "points": path.points.len(), "uv": path.uv, "closed": path.closed, "fill": path.fill, "erase": path.erase, "editing": editing, "committed": committed }),
    )
}

/// Make a control point a corner or smooth (a toggle by default) as one undoable point edit
fn path_corner(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.corner";
    let path = &s.tool.path;
    let index = match u64p(p, "index") {
        Some(i) => usize::try_from(i).ok().filter(|i| *i < path.points.len()),
        None => path.selected.filter(|i| *i < path.points.len()),
    }
    .ok_or_else(|| bad(CMD, "no such point: pass `index` or select a point of the Path tool's curve"))?;
    let corner = boolp(p, "corner").unwrap_or(!path.is_corner(index));
    s.edit_live_path_points(|s| Ok(s.set_path_point_corner(index, corner)))?;
    Ok(json!({ "index": index, "corner": s.tool.path.is_corner(index) }))
}

/// Apply one style edit through the same checkpoint and repaint used by the interactive editor.
fn path_point_style(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.pointStyle";
    let path = &s.tool.path;
    if s.tool.tool != Tool::Path || s.quick_mask.editing {
        return Err(bad(CMD, "use the Path tool outside the quick mask"));
    }

    let index = match p.get("index") {
        Some(value) => value.as_u64().and_then(|index| usize::try_from(index).ok()),
        None => path.selected,
    }
    .filter(|index| *index < path.points.len())
    .ok_or_else(|| bad(CMD, "no such point: pass `index` or select a control point"))?;

    let mut style = path.point_style(index);
    if let Some(value) = p.get("sizeScale") {
        style.size_scale = value.as_f64().ok_or_else(|| bad(CMD, "`sizeScale` must be a number"))? as f32;
    }
    if let Some(value) = p.get("opacityScale") {
        style.opacity_scale = value.as_f64().ok_or_else(|| bad(CMD, "`opacityScale` must be a number"))? as f32;
    }
    if let Some(value) = p.get("straightIn") {
        style.straight_in = value.as_bool().ok_or_else(|| bad(CMD, "`straightIn` must be true or false"))?;
    }
    if let Some(value) = p.get("tangents") {
        style.tangents = serde_json::from_value(value.clone()).map_err(|_| bad(CMD, "supply finite incoming and outgoing offsets, or null"))?;
        if let Some(handles) = &mut style.tangents
            && handles.aligned
            && handles.incoming.is_some()
        {
            handles.set_aligned();
        }
    }
    if !style.is_valid() {
        return Err(bad(CMD, format!("expected sizeScale in 0..={}, opacityScale in 0..=1 and finite offsets", PathPointStyle::MAX_SIZE_SCALE)));
    }

    if style.tangents.is_some() && path.is_corner(index) {
        return Err(bad(CMD, "only smooth points have tangent handles"));
    }

    let changed = style != path.point_style(index) && s.edit_live_path_points(|s| Ok(s.set_path_point_style(index, style, true)))?;
    Ok(json!({ "index": index, "sizeScale": style.size_scale, "opacityScale": style.opacity_scale, "tangents": style.tangents, "changed": changed }))
}

/// Resolve the stable row identity, or the existing ordinal-based Path command address.
fn path_ref<'a>(s: &'a Session, cmd: &str, p: &Value) -> Result<(LayerId, usize, &'a PathShape)> {
    let eid = LayerId(u64p(p, "effect").ok_or_else(|| bad(cmd, "`effect` (a path sublayer id) is required"))?);
    let shapes = s.paths(eid).ok_or_else(|| bad(cmd, format!("{} is not a path sublayer", eid.0)))?;
    if let Some(raw) = p.get("id") {
        if p.get("index").is_some() {
            return Err(bad(cmd, "give either the row id or the index"));
        }

        let id: PathId = serde_json::from_value(raw.clone()).map_err(|_| bad(cmd, "invalid path row id"))?;
        let mut matches = shapes.iter().enumerate().filter(|(i, shape)| shape.path_id(*i) == id);
        let (index, shape) = matches.next().ok_or_else(|| bad(cmd, "that path no longer exists in the sublayer"))?;
        if matches.next().is_some() {
            return Err(bad(cmd, "ambiguous path row id"));
        }

        Ok((eid, index, shape))
    } else {
        let index = u64p(p, "index").and_then(|index| usize::try_from(index).ok()).ok_or_else(|| bad(cmd, "a path row id or index is required"))?;
        let shape = shapes.get(index).ok_or_else(|| bad(cmd, format!("no path {index} (the sublayer has {})", shapes.len())))?;
        Ok((eid, index, shape))
    }
}

/// Finish any draft and load a stored path's geometry and paint settings for live editing
fn edit_path(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.edit";
    let (eid, index, shape) = path_ref(s, CMD, p)?;
    if shape.hidden {
        return Err(bad(CMD, "show the path before editing its points"));
    }
    let paint = read_paint(shape)?;
    let path = state_of(shape);
    let id = shape.path_id(index);

    s.finish_path()?;
    set_tool(s, Tool::Path)?;
    s.tool.brush = paint.brush;
    s.tool.values = paint.values;
    s.tool.enabled = paint.enabled;
    s.tool.mask_value = paint.mask_value;
    s.tool.mask_image = paint.mask_image;
    s.tool.path = PathState { editing: Some((eid, index)), up_axis: paint.up_axis, display: s.tool.path.display, ..path };
    s.path_steps = Default::default();
    s.target = StackTarget::Effect(eid);
    Ok(json!({ "effect": eid.0, "index": index, "id": id, "points": s.tool.path.points.len() }))
}

/// Remove one stored curve and repaint its sublayer as an atomic document edit
fn remove_path(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "path.remove";
    require_applied_path_draft(s, CMD)?;
    let (eid, index, _) = path_ref(s, CMD, p)?;
    s.edit("Remove path", |s| {
        if let Some(Effect { kind: EffectKind::Path(shapes), .. }) = s.doc.project.effect_mut(eid)
            && index < shapes.len()
        {
            bind_legacy_path_ids(shapes);
            shapes.remove(index);
        }
        s.render_paths(eid)
    })?;
    if s.tool.path.editing.is_some_and(|(e, _)| e == eid) {
        s.stop_path_edit();
    }
    s.update();
    Ok(json!({ "effect": eid.0, "paths": s.paths(eid).map_or(0, <[_]>::len) }))
}

/// A preview retains the document from before the draft. Stored-row edits must
/// wait until applying or canceling that draft can no longer restore its snapshot.
fn require_applied_path_draft(s: &Session, command: &str) -> Result<()> {
    if s.path_draft.is_some() {
        return Err(bad(command, "apply or cancel the current path before changing a stored path"));
    }
    Ok(())
}

/// A stored path's settings, with the brush clamped like the tool's own (they come from the file).
fn read_paint(shape: &PathShape) -> Result<PathPaint> {
    let mut paint: PathPaint = serde_json::from_value(shape.paint.clone()).map_err(|e| EngineError::Other(format!("unreadable path settings: {e}")))?;
    paint.brush = paint.brush.sanitized();
    Ok(paint)
}

/// Store the original ordinals before changing them, so legacy rows do not change identity.
fn bind_legacy_path_ids(paths: &mut [PathShape]) {
    for (index, path) in paths.iter_mut().enumerate() {
        if path.id.is_none() {
            path.id = Some(path.path_id(index));
        }
    }
}

/// The image resources a path sublayer's paths paint their mask with (none for any other effect)
pub(crate) fn path_images(kind: &EffectKind) -> Vec<String> {
    let EffectKind::Path(shapes) = kind else { return Vec::new() };
    shapes.iter().filter_map(|shape| read_paint(shape).ok()?.mask_image).collect()
}

/// Points the stored paths of `kind` that paint with image resource `from` (as mask image or brush alpha) at `to`
pub(crate) fn rename_path_images(kind: &mut EffectKind, from: &str, to: &str) {
    let EffectKind::Path(shapes) = kind else { return };

    for shape in shapes {
        for pointer in ["/mask_image", "/brush/alpha_image"] {
            if let Some(image) = shape.paint.pointer_mut(pointer)
                && image.as_str() == Some(from)
            {
                *image = serde_json::Value::String(to.to_string());
            }
        }
    }
}

/// The Path tool state showing a stored path (finite points only)
fn state_of(shape: &PathShape) -> PathState {
    let mut path = PathState { uv: shape.uv, closed: shape.closed, fill: shape.fill, hidden: shape.hidden, erase: shape.erases(), ..PathState::default() };

    // Points dropped as unreadable shift both the corner and style entries with them
    for (index, point) in shape.points.iter().copied().map(Vec3::from_array).enumerate().filter(|(_, point)| point.is_finite()) {
        path.points.push(point);
        if !shape.corners.is_empty() {
            path.corners.push(shape.corners.get(index).copied().unwrap_or(false));
        }
        if index < shape.point_styles.len() {
            path.point_styles.push(shape.point_styles[index]);
        }
    }
    path.clear_corner_tangents();
    path
}

/// Tiles (x, y) where sublayer `eid`'s pixels differ between `before` and `after` (copy-on-write: an unchanged tile is the same allocation)
fn changed_tiles(before: &PixelStore, after: &PixelStore, eid: LayerId) -> BTreeSet<(u32, u32)> {
    let (before_images, after_images) = (sublayer_images(before, eid), sublayer_images(after, eid));
    let channels: BTreeSet<Option<Channel>> = before_images.keys().chain(after_images.keys()).copied().collect();

    let mut tiles = BTreeSet::new();
    for channel in channels {
        if let Some(&image) = before_images.get(&channel) {
            tiles.extend(image.changed_tiles(after_images.get(&channel).copied()));
        } else if let Some(image) = after_images.get(&channel) {
            tiles.extend(image.allocated());
        }
    }
    tiles
}

/// Sublayer `eid`'s images by channel (None: its mask image)
fn sublayer_images(pixels: &PixelStore, eid: LayerId) -> BTreeMap<Option<Channel>, &TileImage> {
    let layers = pixels.layers.iter().filter(|((id, _), _)| *id == eid).map(|((_, channel), image)| (Some(*channel), image));
    layers.chain(pixels.masks.get(&eid).map(|mask| (None, mask))).collect()
}

/// The camera and viewport a stored path paints through (the views draw its curve the same way)
fn paint_view(shape: &PathShape, paint: &PathPaint) -> (OrbitCamera, Vec2) {
    (paint.camera, Vec2::from_array(shape.viewport).max(Vec2::splat(MIN_PAINT_VIEWPORT_PX)).min(Vec2::splat(MAX_PAINT_VIEWPORT_PX)))
}

/// NDC (y up) to viewport pixels (origin top-left).
fn to_pixels(ndc: Vec2, viewport: Vec2) -> Vec2 {
    Vec2::new((ndc.x * 0.5 + 0.5) * viewport.x, (0.5 - ndc.y * 0.5) * viewport.y)
}

fn path_surface_positions(
    context: PickCtx,
    points: &[Vec3],
    corners: &[bool],
    styles: &[PathPointStyle],
    closed: bool,
    hidden_materials: &BTreeSet<usize>,
) -> Vec<Vec<Option<Vec3>>> {
    let path = SurfacePath::new(context, points, corners, styles, closed, hidden_materials);
    path.segments(SURFACE_STEP_PX)
        .enumerate()
        .map(|(index, (world, samples))| {
            std::iter::once(path.control_sample(index, world)).chain(samples.map(|sample| sample.position)).map(|sample| path.position(sample)).collect()
        })
        .collect()
}

/// UV tangent offsets use the control point's atlas block, even if a handle crosses a seam.
pub(crate) fn remap_uv_path_control(
    before: &texturecraft_core::BlockScales,
    after: &texturecraft_core::BlockScales,
    point: [f32; 3],
    style: Option<&mut PathPointStyle>,
) -> [f32; 3] {
    let uv = [point[0], point[1]];
    let view = before.view_uv(uv, uv);
    let ([x, y], scale) = after.atlas_uv_with_scale(view);
    if let Some(tangents) = style.and_then(|style| style.tangents.as_mut()) {
        let ratio = scale / before.atlas_uv_with_scale(view).1;
        for offset in std::iter::once(&mut tangents.outgoing).chain(tangents.incoming.iter_mut()) {
            offset[0] *= ratio;
            offset[1] *= ratio;
        }
    }

    [x, y, point[2]]
}

fn path_dab_scales(styles: &[PathPointStyle], from: usize, to: usize, t: f32) -> DabScales {
    let (size, opacity) = styles.get(from).copied().unwrap_or_default().stroke_scales(styles.get(to).copied().unwrap_or_default(), t);
    DabScales { size, opacity }
}

fn lasso_surface_positions(context: PickCtx, path: &PathState, hidden_materials: &BTreeSet<usize>) -> Vec<Vec<Option<Vec3>>> {
    let viewport = context.viewport;
    let aspect = viewport.x.max(1.0) / viewport.y.max(1.0);
    let project = |point| context.camera.project(point, aspect).map(|point| to_pixels(point.truncate(), viewport));
    let Some(screen) = path.points.iter().copied().map(project).collect::<Option<Vec<_>>>() else { return Vec::new() };
    let handles = projected_handles(&path.points, path.stored_point_styles(), project);

    let hit = |point| {
        pick_filtered(&context, point, &|triangle| {
            hidden_materials.is_empty() || !hidden_materials.contains(&context.mesh.material_of(triangle as usize).unwrap_or(0))
        })
        .map(|hit| hit.pos)
    };
    spline_segments_with_handles(&screen, &path.corners, &handles, path.closed, SURFACE_STEP_PX)
        .zip(&screen)
        .map(|(samples, &first)| std::iter::once(first).chain(samples.map(|sample| sample.position)).map(hit).collect())
        .collect()
}

impl Session {
    /// The path's control points in view space: viewport pixels for a 3D path (None behind the
    /// camera), texture coordinates for a 2D one.
    pub fn path_view_points(&self, viewport: Vec2) -> Vec<Option<Vec2>> {
        let path = &self.tool.path;
        if path.uv {
            return path.points.iter().map(|p| Some(p.truncate())).collect();
        }

        let aspect = viewport.x.max(1.0) / viewport.y.max(1.0);
        path.points.iter().map(|p| self.camera.project(*p, aspect).map(|n| to_pixels(n.truncate(), viewport))).collect()
    }

    /// Stored path states in original index order. The view only draws visible entries.
    pub fn stored_path_states(&self, eid: LayerId) -> Vec<PathState> {
        self.paths(eid).unwrap_or_default().iter().map(state_of).collect()
    }

    /// The stored paths of path sublayer `eid` (None if it isn't one).
    pub fn paths(&self, eid: LayerId) -> Option<&[PathShape]> {
        match self.doc.project.effect(eid) {
            Some((_, Effect { kind: EffectKind::Path(shapes), .. })) => Some(shapes),
            _ => None,
        }
    }

    /// The Path tool's curve with the current brush and material, as painted from `camera`.
    fn path_shape(&self, camera: OrbitCamera, viewport: Vec2, hidden_materials: BTreeSet<usize>) -> PathShape {
        let (t, path) = (&self.tool, &self.tool.path);
        let paint = PathPaint {
            erase: path.erase,
            brush: t.brush.clone(),
            up_axis: path.up_axis,
            values: t.values.clone(),
            enabled: t.enabled.clone(),
            mask_value: t.mask_value,
            mask_image: t.mask_image.clone(),
            camera,
            hidden_materials,
        };
        PathShape {
            id: None,
            label: None,
            hidden: false,
            points: path.points.iter().map(|p| p.to_array()).collect(),
            corners: path.corner_flags(),
            point_styles: path.stored_point_styles().to_vec(),
            uv: path.uv,
            closed: path.closed,
            fill: path.fill,
            viewport: viewport.to_array(),
            paint: serde_json::to_value(paint).unwrap_or_default(),
        }
    }

    /// Store the Path tool's curve (new, or the path being edited) and repaint its sublayer as one undo step, then clear the tool
    pub fn commit_path(&mut self, viewport: Vec2) -> Result<Value> {
        if self.quick_mask.editing {
            return Err(EngineError::Other("paths can't edit the quick mask: stop editing it first".into()));
        }

        if let Some((effect, index)) = self.tool.path.editing
            && let Some(stored) = self.paths(effect).and_then(|paths| paths.get(index)).filter(|stored| self.same_as_stored(stored))
        {
            let id = stored.path_id(index);
            // Camera navigation alone must not replace the pixels the user just previewed
            let mut report = match self.path_draft.take() {
                Some(draft) => {
                    self.push_step(NEW_PATH_LABEL, draft.base, false);
                    draft.painted
                }
                None => json!({}),
            };
            report["effect"] = json!(effect.0);
            report["index"] = json!(index);
            report["id"] = json!(id);
            self.target = StackTarget::Effect(effect);
            self.cancel_path();
            return Ok(report);
        }

        let stored = self.tool.path.editing.and_then(|(effect, index)| self.paths(effect)?.get(index));
        let shape = self.edited_path_shape(viewport, stored);
        if let Some(draft) = self.path_draft.take() {
            // Changed settings paint again from the document before the preview
            let preview = std::mem::replace(&mut self.doc, draft.base);
            self.changed_without_history(&preview);
            self.tool.path.editing = None;
        }

        let editing = self.tool.path.editing;
        let label =
            editing.map_or(NEW_PATH_LABEL.to_string(), |(_, i)| crate::session::history_label(crate::session::EDIT_PATH_TEMPLATE, &(i + 1).to_string()));
        let report = self.edit_merging(&label, editing.is_some() && self.tool.path.edited, |session| {
            let (effect_id, index) = match editing {
                Some(at) => at,
                None => (session.path_effect()?, usize::MAX),
            };
            session.put_path(effect_id, index, shape)
        })?;

        if let Some(effect_id) = report.get("effect").and_then(Value::as_u64) {
            self.target = StackTarget::Effect(LayerId(effect_id));
        }
        self.tool.path.clear();

        Ok(report)
    }

    /// Repaint the edited path (one merged undo step) or a new path's preview (no step) when its points, brush or material changed; called every frame
    pub fn path_live(&mut self) -> Result<bool> {
        self.path_live_in_view(self.viewport)
    }

    /// Changing the stroke type keeps the view that defined the screen-space spline
    fn edited_path_shape(&self, viewport: Vec2, stored: Option<&PathShape>) -> PathShape {
        let path = &self.tool.path;
        if let Some(shape) = stored
            && !shape.uv
            && (shape.erases() != path.erase || shape.fill != path.fill)
        {
            let previous = PathState { erase: path.erase, fill: path.fill, ..state_of(shape) };
            if previous.same_curve(path)
                && let Ok(paint) = read_paint(shape)
            {
                return self.path_shape(paint.camera, Vec2::from_array(shape.viewport), paint.hidden_materials);
            }
        }
        self.path_shape(self.camera, viewport, self.path_visibility(stored))
    }

    fn path_visibility(&self, stored: Option<&PathShape>) -> BTreeSet<usize> {
        if self.tool.path.uv {
            return BTreeSet::new();
        }

        if let Some(paint) = stored.filter(|shape| !shape.uv).and_then(|shape| read_paint(shape).ok()) {
            return paint.hidden_materials;
        }

        StrokeView::hidden_materials(&self.doc.project.texture_sets)
    }

    /// Compare curve and typed paint settings through the stored camera and viewport
    fn same_as_stored(&self, stored: &PathShape) -> bool {
        // JSON round trips can change float representation without changing the paint settings
        read_paint(stored).is_ok_and(|paint| {
            let current = self.path_shape(paint.camera, Vec2::from_array(stored.viewport), paint.hidden_materials.clone());

            // Normalised like the current flags: a short, long or all-smooth stored list must not count as a change
            let stored_state = state_of(stored);
            (&current.points, &current.corners, current.uv, current.closed, current.fill)
                == (&stored.points, &stored_state.corner_flags(), stored.uv, stored.closed, stored.fill)
                && current.point_styles.as_slice() == stored_state.stored_point_styles()
                && read_paint(&current).is_ok_and(|current_paint| current_paint == paint)
        })
    }

    /// Preview a command's points in its supplied viewport, or the UI's current viewport
    fn path_live_in_view(&mut self, viewport: Vec2) -> Result<bool> {
        self.repaint_live_path(viewport, None)
    }

    fn repaint_live_path(&mut self, viewport: Vec2, replay_view: Option<PathReplayView>) -> Result<bool> {
        if self.quick_mask.editing {
            return Ok(false);
        }

        let stored = match self.tool.path.editing {
            Some((effect_id, index)) => match self.paths(effect_id).and_then(|paths| paths.get(index)).cloned() {
                Some(shape) => Some((effect_id, index, shape)),
                None => {
                    self.stop_path_edit();
                    return Ok(false);
                }
            },
            None => None,
        };

        if self.tool.tool != Tool::Path || self.stroke.is_some() {
            return Ok(false);
        }

        if self.tool.path.points.is_empty() {
            if let Some((effect, index, _)) = stored {
                if self.path_draft.is_some() {
                    if self.tool.path.group_deleted {
                        // Reuse preview cancellation while keeping the undo step that can restore the group.
                        let steps = std::mem::take(&mut self.path_steps);
                        self.cancel_path();
                        self.path_steps = steps;
                        self.tool.path.group_deleted = true;
                    } else {
                        self.cancel_path();
                    }
                } else {
                    self.edit_merging(
                        &crate::session::history_label(crate::session::EDIT_PATH_TEMPLATE, &(index + 1).to_string()),
                        self.tool.path.edited && !self.tool.path.group_deleted,
                        |session| {
                            if let Some(Effect { kind: EffectKind::Path(paths), .. }) = session.doc.project.effect_mut(effect) {
                                bind_legacy_path_ids(paths);
                                paths.remove(index);
                            }
                            session.render_paths(effect)
                        },
                    )?;
                    self.cancel_path();
                }
                return Ok(true);
            }

            return Ok(false);
        }

        let path = &self.tool.path;
        if path.closed && path.fill && path.points.len() < 3 {
            return Ok(false);
        }

        let stored_shape = stored.as_ref().map(|(_, _, shape)| shape);
        if stored_shape.is_some_and(|shape| self.same_as_stored(shape)) {
            return Ok(false);
        }

        let shape = match replay_view {
            Some(view) => self.path_shape(view.camera, view.viewport, view.hidden_materials),
            None => self.edited_path_shape(viewport, stored_shape),
        };
        let Some((eid, index, _)) = stored else { return self.start_path_draft(shape) };
        let (painted, before) = self.repaint_path(eid, index, shape)?;
        match &mut self.path_draft {
            Some(draft) => draft.painted = painted,
            None => {
                // The path's own repaint keeps its point changes undoable, unlike other steps
                let steps = std::mem::take(&mut self.path_steps);
                self.push_step(&crate::session::history_label(crate::session::EDIT_PATH_TEMPLATE, &(index + 1).to_string()), before, self.tool.path.edited);
                self.path_steps = steps;
                self.tool.path.edited = true;
            }
        }
        Ok(true)
    }

    /// Paint a new path's first preview where [`Session::commit_path`] would add it, keeping the document before it for apply and cancel
    fn start_path_draft(&mut self, shape: PathShape) -> Result<bool> {
        let base = self.doc.clone();
        let placed = self.path_effect().and_then(|eid| {
            let index = self.paths(eid).map_or(0, <[_]>::len);
            self.put_path(eid, index, shape).map(|painted| ((eid, index), painted))
        });
        match placed {
            Ok((at, painted)) => {
                // Placing a path is a new action: what was undone before can't be redone over it
                self.redo.clear();
                self.tool.path.editing = Some(at);
                self.changed_without_history(&base);
                self.path_draft = Some(PathDraft { base, painted });
                Ok(true)
            }
            Err(e) => {
                self.doc = base;
                Err(e)
            }
        }
    }

    /// Remember the curve before a point change from a view, so undo steps back through those changes while the path is edited
    pub fn path_checkpoint(&mut self) {
        if !self.path_steps.0.back().is_some_and(|s| s.path.same_point_edit(&self.tool.path)) {
            let step = self.path_history_step();
            self.path_steps.0.push_back(step);

            // Point history follows the undo history length like document history
            let excess = crate::history_limit::excess_steps(self.path_steps.0.len());
            self.path_steps.0.drain(..excess);
            self.path_steps.1.clear();
        }
    }

    fn path_history_step(&self) -> PathHistoryStep {
        let view = self.tool.path.editing.and_then(|(effect, index)| {
            let shape = self.paths(effect)?.get(index)?;
            let paint = read_paint(shape).ok()?;
            Some(PathReplayView { camera: paint.camera, viewport: Vec2::from_array(shape.viewport), hidden_materials: paint.hidden_materials })
        });
        PathHistoryStep { path: self.tool.path.clone(), view }
    }

    /// Select one point, with a history step when the click clears a deliberate group
    pub fn select_path_point(&mut self, index: usize) {
        let selected = (index < self.tool.path.points.len()).then_some(index);
        if !self.tool.path.group_selection.is_empty() {
            self.path_checkpoint();
        }
        self.tool.path.select_only(selected);
    }

    /// Append and select a point, checkpointing the curve before it changes
    pub fn append_path_point(&mut self, point: Vec3, uv: bool) -> Option<usize> {
        if !point.is_finite() {
            return None;
        }

        // A click in the other view must not replace a committed path's coordinate space
        if self.tool.path.editing.is_some() && self.path_draft.is_none() && self.tool.path.uv != uv {
            return None;
        }

        self.path_checkpoint();
        self.tool.path.push(point, uv);
        let index = self.tool.path.points.len().checked_sub(1)?;
        self.tool.path.select_inserted_point(index);
        Some(index)
    }

    /// Insert and select a point as one undoable point edit
    pub fn insert_path_point(&mut self, index: usize, point: Vec3) -> Option<usize> {
        if !point.is_finite() || index > self.tool.path.points.len() {
            return None;
        }

        self.path_checkpoint();
        self.tool.path.insert(index, point)
    }

    /// Move a point, checkpointing only the first actual movement in a drag
    pub fn move_path_point(&mut self, index: usize, point: Vec3, begin_drag: bool) -> bool {
        if !point.is_finite() || self.tool.path.points.get(index).is_none_or(|current| *current == point) {
            return false;
        }

        if begin_drag {
            self.path_checkpoint();
        }
        if let Some(current) = self.tool.path.points.get_mut(index) {
            *current = point;
        }
        true
    }

    /// Change a point's brush scales and tangents, checkpointing the first actual change in a gesture.
    pub fn set_path_point_style(&mut self, index: usize, style: PathPointStyle, begin_change: bool) -> bool {
        let path = &self.tool.path;
        if index >= path.points.len() || !style.is_valid() || (style.tangents.is_some() && path.is_corner(index)) || path.point_style(index) == style {
            return false;
        }

        if begin_change {
            self.path_checkpoint();
        }
        let path = &mut self.tool.path;
        if index >= path.point_styles.len() {
            path.point_styles.resize(index + 1, PathPointStyle::default());
        }
        path.point_styles[index] = style;
        path.trim_point_styles();
        true
    }

    /// Remove the selected points, or the last one, as one undoable point edit
    pub fn remove_selected_path_point(&mut self) {
        if self.tool.path.points.is_empty() {
            return;
        }

        self.path_checkpoint();
        self.tool.path.remove_selected();
    }

    /// Run a command's point edit and roll back its active state and point history if it cannot repaint.
    fn edit_live_path_points(&mut self, edit: impl FnOnce(&mut Self) -> Result<bool>) -> Result<bool> {
        self.edit_live_path_points_in_view(self.viewport, edit)
    }

    fn edit_live_path_points_in_view(&mut self, viewport: Vec2, edit: impl FnOnce(&mut Self) -> Result<bool>) -> Result<bool> {
        let before = self.tool.path.clone();
        let steps = self.path_steps.clone();
        let result = edit(self).and_then(|changed| {
            if changed && self.path_live_in_view(viewport)? {
                self.update();
            }
            Ok(changed)
        });
        match result {
            Ok(changed) => {
                if changed {
                    self.revision = self.revision.wrapping_add(1);
                }
                Ok(changed)
            }
            Err(error) => {
                self.tool.path = before;
                self.path_steps = steps;
                Err(error)
            }
        }
    }

    /// Make a point a corner or smooth again, with point undo; false when nothing changed
    pub fn set_path_point_corner(&mut self, index: usize, corner: bool) -> bool {
        if index >= self.tool.path.points.len() || self.tool.path.is_corner(index) == corner {
            return false;
        }

        self.path_checkpoint();
        self.tool.path.set_corner(index, corner)
    }

    /// Switch the selected point between corner and smooth, with point undo; false without a selected point
    pub fn toggle_selected_path_corner(&mut self) -> bool {
        let Some(i) = self.tool.path.selected.filter(|i| *i < self.tool.path.points.len()) else { return false };
        let corner = !self.tool.path.is_corner(i);
        self.set_path_point_corner(i, corner)
    }

    /// Append one segment with independent corner and straight interpolation choices.
    pub fn append_path_segment(&mut self, point: Vec3, uv: bool, corner: bool, straight: bool) -> Option<usize> {
        let at = self.append_path_point(point, uv)?;
        if corner {
            self.tool.path.set_corner(at, true);
        }
        if straight && at > 0 {
            self.set_path_point_style(at, PathPointStyle { straight_in: true, ..PathPointStyle::default() }, false);
        }
        Some(at)
    }

    /// Append a corner point, selecting it.
    pub fn append_path_corner(&mut self, point: Vec3, uv: bool) -> Option<usize> {
        self.append_path_segment(point, uv, true, false)
    }

    /// Insert a point that is a corner, selecting it; as [`Session::insert_path_point`]
    pub fn insert_path_corner(&mut self, index: usize, point: Vec3) -> Option<usize> {
        let at = self.insert_path_point(index, point)?;
        self.tool.path.set_corner(at, true);
        Some(at)
    }

    /// Change whether the path loops back to its first point, with point undo
    pub fn set_path_closed(&mut self, closed: bool) {
        if self.tool.path.closed != closed {
            self.path_checkpoint();
            self.tool.path.closed = closed;
        }
    }

    /// Change whether a closed path fills its interior, with point undo
    pub fn set_path_fill(&mut self, fill: bool) {
        self.set_path_mode(fill, !fill && self.tool.path.erase, true);
    }

    /// Switch to a brush or eraser stroke without changing points, corners or closure
    pub fn set_path_erase(&mut self, erase: bool) {
        self.set_path_mode(false, erase, true);
    }

    fn set_path_mode(&mut self, fill: bool, erase: bool, keep_step: bool) {
        if (self.tool.path.fill, self.tool.path.erase) != (fill, erase) {
            if keep_step && !self.tool.path.points.is_empty() {
                self.path_checkpoint();
            }
            self.tool.path.fill = fill;
            self.tool.path.erase = erase;
        }
    }

    /// Whether [`Session::step_path`] would undo (`back`) or redo a point change
    pub(crate) fn path_step_pending(&self, back: bool) -> bool {
        let steps = if back { &self.path_steps.0 } else { &self.path_steps.1 };
        self.tool.tool == Tool::Path && steps.iter().any(|step| !step.path.same_point_edit(&self.tool.path))
    }

    /// Undo calls needed to move back through document history, including pending path operations.
    /// With zero document steps, only an uncommitted draft is canceled; stored edits stay applied.
    pub fn history_undo_steps(&self, document_steps: usize) -> usize {
        if document_steps == 0 && self.path_draft.is_none() {
            return 0;
        }

        let (point_steps, ends_empty) = self.path_steps_before_document(true, document_steps == 0);
        let cancel_draft = (self.path_draft.is_some() || self.tool.path.group_deleted) && !ends_empty;
        document_steps.saturating_add(point_steps).saturating_add(usize::from(cancel_draft))
    }

    /// Redo calls needed to move forward through document history, including pending point edits.
    /// Unlike undo, document redo cancels any remaining draft in the same call.
    pub fn history_redo_steps(&self, document_steps: usize) -> usize {
        if document_steps == 0 {
            return 0;
        }

        document_steps.saturating_add(self.path_steps_before_document(false, false).0)
    }

    /// Count point steps and whether the path is empty when they finish
    fn path_steps_before_document(&self, back: bool, stop_after_draft: bool) -> (usize, bool) {
        if self.tool.tool != Tool::Path {
            return (0, false);
        }

        let states = if back { &self.path_steps.0 } else { &self.path_steps.1 };
        let mut steps = 0usize;
        let mut current = &self.tool.path;
        for state in states.iter().rev().map(|step| &step.path) {
            if state.same_point_edit(current) {
                continue;
            }

            steps = steps.saturating_add(1);

            if stop_after_draft && state.points.is_empty() {
                return (steps, true);
            }
            current = state;
        }

        (steps, current.points.is_empty())
    }

    /// Undo (`back`) or redo a point change and repaint before returning; failure preserves the curve and history
    pub(crate) fn step_path(&mut self, back: bool) -> Result<bool> {
        if self.tool.tool != Tool::Path {
            return Ok(false);
        }

        // Skip no-change checkpoints without consuming history until the repaint succeeds
        let from = if back { &self.path_steps.0 } else { &self.path_steps.1 };
        let Some(index) = from.iter().rposition(|step| !step.path.same_point_edit(&self.tool.path)) else { return Ok(false) };

        // Keep undo and redo within the active path history
        if self.quick_mask.editing {
            return Err(EngineError::Other("paths can't edit the quick mask: stop editing it first".into()));
        }

        let step = from[index].clone();
        let previous = self.path_history_step();
        if step.path.same_point_content(&previous.path) {
            self.tool.path.display = step.path.display;
        } else {
            let repaint_needed = !step.path.same_curve(&previous.path) || step.path.up_axis != previous.path.up_axis;
            self.tool.path = PathState { editing: previous.path.editing, edited: previous.path.edited, ..step.path };
            if repaint_needed {
                // The preview can disappear here without discarding earlier Path undo or redo
                let steps = std::mem::take(&mut self.path_steps);
                let repaint = self.repaint_live_path(self.viewport, step.view);
                self.path_steps = steps;
                if let Err(error) = repaint {
                    self.tool.path = previous.path;
                    return Err(error);
                }
            }
        }

        let (from, to) = if back { (&mut self.path_steps.0, &mut self.path_steps.1) } else { (&mut self.path_steps.1, &mut self.path_steps.0) };
        from.truncate(index);
        to.push_back(previous);
        Ok(true)
    }

    /// Apply a new path being placed (as Enter would) and end the edit of a stored one, e.g. before the active texture set changes
    pub fn finish_path(&mut self) -> Result<()> {
        if self.path_draft.is_some() {
            let viewport = self.viewport;
            self.commit_path(viewport)?;
        }
        self.stop_path_edit();
        Ok(())
    }

    /// Cancel the Path tool's path: a new one's preview is removed, a stored one keeps its applied changes
    pub fn cancel_path(&mut self) {
        self.stop_path_edit();
        self.tool.path.clear();
    }

    /// Stop editing a stored path (its changes are already applied) and clear the tool; a new path's preview is removed
    pub fn stop_path_edit(&mut self) {
        if let Some(draft) = self.path_draft.take() {
            let preview = std::mem::replace(&mut self.doc, draft.base);
            // Its final snapshot shared tiles with the preview, which is no longer live
            self.path_cache = None;
            self.changed_without_history(&preview);
        }
        if self.tool.path.editing.is_some() {
            self.tool.path.clear();
        }
        self.tool.path.group_deleted = false;
        self.path_steps = Default::default();
    }

    /// The selected path sublayer, or a new one on the selected paint layer's content or mask
    fn path_effect(&mut self) -> Result<LayerId> {
        if self.quick_mask.editing {
            return Err(EngineError::Other("paths can't edit the quick mask: stop editing it first".into()));
        }

        let selected = self.selected_layer().ok_or_else(|| EngineError::Other("select a layer to add the path to".into()))?;
        let project = &self.doc.project;
        let mask = match self.target {
            StackTarget::Effect(effect) => match project.effect(effect) {
                // Paths saved in a fill layer before paths there were removed stay editable
                Some((_, found)) if matches!(found.kind, EffectKind::Path(_)) => return Ok(effect),
                Some((owner, _)) => !project.layer(owner)?.content_effects.iter().any(|candidate| candidate.id == effect),
                None => false,
            },
            StackTarget::Mask => true,
            StackTarget::Content => false,
        };

        // An instance's content and (unless it has its own) mask belong to its source
        let owner = if mask { project.mask_owner(selected) } else { project.content_layer(selected).map_or(selected, |layer| layer.id) };
        let path_id = self.doc.project.alloc_id();
        let layer = self.doc.project.layer_mut(owner)?;
        let path = Effect::new(path_id, EffectKind::Path(Vec::new()));
        if mask {
            layer.mask.get_or_insert_with(|| Mask::new(MaskBackground::Black)).effects.push(path);
        } else if layer.is_group() {
            return Err(EngineError::Other(format!("\"{}\" is a folder: add the path to a layer or a mask", layer.name)));
        } else if matches!(layer.kind, LayerKind::Paint) {
            layer.content_effects.push(path);
        } else {
            return Err(EngineError::Other(format!("\"{}\" is not a paint layer: add the path to a paint layer or a mask", layer.name)));
        }
        Ok(path_id)
    }

    /// [`Session::put_path`] recompositing only the tiles it changed, with no undo step: returns the paint report and the document before
    fn repaint_path(&mut self, effect_id: LayerId, index: usize, shape: PathShape) -> Result<(Value, Document)> {
        let before = self.doc.clone();
        let painted = match self.put_path(effect_id, index, shape) {
            Ok(report) => report,
            Err(error) => {
                self.doc = before;
                return Err(error);
            }
        };

        // Paths paint into the active set; a sublayer in another set recomposites in full
        let project = &self.doc.project;
        let owner = project.effect(effect_id).map(|(owner, _)| owner);
        if let Some(owner) = owner.filter(|&owner| project.locate(owner).is_some_and(|(ts, _, _)| ts == self.ts())) {
            let mask = project.layer(owner)?.mask.as_ref().is_some_and(|mask| mask.effects.iter().any(|effect| effect.id == effect_id));
            let target = if mask { PaintTarget::Mask(effect_id) } else { PaintTarget::Layer(effect_id) };
            let tiles = changed_tiles(&before.pixels, &self.doc.pixels, effect_id);
            self.mark_painted(self.ts(), Some(target), tiles, true);
        } else {
            self.invalidate_changed(&before);
        }

        self.mark_modified();
        Ok((painted, before))
    }

    /// Replace path `index` of sublayer `eid` (append when out of range) and repaint the
    /// sublayer. Returns what painting that path reported, with the sublayer and index.
    fn put_path(&mut self, eid: LayerId, index: usize, mut shape: PathShape) -> Result<Value> {
        let paths = self.paths(eid).ok_or_else(|| EngineError::Other(format!("{} is not a path sublayer", eid.0)))?;
        let index = index.min(paths.len());
        if let Some(slot) = paths.get(index) {
            shape.id = slot.id;
            shape.label.clone_from(&slot.label);
            shape.hidden = slot.hidden;
        } else {
            let last = paths
                .iter()
                .filter_map(|shape| match shape.id {
                    Some(PathId::Stored(id)) => Some(id),
                    _ => None,
                })
                .max()
                .unwrap_or(0);
            let next = self.doc.project.next_id.max(last.saturating_add(1));
            if next == u64::MAX {
                return Err(EngineError::Other("no more path identities are available".into()));
            }

            self.doc.project.next_id = next;
            shape.id = Some(PathId::Stored(self.doc.project.alloc_id().0));
        }

        let id = shape.path_id(index);
        let paths = self.path_shapes_mut(eid)?;
        if let Some(slot) = paths.get_mut(index) {
            *slot = shape;
        } else {
            paths.push(shape);
        }

        let mut out = self.render_paths(eid)?.get(index).cloned().unwrap_or_default();
        if !out.is_object() {
            out = json!({});
        }
        out["effect"] = json!(eid.0);
        out["index"] = json!(index);
        out["id"] = json!(id);
        Ok(out)
    }

    fn path_shapes_mut(&mut self, eid: LayerId) -> Result<&mut Vec<PathShape>> {
        match self.doc.project.effect_mut(eid) {
            Some(Effect { kind: EffectKind::Path(paths), .. }) => Ok(paths),
            _ => Err(EngineError::Other(format!("{} is not a path sublayer", eid.0))),
        }
    }

    /// Repaint path sublayer `eid` from its stored paths, bottom to top. From [`PathCache`]: the
    /// paths before the first changed one keep their pixels, and an unchanged path above it
    /// whose tiles the change didn't reach keeps its painted tiles; the rest repaint. Runs
    /// inside the caller's undo step. Returns each painted path's report (null for the cached
    /// ones).
    fn render_paths(&mut self, eid: LayerId) -> Result<Vec<Value>> {
        let shapes = self.paths(eid).ok_or_else(|| EngineError::Other(format!("{} is not a path sublayer", eid.0)))?.to_vec();
        let images = &self.images;
        let alpha = |sh: &PathShape| read_paint(sh).ok().and_then(|p| p.brush.alpha_image).and_then(|n| images.get(&n).cloned());
        let new: Vec<Painted> = shapes
            .into_iter()
            .map(|sh| {
                let a = alpha(&sh);
                (sh, a)
            })
            .collect();
        let project = &self.doc.project;
        let owner = project.effect(eid).and_then(|(o, _)| project.layer(o).ok()).map(|l| l.channels.keys().copied().collect()).unwrap_or_default();
        let set = project.texture_set(self.ts()).map(|t| t.channel_list()).unwrap_or_default();
        let key: CacheKey = (self.mesh_id, self.caches.get(self.ts()).map(|c| c.size), owner, set);
        let old = self.path_cache.take().filter(|c| c.eid == eid && c.key == key && !c.ledger.evicted());
        let (prefix, suffix) = old.as_ref().map_or((0, 0), |c| {
            let p = c.shapes.iter().zip(&new).take_while(|(a, b)| same_path(a, b)).count();
            (p, c.shapes[p..].iter().rev().zip(new[p..].iter().rev()).take_while(|(a, b)| same_path(a, b)).count())
        });

        // Resume from the last snapshot before the changed path, or the initial empty snapshot
        let start = old.as_ref().map_or(0, |c| (0..=prefix).rev().find(|&k| c.snaps[k].is_some()).unwrap_or(0));
        let mut snaps = old.as_ref().map_or_else(|| vec![Some(Snap::new())], |c| c.snaps[..=start].to_vec());
        let mut tiles = old.as_ref().map_or_else(Vec::new, |c| c.tiles[..start].to_vec());
        let mut state = snaps[start].clone().unwrap_or_default();
        let mut pacer = EvictPacer::start(&mut snaps, prefix, old.as_ref().map_or(0, |c| c.ledger.bytes()));

        // Replay each path with its own settings and keep one history entry for the caller
        let mut out = vec![Value::Null; start];
        let result = self.while_painting_paths(eid, |s| {
            let mut result = Ok(());
            for (j, (sh, _)) in new.iter().enumerate().skip(start) {
                // Painting is per tile: over the same tiles, an unchanged path paints the same
                let o = if j < prefix { Some(j) } else { (j >= new.len() - suffix).then(|| j + old.as_ref().map_or(0, |c| c.shapes.len()) - new.len()) };
                if let (Some(c), Some(o)) = (&old, o)
                    && let (Some(below), Some(after)) = (&c.snaps[o], &c.snaps[o + 1])
                    && same_tiles(&state, below, &c.tiles[o])
                {
                    copy_tiles(&mut state, after, &c.tiles[o]);
                    tiles.push(c.tiles[o].clone());
                    snaps.push(Some(state.clone()));
                    pacer.appended(&mut snaps, prefix, &state, c.tiles[o].len());
                    out.push(Value::Null);
                    continue;
                }

                if sh.hidden {
                    tiles.push(BTreeSet::new());
                    snaps.push(Some(state.clone()));
                    pacer.appended(&mut snaps, prefix, &state, 0);
                    out.push(Value::Null);
                    continue;
                }

                s.put_snap(eid, &state);
                s.path_tiles.clear();
                match s.paint_shape(sh) {
                    Ok(v) => out.push(v),
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                }
                state = s.take_snap(eid);
                tiles.push(std::mem::take(&mut s.path_tiles));
                snaps.push(Some(state.clone()));
                pacer.appended(&mut snaps, prefix, &state, tiles.last().map_or(0, BTreeSet::len));
            }
            s.put_snap(eid, &state);
            result
        });

        // The previous snapshots leave the ledger before the new ones count
        drop(old);
        if result.is_ok() {
            let mut ledger = LedgerShare::default();
            ledger.set_bytes(pacer.held);
            self.path_cache = Some(PathCache { eid, key, shapes: new, snaps, tiles, ledger });
        }
        result.map(|_| out)
    }

    /// Run `f` with the session switched into path-painting state (path tool on sublayer `eid`,
    /// empty history), then put the tool, camera, target, quick-mask flag and the undo/redo
    /// stacks back. A panic in `f` restores them too before it continues unwinding: the
    /// automation servers catch panics and keep serving this session, and must not find its
    /// history gone.
    fn while_painting_paths<T>(&mut self, eid: LayerId, f: impl FnOnce(&mut Session) -> T) -> T {
        let saved = (self.tool.clone(), self.camera, self.target, self.quick_mask.editing);
        let history = (std::mem::take(&mut self.undo), std::mem::take(&mut self.redo));
        self.target = StackTarget::Effect(eid);
        self.quick_mask.editing = false;
        self.tool.tool = Tool::Path;
        self.painting_paths = true;
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.painting_paths = false;
        self.path_hidden_materials.clear();
        (self.tool, self.camera, self.target, self.quick_mask.editing) = saved;
        (self.undo, self.redo) = history;
        match ran {
            Ok(v) => v,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    fn take_snap(&self, eid: LayerId) -> Snap {
        let p = &self.doc.pixels;
        let mask = p.masks.get(&eid).map(|m| (None, m.clone()));
        mask.into_iter().chain(p.layers.iter().filter(|((id, _), _)| *id == eid).map(|((_, c), img)| (Some(*c), img.clone()))).collect()
    }

    fn put_snap(&mut self, eid: LayerId, snap: &Snap) {
        let p = &mut self.doc.pixels;
        p.masks.remove(&eid);
        p.layers.retain(|(id, _), _| *id != eid);
        for (k, img) in snap {
            match k {
                None => p.masks.insert(eid, img.clone()),
                Some(c) => p.layers.insert((eid, *c), img.clone()),
            };
        }
    }

    fn paint_shape(&mut self, shape: &PathShape) -> Result<Value> {
        let paint = read_paint(shape)?;
        let (camera, viewport) = paint_view(shape, &paint);
        self.tool.brush = paint.brush;
        self.tool.values = paint.values;
        self.tool.enabled = paint.enabled;
        self.tool.mask_value = paint.mask_value;
        self.tool.mask_image = paint.mask_image;
        self.path_hidden_materials = paint.hidden_materials;
        self.camera = camera;
        self.tool.path = state_of(shape);
        self.tool.path.up_axis = paint.up_axis;
        self.paint_path(viewport)
    }

    /// Where a 3D path's curve lands on the mesh painted through `camera`, per segment as [`texturecraft_paint::spline_segments`] (None off the mesh)
    pub fn path_surface(&self, points: &[Vec3], closed: bool, camera: OrbitCamera, viewport: Vec2) -> Vec<Vec<Option<Vec3>>> {
        self.path_surface_with_corners(points, &[], closed, camera, viewport)
    }

    /// [`Session::path_surface`] for a curve with corner points (`corners` as [`PathState::corners`])
    pub fn path_surface_with_corners(&self, points: &[Vec3], corners: &[bool], closed: bool, camera: OrbitCamera, viewport: Vec2) -> Vec<Vec<Option<Vec3>>> {
        let hidden_materials = StrokeView::hidden_materials(&self.doc.project.texture_sets);
        let context = PickCtx { mesh: &self.mesh, bvh: &self.bvh, camera: &camera, viewport };
        path_surface_positions(context, points, corners, &[], closed, &hidden_materials)
    }

    /// Draw the active 3D path using the same choice of stroke or lasso as painting.
    pub fn live_path_surface(&self, path: &PathState, camera: OrbitCamera, viewport: Vec2) -> Vec<Vec<Option<Vec3>>> {
        if path.hidden {
            return Vec::new();
        }

        let hidden_materials = StrokeView::hidden_materials(&self.doc.project.texture_sets);
        let context = PickCtx { mesh: &self.mesh, bvh: &self.bvh, camera: &camera, viewport };
        if path.closed && path.fill {
            lasso_surface_positions(context, path, &hidden_materials)
        } else {
            path_surface_positions(context, &path.points, &path.corners, path.stored_point_styles(), path.closed, &hidden_materials)
        }
    }

    /// [`Session::path_surface`] of a stored 3D path through the camera and viewport it paints with
    pub fn stored_path_surface(&self, eid: LayerId, index: usize) -> Option<Vec<Vec<Option<Vec3>>>> {
        let shape = self.paths(eid)?.get(index)?;
        if shape.uv || shape.hidden {
            return None;
        }

        let paint = read_paint(shape).ok()?;
        let (camera, viewport) = paint_view(shape, &paint);
        let path = state_of(shape);
        let context = PickCtx { mesh: &self.mesh, bvh: &self.bvh, camera: &camera, viewport };
        Some(if path.closed && path.fill {
            lasso_surface_positions(context, &path, &paint.hidden_materials)
        } else {
            path_surface_positions(context, &path.points, &path.corners, path.stored_point_styles(), path.closed, &paint.hidden_materials)
        })
    }

    /// Paint the Path tool's curve with the current brush (or fill it when closed and filled)
    /// into the paint target.
    fn paint_path(&mut self, viewport: Vec2) -> Result<Value> {
        let (uv, closed) = (self.tool.path.uv, self.tool.path.closed);
        let fill = closed && self.tool.path.fill;
        let path_opacity = self.tool.path.stored_point_styles().iter().any(|style| style.opacity_scale.is_finite() && style.opacity_scale < 1.0);
        if !uv && !fill {
            if self.tool.path.points.is_empty() {
                return Err(EngineError::Other("the path has no points: click the surface to add some".into()));
            }

            // Keep only control points while streaming samples into the active stroke
            let (points, corners) = (self.tool.path.points.clone(), self.tool.path.corner_flags());
            let styles = self.tool.path.stored_point_styles().to_vec();
            let (mesh, bvh, camera) = (self.mesh.clone(), self.bvh.clone(), self.camera);
            let hidden_materials = self.path_hidden_materials.clone();
            let context = PickCtx { mesh: &mesh, bvh: &bvh, camera: &camera, viewport };

            let path = SurfacePath::new(context, &points, &corners, &styles, closed, &hidden_materials);
            let first = path.first().map(|sample| (sample, path_dab_scales(&styles, 0, 0, 0.0)));
            let samples = path.segments(STEP_PX).enumerate().flat_map(|(index, (_, samples))| {
                let next = (index + 1) % points.len();
                let styles = &styles;
                samples.map(move |sample| (sample.position, path_dab_scales(styles, index, next, sample.t)))
            });
            return Ok(json!({ "stamps": self.stroke_surface_points(first.into_iter().chain(samples), viewport, path_opacity)? }));
        }

        let path = &self.tool.path;
        let aspect = viewport.x.max(1.0) / viewport.y.max(1.0);
        let project = |point: Vec3| {
            if uv { Some(point.truncate()) } else { self.camera.project(point, aspect).map(|ndc| to_pixels(ndc.truncate(), viewport)) }
        };
        let styles = path.stored_point_styles().to_vec();
        let source_handles = projected_handles(&path.points, &styles, project);
        let layout = self.doc.project.texture_sets.get(self.ts()).filter(|_| uv).map(|set| set.block_scales()).unwrap_or_default();
        let (mut points, mut corners, mut handles) = (Vec::new(), Vec::new(), Vec::new());
        for (index, point) in path.points.iter().copied().enumerate() {
            if let Some(point) = project(point) {
                let view = layout.view_uv(point.to_array(), point.to_array());
                points.push(Vec2::from_array(view));
                corners.push(path.is_corner(index));
                if !source_handles.is_empty() {
                    let mut handle = source_handles.get(index).copied().unwrap_or_default();
                    let (_, scale) = layout.atlas_uv_with_scale(view);
                    handle.incoming = handle.incoming.map(|offset| offset / scale);
                    handle.outgoing = handle.outgoing.map(|offset| offset / scale);
                    handles.push(handle);
                }
            }
        }

        let Some(&first) = points.first() else {
            return Err(EngineError::Other("the path has no points: click the surface to add some".into()));
        };
        if fill && points.len() < 3 {
            return Err(EngineError::Other("a filled path needs at least three points".into()));
        }

        let segments = spline_segments_with_handles(&points, &corners, &handles, closed, if uv { STEP_UV } else { STEP_PX });
        if fill {
            let curve = std::iter::once(first).chain(segments.flatten().map(|sample| sample.position)).collect();
            Ok(json!({ "filledTiles": self.lasso_fill(curve, uv, viewport)? }))
        } else {
            let samples = segments.enumerate().flat_map(|(index, samples)| {
                let next = (index + 1) % points.len();
                let styles = &styles;
                samples.map(move |sample| (sample.position, path_dab_scales(styles, index, next, sample.t)))
            });
            let first = std::iter::once((first, path_dab_scales(&styles, 0, 0, 0.0)));
            let atlas_samples = first.chain(samples).map(|(point, style)| (Vec2::from_array(layout.atlas_uv(point.to_array())), style));
            Ok(json!({ "tiles": self.stroke_uv_points_scaled(atlas_samples, path_opacity)? }))
        }
    }

    /// Fill the inside of `polygon` (viewport pixels over the visible surface, or texture coordinates); returns the touched tiles
    fn lasso_fill(&mut self, polygon: Vec<Vec2>, uv: bool, viewport: Vec2) -> Result<usize> {
        let texture_set = self.ts();
        let (uv_buffer, mut canvas) = self.fill_canvas(texture_set)?;
        let width = uv_buffer.width.max(1);

        if uv {
            let size = Vec2::new(width as f32, uv_buffer.height as f32);
            let layout = &self.caches[texture_set].composite.block_scales;
            let lasso = Lasso::new(polygon.iter().map(|point| *point * size).collect());
            fill_coverage(&mut canvas, &uv_buffer, |texel, _| {
                let center = Vec2::new((texel as u32 % width) as f32 + 0.5, (texel as u32 / width) as f32 + 0.5);
                let uv = (center / size).to_array();
                lasso.coverage(Vec2::from_array(layout.view_uv(uv, uv)) * size)
            });
        } else {
            let lasso = Lasso::new(polygon);
            let view_projection = self.camera.view_proj(viewport.x.max(1.0) / viewport.y.max(1.0));
            let inverse_view_projection = view_projection.inverse();
            let mesh = &self.mesh;
            let bvh = visible_bvh(mesh, &self.bvh, &self.path_hidden_materials);
            let brush = self.tool.brush.sanitized();

            // A visible source inside the lasso can paint each symmetry copy
            let (bounds_min, bounds_max) = mesh.bounds();
            let symmetry = brush.symmetry;
            let symmetry_origin = symmetry.origin((bounds_min + bounds_max) * 0.5);
            let inverses: Vec<_> = symmetry.transforms().iter().map(|transform| transform.inverse()).collect();

            // Copies can leave the source surface, within the same depth allowed for brush stamps
            let copy_depth = brush.size * (bounds_max - bounds_min).length().max(MIN_BRUSH_SCALE) * brush.depth;
            let eye = self.camera.eye();
            let camera_distance = self.camera.distance.max(MIN_BRUSH_SCALE);
            let material = self.doc.project.texture_set(texture_set)?.material;

            // Bound the search using the farthest bounding-box corner; acceptance still uses the actual hit
            let max_copy_depth =
                if brush.screen_space { copy_depth * (bounds_min - eye).abs().max((bounds_max - eye).abs()).length() / camera_distance } else { copy_depth };

            // Test lasso coverage and occlusion for each surface that shares the texel
            fill_coverage_surfaces(&mut canvas, mesh, material, &uv_buffer, |_, surface| {
                let mut best = 0.0f32;

                for inverse in &inverses {
                    let position = symmetry_origin + *inverse * (surface.pos - symmetry_origin);
                    let clip = view_projection * position.extend(1.0);
                    if clip.w <= MIN_PROJECTIVE_W {
                        continue;
                    }

                    let normalized_screen = Vec2::new(clip.x, clip.y) / clip.w;
                    let coverage = lasso.coverage(to_pixels(normalized_screen, viewport));
                    if coverage <= best {
                        continue;
                    }

                    // Use the source surface normal; a copy may face away from the camera
                    let near_clip = inverse_view_projection * normalized_screen.extend(0.0).extend(1.0);
                    let origin = near_clip.truncate() / near_clip.w;
                    let to_surface = position - origin;
                    let distance = to_surface.length();
                    let Some(direction) = to_surface.try_normalize() else { continue };
                    let is_copy = *inverse != Mat3::IDENTITY;
                    let max_distance = distance * (1.0 + RAY_HIT_RELATIVE_TOLERANCE);
                    let search_depth = if is_copy { max_copy_depth } else { 0.0 };
                    let Some(hit) = bvh.closest(origin, direction, max_distance + search_depth) else { continue };

                    // Keep identity copies exact and reject occluders beyond the bounded displacement
                    let off_surface = if !is_copy {
                        0.0
                    } else if brush.screen_space {
                        copy_depth * (origin + direction * hit.t).distance(eye) / camera_distance
                    } else {
                        copy_depth
                    };
                    if hit.t < distance * (1.0 - RAY_HIT_RELATIVE_TOLERANCE) - off_surface || hit.t > max_distance + off_surface {
                        continue;
                    }

                    let Some(source) = surface_at(mesh, hit.tri, hit.u, hit.v) else { continue };

                    if brush.backface_culling && source.nrm.dot(direction) >= 0.0 {
                        continue;
                    }

                    best = coverage;
                }

                best
            });
        }

        let tiles = canvas.dirty.len();
        self.commit_fill("Path fill", texture_set, &canvas, &self.mask_gray())?;
        Ok(tiles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::{Session, execute};

    /// The path sublayer's pixels, comparable.
    fn pixels(s: &Session, eid: texturecraft_core::LayerId) -> Vec<String> {
        let mut v: Vec<String> = s.doc.pixels.layers.iter().filter(|((id, _), _)| *id == eid).map(|(k, img)| format!("{k:?}{img:?}")).collect();
        v.sort();
        v
    }

    /// A session with horizontal UV paths at `rows` (one path sublayer) on a 512 texture.
    fn with_paths(rows: &[f32]) -> (Session, texturecraft_core::LayerId) {
        let mut s = Session::new_project("t", texturecraft_geom::primitives::sphere(1.0, 24, 12), "builtin:test", None, 512).unwrap();
        s.update();
        execute(&mut s, "tool.brush", &json!({"size": 6})).unwrap();
        let mut eid = 0;
        for v in rows {
            let r = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, v], [0.9, v]], "commit": true})).unwrap();
            eid = r["committed"]["effect"].as_u64().unwrap();
        }
        (s, texturecraft_core::LayerId(eid))
    }

    /// Move path `index` to row `v` (a live edit) and check the result against painting every
    /// path. Returns which paths were repainted.
    fn edit_row(s: &mut Session, eid: texturecraft_core::LayerId, index: usize, v: f32) -> Vec<bool> {
        execute(s, "path.edit", &json!({"effect": eid.0, "index": index})).unwrap();
        let before = s.path_cache.clone();
        execute(s, "tool.path", &json!({"uvPoints": [[0.1, v], [0.5, v], [0.9, v]]})).unwrap();
        let cached = pixels(s, eid);
        s.path_cache = before;
        let painted = s.render_paths(eid).unwrap().iter().map(|r| !r.is_null()).collect();
        assert_eq!(cached, pixels(s, eid));
        s.path_cache = None;
        s.render_paths(eid).unwrap();
        assert_eq!(cached, pixels(s, eid), "same pixels as painting every path");
        assert!(!cached.is_empty());
        s.stop_path_edit();
        painted
    }

    #[test]
    fn cached_repaint_matches_a_full_repaint() {
        // Rows 0.2, 0.45 and 0.8 of 512 texels are in different 64-texel tile rows.
        let (mut s, eid) = with_paths(&[0.2, 0.45, 0.8]);
        assert_eq!(edit_row(&mut s, eid, 1, 0.47), [false, true, false], "only the edited path repaints");
        assert_eq!(edit_row(&mut s, eid, 0, 0.22), [true, false, false], "paths above keep their tiles");
        assert_eq!(edit_row(&mut s, eid, 0, 0.79), [true, false, true], "a path over the change repaints");
    }

    #[test]
    fn discarding_a_draft_on_an_existing_path_releases_its_tiles() {
        let mesh = texturecraft_geom::primitives::builtin("udim_plane").unwrap();
        let mut s = Session::new_project("t", mesh, "builtin:udim_plane", None, 256).unwrap();
        execute(&mut s, "tool.brush", &json!({"size": 6})).unwrap();
        let committed = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.6, 0.12], [0.8, 0.12]], "commit": true})).unwrap();
        let eid = LayerId(committed["committed"]["effect"].as_u64().unwrap());
        for visible in [false, true] {
            execute(&mut s, "path.visible", &json!({"effect": eid.0, "index": 0, "visible": visible})).unwrap();
        }
        let size = s.caches[0].size;
        execute(&mut s, "textureSet.tile.resolution", &json!({"tile": 1002, "resolution": 128})).unwrap();
        assert_eq!(s.caches[0].size, size);
        let painted = s.take_snap(eid);
        assert!(!painted.is_empty());
        let history_steps = s.undo.len();

        for undo in [false, true] {
            // The draft lies below the first path in the same half-resolution UV tile
            s.tool.path.uv = true;
            s.tool.path.points = vec![Vec3::new(0.58, 0.375, 0.0), Vec3::new(0.68, 0.375, 0.0)];
            assert!(s.path_live().unwrap());
            let channel = Some(Channel::BaseColor);
            let preview = s.take_snap(eid);
            let tile = preview[&channel].tile_handle(4, 1).unwrap();
            assert!(painted[&channel].tile_handle(4, 1).is_none());
            let draft_tile = Arc::downgrade(tile);
            drop(preview);

            if undo {
                assert_eq!(s.undo().unwrap(), NEW_PATH_LABEL);
            } else {
                s.cancel_path();
            }

            assert_eq!(s.take_snap(eid), painted, "the existing path keeps its pixels");
            assert_eq!(s.undo.len(), history_steps, "discarding a draft adds no document step");
            assert!(draft_tile.upgrade().is_none(), "the discarded draft's tile has no remaining owner");
        }
    }

    #[test]
    fn removing_a_saved_path_keeps_other_paths_on_a_hidden_set() {
        let repaint_after_remove = |hidden: bool| {
            let mut session = Session::new_project("Stored paths", texturecraft_geom::primitives::sphere(1.0, 24, 12), "builtin:sphere", None, 128).unwrap();
            execute(&mut session, "tool.brush", &json!({"size": 7})).unwrap();
            let mut effect = LayerId(0);
            for row in [235, 265] {
                let result = execute(&mut session, "tool.path", &json!({"points": [[225, row], [275, row]], "viewport": [500, 500], "commit": true})).unwrap();
                effect = LayerId(result["committed"]["effect"].as_u64().unwrap());
            }
            session.path_cache = None;
            execute(&mut session, "textureSet.visible", &json!({"ts": 0, "visible": !hidden})).unwrap();

            execute(&mut session, "path.remove", &json!({"effect": effect.0, "index": 1})).unwrap();

            pixels(&session, effect)
        };

        let visible = repaint_after_remove(false);
        let hidden = repaint_after_remove(true);

        assert!(!visible.is_empty(), "the first path still paints after removing the second");
        assert!(visible == hidden, "a cold path replay keeps the same paint on a hidden set");
    }

    #[test]
    fn a_world_path_repaints_with_its_authored_visibility() {
        let mut floor = texturecraft_geom::primitives::plane(2.0, 1);
        let mut shelf = floor.clone();
        shelf.materials[0] = "Shelf".into();
        for position in &mut shelf.positions {
            position.y += 0.65;
        }
        floor.append(&shelf);

        let mut session = Session::new_project("Occluded path", floor, "builtin:test", None, 128).unwrap();
        session.camera.set_angles(0.0, 1.35);
        let viewport = Vec2::splat(500.0);
        let points: Vec<_> =
            [-0.3, 0.3].map(|x| to_pixels(session.camera.project(Vec3::new(x, 0.0, 0.0), 1.0).unwrap().truncate(), viewport).to_array()).into();
        let middle = (Vec2::from_array(points[0]) + Vec2::from_array(points[1])) * 0.5;
        assert_eq!(session.pick(middle, viewport).unwrap().material, 1);
        execute(&mut session, "textureSet.visible", &json!({"ts": 1, "visible": false})).unwrap();
        assert_eq!(session.pick(middle, viewport).unwrap().material, 0);
        execute(&mut session, "tool.brush", &json!({"size": 3})).unwrap();

        let report = execute(&mut session, "tool.path", &json!({"points": points, "viewport": [500, 500], "commit": true})).unwrap();
        let effect = LayerId(report["committed"]["effect"].as_u64().unwrap());
        let authored = pixels(&session, effect);
        assert!(!authored.is_empty(), "the path paints the visible floor behind the hidden shelf");

        execute(&mut session, "textureSet.visible", &json!({"ts": 1, "visible": true})).unwrap();
        session.path_cache = None;
        session.render_paths(effect).unwrap();

        assert_eq!(pixels(&session, effect), authored, "repainting keeps the authored visibility");
    }

    #[test]
    fn a_filled_path_above_an_edit_keeps_its_tiles() {
        // The stroke at row 0.2 is edited; the closed, filled path above it lies in other tiles.
        let (mut s, eid) = with_paths(&[0.2]);
        execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, 0.7], [0.5, 0.7], [0.5, 0.9], [0.1, 0.9]], "closed": true, "fill": true, "commit": true}))
            .unwrap();
        assert_eq!(edit_row(&mut s, eid, 0, 0.22), [true, false], "the fill above comes from the cache, with its pixels");
    }

    #[test]
    fn removing_a_path_keeps_the_paths_above() {
        let (mut s, eid) = with_paths(&[0.2, 0.45, 0.8]);
        let before = s.path_cache.clone();
        execute(&mut s, "path.remove", &json!({"effect": eid.0, "index": 0})).unwrap();
        let cached = pixels(&s, eid);
        s.path_cache = before;
        assert!(s.render_paths(eid).unwrap().iter().all(Value::is_null), "both paths above came from the cache");
        s.path_cache = None;
        s.render_paths(eid).unwrap();
        assert_eq!(cached, pixels(&s, eid), "same pixels as painting every path");
    }

    #[test]
    fn replacing_the_brush_alpha_image_repaints() {
        let (mut s, eid) = with_paths(&[0.2]);
        let img = |v: f32| std::sync::Arc::new(texturecraft_compose::ImageRes::new(2, 2, vec![[v; 4]; 4], false));
        s.images.insert("a".into(), img(1.0));
        execute(&mut s, "tool.brush", &json!({"alpha": {"image": "a"}})).unwrap();
        execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, 0.8], [0.9, 0.8]], "commit": true})).unwrap();
        s.render_paths(eid).unwrap();
        s.images.insert("a".into(), img(0.5));
        let r = s.render_paths(eid).unwrap();
        assert!(r[0].is_null() && !r[1].is_null(), "only the path using the image repaints: {r:?}");
    }

    #[test]
    fn snapshots_stay_within_the_budget() {
        let (mut s, eid) = with_paths(&[0.2, 0.45, 0.8]);
        let c = s.path_cache.as_mut().unwrap();
        super::evict(&mut c.snaps, usize::MAX, 0);
        assert_eq!(c.snaps.iter().flatten().count(), 4);
        // The paths are on different tiles, so a snapshot costs nothing beyond its own tile table
        // (the tiles are all shared with the live pixels): a budget of two tables keeps them.
        let table: usize = c.snaps[1].as_ref().unwrap().values().map(texturecraft_texel::TileImage::table_bytes).sum();
        super::evict(&mut c.snaps, 2 * table, 0);
        assert_eq!(c.snaps.iter().flatten().count(), 4, "snapshots that share every tile with the live pixels cost only their tables");
        // Drop them by hand to test the repaint from the bottom.
        c.snaps[1] = None;
        c.snaps[2] = None;
        // Appending still paints the new path alone.
        let shape = s.paths(eid).unwrap()[0].clone();
        if let Some(texturecraft_core::Effect { kind: texturecraft_core::EffectKind::Path(v), .. }) = s.doc.project.effect_mut(eid) {
            v.push(shape);
        }
        let r = s.render_paths(eid).unwrap();
        assert_eq!(r.iter().map(|x| !x.is_null()).collect::<Vec<_>>(), [false, false, false, true]);
        // Editing above evicted snapshots repaints from the bottom and matches a full repaint.
        let c = s.path_cache.as_mut().unwrap();
        assert!(c.snaps[1].is_none() && c.snaps[2].is_none());
        assert_eq!(edit_row(&mut s, eid, 2, 0.81), [true; 4], "the copy of path 1 sits on repainted tiles");
        // That edit kept the snapshot below path 3 within a one-table budget: its next frame starts
        // there, and the snapshots above it that cost only a table keep their paths unrepainted.
        let c = s.path_cache.as_mut().unwrap();
        let table: usize = c.snaps[2].as_ref().unwrap().values().map(texturecraft_texel::TileImage::table_bytes).sum();
        super::evict(&mut c.snaps, table, 2);
        assert!(c.snaps[2].is_some());
        assert_eq!(edit_row(&mut s, eid, 2, 0.83), [false, false, true, false], "only the edited path repaints");
    }

    /// `prev` with the tiles in `at` replaced by new handles (what painting a path does).
    fn painted(prev: &super::Snap, at: &[(u32, u32)]) -> super::Snap {
        let mut next = prev.clone();
        for img in next.values_mut() {
            for &(x, y) in at {
                img.set_tile(x, y, Some(std::sync::Arc::new(vec![1u16; texturecraft_texel::TILE_AREA * 4])));
            }
        }
        next
    }

    #[test]
    fn the_budget_counts_the_tiles_an_old_snapshot_keeps_alive() {
        let all: Vec<(u32, u32)> = (0..4).flat_map(|y| (0..4).map(move |x| (x, y))).collect();
        let empty: super::Snap = [(Some(texturecraft_core::Channel::BaseColor), texturecraft_texel::TileImage::new(256, 256, 4))].into();
        // A full-texture fill, a one-tile stroke, another full fill, another one-tile stroke.
        let s1 = painted(&empty, &all);
        let s2 = painted(&s1, &[(0, 0)]);
        let s3 = painted(&s2, &all);
        let s4 = painted(&s3, &[(0, 0)]);
        let mut snaps = vec![Some(empty), Some(s1), Some(s2), Some(s3), Some(s4)];
        // Snapshot 3 is the edited one. Snapshot 2 alone holds 15 tiles of the first fill that
        // neither the live image nor snapshot 3 has: that is over a budget of 8 tiles.
        let tile_bytes = texturecraft_texel::TILE_AREA * 4 * 2;
        super::evict(&mut snaps, 8 * tile_bytes, 3);
        assert!(snaps[3].is_some(), "the edited snapshot stays");
        assert!(snaps[2].is_none(), "snapshot 2 keeps the first fill alive, over the budget");
    }

    #[test]
    fn appending_paths_scans_the_snapshots_only_when_the_budget_may_be_passed() {
        let empty: super::Snap = [(Some(texturecraft_core::Channel::BaseColor), texturecraft_texel::TileImage::new(256, 256, 4))].into();
        let table = empty.values().map(texturecraft_texel::TileImage::table_bytes).sum::<usize>();
        let tile_bytes = texturecraft_texel::TILE_AREA * 4 * 2;
        let mut snaps = vec![Some(empty.clone()), Some(painted(&empty, &[(0, 0)]))];
        const BUDGET_TILES: usize = 64;
        let budget = BUDGET_TILES * tile_bytes;
        let mut pacer = super::EvictPacer::within(&mut snaps, 0, budget);

        assert_eq!(pacer.held, 0, "the first and last snapshots are free");

        // A few small paths add up to an estimate without a scan (a scan would reset it to the exact 0)
        for n in 1..=3 {
            pacer.appended(&mut snaps, 0, &empty, 1);
            assert_eq!(pacer.held, n * (tile_bytes + table), "after {n} paths");
        }

        // Past the budget the estimate gives way to an exact scan
        pacer.appended(&mut snaps, 0, &empty, budget / tile_bytes + 1);

        assert!(pacer.held < budget, "scanned: {}", pacer.held);
    }

    #[test]
    fn a_snapshot_is_charged_only_for_what_no_kept_snapshot_shares() {
        let all: Vec<(u32, u32)> = (0..4).flat_map(|y| (0..4).map(move |x| (x, y))).collect();
        let empty: super::Snap = [(Some(texturecraft_core::Channel::BaseColor), texturecraft_texel::TileImage::new(256, 256, 4))].into();
        let tile_bytes = texturecraft_texel::TILE_AREA * 4 * 2;
        let table = empty.values().map(texturecraft_texel::TileImage::table_bytes).sum::<usize>();
        // Two full fills then a one-tile stroke (the live pixels). Snapshot 2 shares 15 tiles with
        // the live pixels and owns one; snapshot 1 owns the whole first fill: 16 tiles.
        let s1 = painted(&empty, &all);
        let s2 = painted(&s1, &all);
        let s3 = painted(&s2, &[(0, 0)]);
        let fresh = || vec![Some(empty.clone()), Some(s1.clone()), Some(s2.clone()), Some(s3.clone())];
        let kept = |snaps: &[Option<super::Snap>]| snaps.iter().map(Option::is_some).collect::<Vec<_>>();
        let mut snaps = fresh();
        super::evict(&mut snaps, usize::MAX, 0);
        assert_eq!(kept(&snaps), [true; 4]);
        let mut snaps = fresh();
        super::evict(&mut snaps, tile_bytes + table, 0);
        assert_eq!(kept(&snaps), [true, false, true, true], "snapshot 2 costs one tile and a table, snapshot 1 sixteen");
        let mut snaps = fresh();
        super::evict(&mut snaps, 0, 0);
        assert_eq!(kept(&snaps), [true, false, false, true], "snapshot 2 owns one tile, over a zero budget");
        // Keeping snapshot 1 (edited) makes snapshot 2 free of the tiles they share, not of its own.
        let mut snaps = fresh();
        super::evict(&mut snaps, 0, 1);
        assert_eq!(kept(&snaps), [true, true, false, true]);
    }

    #[test]
    fn the_tile_table_of_a_diverged_snapshot_counts_once_against_the_budget() {
        // Big image: the table (one slot per tile position) outweighs a one-tile stroke.
        let empty: super::Snap = [(Some(texturecraft_core::Channel::Roughness), texturecraft_texel::TileImage::new(8192, 8192, 4))].into();
        let table = empty.values().map(texturecraft_texel::TileImage::table_bytes).sum::<usize>();
        assert!(table >= 128 * 128 * 8, "table {table}");
        let s1 = painted(&empty, &[(0, 0)]);
        let s2 = painted(&s1, &[(1, 0)]);
        let s3 = painted(&s2, &[(2, 0)]);
        let live = painted(&s3, &[(3, 0)]);
        let mut seen = std::collections::BTreeSet::new();
        // Alone, a diverged snapshot holds its own table; charged again with the same table, it is free.
        let first = super::charge(&s2, &mut seen);
        assert!(first >= table, "charged {first}");
        assert_eq!(super::charge(&s2, &mut seen), 0);
        // Tiles alone (8 KiB each) would fit this budget; with tables only one snapshot does.
        let tile_only = texturecraft_texel::TILE_AREA * 4 * 2;
        let mut snaps = vec![Some(empty.clone()), Some(s1), Some(s2), Some(s3), Some(live)];
        super::evict(&mut snaps, 3 * tile_only, 0);
        assert!(snaps.iter().filter(|s| s.is_some()).count() < 5, "tables must evict snapshots");
    }

    #[test]
    fn the_quick_mask_does_not_clip_paths() {
        let (mut s, eid) = with_paths(&[0.2, 0.8]);
        let plain = pixels(&s, eid);
        s.quick_mask.enabled = true;
        s.path_cache = None;
        s.render_paths(eid).unwrap();
        assert_eq!(plain, pixels(&s, eid));
    }

    #[test]
    fn owner_channel_change_skips_the_cache() {
        let (mut s, eid) = with_paths(&[0.3, 0.7]);
        s.render_paths(eid).unwrap();
        let owner = s.doc.project.effect(eid).unwrap().0;
        let layer = s.doc.project.layer_mut(owner).unwrap();
        let ch = *layer.channels.keys().next().unwrap();
        layer.channels.remove(&ch);
        let r = s.render_paths(eid).unwrap();
        assert!(!r[0].is_null(), "the bottom path was repainted: {r:?}");
        assert!(!s.doc.pixels.layers.contains_key(&(eid, ch)), "no pixels left in the removed channel");
    }

    #[test]
    fn deleting_the_path_effect_releases_its_cached_tiles() {
        let (mut s, eid) = with_paths(&[0.2, 0.5, 0.8]);
        execute(&mut s, "path.edit", &json!({"effect": eid.0, "index": 1})).unwrap();
        execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, 0.35], [0.9, 0.4]]})).unwrap();
        let held = |s: &Session| {
            s.path_cache.as_ref().map_or(0, |c| c.snaps.iter().flatten().flat_map(|snap| snap.values()).map(|i| i.allocated_count()).sum::<usize>())
        };
        assert!(held(&s) > 0);
        execute(&mut s, "effect.remove", &json!({"effect": eid.0})).unwrap();
        assert_eq!(held(&s), 0);
        assert!(s.path_cache.is_none(), "deleting the path effect releases its cached tiles");
    }

    #[test]
    fn removing_a_cached_paths_mask_image_repaints_it_with_the_mask_value() {
        let mut s = Session::new_project("t", texturecraft_geom::primitives::sphere(1.0, 24, 12), "builtin:test", None, 128).unwrap();
        s.update();
        let layer = execute(&mut s, "layer.add.paint", &Value::Null).unwrap()["layer"].as_u64().unwrap();
        execute(&mut s, "mask.add.black", &json!({"layer": layer})).unwrap();
        execute(&mut s, "layer.select", &json!({"layer": layer, "target": "mask"})).unwrap();
        execute(&mut s, "tool.brush", &json!({"size": 6})).unwrap();
        let white = texturecraft_formats::gray16_png(1, 1, [1.0].into_iter()).unwrap();
        let image = s.import_resource_bytes("brush.png", white).unwrap();
        execute(&mut s, "tool.material", &json!({"maskImage": image, "maskValue": 0.5})).unwrap();
        let mut eid = 0;
        for v in [0.3, 0.7] {
            let r = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, v], [0.9, v + 0.05]], "commit": true})).unwrap();
            eid = r["committed"]["effect"].as_u64().unwrap();
        }
        let eid = LayerId(eid);
        execute(&mut s, "path.edit", &json!({"effect": eid.0, "index": 1})).unwrap();
        execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, 0.6], [0.9, 0.6]]})).unwrap();

        assert_eq!(s.path_cache.as_ref().map(|c| c.shapes.len()), Some(2), "the paths are cached");

        execute(&mut s, "resource.remove", &json!({"name": image})).unwrap();
        execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, 0.65], [0.9, 0.65]]})).unwrap();
        let mask = |s: &Session| format!("{:?}", s.doc.pixels.masks.get(&eid));
        let edited = mask(&s);
        s.path_cache = None;
        s.render_paths(eid).unwrap();

        assert_eq!(edited, mask(&s), "the bottom path paints the mask value as a full repaint does");
    }

    #[test]
    fn failed_edit_releases_cached_path_tiles() {
        let mut session = Session::new_project("t", texturecraft_geom::primitives::sphere(1.0, 12, 6), "builtin:test", None, 128).unwrap();
        let mut image = TileImage::new(64, 64, 1);
        let tile = Arc::new(vec![1u16; texturecraft_texel::TILE_AREA]);
        let retained = Arc::downgrade(&tile);
        image.set_tile(0, 0, Some(tile));
        let snap: Snap = [(None, image)].into();
        session.path_cache = Some(PathCache {
            eid: LayerId(0),
            key: (0, None, Vec::new(), Vec::new()),
            shapes: Vec::new(),
            snaps: vec![Some(snap)],
            tiles: Vec::new(),
            ledger: LedgerShare::default(),
        });

        let result: Result<()> = session.edit("Rejected edit", |_| Err(EngineError::Other("rejected".into())));

        assert!(result.is_err());
        assert!(session.path_cache.is_none());
        assert!(retained.upgrade().is_none(), "the discarded document cannot retain the cache's tile");
    }

    #[test]
    fn sparse_styles_follow_points_through_insertion_deletion_and_clear() {
        let style = PathPointStyle { opacity_scale: 0.25, ..PathPointStyle::default() };
        let mut path = PathState { points: vec![Vec3::ZERO, Vec3::X, Vec3::Y], point_styles: vec![PathPointStyle::default(), style], ..Default::default() };

        assert_eq!(path.insert(1, Vec3::Z), Some(1));
        assert_eq!(path.point_style(1), PathPointStyle::default());
        assert_eq!(path.point_style(2), style);

        path.remove_selected();
        assert_eq!(path.points[1], Vec3::X);
        assert_eq!(path.point_style(1), style);
        assert!(path.selected.is_none());

        path.selected = Some(1);
        path.remove_selected();
        assert!(path.point_styles.is_empty(), "a neutral tail need not be stored");

        path.point_styles.push(style);
        path.push(Vec3::X, true);
        assert_eq!(path.points, vec![Vec3::X]);
        assert!(path.point_styles.is_empty(), "a new coordinate space starts a new path");

        path.point_styles.push(style);
        path.clear();
        assert!(path.points.is_empty());
        assert!(path.point_styles.is_empty());
    }

    #[test]
    fn discarding_an_invalid_saved_point_keeps_later_styles_and_corners_aligned() {
        let style = PathPointStyle { size_scale: 0.5, ..PathPointStyle::default() };
        let shape = PathShape {
            id: None,
            label: None,
            hidden: false,
            points: vec![[0.0, 0.0, 0.0], [f32::NAN, 0.0, 0.0], [0.5, 0.0, 0.0]],
            corners: vec![false, false, true],
            point_styles: vec![PathPointStyle::default(), PathPointStyle::default(), style],
            uv: false,
            closed: false,
            fill: false,
            viewport: [400.0, 400.0],
            paint: json!({}),
        };

        let path = state_of(&shape);
        assert_eq!(path.points, vec![Vec3::ZERO, Vec3::new(0.5, 0.0, 0.0)]);
        assert!(path.is_corner(1));
        assert_eq!(path.point_style(1), style);
    }

    #[test]
    fn an_insertion_remaps_the_group_and_deletion_keeps_surviving_styles_and_corners() {
        let style = PathPointStyle { opacity_scale: 0.25, ..PathPointStyle::default() };
        let mut path = PathState {
            points: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z],
            corners: vec![false, false, true],
            point_styles: vec![PathPointStyle::default(), PathPointStyle::default(), style],
            selected: Some(3),
            group_selection: BTreeSet::from([1, 3]),
            ..Default::default()
        };

        path.insert(1, Vec3::ONE);
        assert_eq!(path.selected, Some(1));
        assert_eq!(path.selected_point_indices().collect::<Vec<_>>(), vec![1, 2, 4]);
        assert_eq!(path.point_style(3), style);

        path.remove_selected();
        assert_eq!(path.points, vec![Vec3::ZERO, Vec3::Y]);
        assert_eq!(path.point_style(1), style);
        assert!(path.is_corner(1));
        assert_eq!(path.selected_point_indices().count(), 0);
    }

    #[test]
    fn point_insertion_and_removal_respect_boundaries() {
        let mut path = PathState { points: vec![Vec3::ZERO, Vec3::X], ..Default::default() };

        assert_eq!(path.insert(2, Vec3::Y), Some(2));
        assert_eq!(path.points, vec![Vec3::ZERO, Vec3::X, Vec3::Y]);
        assert_eq!(path.insert(4, Vec3::Z), None);
        path.closed = true;
        path.selected = Some(usize::MAX);
        path.remove_selected();

        assert_eq!(path.points, vec![Vec3::ZERO, Vec3::X]);
        assert!(!path.closed);
        path.remove_selected();
        path.remove_selected();
        path.remove_selected();

        assert!(path.points.is_empty());
        assert_eq!(path.selected, None);

        // A long path takes more points, 4096 was the old cap
        const LONG_PATH_POINTS: usize = 5000;
        path.points = vec![Vec3::ZERO; LONG_PATH_POINTS];

        assert_eq!(path.insert(LONG_PATH_POINTS, Vec3::X), Some(LONG_PATH_POINTS));
        assert_eq!(path.points.len(), LONG_PATH_POINTS + 1);
    }

    #[test]
    fn changed_tiles_include_mask_and_channel_creation_and_deletion() {
        let effect = LayerId(7);
        let mut before = PixelStore::default();
        let mut image = TileImage::new(192, 128, 1);
        image.tile_mut(0, 0, &[1]).unwrap();
        before.masks.insert(effect, image.clone());
        before.layers.insert((effect, Channel::Roughness), image.clone());
        let mut after = before.clone();
        after.masks.get_mut(&effect).unwrap().set_tile(0, 0, None);
        after.masks.get_mut(&effect).unwrap().tile_mut(2, 1, &[1]).unwrap();
        after.layers.remove(&(effect, Channel::Roughness));
        image.set_tile(0, 0, None);
        image.tile_mut(1, 0, &[1]).unwrap();
        after.layers.insert((effect, Channel::Metallic), image);

        assert_eq!(changed_tiles(&before, &before.clone(), effect), BTreeSet::new());
        assert_eq!(changed_tiles(&before, &after, effect), BTreeSet::from([(0, 0), (1, 0), (2, 1)]));
        assert_eq!(changed_tiles(&before, &after, LayerId(8)), BTreeSet::new());
    }

    #[test]
    fn display_undo_keeps_project_and_painted_draft_intact() {
        let mut session = Session::new_project("t", texturecraft_geom::primitives::plane(1.0, 1), "builtin:test", None, 128).unwrap();
        execute(&mut session, "tool.path", &json!({})).unwrap();
        execute(&mut session, "path.togglePreview", &json!({})).unwrap();
        assert!(!session.tool.path.display.preview);
        assert_eq!(session.undo().unwrap(), NEW_PATH_LABEL);
        assert!(session.tool.path.display.preview);
        assert_eq!(session.redo().unwrap(), NEW_PATH_LABEL);
        assert!(!session.tool.path.display.preview);

        execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]]})).unwrap();
        let painted = session.doc.clone();
        let mut display = session.tool.path.display;
        display.overlay = false;
        display.line_width = 2.5;
        assert!(session.set_path_display(display, true));
        display.line_width = 4.5;
        display.handle_color = Some([160, 0, 200]);
        display.normals = true;
        display.tangents = false;
        display.direction = true;
        assert!(session.set_path_display(display, false), "the remainder of a gesture joins its original checkpoint");
        assert_eq!(session.undo().unwrap(), NEW_PATH_LABEL);
        assert!(session.tool.path.display.overlay);
        assert_eq!(session.tool.path.points.len(), 2);
        assert_eq!(session.redo().unwrap(), NEW_PATH_LABEL);
        assert_eq!(session.tool.path.display, display);
        assert!(session.path_draft.is_some());
        assert_eq!(serde_json::to_value(&session.doc.project).unwrap(), serde_json::to_value(&painted.project).unwrap());
        assert_eq!(format!("{:?}", session.doc.pixels), format!("{:?}", painted.pixels));
        assert!(!serde_json::to_value(&session.tool.path).unwrap().as_object().unwrap().contains_key("display"));
    }

    #[test]
    fn quick_mask_preserves_pending_path_undo_and_redo() {
        let mut session = Session::new_project("t", texturecraft_geom::primitives::plane(1.0, 1), "builtin:test", None, 128).unwrap();
        execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]]})).unwrap();
        session.path_checkpoint();
        session.tool.path.points[0].y = 0.3;
        session.path_live().unwrap();
        for back in [true, false] {
            let curve = session.tool.path.clone();
            let steps = (session.path_steps.0.len(), session.path_steps.1.len());
            let history = (session.history_labels(), session.redo_labels());
            let pixels = session.doc.pixels.clone();
            session.quick_mask.editing = true;
            assert!(if back { session.undo() } else { session.redo() }.is_err());
            assert!(curve.same_curve(&session.tool.path));
            assert_eq!(steps, (session.path_steps.0.len(), session.path_steps.1.len()));
            assert_eq!(history, (session.history_labels(), session.redo_labels()));
            assert_eq!(format!("{:?}", pixels), format!("{:?}", session.doc.pixels));
            session.quick_mask.editing = false;
            if back { session.undo() } else { session.redo() }.unwrap();
        }
    }

    #[test]
    fn point_checkpoints_skip_noops_and_bound_retained_points() {
        let mut session = Session::new_project("t", texturecraft_geom::primitives::plane(1.0, 1), "builtin:test", None, 128).unwrap();
        session.tool.tool = Tool::Path;
        const POINTS: usize = 4096;
        let kept = crate::history_limit::DEFAULT_HISTORY_STEPS as usize;
        session.tool.path.points = vec![Vec3::ZERO; POINTS];
        session.path_checkpoint();

        assert!(!session.path_step_pending(true));
        assert!(!session.step_path(true).unwrap());

        for index in 0..kept + 10 {
            session.path_checkpoint();
            session.tool.path.points[0].x = index as f32 + 1.0;
        }

        assert_eq!(session.path_steps.0.len(), kept);
        assert_eq!(session.path_steps.0.iter().map(|step| step.path.points.len()).sum::<usize>(), kept * POINTS);
        session.path_checkpoint();

        assert!(session.step_path(true).unwrap(), "a no-change checkpoint does not consume an undo");
        assert_eq!(session.tool.path.points[0].x, (kept + 9) as f32);
    }

    #[test]
    fn stored_surface_uses_bounded_viewports_and_skips_uv_paths() {
        let mut session = Session::new_project("t", texturecraft_geom::primitives::sphere(1.0, 24, 12), "builtin:test", None, 128).unwrap();
        execute(&mut session, "tool.path", &json!({"uvPoints": [[0.2, 0.5], [0.8, 0.5]], "commit": true})).unwrap();
        let StackTarget::Effect(effect) = session.target else { panic!("path sublayer") };
        assert!(session.stored_path_surface(effect, 0).is_none());
        let shape = session.paths(effect).unwrap()[0].clone();
        let paint = read_paint(&shape).unwrap();
        let mut shape = shape;
        shape.viewport = [-1.0, f32::MAX];
        assert_eq!(paint_view(&shape, &paint).1, Vec2::new(MIN_PAINT_VIEWPORT_PX, MAX_PAINT_VIEWPORT_PX));

        let points = [Vec3::new(-0.2, 0.0, 1.0), Vec3::new(0.0, 0.2, 1.0), Vec3::new(0.2, 0.0, 1.0)];
        session.camera.yaw = 0.0;
        session.camera.pitch = 0.0;
        let surface = session.path_surface(&points, true, session.camera, Vec2::splat(400.0));
        assert_eq!(surface.len(), 3);
        let first = surface.first().unwrap().first().unwrap().unwrap();
        let last = surface.last().unwrap().last().unwrap().unwrap();
        assert!(first.distance(last) < 1e-5, "the closed curve returns to its starting surface point");
        let off_mesh = session.path_surface(&[Vec3::new(10.0, 0.0, 0.0), Vec3::new(11.0, 0.0, 0.0)], false, session.camera, Vec2::splat(400.0));
        assert!(!off_mesh.is_empty());
        assert!(off_mesh.iter().flatten().all(Option::is_none));
    }

    #[test]
    fn an_all_visible_path_samples_each_segment_on_the_screen_curve() {
        use texturecraft_paint::{pick, spline_segments_with_corners};

        let mut session = Session::new_project("t", texturecraft_geom::primitives::sphere(1.0, 24, 12), "builtin:test", None, 128).unwrap();
        session.camera.set_angles(0.0, 0.0);
        let viewport = Vec2::splat(400.0);
        let screen = [Vec2::new(200.0, 200.0), Vec2::new(150.0, 200.0), Vec2::new(200.0, 150.0)];
        let context = PickCtx { mesh: &session.mesh, bvh: &session.bvh, camera: &session.camera, viewport };
        let points = screen.map(|point| pick(&context, point).unwrap().pos);
        let expected = spline_segments_with_corners(&screen, &[], false, SURFACE_STEP_PX);
        let actual = session.path_surface(&points, false, session.camera, viewport);

        assert_eq!(actual.len(), expected.len());
        for (index, (segment, samples)) in actual.iter().zip(&expected).enumerate() {
            let expected = std::iter::once(&screen[index]).chain(samples);
            assert_eq!(segment.len(), samples.len() + 1);
            for (actual, screen) in segment.iter().zip(expected) {
                let expected = pick(&context, *screen).unwrap().pos;
                assert!(actual.is_some_and(|point| point.distance(expected) < 1e-5), "segment {index} follows the screen curve");
            }
        }
    }

    #[test]
    fn a_panic_while_painting_paths_restores_history_and_tool_state() {
        let mut s = Session::new_project("t", texturecraft_geom::primitives::sphere(1.0, 24, 12), "builtin:test", None, 128).unwrap();
        s.update();
        execute(&mut s, "tool.brush", &json!({"size": 6})).unwrap();
        let r = execute(&mut s, "tool.path", &json!({"uvPoints": [[0.1, 0.2], [0.9, 0.25]], "commit": true})).unwrap();
        let eid = texturecraft_core::LayerId(r["committed"]["effect"].as_u64().unwrap());
        assert!(!s.history_labels().is_empty());
        let labels = s.history_labels();
        let (target, tool) = (s.target, s.tool.tool);

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            s.while_painting_paths(eid, |s| {
                s.edit("nested", |_| Ok(())).unwrap();
                panic!("paint failed");
            })
        }));
        assert!(panicked.is_err());
        assert_eq!(s.history_labels(), labels);
        assert_eq!((s.target, s.tool.tool), (target, tool));
        assert!(!s.painting_paths);
    }
}
