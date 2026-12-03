# Efficient Research Direction for Graverburg V2

## Executive summary

For a coding and repository-question-answering model on a single 8-GB consumer GPU, the best first research bet is **Verifier-Gated Retrieval Distillation (VGRD)**:

1. Retrieve relevant project evidence.
2. Generate candidate answers and code with a capable teacher.
3. Keep only examples that pass tests, exact checks, or source-evidence validation.
4. Train a small Graverburg student on the accepted examples.
5. Keep changing repository facts in external, source-grounded memory rather than trying to memorize them in model weights.

VGRD is a **proposed combination**, not a claim that the combination is novel or proven. A formal novelty claim would require a dedicated prior-art search. It is a practical hypothesis for improving task quality per student GPU-hour and reducing manual labeling. It may lose if teacher generation is costly or if the goal is broad general intelligence rather than domain-specific correctness.

This report evaluates V1 and the proposed roadmap in [`V2_BLUEPRINT.md`](V2_BLUEPRINT.md).

### Working assumptions

The original request did not specify the target task, GPU, dollar budget, or training-time limit. This report assumes:

- **Task:** code assistance and repository-grounded question answering.
- **Hardware:** one consumer GPU with 8 GB VRAM, as referenced in the V2 blueprint, plus host RAM.
- **Goal:** maximize quality per total resource, including teacher inference, student training, memory retrieval, and evaluation.

If the target is a single A100, CPU-only, or an edge device, the ranking changes. Dollar costs are not estimated because provider and energy prices were not specified.

## What exists in V1 today

- The Nano preset in [`config.rs`](crates/graverburg-arch/src/config.rs) uses a 256-wide, four-layer model with a 512-token maximum sequence length. This is a small architecture preset, not evidence of a frontier-quality pretrained checkpoint.
- The training path uses Muon/AdamW and WSD in [`pretrain.rs`](crates/graverburg-train/src/pretrain.rs) and [`optim.rs`](crates/graverburg-train/src/optim.rs). I found no explicit mixed-precision, QLoRA, activation-checkpointing, or optimizer-offload path in those files.
- [`deltanet.rs`](crates/graverburg-arch/src/deltanet.rs) loops sequentially over sequence positions. [`mla.rs`](crates/graverburg-arch/src/mla.rs) materializes a dense `[batch, heads, query, key]` score tensor.
- [`moe.rs`](crates/graverburg-arch/src/moe.rs) selects top-k experts, but calls each routed expert over the full flattened token batch before gating its output. The current implementation therefore does not obtain the intended top-k expert-compute saving.
- [`rlvr.rs`](crates/graverburg-train/src/rlvr.rs) currently uses substring matching as its task verifier; it is not yet a sandboxed code or exact symbolic verifier.

These are code-level observations, not benchmark results. Before accepting V2's scale and speed targets, measure peak VRAM, throughput, energy, and quality on the actual device and backend.

## Recent primary-source landscape

Evidence labels apply to the empirical claim, not to the general usefulness of an idea:

- **[Established]** The method or algorithmic direction is well-defined and supported by primary research; performance remains workload-dependent.
- **[Reported once, unreplicated]** The cited source reports a result in its own setup. Do not assume it transfers to Graverburg or different hardware.
- **[Speculation]** A proposed design or estimate that still needs testing.

