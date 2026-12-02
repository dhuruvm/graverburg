# `graverburg-arch`

Core **Graverburg-1** 3:1 Hybrid Transformer architecture implemented on **Burn `0.22.1`**.

- **3× `GatedDeltaNet`:** Linear-complexity sequence mixing with L2-normalized Q/K, causal token-shift mixing, doc-boundary state resets, and $O(1)$ `DeltaNetState`.
- **1× `MlaAttention`:** Multi-Head Latent Attention with low-rank KV compression (`MlaKvCache`), decoupled RoPE, and YaRN frequency scaling.
- **`FineGrainedMoe`:** Always-on shared SwiGLU experts + Top-$K$ routed SwiGLU experts with auxiliary-loss-free bias balancing.
- **`MtpHead` & `ProbeHook`:** Multi-Token Prediction heads plus zero-overhead residual hooks (`ActivationRecorder`, `SparseAutoencoder`).
