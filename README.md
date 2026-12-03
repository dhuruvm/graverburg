<div align="center">
  <img src="assets/graverburg-logo.jpg" alt="Graverburg-1 Logo" width="180" />
  <h1>GRAVERBURG-1</h1>
  <br />

  [![Rust 2024](https://img.shields.io/badge/Rust-2024%20(1.95%2B)-F97316?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
  [![Burn 0.22](https://img.shields.io/badge/Burn-0.22.1-EA580C?style=flat-square)](https://burn.dev/)
  [![License](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-0EA5E9?style=flat-square)](#license)
  [![CI](https://img.shields.io/badge/CI-GitHub%20Actions-10B981?style=flat-square)](.github/workflows/ci.yml)
  [![Status](https://img.shields.io/badge/Stage-Single--Node%20V1%20Ready-F59E0B?style=flat-square)](#project-status--roadmap)

  <p><strong>A pure-Rust, 3:1 Hybrid Generative Transformer pipeline — zero Python runtime, single static binary, unified training &amp; serving.</strong></p>
</div>

---

**Graverburg-1** (`graverburg-rs`) is an open-source, Rust-native AI Transformer workspace built on **Rust 2024 Edition** and **Burn `0.22.1`**. It replaces legacy dense attention stacks and brittle Python-to-C++ export pipelines with a single modular Cargo workspace spanning data deduplication, spoof-proof BPE tokenization, hybrid sequence modeling, Muon+AdamW training, GRPO reasoning RL, mechanistic interpretability probes, and OpenAI/Anthropic-compatible API serving.

---

## Core Architecture

Rather than paying quadratic $O(S^2)$ attention costs at every layer, **Graverburg-1** uses a **3:1 Asymmetric Hybrid Macro-Block**:

```mermaid
flowchart LR
    IN["Token IDs\n(Spoof-Proof Byte BPE)"] --> EMB["Token Embedding\n+ Doc Boundaries"]
    EMB --> L0["Layers 4k+0..4k+2\nGated DeltaNet (O(1) State)\n+ Fine-Grained MoE"]
    L0 --> L3["Layer 4k+3\nMLA Latent Attn + YaRN RoPE\n+ Fine-Grained MoE + ProbeHook"]
    L3 --> NORM["Final RMSNorm\n-> LM Head & MTP Heads"]
    NORM --> SERVE["Graverburg Serve\n/v1/messages & /v1/chat/completions"]
```

### Key Features
- **3:1 `GatedDeltaNet` + `MLA` Sequence Mixing (`graverburg-arch`):** 75% of layers maintain constant $O(1)$ associative state matrices (`DeltaNetState`); 25% use Multi-Head Latent Attention (`MlaKvCache`) with decoupled RoPE and YaRN frequency scaling.
- **Fine-Grained Shared + Routed MoE:** Always-on shared SwiGLU experts combined with Top-$K$ routed SwiGLU experts balanced via auxiliary-loss-free dynamic router biases (`update_load_balance_bias`).
- **Multi-Token Prediction (`MtpHead`) & Mechanistic Interpretability:** Native auxiliary future-token heads alongside zero-overhead `ProbeHook` residual hooks (`NoopProbe`, `ActivationRecorder`) and built-in `SparseAutoencoder` (`SAE`) training.
- **Spoof-Proof Byte-Level BPE (`graverburg-tokenizer`):** Untrusted user text (`encode_untrusted`) can never emit privileged control token IDs (`<|think_start|>`, `<|tool_call|>`, etc.).
- **Zero-Copy Streaming Data Foundry (`graverburg-data`):** BLAKE3 exact + 64-hash MinHash LSH fuzzy deduplication packed into `memmap2` `.grvpack` (`GRVPACK1`) binary shards with `cu_seqlens` document-boundary masking.
- **Muon + AdamW + WSD + GRPO RLVR (`graverburg-train`):** Burn's native `Muon` (`AdjustLrFn::MatchRmsAdamW`) for 2D hidden weight matrices paired with `AdamW` (`cautious_weight_decay`) for norms/embeddings, Warmup-Stable-Decay LR scheduling, SafeTensors checkpointing, declarative [constitution.toml](constitution.toml) scoring, and critic-free GRPO reasoning loops.
- **Dual API Serving (`graverburg-serve`):** Axum + Tokio HTTP server exposing Anthropic-compatible `/v1/messages` + `/v1/messages/count_tokens` and OpenAI-compatible `/v1/chat/completions`.

---

## Workspace Crates

| Crate | Purpose | Documentation |
| :--- | :--- | :--- |
| **`graverburg-tokenizer`** | Rayon-parallel Byte-Level BPE trainer & spoof-proof structured encoder/decoder | [Crate README](crates/graverburg-tokenizer/README.md) |
| **`graverburg-data`** | BLAKE3 + MinHash LSH deduplicator and mmap `.grvpack` packed batch sampler | [Crate README](crates/graverburg-data/README.md) |
| **`graverburg-arch`** | `GraverburgModel`, `GatedDeltaNet`, `MlaAttention`, `FineGrainedMoe`, `MtpHead`, `SparseAutoencoder` | [Crate README](crates/graverburg-arch/README.md) |
| **`graverburg-train`** | `Muon + AdamW` trainer, WSD scheduler, SafeTensors I/O, GRPO/RLVR, Constitution & SAE trainer | [Crate README](crates/graverburg-train/README.md) |
| **`graverburg-serve`** | Hybrid-state generation engine and Axum HTTP API (`/v1/messages`, `/v1/chat/completions`) | [Crate README](crates/graverburg-serve/README.md) |
| **`graverburg-cli`** | Unified `graverburg` CLI (`demo`, `tokenize`, `pack`, `train`, `generate`, `serve`) | [Crate README](crates/graverburg-cli/README.md) |

---

## Quick Start

### Single-Command Installation

**Linux / macOS (shell):**
```sh
curl -fsSL https://raw.githubusercontent.com/dhuruvm/graverburg/main/install.sh | sh
```

**Windows (Winget — after publishing a release tag & submitting [packaging/winget](packaging/winget) to `microsoft/winget-pkgs`):**
```powershell
winget install ObscuroStudio.graverburg
```

**Windows (PowerShell one-liner — works immediately):**
```powershell
irm https://raw.githubusercontent.com/dhuruvm/graverburg/main/install.ps1 | iex
```

**Rust (Cargo):**
```sh
cargo install --git https://github.com/dhuruvm/graverburg.git graverburg-cli --locked
```

### Prerequisites
- **Rust `1.95+`** (Edition `2024`; tested on **Rust `1.100.1`**)
- Optional GPU: Vulkan / DX12 / Metal compatible GPU via Burn's `wgpu` backend (or `--device flex` for pure-Rust CPU execution without a GPU)

### Build, Test & Run the Full 6-Stage Demo

```bash
# Run all unit & integration tests across the 6 crates (use BURN_DEVICE=flex for fast CPU CI)
cargo test --workspace -j 1

# Build the optimized release binary
cargo build --release -p graverburg-cli -j 1

# Run the full 6-stage pipeline demo (Dedup -> BPE/Grvpack -> Muon+AdamW Pretrain -> SafeTensors -> GRPO -> SAE Audit -> Generate)
cargo run --release -p graverburg-cli -j 1 -- --device auto demo --steps 30
```

### Train & Serve on Your Own Corpus

```bash
# 1. Train a Byte-Level BPE tokenizer (one document per line)
graverburg tokenize --input data/corpus.txt --out artifacts/tokenizer.json --vocab-size 8192

# 2. Deduplicate and pack into a zero-copy .grvpack binary shard
graverburg pack --input data/corpus.txt --tokenizer artifacts/tokenizer.json --out artifacts/corpus.grvpack

# 3. Pre-train Graverburg-1 Nano and save SafeTensors checkpoint
graverburg --device auto train --data artifacts/corpus.grvpack --tokenizer artifacts/tokenizer.json --out-dir artifacts/ckpt --steps 500 --batch-size 4 --seq-len 128

# Reduce activation memory and increase effective batch size on constrained GPUs
graverburg --device auto train --data artifacts/corpus.grvpack --tokenizer artifacts/tokenizer.json --out-dir artifacts/ckpt --steps 500 --batch-size 1 --gradient-accumulation-steps 4 --gradient-checkpointing --seq-len 128

# Select the ~515M-parameter research preset (vocab-size 16,384); not frontier quality by itself
graverburg --device wgpu train --data artifacts/corpus.grvpack --tokenizer artifacts/tokenizer.json --out-dir artifacts/ckpt-500m --model-preset half-billion --steps 40 --batch-size 1 --gradient-accumulation-steps 4 --gradient-checkpointing --seq-len 128

# 4. Run text generation locally
graverburg --device auto generate --ckpt artifacts/ckpt --tokenizer artifacts/tokenizer.json --prompt "Explain Graverburg-1" --max-tokens 64

# 5. Start the HTTP API server (Anthropic + OpenAI compatible)
graverburg --device auto serve --ckpt artifacts/ckpt --tokenizer artifacts/tokenizer.json --addr 127.0.0.1:8080
```

See [docs/API_REFERENCE.md](docs/API_REFERENCE.md) for `/v1/messages` and `/v1/chat/completions` curl examples.

---

## Hardware & Backend Support

| Backend Flag (`--device`) | Runtime | OS / Hardware Support | Notes |
| :--- | :--- | :--- | :--- |
| `auto` *(default)* | Burn `Device::default()` | Selects discrete GPU (`wgpu`) first, else CPU | Verified on NVIDIA RTX 5050 Laptop GPU via Vulkan |
| `wgpu` / `vulkan` / `metal` | CubeCL WGPU JIT | Windows, Linux, macOS GPUs | Zero CUDA Toolkit installation required |
| `flex` | Burn Flex | Any CPU (`x86_64` / `aarch64`) | Ideal for deterministic tests and CPU CI |

---

## Project Status & Roadmap

- **Current V1 (`v0.1.0`):** Complete single-device training, alignment, SAE interpretability probing, and API serving pipeline in pure Rust. Suitable for small/specialized domain models (10M–300M parameters), research, and embeddable inference.
- **Upcoming V2 ([V2_BLUEPRINT.md](V2_BLUEPRINT.md)):**
  - **Low-VRAM Upgrades:** Macro-block activation checkpointing, BF16/FP8 mixed precision (`cubek-quant`), pinned host-RAM optimizer offloading (`std::alloc::Allocator`), and QLoRA/ReLoRA 4-bit continual training for 8 GB–24 GB GPUs.
  - **Long-Term Memory:** Chunkwise `#[cube]` `GatedDeltaNet` & `cubek-attention` FlashMLA kernels, Paged FP8 MLA KV cache, Radix prefix snapshots, Titans/TTT-E2E episodic fast weights, and persistent SQLite/HNSW memory (`graverburg-memory`).
  - **Cluster Scale:** Multi-GPU FSDP/TP/EP collectives (`burn-shard` + NCCL/UCX FFI) and continuous batching.

---

## Documentation & Community
- [Technical Architecture Guide](docs/ARCHITECTURE.md)
- [HTTP API Reference](docs/API_REFERENCE.md)
- [Graverburg-2 (V2) Blueprint](V2_BLUEPRINT.md)
- [Contributing Guidelines](CONTRIBUTING.md)
- [Code of Conduct](CODE_OF_CONDUCT.md)
- [Security Policy](SECURITY.md)
- [Changelog](CHANGELOG.md)

## License

Dual-licensed under either of:
- **MIT License** ([LICENSE-MIT](LICENSE-MIT))
- **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE))

at your option.
