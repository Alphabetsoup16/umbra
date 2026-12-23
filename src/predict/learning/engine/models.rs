//! Project-local online experts. No storage, identity resolution or client access.
use super::{Features, N, WIDTH};
const HIDDEN: usize = 8;
const OUTPUTS: usize = N + 1;
pub(super) type Distribution = [f32; N];

/// Last output is an independent "change action" head, never a tool label.
pub(super) trait Learner {
    fn predict(&self, x: Features) -> [f32; OUTPUTS];
    fn update(&mut self, x: Features, target: usize);
}

pub(super) fn top<const D: usize>(p: &[f32; D]) -> usize {
    (1..D).fold(0, |i, j| if p[j] > p[i] { j } else { i })
}
pub(super) fn softmax(y: &mut [f32]) {
    let max = y.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.;
    for v in y.iter_mut() {
        *v = (*v - max).exp();
        sum += *v;
    }
    for v in y {
        *v /= sum;
    }
}
fn normalize(mut y: [f32; OUTPUTS]) -> [f32; OUTPUTS] {
    softmax(&mut y[..N]);
    y[N] = 1. / (1. + (-y[N]).exp());
    y
}
fn error(mut y: [f32; OUTPUTS], x: Features, target: usize) -> [f32; OUTPUTS] {
    y[target] -= 1.;
    y[N] -= f32::from(target != x.action());
    y
}
pub(super) fn adjust(w: &mut f32, d: f32) {
    *w = (*w - 0.06 * d).clamp(-4., 4.);
}

#[derive(Default)]
pub(super) struct Linear(pub [[f32; OUTPUTS]; WIDTH]);
impl Learner for Linear {
    fn predict(&self, x: Features) -> [f32; OUTPUTS] {
        normalize(std::array::from_fn(|j| {
            x.0.iter().map(|&i| self.0[i][j]).sum()
        }))
    }
    fn update(&mut self, x: Features, target: usize) {
        let d = error(self.predict(x), x, target);
        for i in x.0 {
            for (w, g) in self.0[i].iter_mut().zip(d) {
                adjust(w, g)
            }
        }
    }
}

pub(super) struct Network {
    pub input: [[f32; HIDDEN]; WIDTH],
    pub output: [[f32; OUTPUTS]; HIDDEN],
}
pub(super) fn seeded_weights(scale: f32) -> impl FnMut() -> f32 {
    let mut seed = 1729u32;
    move || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ((seed >> 16) as f32 / 65536. - 0.5) * scale
    }
}
impl Default for Network {
    fn default() -> Self {
        // Deterministic symmetry breaking makes a chronological replay reproducible.
        let mut draw = seeded_weights(0.7);
        Self {
            input: std::array::from_fn(|_| std::array::from_fn(|_| draw())),
            output: [[0.; OUTPUTS]; HIDDEN],
        }
    }
}
impl Network {
    fn hidden(&self, x: Features) -> [f32; HIDDEN] {
        std::array::from_fn(|j| x.0.iter().map(|&i| self.input[i][j]).sum::<f32>().tanh())
    }
    fn forward(&self, h: &[f32; HIDDEN]) -> [f32; OUTPUTS] {
        normalize(std::array::from_fn(|j| {
            h.iter().zip(&self.output).map(|(v, w)| v * w[j]).sum()
        }))
    }
}
impl Learner for Network {
    fn predict(&self, x: Features) -> [f32; OUTPUTS] {
        self.forward(&self.hidden(x))
    }
    fn update(&mut self, x: Features, target: usize) {
        let h = self.hidden(x);
        let d = error(self.forward(&h), x, target);
        for (j, row) in self.output.iter_mut().enumerate() {
            let grad = (1. - h[j] * h[j]) * row.iter().zip(d).map(|(a, b)| a * b).sum::<f32>();
            for (w, g) in row.iter_mut().zip(d) {
                adjust(w, g * h[j])
            }
            for i in x.0 {
                adjust(&mut self.input[i][j], grad)
            }
        }
    }
}
