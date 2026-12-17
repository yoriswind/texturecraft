//! Display effect controls. Defaults reproduce the original scalar effects.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VignetteShape {
    #[default]
    Ellipse,
    Rectangle,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct EffectControls {
    pub vignette_enabled: bool,
    /// Distance from the center, in normalized corner distances.
    pub vignette_radius: f32,
    pub vignette_softness: f32,
    pub vignette_shape: VignetteShape,
    pub vignette_color: [f32; 3],
    pub vignette_center: [f32; 2],
    pub sharpen_enabled: bool,
    pub sharpen_size: u32,
    pub grain_enabled: bool,
    pub grain_size: u32,
    pub grain_colored: bool,
}

impl Default for EffectControls {
    fn default() -> Self {
        Self {
            vignette_enabled: true,
            vignette_radius: 1.0,
            vignette_softness: 1.0,
            vignette_shape: VignetteShape::Ellipse,
            vignette_color: [0.0; 3],
            vignette_center: [0.5; 2],
            sharpen_enabled: true,
            sharpen_size: 1,
            grain_enabled: true,
            grain_size: 1,
            grain_colored: false,
        }
    }
}

impl EffectControls {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn bounded(mut self) -> Self {
        self.vignette_radius = self.vignette_radius.clamp(0.01, 2.0);
        self.vignette_softness = self.vignette_softness.clamp(0.0, 1.0);
        self.vignette_color = self.vignette_color.map(|v| v.clamp(0.0, 1.0));
        self.vignette_center = self.vignette_center.map(|v| v.clamp(0.0, 1.0));
        self.sharpen_size = self.sharpen_size.clamp(1, 8);
        self.grain_size = self.grain_size.clamp(1, 8);
        self
    }

    /// Three aligned vectors shared by the viewport and trace resolve uniforms.
    pub fn vectors(self) -> [[f32; 4]; 3] {
        let c = self.bounded();
        [
            [c.vignette_center[0], c.vignette_center[1], c.vignette_radius, c.vignette_softness],
            [c.vignette_color[0], c.vignette_color[1], c.vignette_color[2], (c.vignette_shape == VignetteShape::Rectangle) as u8 as f32],
            [c.sharpen_size as f32, c.grain_size as f32, c.grain_colored as u8 as f32, 0.0],
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::DisplaySettings;

    #[test]
    fn old_display_keeps_legacy_effects_and_new_controls_default() {
        let old: DisplaySettings = serde_json::from_str(r#"{"post_effects":true,"vignette":0.7,"sharpen":0.4,"grain":0.2}"#).unwrap();
        assert_eq!(old.effect_controls, EffectControls::default());
        assert!(serde_json::to_value(&old).unwrap().get("effect_controls").is_none());
        assert!(old.effect_controls.vignette_enabled && old.effect_controls.sharpen_enabled && old.effect_controls.grain_enabled);
        assert_eq!((old.vignette, old.sharpen, old.grain), (0.7, 0.4, 0.2));
    }

    #[test]
    fn controls_round_trip_and_bound_each_parameter() {
        let controls = EffectControls {
            vignette_enabled: false,
            vignette_radius: 9.0,
            vignette_softness: -1.0,
            vignette_shape: VignetteShape::Rectangle,
            vignette_color: [-1.0, 0.5, 2.0],
            vignette_center: [2.0, -1.0],
            sharpen_size: 90,
            grain_size: 0,
            grain_colored: true,
            ..EffectControls::default()
        }
        .bounded();
        assert!(!controls.is_default());
        assert_eq!(controls.vignette_radius, 2.0);
        assert_eq!(controls.vignette_softness, 0.0);
        assert_eq!(controls.vignette_color, [0.0, 0.5, 1.0]);
        assert_eq!(controls.vignette_center, [1.0, 0.0]);
        assert_eq!((controls.sharpen_size, controls.grain_size), (8, 1));
        assert_eq!(serde_json::from_value::<EffectControls>(serde_json::to_value(controls).unwrap()).unwrap(), controls);
    }
}
