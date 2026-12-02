use burn::module::Module;
use burn::nn::{Linear, LinearConfig, RmsNorm, RmsNormConfig};
use burn::prelude::*;
use burn::tensor::activation::{sigmoid, silu};

use crate::config::GraverburgConfig;

/// Recurrent O(1) memory state for a single Gated DeltaNet layer.
#[derive(Clone, Debug)]
pub struct DeltaNetState {
    /// Recurrent associative state `[batch, n_heads, d_head, d_head]`
    pub matrix: Tensor<4>,
    /// Previous token hidden projection for causal depthwise shift `[batch, 1, d_model]`
    pub prev_x: Option<Tensor<3>>,
}

/// Gated DeltaNet linear-complexity sequence mixer.
///
/// Combines exponential forgetting (`alpha_t`) with targeted delta-rule updates (`beta_t`):
/// `S_t = alpha_t * S_{t-1} + beta_t * (v_t - alpha_t * S_{t-1} * k_t) * k_t^T`
/// giving O(S) training time and O(1) memory footprint during autoregressive decoding.
#[derive(Module, Debug)]
pub struct GatedDeltaNet {
    pub q_proj: Linear,
    pub k_proj: Linear,
    pub v_proj: Linear,
    pub alpha_proj: Linear,
    pub beta_proj: Linear,
    pub out_gate_proj: Linear,
    pub out_proj: Linear,
    pub head_norm: RmsNorm,
    #[module(skip)]
    pub conv_blend: f32,
    pub n_heads: usize,
    pub d_head: usize,
}

impl GatedDeltaNet {
    pub fn new(cfg: &GraverburgConfig, device: &Device) -> Self {
        let inner = cfg.n_heads * cfg.d_head;
        Self {
            q_proj: LinearConfig::new(cfg.d_model, inner)
                .with_bias(false)
                .init(device),
            k_proj: LinearConfig::new(cfg.d_model, inner)
                .with_bias(false)
                .init(device),
            v_proj: LinearConfig::new(cfg.d_model, inner)
                .with_bias(false)
                .init(device),
            alpha_proj: LinearConfig::new(cfg.d_model, cfg.n_heads)
                .with_bias(true)
                .init(device),
            beta_proj: LinearConfig::new(cfg.d_model, cfg.n_heads)
                .with_bias(true)
                .init(device),
            out_gate_proj: LinearConfig::new(cfg.d_model, inner)
                .with_bias(false)
                .init(device),
            out_proj: LinearConfig::new(inner, cfg.d_model)
                .with_bias(false)
                .init(device),
            head_norm: RmsNormConfig::new(cfg.d_head)
                .with_epsilon(cfg.rms_eps)
                .init(device),
            conv_blend: 0.25,
            n_heads: cfg.n_heads,
            d_head: cfg.d_head,
        }
    }

