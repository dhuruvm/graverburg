use burn::module::Module;
use burn::nn::{
    Linear, LinearConfig, RmsNorm, RmsNormConfig, RotaryEncoding, RotaryEncodingConfig,
};
use burn::prelude::*;
use burn::tensor::activation::softmax;

use crate::config::GraverburgConfig;

/// Compressed KV cache for Multi-Head Latent Attention (MLA).
/// Stores only `(c_kv, k_rope)` instead of full per-head K and V matrices.
#[derive(Clone, Debug)]
pub struct MlaKvCache {
    /// Compressed KV latent vectors `[batch, cached_seq, d_kv_latent]`
    pub c_kv: Tensor<3>,
    /// Decoupled shared RoPE key `[batch, 1, cached_seq, d_rope]`
    pub k_rope: Tensor<4>,
}

/// Multi-Head Latent Attention (MLA) with decoupled YaRN-scaled RoPE.
#[derive(Module, Debug)]
pub struct MlaAttention {
    pub q_nope_proj: Linear,
    pub q_rope_proj: Linear,
    pub kv_down_proj: Linear,
    pub k_rope_proj: Linear,
    pub kv_norm: RmsNorm,
    pub k_up_proj: Linear,
    pub v_up_proj: Linear,
    pub out_proj: Linear,
    pub rope: RotaryEncoding,
    pub n_heads: usize,
    pub d_head: usize,
    pub d_rope: usize,
    pub d_kv_latent: usize,
}

impl MlaAttention {
    pub fn new(cfg: &GraverburgConfig, device: &Device) -> Self {
        let q_nope_dim = cfg.n_heads * cfg.d_head;
        let q_rope_dim = cfg.n_heads * cfg.d_rope;

        let rope_cfg =
            RotaryEncodingConfig::new(cfg.max_seq_len, cfg.d_rope).with_theta(cfg.rope_theta);

        // YaRN-style frequency scaling if max_seq_len > base_seq_len
        let rope = if cfg.max_seq_len > cfg.base_seq_len {
            let scale = (cfg.max_seq_len as f32 / cfg.base_seq_len as f32).max(1.0);
            rope_cfg.init_with_frequency_scaling(move |theta| theta / scale.powf(0.25), device)
        } else {
            rope_cfg.init(device)
        };

        Self {
            q_nope_proj: LinearConfig::new(cfg.d_model, q_nope_dim)
                .with_bias(false)
                .init(device),
            q_rope_proj: LinearConfig::new(cfg.d_model, q_rope_dim)
                .with_bias(false)
                .init(device),
            kv_down_proj: LinearConfig::new(cfg.d_model, cfg.d_kv_latent)
                .with_bias(false)
                .init(device),
            k_rope_proj: LinearConfig::new(cfg.d_model, cfg.d_rope)
                .with_bias(false)
                .init(device),
            kv_norm: RmsNormConfig::new(cfg.d_kv_latent)
                .with_epsilon(cfg.rms_eps)
                .init(device),
            k_up_proj: LinearConfig::new(cfg.d_kv_latent, q_nope_dim)
                .with_bias(false)
                .init(device),
            v_up_proj: LinearConfig::new(cfg.d_kv_latent, q_nope_dim)
                .with_bias(false)
                .init(device),
            out_proj: LinearConfig::new(q_nope_dim, cfg.d_model)
                .with_bias(false)
                .init(device),
            rope,
            n_heads: cfg.n_heads,
            d_head: cfg.d_head,
            d_rope: cfg.d_rope,
            d_kv_latent: cfg.d_kv_latent,
        }
    }

