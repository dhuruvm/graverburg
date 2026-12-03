use burn::config::Config;

/// Model architecture configuration for the Graverburg-1 3:1 Hybrid Transformer family.
#[derive(Config, Debug)]
pub struct GraverburgConfig {
    pub vocab_size: usize,
    pub d_model: usize,
    pub n_layers: usize,
    /// Attention / DeltaNet heads
    pub n_heads: usize,
    /// Per-head key/value dimension for attention & DeltaNet
    pub d_head: usize,
    /// Compressed KV latent dimension for MLA layers (<< n_heads * d_head)
    pub d_kv_latent: usize,
    /// Decoupled RoPE dimension for MLA
    pub d_rope: usize,
    /// Always-on shared SwiGLU experts per layer
    pub n_shared_experts: usize,
    /// Fine-grained routed SwiGLU experts per layer
    pub n_routed_experts: usize,
    /// Active routed experts per token
    pub top_k_experts: usize,
    /// Intermediate hidden dimension of each fine-grained expert
    pub d_expert: usize,
    /// Maximum context length (YaRN frequency scaling applied beyond base_ctx)
    pub max_seq_len: usize,
    /// Base context length before YaRN extension scaling kicks in
    #[config(default = 4096)]
    pub base_seq_len: usize,
    /// RoPE theta base
    #[config(default = 10000.0)]
    pub rope_theta: f32,
    /// Number of future Multi-Token Prediction heads (beyond t+1)
    #[config(default = 1)]
    pub mtp_depth: usize,
    /// Layer macro-cycle period: every `(hybrid_period - 1)` DeltaNet layers followed by 1 MLA layer.
    /// Default 4 => 3:1 Gated DeltaNet : MLA ratio.
    #[config(default = 4)]
    pub hybrid_period: usize,
    /// RMSNorm epsilon
    #[config(default = 1e-5)]
    pub rms_eps: f64,
    /// Aux-loss-free expert bias update rate
    #[config(default = 0.001)]
    pub router_bias_lr: f32,
}

impl GraverburgConfig {
    /// Fast, hardware-friendly configuration for local GPU/CPU training & verification (~2M–15M params).
    pub fn nano(vocab_size: usize) -> Self {
        Self::new(
            vocab_size, 256, // d_model
            4,   // n_layers (3 DeltaNet + 1 MLA)
            4,   // n_heads
            32,  // d_head
            64,  // d_kv_latent (4x compression vs 4*32*2=256)
            32,  // d_rope
            1,   // n_shared_experts
            4,   // n_routed_experts
            2,   // top_k_experts
            192, // d_expert
            512, // max_seq_len
        )
        .with_mtp_depth(1)
    }

    /// Approximately 515M parameters with a 16,384-token vocabulary.
    /// This preset is intended for constrained single-GPU experiments, not frontier-scale training.
    pub fn half_billion(vocab_size: usize) -> Self {
        Self::new(
            vocab_size, 1024, // d_model
            8,    // n_layers
            16,   // n_heads
            64,   // d_head
            256,  // d_kv_latent
            32,   // d_rope
            1,    // n_shared_experts
            6,    // n_routed_experts
            2,    // top_k_experts
            2560, // d_expert
            1024, // max_seq_len
        )
        .with_base_seq_len(512)
        .with_mtp_depth(1)
    }

    /// Estimates trainable model parameters from the current module layout.
    pub fn estimated_parameter_count(&self) -> usize {
        let d = self.d_model;
        let inner = self.n_heads * self.d_head;
        let mut count = 2 * self.vocab_size * d + d;

        for layer_idx in 0..self.n_layers {
            count += 2 * d;
            if self.is_mla_layer(layer_idx) {
                count += 2 * d * inner
                    + d * self.n_heads * self.d_rope
                    + d * self.d_kv_latent
                    + d * self.d_rope
                    + 2 * self.d_kv_latent * inner
                    + self.d_kv_latent;
            } else {
                count += 5 * d * inner + 2 * (d * self.n_heads + self.n_heads) + self.d_head;
            }

            count += (self.n_shared_experts + self.n_routed_experts) * 3 * d * self.d_expert;
            count += d * self.n_routed_experts;
        }

        count + self.mtp_depth * (2 * d + 2 * d * d)
    }

    /// Tiny deterministic test preset for rapid unit tests.
    pub fn micro_test(vocab_size: usize) -> Self {
        Self::new(vocab_size, 64, 4, 2, 16, 16, 16, 1, 4, 2, 48, 128).with_mtp_depth(1)
    }

    /// Workstation / single-node 8-GPU MoE blueprint preset (~3B active / ~32B total scale geometry).
    pub fn core_blueprint(vocab_size: usize) -> Self {
        Self::new(
            vocab_size, 2048, 24, 16, 128, 256, 64, 2, 32, 4, 1024, 131_072,
        )
        .with_mtp_depth(3)
    }

    /// Frontier datacenter cluster MoE blueprint preset.
    pub fn apex_blueprint(vocab_size: usize) -> Self {
        Self::new(
            vocab_size, 5120, 48, 40, 128, 512, 64, 2, 64, 6, 1536, 1_048_576,
        )
        .with_mtp_depth(3)
    }

    pub fn is_mla_layer(&self, layer_idx: usize) -> bool {
        let period = self.hybrid_period.max(1);
        (layer_idx % period) == (period - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::GraverburgConfig;

    #[test]
    fn half_billion_preset_is_near_target_parameter_count() {
        let cfg = GraverburgConfig::half_billion(16_384);
        let params = cfg.estimated_parameter_count();
        assert!(
            (500_000_000..530_000_000).contains(&params),
            "expected approximately 500M parameters, got {params}"
        );
    }
}
