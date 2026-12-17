use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use texturecraft_core::PathPointStyle;
use texturecraft_geom::glam::{Vec2, Vec3};

use super::{PathState, Tool};
use crate::commands::{CommandSpec, bad, boolp, strp};
use crate::tool_cmds::viewport_of;
use crate::{Result, Session, cmd};

/// Original built-in geometry for the Path tool. Discriminants are stable favorite bits.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathPreset {
    TaperedLine = 0,
    Arch = 1,
    Loop = 2,
    Diamond = 3,
}

impl PathPreset {
    pub const ALL: [Self; 4] = [Self::TaperedLine, Self::Arch, Self::Loop, Self::Diamond];

    pub const fn id(self) -> &'static str {
        match self {
            Self::TaperedLine => "taperedLine",
            Self::Arch => "arch",
            Self::Loop => "loop",
            Self::Diamond => "diamond",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::TaperedLine => "Tapered line",
            Self::Arch => "Arch",
            Self::Loop => "Loop",
            Self::Diamond => "Diamond",
        }
    }

    /// Offsets in view axes, from an origin at the center of the shape.
    fn offsets(self) -> &'static [[f32; 2]] {
        match self {
            Self::TaperedLine => &[[-1.0, 0.0], [1.0, 0.0]],
            Self::Arch => &[[-1.0, 0.3], [-0.6, -0.28], [0.0, -0.5], [0.6, -0.28], [1.0, 0.3]],
            Self::Loop => &[[1.0, 0.0], [0.0, -0.72], [-1.0, 0.0], [0.0, 0.72]],
            Self::Diamond => &[[0.0, -0.8], [1.0, 0.0], [0.0, 0.8], [-1.0, 0.0]],
        }
    }

    fn closed(self) -> bool {
        matches!(self, Self::Loop | Self::Diamond)
    }

    fn point_styles(self) -> Vec<PathPointStyle> {
        if self == Self::TaperedLine {
            vec![PathPointStyle::default(), PathPointStyle { size_scale: 0.15, opacity_scale: 0.35, straight_in: true, ..PathPointStyle::default() }]
        } else {
            Vec::new()
        }
    }
}

/// A bounded set of stable preset favorites kept in the normal tool preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PathPresetFavorites(u8);

impl PathPresetFavorites {
    pub fn contains(self, preset: PathPreset) -> bool {
        self.0 & (1 << preset as u8) != 0
    }

    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }

    pub fn set(&mut self, preset: PathPreset, favorite: bool) {
        let bit = 1 << preset as u8;
        if favorite {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "path.applyPreset",
            "Place path preset",
            ["Tools"],
            None,
            "{preset: taperedLine|arch|loop|diamond, at: [x,y] in viewport pixels, viewport?: [w,h] | uvAt: [u,v], replace?: bool} — places centered geometry with the current brush, or replaces the current curve when explicitly requested",
            path_active,
            apply
        ),
        cmd!(
            "path.favoritePreset",
            "Favorite path preset",
            ["Tools"],
            None,
            "{preset: taperedLine|arch|loop|diamond, favorite: bool} — sets a Path preset favorite in the tool preferences",
            path_active,
            favorite
        ),
    ]
}

fn path_active(session: &Session) -> std::result::Result<(), String> {
    if session.tool.tool == Tool::Path && session.tool_usable(Tool::Path) { Ok(()) } else { Err("use the Path tool on a paintable layer or mask".into()) }
}

fn preset_param(params: &Value, command: &str) -> Result<PathPreset> {
    let id = strp(params, "preset").ok_or_else(|| bad(command, "provide a path preset id"))?;
    PathPreset::ALL.into_iter().find(|preset| preset.id() == id).ok_or_else(|| bad(command, "unknown path preset"))
}

fn position(value: &Value, command: &str) -> Result<Vec2> {
    let [x, y] = serde_json::from_value::<[f32; 2]>(value.clone()).map_err(|_| bad(command, "a position must be two finite numbers"))?;
    let position = Vec2::new(x, y);
    if position.is_finite() { Ok(position) } else { Err(bad(command, "a position must be two finite numbers")) }
}

fn apply(session: &mut Session, params: &Value) -> Result<Value> {
    const CMD: &str = "path.applyPreset";
    let preset = preset_param(params, CMD)?;
    let viewport = viewport_of(session, params);
    let (origin, uv) = match (params.get("at"), params.get("uvAt")) {
        (Some(at), None) => (position(at, CMD)?, false),
        (None, Some(at)) => (position(at, CMD)?, true),
        _ => return Err(bad(CMD, "provide either an at or a uvAt position")),
    };
    let current = &session.tool.path;
    let existing = current.editing.is_some() || !current.points.is_empty();
    if existing && boolp(params, "replace") != Some(true) {
        return Err(bad(CMD, "apply or cancel the current path, or request its points to be replaced"));
    }
    if existing && current.uv != uv {
        return Err(bad(CMD, "place the preset in the current path's view"));
    }

    // Resolve the entire shape before changing the existing draft or its undo history.
    let scale = if uv { 0.10 } else { viewport.min_element() * 0.10 };
    let point = |offset: [f32; 2]| {
        let at = origin + Vec2::from_array(offset) * scale;
        if uv {
            (at.cmpge(Vec2::ZERO).all() && at.cmple(Vec2::ONE).all()).then(|| at.extend(0.0))
        } else if at.cmpge(Vec2::ZERO).all() && at.cmple(viewport).all() {
            session.pick(at, viewport).map(|hit| hit.pos)
        } else {
            None
        }
    };
    let points: Vec<Vec3> = preset
        .offsets()
        .iter()
        .copied()
        .map(point)
        .collect::<Option<_>>()
        .ok_or_else(|| bad(CMD, "the entire preset must fit on the visible surface; try a different placement or zoom in"))?;

    let next = PathState {
        points,
        corners: if preset == PathPreset::Diamond { vec![true; preset.offsets().len()] } else { Vec::new() },
        point_styles: preset.point_styles(),
        closed: preset.closed(),
        fill: false,
        uv,
        ..PathState::default()
    };

    let changed = session.edit_live_path_points_in_view(viewport, |session| {
        if session.tool.path.same_curve(&next) {
            return Ok(false);
        }

        session.path_checkpoint();
        let path = &mut session.tool.path;
        path.points = next.points;
        path.corners = next.corners;
        path.point_styles = next.point_styles;
        path.closed = next.closed;
        path.fill = next.fill;
        path.uv = next.uv;
        path.group_deleted = false;
        path.select_only(None);
        Ok(true)
    })?;

    Ok(json!({"preset": preset.id(), "points": session.tool.path.points.len(), "changed": changed}))
}

fn favorite(session: &mut Session, params: &Value) -> Result<Value> {
    const CMD: &str = "path.favoritePreset";
    let preset = preset_param(params, CMD)?;
    let favorite = boolp(params, "favorite").ok_or_else(|| bad(CMD, "favorite must be true or false"))?;
    let mut display = session.tool.path.display;
    display.preset_favorites.set(preset, favorite);
    let changed = session.set_path_display(display, true);
    Ok(json!({"preset": preset.id(), "favorite": favorite, "changed": changed}))
}
