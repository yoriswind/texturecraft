use serde::{Deserialize, Serialize};

/// The two canvases retain their identity when their placement is swapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Canvas {
    ThreeD,
    TwoD,
}

/// Last known native window bounds, in egui points.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanvasBounds {
    pub position: Option<[f32; 2]>,
    pub size: [f32; 2],
}

impl CanvasBounds {
    /// Reject incomplete or non-finite window reports before saving them.
    pub fn valid(self) -> bool {
        self.position.is_none_or(|position| position.into_iter().all(f32::is_finite)) && self.size.into_iter().all(|value| value.is_finite() && value > 0.0)
    }
}

/// Native canvas placement belongs to the UI, while both canvases share the document.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DetachedCanvases {
    #[serde(skip)]
    owner: Option<Canvas>,
    /// Bounds of the current native window, retained while its contents are swapped.
    #[serde(skip)]
    window_bounds: Option<CanvasBounds>,
    #[serde(skip)]
    child_stroke: bool,
    #[serde(default)]
    three_d_bounds: Option<CanvasBounds>,
    #[serde(default)]
    two_d_bounds: Option<CanvasBounds>,
}

impl DetachedCanvases {
    pub fn detached(&self, canvas: Canvas) -> bool {
        self.owner == Some(canvas)
    }

    pub fn set_detached(&mut self, canvas: Canvas, detached: bool) {
        if detached {
            if self.owner.is_none() {
                self.window_bounds = self.bounds(canvas);
            }
            self.owner = Some(canvas);
        } else if self.detached(canvas) {
            self.owner = None;
            self.window_bounds = None;
            self.child_stroke = false;
        }
    }

    pub fn owner(&self) -> Option<Canvas> {
        self.owner
    }

    pub fn swap(&mut self) {
        self.owner = self.owner.map(|canvas| match canvas {
            Canvas::ThreeD => Canvas::TwoD,
            Canvas::TwoD => Canvas::ThreeD,
        });
    }

    pub fn any_detached(&self) -> bool {
        self.owner.is_some()
    }

    pub fn restore_runtime_from(&mut self, previous: &Self) {
        self.owner = previous.owner;
        self.window_bounds = previous.window_bounds;
        self.child_stroke = previous.child_stroke;
    }

    pub fn child_stroke(&self) -> bool {
        self.child_stroke
    }

    pub fn update_child_stroke(&mut self, active_before: bool, active_after: bool) {
        self.child_stroke = active_after && (self.child_stroke || !active_before);
    }

    pub fn window_bounds(&self) -> Option<CanvasBounds> {
        self.window_bounds
    }

    pub fn bounds(&self, canvas: Canvas) -> Option<CanvasBounds> {
        let bounds = match canvas {
            Canvas::ThreeD => self.three_d_bounds,
            Canvas::TwoD => self.two_d_bounds,
        };
        bounds.filter(|bounds| bounds.valid())
    }

    pub fn remember_bounds(&mut self, canvas: Canvas, mut bounds: CanvasBounds) {
        if !bounds.valid() {
            return;
        }
        if bounds.position.is_none() {
            bounds.position = self.bounds(canvas).and_then(|previous| previous.position);
        }
        if self.detached(canvas) {
            self.window_bounds = Some(bounds);
        }
        match canvas {
            Canvas::ThreeD => self.three_d_bounds = Some(bounds),
            Canvas::TwoD => self.two_d_bounds = Some(bounds),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_and_closing_preserve_window_positions() {
        let mut canvases = DetachedCanvases::default();
        let bounds = CanvasBounds { position: Some([-800.0, 20.0]), size: [640.0, 480.0] };
        canvases.set_detached(Canvas::ThreeD, true);
        canvases.set_detached(Canvas::TwoD, true);
        canvases.remember_bounds(Canvas::ThreeD, bounds);
        assert!(!canvases.detached(Canvas::ThreeD));
        canvases.set_detached(Canvas::ThreeD, false);

        assert!(canvases.any_detached());
        assert!(!canvases.detached(Canvas::ThreeD));
        assert!(canvases.detached(Canvas::TwoD));
        assert_eq!(canvases.bounds(Canvas::ThreeD), Some(bounds));
        assert_eq!(canvases.bounds(Canvas::TwoD), None);
        canvases.swap();
        assert_eq!(canvases.owner(), Some(Canvas::ThreeD));
        canvases.swap();
        canvases.set_detached(Canvas::TwoD, false);
        assert!(!canvases.any_detached());
    }

    #[test]
    fn swap_keeps_the_current_window_and_reopen_uses_canvas_bounds() {
        let mut canvases = DetachedCanvases::default();
        let first = CanvasBounds { position: Some([10.0, 20.0]), size: [640.0, 480.0] };
        let second = CanvasBounds { position: None, size: [800.0, 600.0] };
        canvases.remember_bounds(Canvas::TwoD, second);
        canvases.set_detached(Canvas::ThreeD, true);
        canvases.remember_bounds(Canvas::ThreeD, first);

        canvases.swap();
        assert_eq!(canvases.window_bounds(), Some(first));
        canvases.set_detached(Canvas::TwoD, false);
        canvases.set_detached(Canvas::TwoD, true);
        assert_eq!(canvases.window_bounds(), Some(second));
        assert_eq!(canvases.bounds(Canvas::ThreeD), Some(first));
    }

    #[test]
    fn only_a_stroke_started_in_the_child_is_owned_by_it() {
        let mut canvases = DetachedCanvases::default();
        canvases.update_child_stroke(true, true);
        assert!(!canvases.child_stroke());
        canvases.update_child_stroke(false, true);
        assert!(canvases.child_stroke());
        canvases.update_child_stroke(true, false);
        assert!(!canvases.child_stroke());
    }

    #[test]
    fn size_only_reports_preserve_the_canvas_position() {
        let mut canvases = DetachedCanvases::default();
        canvases.set_detached(Canvas::TwoD, true);
        canvases.remember_bounds(Canvas::TwoD, CanvasBounds { position: Some([-800.0, 20.0]), size: [640.0, 480.0] });
        canvases.remember_bounds(Canvas::TwoD, CanvasBounds { position: None, size: [800.0, 600.0] });
        let expected = Some(CanvasBounds { position: Some([-800.0, 20.0]), size: [800.0, 600.0] });
        assert_eq!(canvases.bounds(Canvas::TwoD), expected);
        assert_eq!(canvases.window_bounds(), expected);
        assert_eq!(canvases.bounds(Canvas::ThreeD), None);
    }

    #[test]
    fn invalid_bounds_do_not_replace_a_valid_position() {
        let mut canvases = DetachedCanvases::default();
        let bounds = CanvasBounds { position: Some([0.0, 0.0]), size: [640.0, 480.0] };
        canvases.remember_bounds(Canvas::TwoD, bounds);
        canvases.remember_bounds(Canvas::TwoD, CanvasBounds { position: Some([f32::NAN, 0.0]), ..bounds });
        canvases.remember_bounds(Canvas::TwoD, CanvasBounds { size: [0.0, 480.0], ..bounds });
        assert_eq!(canvases.bounds(Canvas::TwoD), Some(bounds));
    }
}
