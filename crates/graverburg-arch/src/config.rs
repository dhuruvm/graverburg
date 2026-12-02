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
