use anyhow::{Context, Result};
use burn::module::Module;
use burn::optim::{GradientsAccumulator, GradientsParams};
use burn::prelude::*;
use burn::store::{ModuleSnapshot, SafetensorsStore};
use burn::tensor::activation::log_softmax;
use graverburg_arch::{GraverburgConfig, GraverburgModel, NoopProbe};
use graverburg_data::MmapGrvpackDataset;
use rand::SeedableRng;
use std::fs;
use std::path::Path;

use crate::optim::{WsdScheduler, build_muon_adamw_optimizer};

#[derive(Debug, Clone)]
pub struct TrainConfig {
    /// Number of optimizer updates.
    pub steps: usize,
    /// Number of examples per micro-batch.
    pub batch_size: usize,
    /// Number of micro-batches accumulated before each optimizer update.
    pub gradient_accumulation_steps: usize,
    pub seq_len: usize,
    pub base_lr: f64,
    pub warmup_steps: usize,
    pub weight_decay: f32,
    pub grad_clip: f32,
    pub mtp_loss_weight: f32,
    pub seed: u64,
    pub log_every: usize,
}

impl Default for TrainConfig {
    fn default() -> Self {
        Self {
            steps: 60,
            batch_size: 4,
            gradient_accumulation_steps: 1,
            seq_len: 32,
            base_lr: 3e-3,
            warmup_steps: 8,
            weight_decay: 0.01,
            grad_clip: 1.0,
            mtp_loss_weight: 0.2,
            seed: 2026,
            log_every: 10,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TrainMetrics {
    pub initial_loss: f32,
    pub final_loss: f32,
    /// Number of input tokens processed, including all accumulated micro-batches.
    pub tokens_processed: usize,
}

/// Computes masked token cross-entropy loss from logits `[B, S, V]`, targets `[B, S]`, and mask `[B, S]`.
pub fn masked_cross_entropy(
    logits: Tensor<3>,
    targets: Tensor<2, Int>,
    mask: Tensor<2>,
) -> Tensor<1> {
    let [batch, seq_len, vocab] = logits.dims();
    let flat_logits = logits.reshape([batch * seq_len, vocab]);
    let flat_targets = targets.reshape([batch * seq_len, 1]);
    let flat_mask = mask.reshape([batch * seq_len]);

    let lsm = log_softmax(flat_logits, 1);
    let nll = lsm.gather(1, flat_targets).reshape([batch * seq_len]).neg();

    let masked_nll = nll * flat_mask.clone();
    let denom = flat_mask.sum().clamp_min(1.0);
    masked_nll.sum().unsqueeze::<1>() / denom.unsqueeze::<1>()
}

/// Trains `GraverburgModel` on a memory-mapped `.grvpack` dataset using:
/// - Document-isolated packed attention & DeltaNet resets
/// - Multi-Token Prediction (MTP) auxiliary supervision
/// - Hybrid Muon (2D hidden matrices) + AdamW optimizer + WSD LR schedule
/// - Auxiliary-loss-free MoE load-balance bias updates
pub fn train_pretrain(
    mut model: GraverburgModel,
    dataset: &MmapGrvpackDataset,
    cfg: &TrainConfig,
    device: &Device,
) -> Result<(GraverburgModel, TrainMetrics)> {
    anyhow::ensure!(
        cfg.gradient_accumulation_steps > 0,
        "gradient_accumulation_steps must be at least 1"
    );

    let mut optim = build_muon_adamw_optimizer(cfg.weight_decay, cfg.grad_clip);
    let sched = WsdScheduler::new(cfg.base_lr, cfg.warmup_steps, cfg.steps);
    let mut rng = rand::rngs::StdRng::seed_from_u64(cfg.seed);
    let mut probe = NoopProbe;

    let mut initial_loss = 0.0f32;
    let mut final_loss = 0.0f32;
    let mut tokens_processed = 0usize;

    for step in 0..cfg.steps {
        let mut accumulated_grads = GradientsAccumulator::<GraverburgModel>::new();
        let mut accumulated_loss = 0.0f32;
        let mut accumulated_expert_loads: Option<Vec<Vec<f32>>> = None;

        for _ in 0..cfg.gradient_accumulation_steps {
            let batch = dataset.sample_batch(cfg.batch_size, cfg.seq_len, &mut rng)?;
            let b = batch.batch_size;
            let s = batch.seq_len;

            let input_ids =
                Tensor::<1, Int>::from_ints(batch.input_ids.as_slice(), device).reshape([b, s]);
            let target_ids =
                Tensor::<1, Int>::from_ints(batch.target_ids.as_slice(), device).reshape([b, s]);
            let loss_mask =
                Tensor::<1>::from_floats(batch.loss_mask.as_slice(), device).reshape([b, s]);
            let doc_ids =
                Tensor::<1, Int>::from_ints(batch.doc_ids.as_slice(), device).reshape([b, s]);

            let out = model.forward(input_ids, None, Some(&doc_ids), &mut probe);
            let main_loss = masked_cross_entropy(out.logits, target_ids.clone(), loss_mask.clone());

            // Multi-Token Prediction auxiliary heads (predicting t+2, t+3, ...)
            let mut total_loss = main_loss;
            for mtp_idx in 0..model.mtp_heads.len() {
                let shift = mtp_idx + 1;
                if s > shift + 1 {
                    let len = s - shift;
                    let prev_h = out.hidden.clone().slice([0..b, 0..len, 0..model.d_model]);
                    let shifted_in = target_ids.clone().slice([0..b, 0..len]);
                    let shifted_tgt = target_ids.clone().slice([0..b, shift..s]);
                    let shifted_mask = loss_mask.clone().slice([0..b, shift..s]);
                    let mtp_logits = model.forward_mtp_logits(mtp_idx, prev_h, shifted_in);
                    let mtp_loss = masked_cross_entropy(mtp_logits, shifted_tgt, shifted_mask);
                    total_loss = total_loss + mtp_loss * cfg.mtp_loss_weight;
                }
            }

            let loss_val = total_loss.clone().into_scalar::<f32>();
            accumulated_loss += loss_val;

            let scaled_loss = total_loss / cfg.gradient_accumulation_steps as f32;
            let grads = GradientsParams::from_grads(scaled_loss.backward(), &model);
            accumulated_grads.accumulate(&model, grads);

            match accumulated_expert_loads.as_mut() {
                Some(loads_sum) => {
                    for (layer_sum, layer_loads) in
                        loads_sum.iter_mut().zip(out.layer_expert_loads.iter())
                    {
                        for (sum, &load) in layer_sum.iter_mut().zip(layer_loads.iter()) {
                            *sum += load;
                        }
                    }
                }
                None => accumulated_expert_loads = Some(out.layer_expert_loads),
            }

            tokens_processed += b * s;
        }

        let loss_val = accumulated_loss / cfg.gradient_accumulation_steps as f32;
        if step == 0 {
            initial_loss = loss_val;
        }
        final_loss = loss_val;

        let lr = sched.lr_at(step);
        model = optim.step(lr, model, accumulated_grads.grads());

        if let Some(mut loads) = accumulated_expert_loads {
            for layer_loads in &mut loads {
                for load in layer_loads {
                    *load /= cfg.gradient_accumulation_steps as f32;
                }
            }
            model.apply_aux_free_balancing(&loads);
        }

        if (step + 1) % cfg.log_every.max(1) == 0 || step == 0 || step + 1 == cfg.steps {
            tracing::info!(
                step = step + 1,
                total_steps = cfg.steps,
                lr = format!("{lr:.5}"),
                loss = format!("{loss_val:.4}"),
                "pretrain step"
            );
        }
    }

    Ok((
        model,
        TrainMetrics {
            initial_loss,
            final_loss,
            tokens_processed,
        },
    ))
}

/// Saves `GraverburgConfig` + SafeTensors model checkpoint into `dir`.
pub fn save_checkpoint(
    model: &GraverburgModel,
    arch_cfg: &GraverburgConfig,
    dir: impl AsRef<Path>,
) -> Result<()> {
    let dir = dir.as_ref();
    fs::create_dir_all(dir)?;

    let cfg_json = serde_json::to_string_pretty(arch_cfg)?;
    fs::write(dir.join("config.json"), cfg_json)?;

    let valid_model = model.clone().valid();
    let weights_path = dir.join("model.safetensors");
    let mut store = SafetensorsStore::from_file(&weights_path).overwrite(true);
    valid_model
        .save_into(&mut store)
        .map_err(|e| anyhow::anyhow!("failed to save safetensors: {e}"))?;
    Ok(())
}

/// Loads `GraverburgConfig` + SafeTensors weights onto `device`.
pub fn load_checkpoint(
    dir: impl AsRef<Path>,
    device: &Device,
) -> Result<(GraverburgModel, GraverburgConfig)> {
    let dir = dir.as_ref();
    let raw_cfg = fs::read_to_string(dir.join("config.json"))
        .with_context(|| format!("missing config.json in {}", dir.display()))?;
    let arch_cfg: GraverburgConfig = serde_json::from_str(&raw_cfg)?;

    let mut model = GraverburgModel::new(&arch_cfg, device);
    let weights_path = dir.join("model.safetensors");
    let mut store = SafetensorsStore::from_file(&weights_path).overwrite(true);
    model
        .load_from(&mut store)
        .map_err(|e| anyhow::anyhow!("failed to load safetensors: {e}"))?;
    Ok((model, arch_cfg))
}
