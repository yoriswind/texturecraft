use serde::{Deserialize, Serialize};

/// How the material covers a surface in the viewport and Rendering mode
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SurfaceVisibility {
    pub single_sided: bool,
    pub cutout: bool,
    /// First opacity to keep with a hard edge.
    pub threshold: f32,
    /// Width of the smooth transition around the threshold, in opacity units.
    pub softness: f32,
}

impl Default for SurfaceVisibility {
    fn default() -> Self {
        Self { single_sided: false, cutout: false, threshold: 0.5, softness: 0.0 }
    }
}

impl SurfaceVisibility {
    /// Match material_coverage in coverage.wgsl, including fully transparent and opaque texels.
    pub fn coverage(self, opacity: f32) -> f32 {
        if !self.cutout || opacity <= 0.0 || opacity >= 1.0 {
            return opacity.clamp(0.0, 1.0);
        }
        let midpoint = self.threshold.clamp(0.0, 1.0);
        let width = self.softness.clamp(0.0, 1.0);
        if width == 0.0 {
            return if opacity >= midpoint { 1.0 } else { 0.0 };
        }
        let t = ((opacity - midpoint) / width + 0.5).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}
