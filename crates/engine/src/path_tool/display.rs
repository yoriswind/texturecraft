use serde_json::{Value, json};

use super::{PathPresetFavorites, Tool};
use crate::commands::CommandSpec;
use crate::{Result, Session, cmd};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PathGizmoMode {
    #[default]
    Move,
    Rotate,
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathGizmoSettings {
    pub visible: bool,
    pub mode: PathGizmoMode,
    pub size: f32,
    pub move_step: f32,
    pub turn_step: f32,
    pub scale_step: f32,
}

impl Default for PathGizmoSettings {
    fn default() -> Self {
        Self { visible: false, mode: PathGizmoMode::Move, size: 40.0, move_step: 0.0, turn_step: 0.0, scale_step: 0.0 }
    }
}

impl PathGizmoSettings {
    pub const SIZE_RANGE: std::ops::RangeInclusive<f32> = 20.0..=100.0;
    pub const MOVE_STEP_RANGE: std::ops::RangeInclusive<f32> = 0.0..=10.0;
    pub const TURN_STEP_RANGE: std::ops::RangeInclusive<f32> = 0.0..=180.0;
    pub const SCALE_STEP_RANGE: std::ops::RangeInclusive<f32> = 0.0..=100.0;

    fn is_valid(self) -> bool {
        Self::SIZE_RANGE.contains(&self.size)
            && Self::MOVE_STEP_RANGE.contains(&self.move_step)
            && Self::TURN_STEP_RANGE.contains(&self.turn_step)
            && Self::SCALE_STEP_RANGE.contains(&self.scale_step)
    }
}

/// Session display preferences shared by the active and stored path overlays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathDisplay {
    pub overlay: bool,
    pub preview: bool,
    pub normals: bool,
    pub tangents: bool,
    pub direction: bool,
    pub handle_radius: f32,
    pub line_width: f32,
    pub curve_color: Option<[u8; 3]>,
    pub handle_color: Option<[u8; 3]>,
    pub angle_step: f32,
    pub gizmo: PathGizmoSettings,
    pub preset_favorites: PathPresetFavorites,
}

impl Default for PathDisplay {
    fn default() -> Self {
        Self {
            overlay: true,
            preview: true,
            normals: false,
            tangents: true,
            direction: false,
            handle_radius: 3.0,
            line_width: 1.4,
            curve_color: None,
            handle_color: None,
            angle_step: 15.0,
            gizmo: PathGizmoSettings::default(),
            preset_favorites: PathPresetFavorites::default(),
        }
    }
}

impl PathDisplay {
    pub const ANGLE_STEP_RANGE: std::ops::RangeInclusive<f32> = 1.0..=180.0;
    pub const HANDLE_RADIUS_RANGE: std::ops::RangeInclusive<f32> = 2.0..=10.0;
    pub const LINE_WIDTH_RANGE: std::ops::RangeInclusive<f32> = 0.5..=6.0;
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "path.togglePreview",
        "Toggle next path segment preview",
        ["Tools"],
        Some("Shift+P"),
        "{} — toggles the Path tool's next-segment overlay",
        path_display_available,
        toggle_preview
    )]
}

fn path_display_available(s: &Session) -> std::result::Result<(), String> {
    if s.tool.tool == Tool::Path && !s.quick_mask.editing { Ok(()) } else { Err("use the Path tool outside the quick mask".into()) }
}

fn toggle_preview(s: &mut Session, _: &Value) -> Result<Value> {
    let mut display = s.tool.path.display;
    display.preview = !display.preview;
    s.set_path_display(display, true);
    Ok(json!({"preview": display.preview}))
}

impl Session {
    /// Update the view without changing the stored path, brush or pixels; checkpoint once per gesture.
    pub fn set_path_display(&mut self, display: PathDisplay, checkpoint: bool) -> bool {
        if path_display_available(self).is_err()
            || !PathDisplay::HANDLE_RADIUS_RANGE.contains(&display.handle_radius)
            || !PathDisplay::LINE_WIDTH_RANGE.contains(&display.line_width)
            || !PathDisplay::ANGLE_STEP_RANGE.contains(&display.angle_step)
            || !display.gizmo.is_valid()
            || self.tool.path.display == display
        {
            return false;
        }

        if checkpoint {
            self.path_checkpoint();
        }
        self.tool.path.display = display;
        true
    }
}
