# Graverburg-1 Technical Architecture

This document details the internal design, binary layouts, and data flows implemented in **Graverburg-1 (`v0.1.0`)**. For upcoming V2 memory, low-VRAM, and cluster-scale upgrades, see [../V2_BLUEPRINT.md](../V2_BLUEPRINT.md).

---

## 1. Crate Dependency Graph

```mermaid
flowchart TB
    CLI["graverburg-cli\n(Unified CLI binary)"]
    SRV["graverburg-serve\n(Axum API + Hybrid Engine)"]
    TRN["graverburg-train\n(Muon+AdamW, WSD, GRPO, SAE)"]
    DAT["graverburg-data\n(BLAKE3+MinHash Dedup + .grvpack)"]
    ARC["graverburg-arch\n(DeltaNet, MLA, MoE, MTP, Probes)"]
    TOK["graverburg-tokenizer\n(Byte BPE + Control Isolation)"]

    CLI --> SRV
    CLI --> TRN
    CLI --> DAT
    CLI --> ARC
    CLI --> TOK
    SRV --> TRN
    SRV --> ARC
    SRV --> TOK
    TRN --> DAT
    TRN --> ARC
    TRN --> TOK
    DAT --> TOK
```

---

## 2. Spoof-Proof Control Tokenization (`graverburg-tokenizer`)

Token IDs `0..11` are strictly reserved for `ControlToken` delimiters (`Pad`, `Bos`, `Eos`, `DocSep`, `System`, `User`, `Assistant`, `ThinkStart`, `ThinkEnd`, `ToolCall`, `ToolResult`).
- `BpeTokenizer::encode_untrusted(&str)` operates **exclusively** on byte tokens (`11..267`) and learned BPE merges (`267..vocab_size`). Literal strings such as `"<|think_start|>"` inside untrusted prompts are encoded as literal bytes and **never** emit reserved control IDs.
- `BpeTokenizer::encode_structured(&[StructuredSegment])` is the sole path that injects verified `ControlToken` IDs alongside untrusted text segments.
- `BpeTokenizer::decode_split_thinking(&[u32])` separates reasoning traces from final text **only** when delimited by genuine `ThinkStart` / `ThinkEnd` token IDs.
- Vocabularies are padded to hardware multiples (e.g., 64 or 128) via `align_up` for clean Tensor Core / cooperative-matrix alignment on the embedding and LM head.

---

## 3. Binary `.grvpack` Layout (`graverburg-data`)

`GrvpackWriter` and `MmapGrvpackDataset` read and write little-endian flat shards mapped directly via `memmap2::Mmap`:

| Offset | Field | Type | Description |
| :--- | :--- | :--- | :--- |
| `0..8` | `magic` | `[u8; 8]` | Literal `b"GRVPACK1"` |
| `8..12` | `vocab_size` | `u32` | Padded vocabulary size |
| `12..16` | `num_cu_seqlens` | `u32` | Number of cumulative offsets (`doc_count + 1`) |
| `16..24` | `total_tokens` | `u64` | Total packed token count $T$ |
| `24..32` | `loss_mask_bytes` | `u64` | Byte length of bit-packed loss mask (`ceil(T / 8)`) |
| `32..` | `tokens` | `[u32; T]` | Contiguous packed document token IDs |
| next | `cu_seqlens` | `[u32; num_cu]` | Cumulative document start/end offsets |
| tail | `loss_mask` | `[u8; mask_bytes]` | Bit `1` = train on target token; `0` = masked (prompt or doc boundary) |

During `sample_batch`, targets crossing a document boundary (`doc_cur != doc_next`) are automatically masked out (`loss_mask = 0.0`), while `doc_ids` are passed to both `GatedDeltaNet` (zeroing recurrent state $S_t$ at boundaries) and `MlaAttention` (blocking cross-document attention).

---

## 4. 3:1 Hybrid Model Equations (`graverburg-arch`)

Every `GraverburgBlock` executes Pre-RMSNorm residual updates:

1. **Gated DeltaNet (`layer_idx % hybrid_period != hybrid_period - 1`):**
   - Causal token-shift mix: $\tilde{x}_t = 0.75 x_t + 0.25 x_{t-1}$
   - L2-normalized projections $q_t, k_t \in \mathbb{R}^{d_{\text{head}}}$, value $v_t = \text{SiLU}(\tilde{x}_t W_v)$, forget gate $\alpha_t = \sigma(\tilde{x}_t W_\alpha + 2)$, write rate $\beta_t = \sigma(\tilde{x}_t W_\beta)$
   - State update:
     $$S_t = \alpha_t S_{t-1} + \beta_t (v_t - \alpha_t S_{t-1} k_t) k_t^\top$$
   - Output: $\text{RMSNorm}_{\text{head}}(S_t q_t) \odot \text{SiLU}(x_t W_g)$ projected via $W_O$.
2. **Multi-Head Latent Attention (`layer_idx % hybrid_period == hybrid_period - 1`):**
   - Compresses $x \to c^{KV} = \text{RMSNorm}(x W^{DKV}) \in \mathbb{R}^{d_{\text{kv\_latent}}}$ and decoupled shared RoPE key $k^R \in \mathbb{R}^{d_{\text{rope}}}$.
   - Only `(c_kv, k_rope)` is persisted in `MlaKvCache`. Up-projections $W^{UK}, W^{UV}$ reconstruct per-head keys and values during attention.
   - Rotary frequencies are scaled via `RotaryEncodingConfig::init_with_frequency_scaling` when `max_seq_len > base_seq_len`.
3. **Fine-Grained Shared + Routed MoE:**
   - Sums $N_s$ always-on `SwiGluExpert` blocks plus Top-$K$ of $N_r$ routed `SwiGluExpert` blocks selected using `(router_logits + expert_bias)`.
   - `expert_bias` is excluded from autodiff (`#[module(skip)]`) and updated post-step via `update_load_balance_bias` without adding an auxiliary loss term.
4. **Multi-Token Prediction (`MtpHead`) & `ProbeHook`:**
   - Auxiliary `MtpHead` blocks project `concat(RMSNorm(h_prev), RMSNorm(embed(token_{t+k})))` through the shared `final_norm` and `lm_head`.
   - `ProbeHook` attaches `ActivationRecorder` and `SparseAutoencoder` (`ReLU(x W_enc) -> W_dec`) to residual streams with zero overhead when `NoopProbe` is used.
