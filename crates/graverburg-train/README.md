# `graverburg-train`

Pre-training, alignment, and mechanistic auditing crate for **Graverburg-1**.

- **Optimizer:** Burn-native `Muon` (`AdjustLrFn::MatchRmsAdamW`) on 2D hidden layer matrices paired with `AdamW` (`cautious_weight_decay`) and `WsdScheduler`.
- **Low-VRAM training:** `train_pretrain` supports gradient accumulation; the CLI also exposes Burn's balanced autodiff gradient checkpointing with `--gradient-checkpointing`.
- **Checkpointing:** SafeTensors persistence (`save_checkpoint` / `load_checkpoint`).
- **Alignment & Interpretability:** Declarative `Constitution` scoring (`constitution.toml`), critic-free `GRPO / RLVR` (`run_grpo_rlvr`), and `train_sae_probe`.