    pub fn forward(
        &self,
        x: Tensor<3>,
        state: Option<&mut DeltaNetState>,
        doc_ids: Option<&Tensor<2, Int>>,
    ) -> Tensor<3> {
        let [batch, seq_len, d_model] = x.dims();
        let device = x.device();

        // Short causal local mixing (token-shift residual conv)
        let x_shifted = if seq_len > 1 {
            let zeros = state
                .as_ref()
                .and_then(|s| s.prev_x.clone())
                .unwrap_or_else(|| Tensor::zeros([batch, 1, d_model], &device));
            let prev_slice = x.clone().slice([0..batch, 0..seq_len - 1, 0..d_model]);
            Tensor::cat(vec![zeros, prev_slice], 1)
        } else {
            state
                .as_ref()
                .and_then(|s| s.prev_x.clone())
                .unwrap_or_else(|| Tensor::zeros([batch, 1, d_model], &device))
        };

        let blend = self.conv_blend;
        let x_mixed = x.clone() * (1.0 - blend) + x_shifted * blend;

        if let Some(st) = state.as_ref() {
            let _ = st; // handled below after updating matrix
        }

        let q = l2_normalize_last(silu(self.q_proj.forward(x_mixed.clone())).reshape([
            batch,
            seq_len,
            self.n_heads,
            self.d_head,
        ]))
        .swap_dims(1, 2); // [B, H, S, D]

        let k = l2_normalize_last(silu(self.k_proj.forward(x_mixed.clone())).reshape([
            batch,
            seq_len,
            self.n_heads,
            self.d_head,
        ]))
        .swap_dims(1, 2); // [B, H, S, D]

        let v = silu(self.v_proj.forward(x_mixed.clone()))
            .reshape([batch, seq_len, self.n_heads, self.d_head])
            .swap_dims(1, 2); // [B, H, S, D]

        // Bias alpha logits upward (+2.0) so initial decay stays around ~0.88 for long memory.
        let alpha = sigmoid(self.alpha_proj.forward(x_mixed.clone()) + 2.0).swap_dims(1, 2); // [B, H, S]
        let beta = sigmoid(self.beta_proj.forward(x_mixed)).swap_dims(1, 2); // [B, H, S]
        let out_gate = silu(self.out_gate_proj.forward(x.clone()));

        let mut s_mat = state
            .as_ref()
            .map(|st| st.matrix.clone())
            .unwrap_or_else(|| {
                Tensor::zeros([batch, self.n_heads, self.d_head, self.d_head], &device)
            });

        // Precompute document-boundary reset flags if doc_ids is supplied: 0.0 => keep, 1.0 => reset
        let doc_resets = doc_ids.map(|ids| {
            if seq_len <= 1 {
                Tensor::zeros([batch, 1], &device)
            } else {
                let first = Tensor::zeros([batch, 1], &device);
                let cur = ids.clone().slice([0..batch, 1..seq_len]);
                let prev = ids.clone().slice([0..batch, 0..seq_len - 1]);
                let diff = cur.not_equal(prev).float();
                Tensor::cat(vec![first, diff], 1)
            }
        });

        let mut step_outputs = Vec::with_capacity(seq_len);
        for t in 0..seq_len {
            if let Some(ref resets) = doc_resets {
                let r_t = resets
                    .clone()
                    .slice([0..batch, t..t + 1])
                    .reshape([batch, 1, 1, 1]);
                let keep = Tensor::ones([batch, 1, 1, 1], &device) - r_t;
                s_mat = s_mat * keep;
            }

            let q_t = q
                .clone()
                .slice([0..batch, 0..self.n_heads, t..t + 1, 0..self.d_head])
                .reshape([batch, self.n_heads, self.d_head, 1]);
            let k_t = k
                .clone()
                .slice([0..batch, 0..self.n_heads, t..t + 1, 0..self.d_head])
                .reshape([batch, self.n_heads, self.d_head, 1]);
            let v_t = v
                .clone()
                .slice([0..batch, 0..self.n_heads, t..t + 1, 0..self.d_head])
                .reshape([batch, self.n_heads, self.d_head, 1]);

            let a_t = alpha
                .clone()
                .slice([0..batch, 0..self.n_heads, t..t + 1])
                .reshape([batch, self.n_heads, 1, 1]);
            let b_t = beta
                .clone()
                .slice([0..batch, 0..self.n_heads, t..t + 1])
                .reshape([batch, self.n_heads, 1, 1]);

            let s_decayed = s_mat * a_t;
            let v_pred = s_decayed.clone().matmul(k_t.clone());
            let delta = v_t - v_pred;
            s_mat = s_decayed + (delta.matmul(k_t.swap_dims(2, 3))) * b_t;

            let o_t = s_mat
                .clone()
                .matmul(q_t)
                .reshape([batch, self.n_heads, 1, self.d_head]);
            step_outputs.push(o_t);
        }

        if let Some(st) = state {
            st.matrix = s_mat;
            st.prev_x = Some(x.slice([0..batch, seq_len - 1..seq_len, 0..d_model]));
        }

        let stacked = Tensor::cat(step_outputs, 2); // [B, H, S, D]
        let normed = self.head_norm.forward(stacked).swap_dims(1, 2).reshape([
            batch,
            seq_len,
            self.n_heads * self.d_head,
        ]);

        self.out_proj.forward(normed * out_gate)
    }
}

fn l2_normalize_last(t: Tensor<4>) -> Tensor<4> {
    let norm = (t.clone().square().sum_dim(3) + 1e-6).sqrt();
    t / norm
}
