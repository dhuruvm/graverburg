use burn::module::Module;
use burn::nn::{Linear, LinearConfig};
use burn::prelude::*;
use burn::tensor::activation::relu;

/// Trait for zero-overhead mechanistic interpretability hooks attached to the residual stream.
pub trait ProbeHook {
    fn on_residual(&mut self, _layer_idx: usize, _residual: &Tensor<3>) {}
    fn on_router(&mut self, _layer_idx: usize, _expert_loads: &[f32]) {}
}

/// Zero-cost no-op probe used during normal training and inference.
#[derive(Default, Clone, Copy, Debug)]
pub struct NoopProbe;

impl ProbeHook for NoopProbe {}

/// Diagnostic probe that records per-layer residual L2 norms and MoE expert load distributions.
#[derive(Default, Clone, Debug)]
pub struct ActivationRecorder {
    pub layer_residual_rms: Vec<(usize, f32)>,
    pub layer_expert_loads: Vec<(usize, Vec<f32>)>,
    pub captured_residuals: Vec<(usize, Tensor<3>)>,
    pub capture_tensors: bool,
}

impl ActivationRecorder {
    pub fn new(capture_tensors: bool) -> Self {
        Self {
            capture_tensors,
            ..Default::default()
        }
    }
}

impl ProbeHook for ActivationRecorder {
    fn on_residual(&mut self, layer_idx: usize, residual: &Tensor<3>) {
        let rms = residual.clone().square().mean().sqrt().into_scalar::<f32>();
        self.layer_residual_rms.push((layer_idx, rms));
        if self.capture_tensors {
            self.captured_residuals
                .push((layer_idx, residual.clone().detach()));
        }
    }

    fn on_router(&mut self, layer_idx: usize, expert_loads: &[f32]) {
        self.layer_expert_loads
            .push((layer_idx, expert_loads.to_vec()));
    }
}

/// Native Sparse Autoencoder (SAE) for mechanistic interpretability & circuit auditing.
/// Decomposes polysemantic residual-stream vectors `x in R^d_model` into sparse latents `z in R^d_sae`.
#[derive(Module, Debug)]
pub struct SparseAutoencoder {
    pub encoder: Linear,
    pub decoder: Linear,
    pub l1_coeff: f32,
}

impl SparseAutoencoder {
    pub fn new(d_model: usize, expansion_factor: usize, l1_coeff: f32, device: &Device) -> Self {
        let d_sae = d_model * expansion_factor.max(2);
        Self {
            encoder: LinearConfig::new(d_model, d_sae)
                .with_bias(true)
                .init(device),
            decoder: LinearConfig::new(d_sae, d_model)
                .with_bias(true)
                .init(device),
            l1_coeff,
        }
    }

    /// Returns `(reconstruction, sparse_latents, total_loss, l0_sparsity_fraction)`.
    pub fn forward_loss(&self, x: Tensor<2>) -> (Tensor<2>, Tensor<2>, Tensor<1>, f32) {
        let latents = relu(self.encoder.forward(x.clone()));
        let recon = self.decoder.forward(latents.clone());

        let mse = (recon.clone() - x).square().mean();
        let l1 = latents.clone().abs().mean() * self.l1_coeff;
        let loss = mse.unsqueeze::<1>() + l1.unsqueeze::<1>();

        let active = latents.clone().greater_elem(1e-5).float().mean();
        let l0_frac = active.into_scalar::<f32>();

        (recon, latents, loss, l0_frac)
    }
}
