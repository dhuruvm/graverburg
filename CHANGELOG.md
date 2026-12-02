# Changelog

All notable changes to **Graverburg** will be documented in this file.

## [0.1.0] — 2026-12-02 (`Graverburg-1`)
### Added
- **6-crate Rust 2024 workspace** built on Burn `0.22.1` (`flex` CPU + `wgpu` GPU + `autodiff` + `safetensors` + `fusion` + `autotune`).
- **`graverburg-tokenizer`:** Rayon-parallel Byte-Level BPE trainer with spoof-proof `ControlToken` delimiter isolation.
- **`graverburg-data`:** BLAKE3 exact + 64-hash MinHash LSH deduplicator and memory-mapped `.grvpack` (`GRVPACK1`) binary shards with `cu_seqlens` document masking.
- **`graverburg-arch`:** 3:1 hybrid `GatedDeltaNet` + `MlaAttention` (with YaRN RoPE), `FineGrainedMoe` (shared + routed SwiGLU experts + aux-loss-free bias balancing), `MtpHead`, `ProbeHook`, and `SparseAutoencoder`.
- **`graverburg-train`:** Native `Muon` + `AdamW` parameter-group optimization, `WsdScheduler`, SafeTensors checkpointing, declarative `constitution.toml` scorer, critic-free `GRPO / RLVR`, and SAE probe training.
- **`graverburg-serve`:** Stateful hybrid generation engine and Axum HTTP server (`/health`, `/metrics`, `/v1/messages`, `/v1/messages/count_tokens`, `/v1/chat/completions`).
- **`graverburg-cli`:** Unified `graverburg` CLI (`demo`, `tokenize`, `pack`, `train`, `generate`, `serve`).
- **Open-Source Release Scaffolding:** Branded SVG logo/banner, dual MIT/Apache-2.0 licenses, architecture & API docs, `V2_BLUEPRINT.md`, community guides, and GitHub Actions CI.