| Area | Primary research and implication |
|---|---|
| **Mixture of Experts (MoE)** | **[Reported once, unreplicated]** [“DeepSeekMoE: Towards Ultimate Expert Specialization in Mixture-of-Experts Language Models,” Damai Dai et al., 2024](https://arxiv.org/abs/2401.06066) studies fine-grained and shared experts. [“Mixtral of Experts,” Albert Q. Jiang et al., 2024](https://arxiv.org/abs/2401.04088) describes 47B total / 13B active parameters. Sparse active compute does not mean inactive experts disappear from weight memory. |
| **LoRA, QLoRA, DoRA** | **[Established method; reported results are setting-specific]** [“QLoRA: Efficient Finetuning of Quantized LLMs,” Tim Dettmers et al., 2023](https://arxiv.org/abs/2305.14314) backpropagates through a *frozen pretrained* 4-bit model into LoRA adapters. It is not a recipe for freezing randomly initialized weights and learning a useful model from scratch. [“DoRA: Weight-Decomposed Low-Rank Adaptation,” Shih-Yang Liu et al., 2024](https://arxiv.org/abs/2402.09353) proposes decomposing weights into magnitude and direction to improve LoRA's learning capacity. |
| **Quantization and FP8** | **[Reported once, unreplicated]** [“AWQ: Activation-aware Weight Quantization for LLM Compression and Acceleration,” Ji Lin et al., 2023](https://arxiv.org/abs/2306.00978) studies weight-only low-bit inference quantization. [“DeepSeek-V3 Technical Report,” DeepSeek-AI et al., 2024](https://arxiv.org/abs/2412.19437) reports FP8 mixed-precision training within a large optimized MoE system. Neither establishes the same kernels or quality on Burn/WGPU or an 8-GB GPU. |
| **Distillation** | **[Reported once, unreplicated]** [“Distilling Step-by-Step!,” Cheng-Yu Hsieh et al., 2023](https://arxiv.org/abs/2305.02301) uses teacher rationales as additional task supervision. [“MiniLLM: On-Policy Distillation of Large Language Models,” Yuxian Gu et al., 2024](https://arxiv.org/abs/2306.08543) studies reverse-KL on-policy distillation for instruction following. These are relevant to small students, but do not guarantee general-purpose capability at tiny scale. |
| **Pruning and sparsity** | **[Reported once, unreplicated]** [“A Simple and Effective Pruning Approach for Large Language Models,” Mingjie Sun et al., 2024](https://arxiv.org/abs/2306.11695) (Wanda) uses weight and activation magnitudes. [“SparseGPT: Massive Language Models Can Be Accurately Pruned in One-Shot,” Elias Frantar and Dan Alistarh, 2023](https://arxiv.org/abs/2301.00774) studies one-shot pruning. Sparse weights do not automatically improve latency unless the target backend has efficient matching sparse kernels. |
| **State-space models and linear sequence models** | **[Reported once, unreplicated]** [“Mamba: Linear-Time Sequence Modeling with Selective State Spaces,” Albert Gu and Tri Dao, 2023](https://arxiv.org/abs/2312.00752) introduces selective state updates and hardware-aware parallel execution. [“Gated Delta Networks: Improving Mamba2 with Delta Rule,” Songlin Yang et al., 2025](https://arxiv.org/abs/2412.06464) reports gains for its gated delta rule and hybrid designs. These motivate Graverburg's hybrid, but do not validate its sequential implementation. |
| **FlashAttention and kernels** | **[Established algorithmic direction; hardware results are setting-specific]** [“FlashAttention-2,” Tri Dao, 2023](https://arxiv.org/abs/2307.08691) reduces attention I/O and avoids materializing the full attention matrix. [“FlashAttention-3: Fast and Accurate Attention with Asynchrony and Low-precision,” Jay Shah et al., 2024](https://arxiv.org/abs/2407.08608) targets Hopper asynchronous hardware and low precision; its headline performance should not be projected onto a consumer GPU or WGPU backend. |
| **Speculative decoding and early exit** | **[Established algorithmic direction; speedups are workload-specific]** [“Fast Inference from Transformers via Speculative Decoding,” Yaniv Leviathan et al., 2023](https://arxiv.org/abs/2211.17192) gives exact-distribution speculative sampling. [“EAGLE: Speculative Sampling Requires Rethinking Feature Uncertainty,” Yuhui Li et al., 2024](https://arxiv.org/abs/2401.15077) predicts features for drafting. [“LayerSkip: Enabling Early Exit Inference and Self-Speculative Decoding,” Mostafa Elhoushi et al., 2024](https://arxiv.org/abs/2404.16710) trains early exits and self-speculation. Gains depend on acceptance rate, draft/verification cost, and model architecture. |
| **Data selection and curriculum** | **[Reported once, unreplicated]** [“DoReMi: Optimizing Data Mixtures Speeds Up Language Model Pretraining,” Sang Michael Xie et al., 2023](https://arxiv.org/abs/2305.10429) uses a small proxy to tune domain mixtures; it reports reaching baseline accuracy with 2.6× fewer steps in its Pile experiment. [“DataComp-LM: In Search of the Next Generation of Training Sets for Language Models,” Jeffrey Li et al., 2024](https://arxiv.org/abs/2406.11794) provides controlled data-curation experiments and emphasizes filtering. The measured gains are specific to their data, models, and evaluations. |
| **Synthetic data** | **[Reported once, unreplicated]** [“TinyStories: How Small Can Language Models Be and Still Speak Coherent English?,” Ronen Eldan and Yuanzhi Li, 2023](https://arxiv.org/abs/2305.07759) studies synthetic data for a narrow story-generation task. It supports task-specific data construction, not the claim that synthetic data alone replaces broad pretraining. |
| **Model merging** | **[Reported once, unreplicated]** [“TIES-Merging: Resolving Interference When Merging Models,” Prateek Yadav et al., 2023](https://arxiv.org/abs/2306.01708) addresses parameter interference when merging task-finetuned models. It is useful only when architectures and parameter coordinates are compatible; it is not a way to combine arbitrary models. |
| **Paged serving and adaptive memory** | **[Reported once, unreplicated]** [“Efficient Memory Management for Large Language Model Serving with PagedAttention,” Woosuk Kwon et al., 2023](https://arxiv.org/abs/2309.06180) targets KV-cache fragmentation and sharing. [“Titans: Learning to Memorize at Test Time,” Ali Behrouz et al., 2025](https://arxiv.org/abs/2501.00663) proposes learned neural long-term memory. Titans is interesting, but riskier to implement and validate than external retrieval. |

## Bottleneck analysis

1. **At V1 Nano size, quality and data are likely the main limits.** The configured model is tiny and the codebase does not establish a strong pretrained base. Faster kernels cannot compensate for limited model capacity, poor data, or lack of useful initialization. This is an engineering inference, not a measured benchmark result.
2. **At 500M–1.5B scale, VRAM and throughput become hard constraints.** BF16 halves weight storage versus FP32, but full-training memory also includes gradients, optimizer states, temporary buffers, and activations. CPU offload moves state and transfer costs; it does not eliminate optimizer work. An allocator trait alone does not provide asynchronous pinned-memory DMA or overlap.
3. **At long context, MLA becomes a memory and compute risk.** The current implementation materializes attention scores. With batch 1, 4 heads, sequence 4096, and FP32 scores, that tensor alone is 256 MiB per MLA layer:

   \[
   1 \cdot 4 \cdot 4096^2 \cdot 4\text{ bytes} = 256\text{ MiB}.
   \]

   Tiling avoids the large materialized matrix, but exact dense attention still has quadratic arithmetic.
4. **MoE is not yet a compute win in this code.** If true dispatch runs 4 of 32 routed experts, routed expert MLP work could approach 12.5% of the all-experts baseline (an 87.5% reduction before routing overhead). V1 currently computes all experts over all tokens. Even a corrected sparse dispatcher still needs a plan for total expert-weight residency.
5. **Inference has different bottlenecks from training.** Large-model token generation can stress weight/KV movement and serial decode. Batching, cache paging, quantization, and speculation may help, but add serving complexity and depend on workload. Measure on the target device.

## Gap analysis: corrections to the V2 blueprint

- **QLoRA and from-scratch training are different regimes.** QLoRA's base is pretrained and frozen. ReLoRA periodically merges low-rank updates to train high-rank models, but the reported scope does not prove the V2 1.5B-on-8GB claim: [“ReLoRA: High-Rank Training Through Low-Rank Updates,” Vladislav Lialin et al., 2023](https://arxiv.org/abs/2307.05695). Do not describe QLoRA as full from-scratch training.
- **MoE sparsity saves compute only with actual sparse dispatch.** Fix and profile V1's dense expert execution before adding hot/cold expert streaming. Quantization reduces resident bytes but does not solve transfer latency or routing imbalance.
- **The DeltaNet paper's parallel algorithm is not V1's token loop.** A chunkwise kernel needs forward and backward correctness tests, reset-boundary tests, and speed/VRAM benchmarks.
- **Kernel speedups are backend-specific.** FlashAttention-3's hardware-specific results do not establish Burn/WGPU/DX12 performance. Prove correctness and end-to-end benefit on the target hardware.
- **Persistent memory is also a reliability feature.** Retrieved facts need provenance, permissions, updates, and deletion. Keep memory external and auditable initially; do not begin with surprise-triggered online fast-weight updates.
- **There is no demonstrated Graverburg quality baseline yet.** The V2 blueprint's resource and speed figures are targets, not results from this repository.

## Candidate techniques

Savings below are conditional engineering estimates, not literature guarantees.

| Candidate | Mechanism and possible savings | Risks and falsification |
|---|---|---|
| **1. Verifier-Gated Retrieval Distillation (selected)** | Retrieve repo evidence; ask a teacher for an answer/code plus evidence; accept examples passing tests, exact checks, or evidence-span validation; prioritize novel, high-uncertainty examples per token; fine-tune a small student and retrieve facts at inference. For a hypothetical 120M student versus a 1.2B model with comparable architecture and token count, student model FLOPs scale roughly 10× lower by parameter ratio. **This is not total-system savings** if teacher generation is expensive. Could reduce human labeling and repeated training on mutable facts; no defensible accuracy/savings percentage exists until tested. | Teacher cost may dominate; tests can miss semantic errors; retrieval leakage can inflate evaluation; narrow synthetic data may overfit. Falsified if verified/selected data does not improve task quality at matched total teacher, student, and retrieval cost. |
| **2. QLoRA/DoRA on a genuinely pretrained base plus RAG** | Frozen 4-bit weights use about 0.5 bytes/parameter before scales, versus 2 bytes/parameter for BF16: about 4× lower *base-weight storage*, not 4× lower total training VRAM. Train adapters only and use retrieval for facts. | Requires compatible pretrained weights and kernels; V1 has no established pretrained checkpoint/import path. Does not reduce activation/KV cost by the same factor. Falsified if adapter tuning degrades task quality or actual peak VRAM/latency does not improve. |
| **3. Chunkwise DeltaNet plus tiled MLA kernels** | Replace V1's sequential recurrent execution with a mathematically equivalent parallel/chunked training path; tile MLA attention to avoid storing \(BHS^2\) scores. Likely most useful for long-context throughput and peak memory; not an expected quality gain by itself. | High Rust/CubeCL engineering and backend risk. Falsified if exact outputs/gradients fail tolerance or end-to-end throughput and peak VRAM do not improve on target hardware. |
| **4. True top-k MoE dispatch plus quantized cold experts** | Implement token permutation/grouped expert GEMM. For configured 4/32 top-k, the theoretical routed-expert FLOP ceiling is about 87.5% less than evaluating all 32 experts. Weight-only 4-bit can reduce cold expert storage. | Routing, gather/scatter, small expert batches, and CPU/GPU transfers can erase gains; all experts may still need storage. Falsified if latency, energy/token, or peak memory fail to improve over a dense small model. |
| **5. LayerSkip/self-speculative serving** | Train early exits or draft/verify tokens to reduce serial decoding. Published work reports gains for specific transformer models/tasks, but there is no justified multiplier for this hybrid. | Recurrent and MLA state must remain consistent through draft rejection; acceptance rate may be poor. Falsified if tokens/sec or energy per accepted token does not improve at equal output distribution/quality. |

## Proposed technique: VGRD

**Goal:** maximize correct, repository-grounded coding assistance from a small model—not imitate frontier general reasoning.

1. **Build a trusted evidence store.** Index project docs, source snippets, and test metadata with stable source identifiers. At query time, retrieve evidence and include it in the prompt. Start with BM25/SQLite or existing project data tools; add dense embeddings only if retrieval evaluation justifies the cost.
2. **Generate targeted tasks.** Create questions from actual API surfaces, code changes, and bug/test scenarios. Ask a capable teacher for a solution, explanation, and evidence references. Treat teacher outputs as candidates, not truth.
3. **Verify and rank.** For code, run tests in an isolated environment; for math, use deterministic exact checks; for factual repository answers, require evidence spans. Rank accepted items by a proposed score:

   \[
   u_i =
   \frac{\text{novelty}_i \cdot \text{uncertainty}_i \cdot \text{verifier}_i}
        {\text{token-cost}_i}.
   \]

   This sampling score is a hypothesis, not a published result.
4. **Distill simply first.** Train on accepted teacher responses with answer-token cross-entropy. Add soft-label KL only if logits are cheaply available and held-out results improve. Keep evidence in the model input so it learns to answer from sources rather than memorize repository facts.
5. **Use adaptive inference.** Easy, high-confidence questions get a short response; low-confidence questions trigger retrieval, more reasoning budget, or a stronger verifier. Keep persistent memory external and source-grounded. Explore learned episodic fast weights only if the simpler approach fails.

## Minimal validation plan

Use the existing Nano configuration first. Do not implement FP8, pinned offload, or custom kernels to test this hypothesis. Build a small coding/repository-QA set from one or two projects. A possible pilot is 1,000–2,000 training prompts and at least 200 held-out tasks, with repository/file-level separation to prevent leakage. Record exact token counts and teacher-generation cost.

Compare four arms with the same student architecture and student training-token budget:

- **A:** cleaned real examples + ordinary supervised fine-tuning.
- **B:** teacher-generated examples, randomly sampled, without verification.
- **C:** teacher examples filtered by tests/evidence.
- **D:** full VGRD: retrieval + verification + novelty/uncertainty-per-token selection.

Run at least three seeds for A and D if the pilot budget allows; otherwise label the result exploratory. Measure:

- Hidden-repository coding pass@1 (tests run on held-out tasks), repository-QA exact/faithful answer score, and a general-text regression check/perplexity.
- Student GPU-hours, teacher-generation tokens/cost, peak VRAM, energy if available, training tokens, wall-clock latency, and retrieval latency.
- Paired bootstrap confidence intervals for task quality. Deduplicate train/eval by exact hash and semantic overlap; freeze the held-out set before generation.

**Proposed decision threshold:** at matched *total* cost, improve held-out coding pass@1 by at least 5 absolute percentage points, or match baseline quality with at least 25% less combined student GPU time plus teacher spend. These are engineering thresholds, not published expectations. If only student cost goes down while teacher cost rises more, the method has not won on the stated objective.

## Recommendation and confidence

1. **Test VGRD first** as the quality-per-resource experiment. For a small from-scratch model, data and verification leverage is more plausible than adding complex kernels before validating quality.
2. Fix genuine top-k expert dispatch only if scaling MoE remains a goal; otherwise a smaller dense model may be more practical on one consumer GPU.
3. Implement BF16/checkpointing and tiled attention only after baseline memory measurements identify them as bottlenecks. Treat 500M–1.5B on 8 GB as a measured milestone, not a promise.
4. Keep QLoRA for adapting a pretrained, compatible base. Do not conflate it with from-scratch training.

**Pareto trade-off:** VGRD spends teacher inference and retrieval/verification engineering to reduce human labeling, improve answer quality per student token, and avoid storing all domain facts in parameters. It is not a route to frontier-general intelligence, and it may lose if the teacher is costly or broad generalization matters more than repository correctness.

**Confidence:** medium that this is the best first experiment under the stated assumptions; high that the code-level V1 bottlenecks described above are present; low that V2's numerical VRAM, speed, and quality targets will hold without target-hardware benchmarks.
