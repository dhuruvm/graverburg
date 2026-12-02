# **Graverburg-2 (V2)** — Long-Term Memory, Ultra-Low VRAM & Maximum-Quality Architecture Blueprint

> [!NOTE]
> **Document Scope & Honesty Boundary**
> **`Graverburg-1` (V1)** is the working 6-crate Rust 2024 implementation already built and verified in [j:\Obscuro](file:///j:/Obscuro) (`graverburg-tokenizer`, `graverburg-data`, `graverburg-arch`, `graverburg-train`, `graverburg-serve`, `graverburg-cli`).
> **`Graverburg-2` (V2)** defined in this document is the **target upgrade roadmap** engineered specifically around three hard constraints:
> 1. **Long-Term Memory:** Infinite-horizon persistence across turns, documents, and sessions.
> 2. **Minimal VRAM Hardware Limitation:** Training and running substantially larger models on **8 GB–24 GB GPUs** (such as an 8 GB RTX 5050 Laptop GPU) while preserving a seamless scale-out path to multi-GPU servers.
> 3. **Maximum Output Quality:** SOTA reasoning, coding accuracy, calibration, and mechanistic auditability per FLOP and per megabyte of VRAM.

---

## 1. V1 → V2 Architectural Delta Overview

| Dimension | **Graverburg-1 (V1 — Current Baseline)** | **Graverburg-2 (V2 — Target Upgrades)** | Primary Impact |
| :--- | :--- | :--- | :--- |
| **Sequence / Context Execution** | Sequential loop `0..S` in `GatedDeltaNet`; materialized matmul in `MlaAttention` (FP32). | **Chunkwise Parallel `#[cube]` DeltaNet Kernel** + **`cubek-attention` FlashMLA** SRAM tiling + **YaRN** dynamic scaling (128k–1M). | Removes V1 short-sequence ceiling; cuts attention HBM traffic quadratically. |
| **Precision & Quantization** | F32 weights, activations, and optimizer states. | **BF16 / FP8** mixed precision compute (`FP32` master copy) + **`cubek-quant` `q4`/`q8`/`fp4`** base weights & quantized KV cache. | **2×–8× smaller VRAM footprint** for weights, activations, and KV cache. |
| **Activation & Optimizer Memory** | Full intermediate activations retained on GPU; optimizer states on GPU. | **Macro-Block Activation Checkpointing** + **Pinned-RAM Optimizer Offload** (via Rust `1.100` `std::alloc::Allocator`) + **QLoRA / ReLoRA**. | Enables training & continual adaptation of **1.5B–4B** models on **8 GB VRAM**. |
| **MoE Dispatch** | Loop over all experts with dense masked multiplication. | **Top-$K$ Token-Permutation Scatter/Gather + Grouped GEMM** + **Hot-GPU / Cold-RAM Expert Streaming**. | Allocates compute & VRAM strictly for active `top_k` experts; decouples total params from GPU VRAM. |
| **Long-Term Memory** | Single-turn `GraverburgState` (`DeltaNet` + `MLA` cache); resets every session. | **4-Tier Memory Hierarchy:** (1) Paged FP8 MLA, (2) Radix-Snapshotted DeltaNet, (3) **Titans / TTT-E2E Fast-Weight Episodic Memory**, (4) **Persistent Disk Vector+SQLite Vault**. | True multi-million-token & cross-session recall with near-constant VRAM. |
| **Post-Training & Quality** | Substring-based `GRPO` demo + basic `Constitution` compliance check. | **Sandboxed Code/Math Verifier RLVR**, **2-Phase Constitutional AI**, **QK-Norm + Z-Loss**, **WSD Curriculum**, **MTP ($D=3$) Speculative Decoding**, **Shadow-Oracle + SAE Gates**. | Frontier reasoning depth, zero training spikes, faster decoding, verified safety. |

---

## 2. Pillar I — 4-Tier Long-Term Memory Architecture

Standard Transformers forget everything outside their KV window and blow up VRAM as sequences grow. **Graverburg-2** replaces monolithic KV caching with a **4-Tier Hierarchical Memory System**:

```mermaid
flowchart TB
    IN["Incoming Token / Turn / Tool Event"] --> T1

    subgraph FastVRAM["On-GPU Bounded VRAM Tiers"]
        T1["Tier 1: Working Recall (25% MLA Layers)\nPaged FP8 Latent KV + YaRN + Sink Tokens"]
        T2["Tier 2: Session Associative State (75% DeltaNet Layers)\nO(1) Recurrent S_t + Radix Prefix Snapshots"]
        T3["Tier 3: Episodic Fast-Weight Adapter (Titans / TTT-E2E)\nSurprise-Gated Low-Rank Memory Updated at Test Time"]
    end

    subgraph ColdPersistent["Zero-VRAM Persistent Host Memory"]
        T4["Tier 4: Graverburg Memory Vault (Disk / NVMe)\nHNSW Vector + BM25 + Episodic Summaries (SQLite/Mmap)"]
    end

    T1 <--> T2
    T2 <--> T3
    T3 <-->|"Async Prefetch & Episodic Consolidation"| T4
```

### 2.1 Tier 1 — Paged & Quantized MLA Working Memory (`25%` of Layers)
- **Compressed + Quantized KV Pages:** `MlaAttention` already projects keys and values into a single latent vector $c_t^{KV}$ plus a shared RoPE key $k_t^R$. V2 quantizes stored $c_t^{KV}$ pages to **FP8 (`E4M3`) / INT8** using blockwise scales, shrinking KV cache VRAM by **~95%+** relative to standard MHA.
- **Virtual-Memory Paging (`PagedMlaAllocator`):** Allocates fixed-size token blocks (e.g., 16 or 32 tokens/block) via a free-block table, eliminating external VRAM fragmentation during multi-turn chats and batched inference.
- **Attention Sinks + Bounded Window Mode:** For extreme 24/7 agent streams on 8 GB GPUs, MLA supports retaining the first 4–16 **Attention Sink** tokens + recent sliding window $W$ (e.g., 4k–16k tokens) while offloading evicted spans into Tiers 3 & 4.

### 2.2 Tier 2 — Chunked Gated DeltaNet + Radix State Snapshots (`75%` of Layers)
- **Constant $O(1)$ Memory Per Sequence:** Regardless of whether a conversation is 500 or 500,000 tokens long, each `GatedDeltaNet` layer stores only its fixed matrix state $S_t \in \mathbb{R}^{H \times d_k \times d_v}$ (e.g., ~2–8 MB total per layer even at 4B scale!).
- **Radix Prefix State Caching:** In multi-turn coding/agent sessions, system prompts, tool schemas, and repo headers repeat on every turn. V2 hashes prefix token blocks with `BLAKE3` and snapshots `(DeltaNetState, MlaPageIds)` in host RAM/disk so recurring prefixes resume with **zero redundant prefill**.

### 2.3 Tier 3 — Surprise-Gated Test-Time Episodic Memory (`Titans / TTT-E2E` Module)
- **Why Static Weights + Sliding Windows Aren't Enough:** Once information falls out of Tier 1 or blurs inside Tier 2's fixed-rank matrix, the model loses fine episodic details unless it can adapt fast weights online.
- **How V2 Implements It Cleanly:** Every macro-block (e.g., on layer $4k+3$) reserves an optional `EpisodicMemoryBlock` holding a compact **fast-weight MLP / LoRA delta** $(\Delta W_A, \Delta W_B)$ initialized to zero per session/project:
  1. **Surprise Signal:** Measure local prediction surprise $s_t = -\log P(x_t \mid x_{<t})$ or hidden reconstruction residual norm.
  2. **Selective Fast Update:** When surprise exceeds threshold $\tau$ (e.g., learning a user's custom API, codebase invariants, or correction), run a **1-step momentum SGD update** on $(\Delta W_A, \Delta W_B)$ with weight decay $\eta$ (acting as adaptive forgetting) so key facts compress directly into fast neural weights.
  3. **Meta-Learned Initialization:** During V2 mid-training, backpropagate through short TTT chunks (TTT-E2E style) so the base model learns *how* to write and read its episodic fast weights cleanly.

### 2.4 Tier 4 — Persistent Cross-Session Memory Vault (`graverburg-memory` Crate)
- **Zero-VRAM Long-Term Recall:** Stores distilled episodic facts, user preferences, verified tool traces, and codebase chunks in an embedded hybrid index (**SQLite/mmap metadata + BM25 lexical + HNSW dense embeddings**).
- **Consolidation Loop:** At session boundaries or when Tier 1/2 saturates, a lightweight background pass summarizes and deduplicates (`BLAKE3` + semantic cosine) key facts into Tier 4 and retrieves relevant memories via structured `<|tool_call|>` / `<|memory_ctx|>` slots on future sessions.

---

## 3. Pillar II — Breaking Hardware & VRAM Limits (8 GB–24 GB GPUs)

To train and run models far larger than raw VRAM, **Graverburg-2** attacks all **four VRAM consumers** simultaneously: **Weights**, **Activations**, **Optimizer States**, and **KV Cache**.

```mermaid
flowchart LR
    subgraph VRAM["8 GB GPU VRAM (Hot Execution Zone)"]
        W["BF16 / Q4 Base Weights\n+ Active LoRA / Shared Experts"]
        ACT["1-Block Checkpointed Activations\n(Recomputed per Macro-Block)"]
        KV["Paged FP8 MLA + O(1) DeltaNet State"]
    end

    subgraph HostRAM["Pinned Host RAM (32-64 GB DMA Pool via Rust 1.100 Allocator)"]
        OPT["FP32 Master Weights + AdamW / Muon States"]
        COLD["Cold Routed MoE Experts (Async Prefetched)"]
        SHARD["Mmap .grvpack Corpus Shards"]
    end

    OPT <-->|"Async Double-Buffered DMA"| W
    COLD <-->|"Prefetch Next Layer's Top-K Experts"| W
    SHARD -->|"Zero-Copy Stream"| ACT
```

### 3.1 Upgrade 1: Native Mixed Precision (`BF16` / `FP8`) + Quantized Training (`Q4` / `FP4`)
- **Problem in V1:** Pure `F32` doubles weight + activation memory (4 bytes/elem) and misses Tensor Core / cooperative-matrix speedups.
- **V2 Upgrade:**
  - **BF16 / FP8 Forward & Backward (`cubek-matmul` + `cubek-quant`):** Run GEMMs in `BF16` (2 bytes) or blockwise `FP8 E4M3/E5M2` (1 byte), keeping reductions, `RMSNorm`, softmax accumulation, and residual sums in `FP32` for stability.
  - **4-Bit Base Weights + QLoRA / ReLoRA Mode (`cubek-quant` `q4` / `fp4`):** Keep frozen pre-trained or base weights quantized to 4-bit (~0.55 bytes/param with block scales) on GPU and train BF16 low-rank adapters + norms + routers. With **ReLoRA**, periodically merge trained LoRA adapters back into master weights, reset adapters, and warm-restart the optimizer—allowing **full-rank effective training of 1B–4B models inside an 8 GB GPU**!

### 3.2 Upgrade 2: Macro-Block Activation Checkpointing (`Rematerialize`)
- **Problem in V1:** Autodiff retains every intermediate tensor across all $L$ layers for backward pass; at 4k–32k context, activations dominate VRAM (`>80%` of memory!).
- **V2 Upgrade:** Wrap each `GraverburgBlock` (or 4-layer macro-block) with **activation checkpointing**: store only the block input tensor $x_l$ during forward pass, drop all internal DeltaNet/MLA/MoE intermediates, and recompute one block's forward graph on-the-fly during backward pass.
- **Result:** Cuts activation VRAM by **~5×–10×** (scaling with 1 block instead of $L$ blocks) for only ~25–33% extra compute.

### 3.3 Upgrade 3: Pinned Host-RAM Optimizer Offload (`Rust 1.100 std::alloc::Allocator`)
- **Why Optimizer States Kill 8 GB GPUs:** Standard `AdamW` stores `m` (FP32) + `v` (FP32) + master weights (FP32) = **12 bytes per trainable parameter** on GPU (`Muon` reduces 2D matrix state to 1 momentum buffer = 4–8 bytes/param, still massive for 1B+ models!).
- **V2 Upgrade (`PinnedHostAllocator`):** Leveraging Rust `1.100.0`'s stabilized `std::alloc::Allocator` trait, V2 introduces a pinned DMA page-locked host pool:
  - GPU computes forward + backward in BF16/FP8 and streams compressed BF16 gradients over PCIe asynchronously per layer (`layer N` backward overlaps with `layer N+1` gradient offload).
  - CPU steps `Muon` / `AdamW` on FP32 master states in system RAM (32–64 GB) using SIMD (`rayon` + `gemm`), then streams updated BF16 weights back for the next step.
  - **Result:** Trainable parameter capacity on an 8 GB GPU jumps by **~4×–6×**!

### 3.4 Upgrade 4: True Token-Permutation MoE + Hot/Cold Expert Offloading
- **Problem in V1:** `FineGrainedMoe::forward` iterates over every routed expert over all tokens via dense masks—so all $N_r$ experts must sit in GPU VRAM and compute scales poorly beyond 16 experts.
- **V2 Upgrade:**
  1. **Permutation Scatter/Gather:** Sort tokens by assigned expert ID on device, run batched/grouped matmuls strictly on each expert's assigned slice (`sum_counts = B * S * top_k`), and scatter-add back.
  2. **Hot-GPU / Cold-RAM Expert Tiering:** Track exponential moving average of expert selection frequency (`router` telemetry): keep always-on **Shared Experts** + top frequently hit experts pinned in GPU VRAM, and keep long-tail cold experts in pinned host RAM, prefetching the next layer's needed cold experts asynchronously while the current layer's attention runs!

### 3.5 Concrete Hardware VRAM Budget Matrix (V1 vs V2 on Consumer & Cloud GPUs)

| Target Model Scale | V1 (F32, No Checkpointing, On-GPU Optim) | **V2 Full-Train (BF16 + Checkpointing + RAM Optim Offload)** | **V2 QLoRA / ReLoRA (Q4 Base + BF16 Adapters + Checkpointing)** | Where It Fits |
| :--- | :--- | :--- | :--- | :--- |
| **125M `Graverburg-2 Nano`** | ~2.4 GB | **~0.6 GB** | **~0.35 GB** | Any 4–8 GB laptop GPU / CPU |
| **500M `Graverburg-2 Micro`** | ~9.5 GB *(OOM on 8 GB)* | **~2.3 GB** *(fits fast on 8 GB)* | **~0.9 GB** | **8 GB RTX 5050 Laptop GPU** |
| **1.5B `Graverburg-2 Lite`** | ~28 GB *(needs 40 GB GPU)* | **~5.8 GB** *(fits on 8 GB w/ batch=1–2)* | **~1.9 GB** | **8 GB Laptop (QLoRA/Offload) or 16 GB GPU** |
| **4B `Graverburg-2 Core`** | ~72 GB *(needs 80 GB+)* | **~13.5 GB** *(fits on 16–24 GB GPU)* | **~3.8 GB** *(trainable on 8 GB!)* | **8 GB (ReLoRA/QLoRA + Offload) / 24 GB RTX 4090 / 80 GB H100** |
| **32B MoE (3B Active)** | ~500+ GB | **~16 GB per GPU** *(4–8× GPUs w/ EP+FSDP)* | **~18 GB** *(inference Q4 single 24 GB GPU)* | **Single 24 GB GPU (Inference) / Multi-GPU Node (Train)** |

> [!TIP]
> **What This Solves for Your RTX 5050 (8 GB):**
> Under V1, anything past ~250M–350M parameters hits the 8 GB wall. Under **V2**, you can train **500M–1.5B models from scratch** on your 8 GB laptop (using BF16 + checkpointing + pinned-RAM optimizer offload) AND run **ReLoRA/QLoRA continual training + 4-bit inference on 4B models** inside the same 8 GB VRAM!

---

## 4. Pillar III — Maximum Output Quality Upgrades

Memory efficiency means nothing if perplexity or reasoning degrades. **Graverburg-2** pairs VRAM compression with quality-maximizing numerical, kernel, and post-training upgrades:

### 4.1 Custom CubeCL `#[cube]` + CubeK Kernels (`graverburg-kernels` Crate)
1. **Chunkwise Parallel `GatedDeltaNet` Kernel (`#[cube]`):**
   - Splits sequences into hardware-friendly chunks (e.g., $C=64$ tokens). Inside each chunk, computes exact parallel intra-chunk WY-representation matrix multiplications on Tensor Cores / cooperative matrices, then propagates inter-chunk state $S_{[c]}$ cleanly—delivering **10×–30× higher training throughput** than sequential token loops while keeping exact mathematical equivalence!
2. **FlashMLA Integration (`cubek-attention` + `cubek-attention-backward`):**
   - Wires Burn's existing pure-Rust `cubek-attention` / `cubek-attention-backward` SRAM-tiled kernels directly into `MlaAttention`, supporting block-diagonal packed-document `cu_seqlens` masks without materializing $[B, H, S, S]$ score matrices!
3. **Fused `cubek-rms-norm`, `cubek-swiglu` & `CUDA` Feature Toggle:**
   - Exposes `--features cuda` (on Linux/CUDA Toolkit environments) alongside `--features wgpu` and `--features flex`, using `CubeK` autotuned kernels on every backend.

### 4.2 Training Stability Upgrades (Zero Loss Spikes at Long Context & Low Precision)
- **QK-RMSNorm in `MlaAttention`:** Applies `RmsNorm` to $q^C$ and $k^C$ before dot-product attention to prevent attention logit growth and softmax collapse during long-context BF16/FP8 runs.
- **Output Logit Soft-Capping + Auxiliary Z-Loss:** Soft-caps final logits (`cap * tanh(logits / cap)`) and adds $10^{-4} \cdot (\log \sum e^{z_i})^2$ z-loss to prevent floating-point drift in FP8/BF16 cross-entropy.
- **2-Stage Gradient Accumulation + Micro-Batching:** Accumulates gradients cleanly across micro-batches in FP32 accumulators so even `batch_size=1` on an 8 GB GPU achieves stable large effective batch sizes (`64k–512k` tokens/step).

### 4.3 Multi-Token Prediction ($D=3$) + Built-In Self-Speculative Decoding
- Train 3 lightweight `MtpHead` steps ($t+2, t+3, t+4$) during pre-training and SFT, densifying gradient supervision for planning multi-token syntax/logic.
- At serving time (`graverburg-serve`), reuse `MtpHead` drafts to verify 3–4 candidate tokens in **one parallel forward pass** (exact lossless rejection sampling—identical output distribution to greedy/nucleus decoding, **1.8×–2.5× higher tok/s**!).

### 4.4 High-Signal Training Curriculum & Real Sandboxed RLVR
1. **3-Phase WSD Data Curriculum (`graverburg-data`):**
   - *Stage A (Warmup + Stable Foundation):* High-diversity deduplicated web + Rust/Python/C++ code + STEM text at 4k–8k context.
   - *Stage B (Long-Context & Episodic Annealing):* YaRN RoPE extension to 32k–128k + repository-level multi-file code + synthetic TTT-E2E memory episodes.
   - *Stage C (Cooldown Decay):* Anneal LR along cosine decay on peak-quality textbooks, formal proofs, and verified tool-use traces.
2. **2-Phase Constitutional AI + Real Sandboxed GRPO / RLVR:**
   - Replace V1's substring matcher in `rlvr.rs` with **real deterministic verifiers**:
     - **Code Sandbox Verifier:** Runs `rustc` / `cargo test` or unit-test harnesses inside isolated temp sandboxes (`reward = compile + test_pass_rate`).
     - **Math/Logic Verifier:** Exact symbolic / AST canonicalization check.
     - **Constitutional Self-Critique (`constitution.toml`):** Generates critique + revision pairs and scores helpfulness/honesty/non-spoofing before GRPO advantage weighting.
   - Train **Adaptive Thinking Budgets** (`<|think_start|>...<|think_end|>`) so easy queries answer immediately while hard multi-step coding/math problems allocate deeper thinking traces.

### 4.5 Automated Quality Gates (`graverburg-eval` Crate)
- **Shadow-Oracle Discrepancy Fingerprinting:** Compare `Q4`/`FP8` quantized inference checkpoints directly against the `BF16`/`FP32` teacher across a deterministic prompt suite, clustering any KL-divergence or formatting regressions before release.
- **SAE Circuit Safety Audit:** Verify via `SparseAutoencoder` + `ProbeHook` that safety/truthfulness latent features fire appropriately and detect deceptive shortcuts before deploying weights.

---

## 5. V2 Workspace Structure & Phased Implementation Roadmap in `j:\Obscuro`

### 5.1 Expanded V2 Crate Map
Building directly onto V1's verified 6-crate foundation:
- **`graverburg-tokenizer`** *(existing)*: Add SIMD pre-tokenization acceleration + 64k–131k production vocab presets.
- **`graverburg-data`** *(existing)*: Add multi-threaded streaming `.grvpack` sharding + curriculum mixture sampler + micro-batch gradient accumulation iterator.
- **`graverburg-kernels`** *(new)*: Pure-Rust `#[cube]` chunkwise `GatedDeltaNet` forward/backward kernel + `cubek-attention` FlashMLA wrapper + `cubek-quant` BF16/FP8/Q4 matmul ops.
- **`graverburg-arch`** *(upgraded)*: Add QK-Norm, logit soft-capping, macro-block activation checkpointing, token-permutation MoE, `EpisodicMemory` (TTT/Titans), and quantized `PagedMlaAllocator`.
- **`graverburg-memory`** *(new)*: Tier-4 persistent SQLite/mmap + HNSW + BM25 episodic vault & async consolidation daemon.
- **`graverburg-train`** *(upgraded)*: Add `PinnedHostAllocator` CPU optimizer offloading, ReLoRA/QLoRA mode, 3-stage WSD curriculum runner, real sandboxed `cargo test`/math GRPO verifiers, and multi-GPU `CollectiveComm` (`burn-shard` + optional `nccl` FFI).
- **`graverburg-eval`** *(new)*: Perplexity, Pass@k code eval, Shadow-Oracle Q4-vs-BF16 drift detector, and SAE circuit audit reports.
- **`graverburg-serve`** *(upgraded)*: Continuous batching scheduler, paged FP8 MLA + Radix DeltaNet prefix snapshotting, and MTP self-speculative decoding across `/v1/messages` and `/v1/chat/completions`.
- **`graverburg-cli`** *(existing)*: Unified entrypoints (`demo`, `tokenize`, `pack`, `train`, `relora`, `rlvr`, `eval`, `audit-sae`, `serve`).

### 5.2 Recommended Implementation Phases (Practical Priority Order)

| Phase | Target Upgrades | Expected Immediate Payoff |
| :--- | :--- | :--- |
| **V2.1 — VRAM Breakthrough** | Macro-block activation checkpointing + BF16/Q4 mixed precision (`cubek-quant`) + gradient accumulation + Pinned-RAM optimizer offload (`std::alloc::Allocator`). | **4×–6× lower VRAM**; train **500M–1.5B** models (and ReLoRA-tune **4B**) locally on your 8 GB RTX 5050 GPU. |
| **V2.2 — Speed & Long-Context Kernels** | Chunkwise `#[cube]` `GatedDeltaNet` kernel + `cubek-attention` FlashMLA + Token-permutation MoE + Hot/Cold expert streaming + `--features cuda`. | **10×+ faster training/prefill**; scales cleanly from 512 tokens to **32k–128k** context. |
| **V2.3 — Infinite Memory & Speculative Serving** | Paged FP8 MLA cache + Radix DeltaNet prefix snapshots + `graverburg-memory` SQLite/HNSW vault + Titans/TTT-E2E episodic adapter + MTP speculative decoding + continuous batching. | Cross-session persistent memory + **2×–3× faster decoding** + high-concurrency serving. |
| **V2.4 — Maximum Quality & Cluster Scale** | QK-Norm + z-loss + 3-stage WSD curriculum + real `cargo test`/math GRPO sandboxes + Shadow-Oracle & SAE gates + optional multi-node NCCL/FSDP collectives. | Production-grade reasoning accuracy, verifiable safety, and cluster scaling up to 32B+ MoE. |
