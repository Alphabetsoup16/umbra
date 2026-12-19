//! Shared PyTorch GRU inference. Gate order is reset, update, candidate.
//! Sparse input indices encode one active column per categorical feature.
pub(super) fn sigmoid(v: f32) -> f32 {
    1. / (1. + (-v).exp())
}
fn dot<const N: usize>(w: &[f32; N], x: &[f32; N], bias: f32) -> f32 {
    w.iter().zip(x).fold(bias, |sum, (a, b)| sum + a * b)
}
pub(super) struct Network<const N: usize, const I: usize, const O: usize> {
    pub input: &'static [[f32; I]],
    pub hidden: &'static [[f32; N]],
    pub bi: &'static [f32],
    pub bh: &'static [f32],
    pub out: &'static [[f32; N]; O],
    pub bo: &'static [f32; O],
}
impl<const N: usize, const I: usize, const O: usize> Network<N, I, O> {
    pub fn step(&self, h: &mut [f32; N], indices: &[usize]) -> [f32; O] {
        let old = *h;
        let input = |i: usize| {
            indices
                .iter()
                .fold(self.bi[i], |v, &j| v + self.input[i][j])
        };
        let hidden = |i: usize| dot(&self.hidden[i], &old, self.bh[i]);
        for (i, v) in h.iter_mut().enumerate() {
            let r = sigmoid(input(i) + hidden(i));
            let z = sigmoid(input(i + N) + hidden(i + N));
            let n = (input(i + 2 * N) + r * hidden(i + 2 * N)).tanh();
            *v = z * old[i] + (1. - z) * n;
        }
        std::array::from_fn(|i| dot(&self.out[i], h, self.bo[i]))
    }
}