    pub fn forward(
        &self,
        x: Tensor<3>,
        kv_cache: Option<&mut MlaKvCache>,
        doc_ids: Option<&Tensor<2, Int>>,
    ) -> Tensor<3> {
        let [batch, seq_q, _] = x.dims();
        let device = x.device();

        let start_offset = kv_cache.as_ref().map(|c| c.c_kv.dims()[1]).unwrap_or(0);

        let q_nope = self
            .q_nope_proj
            .forward(x.clone())
            .reshape([batch, seq_q, self.n_heads, self.d_head])
            .swap_dims(1, 2); // [B, H, S_q, d_head]

        let q_rope_raw = self
            .q_rope_proj
            .forward(x.clone())
            .reshape([batch, seq_q, self.n_heads, self.d_rope])
            .swap_dims(1, 2); // [B, H, S_q, d_rope]
        let q_rope = self.rope.apply(q_rope_raw, start_offset);

        let c_kv_new = self.kv_norm.forward(self.kv_down_proj.forward(x.clone())); // [B, S_q, d_kv_latent]
        let k_rope_new_raw = self
            .k_rope_proj
            .forward(x)
            .reshape([batch, 1, seq_q, self.d_rope]);
        let k_rope_new = self.rope.apply(k_rope_new_raw, start_offset);

        let (c_kv_all, k_rope_all) = if let Some(cache) = kv_cache {
            let c_kv_cat = Tensor::cat(vec![cache.c_kv.clone(), c_kv_new], 1);
            let k_rope_cat = Tensor::cat(vec![cache.k_rope.clone(), k_rope_new], 2);
            cache.c_kv = c_kv_cat.clone();
            cache.k_rope = k_rope_cat.clone();
            (c_kv_cat, k_rope_cat)
        } else {
            (c_kv_new, k_rope_new)
        };

        let seq_k = c_kv_all.dims()[1];
        let k_nope = self
            .k_up_proj
            .forward(c_kv_all.clone())
            .reshape([batch, seq_k, self.n_heads, self.d_head])
            .swap_dims(1, 2); // [B, H, S_k, d_head]

        let v = self
            .v_up_proj
            .forward(c_kv_all)
            .reshape([batch, seq_k, self.n_heads, self.d_head])
            .swap_dims(1, 2); // [B, H, S_k, d_head]

        let k_rope_expanded = k_rope_all.repeat_dim(1, self.n_heads);

        let q = Tensor::cat(vec![q_nope, q_rope], 3); // [B, H, S_q, d_head + d_rope]
        let k = Tensor::cat(vec![k_nope, k_rope_expanded], 3);

        let scale = ((self.d_head + self.d_rope) as f32).sqrt().recip();
        let mut scores = q.matmul(k.swap_dims(2, 3)) * scale; // [B, H, S_q, S_k]

        // Apply causal mask (and block-diagonal document isolation if training packed docs)
        if seq_q > 1 || doc_ids.is_some() {
            let mask = build_causal_doc_mask(batch, seq_q, seq_k, start_offset, doc_ids, &device);
            scores = scores + mask;
        }

        let attn = softmax(scores, 3);
        let out =
            attn.matmul(v)
                .swap_dims(1, 2)
                .reshape([batch, seq_q, self.n_heads * self.d_head]);

        self.out_proj.forward(out)
    }
}

fn build_causal_doc_mask(
    batch: usize,
    seq_q: usize,
    seq_k: usize,
    start_offset: usize,
    doc_ids: Option<&Tensor<2, Int>>,
    device: &Device,
) -> Tensor<4> {
    let q_pos =
        Tensor::<1, Int>::arange(start_offset as i64..(start_offset + seq_q) as i64, device)
            .reshape([1, 1, seq_q, 1]);
    let k_pos = Tensor::<1, Int>::arange(0..seq_k as i64, device).reshape([1, 1, 1, seq_k]);

    // Allowed where k_pos <= q_pos
    let causal_disallowed = k_pos.greater(q_pos); // [1, 1, S_q, S_k] bool

    let disallowed = if let Some(ids) = doc_ids {
        // When training packed docs, seq_q == seq_k and start_offset == 0.
        let q_docs = ids.clone().reshape([batch, 1, seq_q, 1]);
        let k_docs = ids.clone().reshape([batch, 1, 1, seq_k]);
        let cross_doc = q_docs.not_equal(k_docs); // [B, 1, S_q, S_k]
        let causal_b = causal_disallowed.repeat_dim(0, batch);
        causal_b.bool_or(cross_doc)
    } else {
        causal_disallowed.repeat_dim(0, batch)
    };

    disallowed.float() * (-1.0e9f32)
}
