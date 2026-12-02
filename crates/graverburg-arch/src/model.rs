use burn::module::Module;
use burn::nn::{Embedding, EmbeddingConfig, Linear, LinearConfig, RmsNorm, RmsNormConfig};
use burn::prelude::*;

use crate::config::GraverburgConfig;
use crate::deltanet::{DeltaNetState, GatedDeltaNet};
use crate::mla::{MlaAttention, MlaKvCache};
use crate::moe::FineGrainedMoe;
use crate::probe::ProbeHook;

/// Per-layer inference state for Graverburg-1:
/// - 75% of layers hold fixed O(1) DeltaNet matrix state
/// - 25% of layers hold compressed MLA latent KV cache
#[derive(Clone, Debug)]
pub enum LayerState {
    DeltaNet(DeltaNetState),
    Mla(MlaKvCache),
}

/// Complete generation state across all layers.
#[derive(Clone, Debug, Default)]
pub struct GraverburgState {
    pub layers: Vec<Option<LayerState>>,
    pub seen_tokens: usize,
}

impl GraverburgState {
    pub fn empty(n_layers: usize) -> Self {
        Self {
            layers: vec![None; n_layers],
            seen_tokens: 0,
        }
    }
}

/// Sequence mixer enum unifying 3:1 Gated DeltaNet and MLA layers.
#[derive(Module, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum SequenceMixer {
    DeltaNet(GatedDeltaNet),
    Mla(MlaAttention),
}

impl SequenceMixer {
    pub fn forward(
        &self,
        x: Tensor<3>,
        layer_state: Option<&mut Option<LayerState>>,
        doc_ids: Option<&Tensor<2, Int>>,
    ) -> Tensor<3> {
        let [batch, _, _] = x.dims();
        let device = x.device();

        match self {
            Self::DeltaNet(dn) => {
                if let Some(slot) = layer_state {
                    if slot.is_none() {
                        *slot = Some(LayerState::DeltaNet(DeltaNetState {
                            matrix: Tensor::zeros(
                                [batch, dn.n_heads, dn.d_head, dn.d_head],
                                &device,
                            ),
                            prev_x: None,
                        }));
                    }
                    match slot.as_mut() {
                        Some(LayerState::DeltaNet(st)) => dn.forward(x, Some(st), doc_ids),
                        _ => unreachable!("mismatched LayerState for DeltaNet"),
                    }
                } else {
                    dn.forward(x, None, doc_ids)
                }
            }
            Self::Mla(mla) => {
                if let Some(slot) = layer_state {
                    match slot.as_mut() {
                        Some(LayerState::Mla(cache)) => mla.forward(x, Some(cache), doc_ids),
                        None => {
                            let mut tmp = MlaKvCache {
                                c_kv: Tensor::zeros([batch, 0, mla.d_kv_latent], &device),
                                k_rope: Tensor::zeros([batch, 1, 0, mla.d_rope], &device),
                            };
                            let out = mla.forward(x, Some(&mut tmp), doc_ids);
                            *slot = Some(LayerState::Mla(tmp));
                            out
                        }
                        _ => unreachable!("mismatched LayerState for MLA"),
                    }
                } else {
                    mla.forward(x, None, doc_ids)
                }
            }
        }
    }
}

/// Single Graverburg-1 hybrid transformer block.
#[derive(Module, Debug)]
pub struct GraverburgBlock {
    pub seq_norm: RmsNorm,
    pub mixer: SequenceMixer,
    pub ffn_norm: RmsNorm,
    pub moe: FineGrainedMoe,
}

impl GraverburgBlock {
    pub fn new(cfg: &GraverburgConfig, layer_idx: usize, device: &Device) -> Self {
        let mixer = if cfg.is_mla_layer(layer_idx) {
            SequenceMixer::Mla(MlaAttention::new(cfg, device))
        } else {
            SequenceMixer::DeltaNet(GatedDeltaNet::new(cfg, device))
        };

        Self {
            seq_norm: RmsNormConfig::new(cfg.d_model)
                .with_epsilon(cfg.rms_eps)
                .init(device),
            mixer,
            ffn_norm: RmsNormConfig::new(cfg.d_model)
                .with_epsilon(cfg.rms_eps)
                .init(device),
            moe: FineGrainedMoe::new(cfg, device),
        }
    }

    pub fn forward<P: ProbeHook>(
        &self,
        x: Tensor<3>,
        layer_state: Option<&mut Option<LayerState>>,
        doc_ids: Option<&Tensor<2, Int>>,
        probe: &mut P,
        layer_idx: usize,
    ) -> (Tensor<3>, Vec<f32>) {
        let h_seq = self
            .mixer
            .forward(self.seq_norm.forward(x.clone()), layer_state, doc_ids);
        let x = x + h_seq;
        probe.on_residual(layer_idx, &x);

        let (h_ffn, telemetry) = self.moe.forward(self.ffn_norm.forward(x.clone()));
        probe.on_router(layer_idx, &telemetry.expert_loads);
        (x + h_ffn, telemetry.expert_loads)
    }
}

