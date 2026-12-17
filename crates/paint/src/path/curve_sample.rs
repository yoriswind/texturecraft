/// A position and its parameter along one control-point segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveSample<P> {
    pub position: P,
    pub t: f32,
}
