use serde::{Deserialize, Serialize};

/// Project-owned controls for the invisible ground receiver in Rendering mode.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GroundSettings {
    pub enabled: bool,
    /// World-unit offsets from the bottom center of the geometry being traced.
    pub position: [f32; 3],
    pub shadow_strength: f32,
    pub reflectivity: [f32; 3],
    pub glossiness: f32,
    pub visible_from_below: bool,
}

impl Default for GroundSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            position: [0.0; 3],
            shadow_strength: 1.0,
            reflectivity: [0.0; 3],
            glossiness: 1.0,
            visible_from_below: false,
        }
    }
}

impl GroundSettings {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}