/// Lightweight Multi-Token Prediction (MTP) projection module.
/// Combines `RMSNorm(h_prev)` and `RMSNorm(embed(token_{t+k}))` to predict future tokens.
#[derive(Module, Debug)]
pub struct MtpHead {
    pub hidden_norm: RmsNorm,
    pub embed_norm: RmsNorm,
    pub proj: Linear,
}

impl MtpHead {
    pub fn new(d_model: usize, rms_eps: f64, device: &Device) -> Self {
        Self {
            hidden_norm: RmsNormConfig::new(d_model)
                .with_epsilon(rms_eps)
                .init(device),
            embed_norm: RmsNormConfig::new(d_model)
                .with_epsilon(rms_eps)
                .init(device),
            proj: LinearConfig::new(d_model * 2, d_model)
                .with_bias(false)
                .init(device),
        }
    }

    pub fn step(&self, prev_hidden: Tensor<3>, next_embed: Tensor<3>) -> Tensor<3> {
        let h = self.hidden_norm.forward(prev_hidden);
        let e = self.embed_norm.forward(next_embed);
        self.proj.forward(Tensor::cat(vec![h, e], 2))
    }
}

/// Output returned by `GraverburgModel::forward_with_mtp`.
pub struct GraverburgForwardOutput {
    /// Main next-token logits `[batch, seq_len, vocab_size]`
    pub logits: Tensor<3>,
    /// Final normalized hidden states `[batch, seq_len, d_model]`
    pub hidden: Tensor<3>,
    /// Per-layer observed expert loads for aux-loss-free bias balancing
    pub layer_expert_loads: Vec<Vec<f32>>,
}

/// Complete Graverburg-1 Hybrid Generative Transformer.
#[derive(Module, Debug)]
pub struct GraverburgModel {
    pub tok_embed: Embedding,
    pub layers: Vec<GraverburgBlock>,
    pub final_norm: RmsNorm,
    pub lm_head: Linear,
    pub mtp_heads: Vec<MtpHead>,
    pub vocab_size: usize,
    pub d_model: usize,
}

impl GraverburgModel {
    pub fn new(cfg: &GraverburgConfig, device: &Device) -> Self {
        let tok_embed = EmbeddingConfig::new(cfg.vocab_size, cfg.d_model).init(device);
        let mut layers = Vec::with_capacity(cfg.n_layers);
        for idx in 0..cfg.n_layers {
            layers.push(GraverburgBlock::new(cfg, idx, device));
        }
        let final_norm = RmsNormConfig::new(cfg.d_model)
            .with_epsilon(cfg.rms_eps)
            .init(device);
        let lm_head = LinearConfig::new(cfg.d_model, cfg.vocab_size)
            .with_bias(false)
            .init(device);

        let mut mtp_heads = Vec::with_capacity(cfg.mtp_depth);
        for _ in 0..cfg.mtp_depth {
            mtp_heads.push(MtpHead::new(cfg.d_model, cfg.rms_eps, device));
        }

        Self {
            tok_embed,
            layers,
            final_norm,
            lm_head,
            mtp_heads,
            vocab_size: cfg.vocab_size,
            d_model: cfg.d_model,
        }
    }

    pub fn forward<P: ProbeHook>(
        &self,
        input_ids: Tensor<2, Int>,
        mut state: Option<&mut GraverburgState>,
        doc_ids: Option<&Tensor<2, Int>>,
        probe: &mut P,
    ) -> GraverburgForwardOutput {
        let seq_len = input_ids.dims()[1];
        let mut h = self.tok_embed.forward(input_ids);
        let mut layer_expert_loads = Vec::with_capacity(self.layers.len());

        for (idx, block) in self.layers.iter().enumerate() {
            let slot = state.as_deref_mut().and_then(|st| st.layers.get_mut(idx));
            let (next_h, loads) = block.forward(h, slot, doc_ids, probe, idx);
            h = next_h;
            layer_expert_loads.push(loads);
        }

        if let Some(st) = state {
            st.seen_tokens += seq_len;
        }

        let normed = self.final_norm.forward(h);
        let logits = self.lm_head.forward(normed.clone());
        GraverburgForwardOutput {
            logits,
            hidden: normed,
            layer_expert_loads,
        }
    }

    /// Computes Multi-Token Prediction logits for depth index `k` (`0 => t+2`, etc.).
    pub fn forward_mtp_logits(
        &self,
        mtp_idx: usize,
        prev_hidden: Tensor<3>,
        shifted_token_ids: Tensor<2, Int>,
    ) -> Tensor<3> {
        let embed = self.tok_embed.forward(shifted_token_ids);
        let proj = self.mtp_heads[mtp_idx].step(prev_hidden, embed);
        self.lm_head.forward(self.final_norm.forward(proj))
    }

    /// Applies auxiliary-loss-free load-balancing bias updates across all MoE layers.
    pub fn apply_aux_free_balancing(&self, layer_loads: &[Vec<f32>]) {
        for (block, loads) in self.layers.iter().zip(layer_loads.iter()) {
            block.moe.update_load_balance_bias(loads);
        }
    }
}
