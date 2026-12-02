pub(crate) fn note(_from: usize, _to: usize) {}
pub(crate) struct Tag;
pub(crate) fn tag() -> Tag { Tag }
pub(crate) fn hit(_at: usize, _len: usize) {}
pub(crate) fn take(_frames: f64) -> Option<()> { None }
pub(crate) fn log(_sample: Option<()>) {}
pub(crate) fn on() -> bool { false }
pub(crate) fn forget(_from: usize, _to: usize) {}
