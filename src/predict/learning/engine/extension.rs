//! Compact distributions calibrate the embedded probabilities directly.
pub(super) const HAS_AUXILIARY: bool = false;
use super::prior::Prediction;
pub(super) const KEYS: [&str; 1] = ["compact"];
#[derive(Default)]
pub(super) struct State;
impl State {
    pub(super) fn next(&mut self, _: [usize; 3], p: [f32; 4]) -> [Prediction; KEYS.len()] {
        [Prediction {
            next: p,
            extra: None,
        }]
    }
}

#[test]
fn compact_build_reports_no_unavailable_heads() {
    let mut state = State;
    let p = [0.25; 4];
    let [prediction] = state.next([0, 8, 9], p);
    assert_eq!(prediction.next, p);
    assert!(prediction.extra.is_none());
}
