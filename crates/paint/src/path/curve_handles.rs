/// Optional offsets to the curve's control handles and the incoming segment interpolation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CurveHandles<P> {
    pub incoming: Option<P>,
    pub straight_in: bool,
    pub outgoing: Option<P>,
}
