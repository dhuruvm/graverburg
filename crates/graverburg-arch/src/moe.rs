use burn::module::Module;
use burn::nn::{Linear, LinearConfig};
use burn::prelude::*;
use burn::tensor::activation::{silu, softmax};
use std::sync::{Arc, Mutex};

use crate::config::GraverburgConfig;

/// SwiGLU Expert FFN block: `(silu(x W_gate) * (x W_up)) W_down`.
#[derive(Module, Debug)]
pub struct SwiGluExpert {
    pub gate_proj: Linear,
    pub up_proj: Linear,
    pub down_proj: Linear,
}

impl SwiGluExpert {
    pub fn new(d_model: usize, d_hidden: usize, device: &Device) -> Self {
        Self {
            gate_proj: LinearConfig::new(d_model, d_hidden)
                .with_bias(false)
                .init(device),
            up_proj: LinearConfig::new(d_model, d_hidden)
                .with_bias(false)
                .init(device),
            down_proj: LinearConfig::new(d_hidden, d_model)
                .with_bias(false)
                .init(device),
        }
    }

    pub fn forward(&self, x: Tensor<2>) -> Tensor<2> {
        let gate = silu(self.gate_proj.forward(x.clone()));
        let up = self.up_proj.forward(x);
        self.down_proj.forward(gate * up)
    }
}

/// Statistics returned by MoE routing for aux-loss-free bias balancing & probe monitoring.
#[derive(Clone, Debug)]
pub struct RouterTelemetry {
    pub router_logits: Tensor<3>,
    pub expert_loads: Vec<f32>,
}

/// Fine-grained DeepSeek-style MoE with:
/// - Always-on shared SwiGLU experts
/// - Top-K routed fine-grained SwiGLU experts
/// - Auxiliary-loss-free dynamic bias balancing (`expert_bias` updated outside autodiff)
#[derive(Module, Debug)]
pub struct FineGrainedMoe {
    pub shared_experts: Vec<SwiGluExpert>,
    pub routed_experts: Vec<SwiGluExpert>,
    pub router: Linear,
    /// Non-gradient load-balancing bias added ONLY to top-k selection logits.
    #[module(skip)]
    pub expert_bias: Arc<Mutex<Vec<f32>>>,
    pub top_k: usize,
    pub bias_lr: f32,
}

impl FineGrainedMoe {
    pub fn new(cfg: &GraverburgConfig, device: &Device) -> Self {
        let mut shared_experts = Vec::with_capacity(cfg.n_shared_experts);
        for _ in 0..cfg.n_shared_experts {
            shared_experts.push(SwiGluExpert::new(cfg.d_model, cfg.d_expert, device));
        }

        let mut routed_experts = Vec::with_capacity(cfg.n_routed_experts);
        for _ in 0..cfg.n_routed_experts {
            routed_experts.push(SwiGluExpert::new(cfg.d_model, cfg.d_expert, device));
        }

        let router = LinearConfig::new(cfg.d_model, cfg.n_routed_experts)
            .with_bias(false)
            .init(device);

        Self {
            shared_experts,
            routed_experts,
            router,
            expert_bias: Arc::new(Mutex::new(vec![0.0; cfg.n_routed_experts])),
            top_k: cfg.top_k_experts.min(cfg.n_routed_experts.max(1)),
            bias_lr: cfg.router_bias_lr,
        }
    }

    pub fn forward(&self, x: Tensor<3>) -> (Tensor<3>, RouterTelemetry) {
        let [batch, seq_len, d_model] = x.dims();
        let n_tokens = batch * seq_len;
        let n_experts = self.routed_experts.len();
        let device = x.device();

        let x_flat = x.reshape([n_tokens, d_model]);

        // 1. Always-on shared experts
        let mut acc = Tensor::zeros([n_tokens, d_model], &device);
        for shared in &self.shared_experts {
            acc = acc + shared.forward(x_flat.clone());
        }

        // 2. Routed experts with auxiliary-loss-free bias-based Top-K selection
        let logits = self.router.forward(x_flat.clone()); // [N, E]
        let bias_vec = self.expert_bias.lock().unwrap().clone();
        let bias_tensor =
            Tensor::<1>::from_floats(bias_vec.as_slice(), &device).reshape([1, n_experts]);
        let biased_logits = logits.clone() + bias_tensor;

        // Top-K selection via descending sort indices (works identically across all Burn backends)
        let (_sorted_vals, sorted_idx) = biased_logits.sort_descending_with_indices(1);
        let topk_idx = sorted_idx.slice([0..n_tokens, 0..self.top_k]); // [N, K] Int

        // Gather unbiased logits at selected indices and compute Top-K softmax weights
        let topk_raw_logits = logits.clone().gather(1, topk_idx.clone()); // [N, K]
        let topk_weights = softmax(topk_raw_logits, 1); // [N, K]

        let mut expert_loads = vec![0.0f32; n_experts];

        // Differentiable sparse masked dispatch across fine-grained experts
        for (e_idx, expert) in self.routed_experts.iter().enumerate() {
            let match_mask = topk_idx.clone().equal_elem(e_idx as i64).float(); // [N, K]
            let token_gate = (match_mask.clone() * topk_weights.clone()).sum_dim(1); // [N, 1]
            let load_frac = match_mask.sum().into_scalar::<f32>() / (n_tokens as f32);
            expert_loads[e_idx] = load_frac;

            if load_frac > 0.0 {
                let expert_out = expert.forward(x_flat.clone());
                acc = acc + expert_out * token_gate;
            }
        }

        let out = acc.reshape([batch, seq_len, d_model]);
        let telemetry = RouterTelemetry {
            router_logits: logits.reshape([batch, seq_len, n_experts]),
            expert_loads,
        };
        (out, telemetry)
    }

    /// Auxiliary-loss-free bias update: decreases bias for overloaded experts and boosts underused ones.
    pub fn update_load_balance_bias(&self, observed_loads: &[f32]) {
        if observed_loads.is_empty() || self.routed_experts.is_empty() {
            return;
        }
        let target_load = self.top_k as f32 / self.routed_experts.len() as f32;
        let mut bias = self.expert_bias.lock().unwrap();
        for (b, &load) in bias.iter_mut().zip(observed_loads.iter()) {
            let err = target_load - load;
            if err > 0.005 {
                *b += self.bias_lr;
            } else if err < -0.005 {
                *b -= self.bias_lr;
            }
            *b = b.clamp(-2.0, 2.0);
        }
    }
}
