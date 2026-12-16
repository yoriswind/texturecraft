/// Brush size and opacity contributed by a path sample, independently of pen pressure.
#[derive(Clone, Copy)]
pub struct DabScales {
    pub size: f32,
    pub opacity: f32,
}

impl DabScales {
    pub const NEUTRAL: Self = Self { size: 1.0, opacity: 1.0 };

    /// Keep a taper's spacing bounded as it approaches a point.
    pub fn spacing_radius(self, radius: f32) -> f32 {
        const MIN_SPACING_SCALE: f32 = 0.05;
        if self.size > 0.0 && self.opacity > 0.0 { radius * self.size.max(MIN_SPACING_SCALE) } else { radius }
    }

    pub fn radius(self, radius: f32) -> f32 {
        // Keep a nonzero geometric stamp extent when its contribution is zero
        if self.size > 0.0 { radius * self.size } else { radius }
    }

    pub fn flow(self, flow: f32) -> f32 {
        if self.size > 0.0 && self.opacity > 0.0 { flow } else { 0.0 }
    }
}
