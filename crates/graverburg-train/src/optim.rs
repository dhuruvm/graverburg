use burn::grad_clipping::GradientClippingConfig;
use burn::module::ParamGroup;
use burn::optim::{AdamWConfig, AdjustLrFn, ModuleOptimizer, MuonConfig, decay::WeightDecayConfig};

/// Warmup-Stable-Decay (WSD) learning rate schedule.
/// Keeps checkpoints evergreen during the stable plateau so training can branch cleanly
/// to new datasets or context extensions without restarting from step 0.
#[derive(Debug, Clone, Copy)]
pub struct WsdScheduler {
    pub base_lr: f64,
    pub min_lr: f64,
    pub warmup_steps: usize,
    pub total_steps: usize,
    pub decay_fraction: f64,
}

impl WsdScheduler {
    pub fn new(base_lr: f64, warmup_steps: usize, total_steps: usize) -> Self {
        Self {
            base_lr,
            min_lr: base_lr * 0.1,
            warmup_steps,
            total_steps: total_steps.max(1),
            decay_fraction: 0.2,
        }
    }

    pub fn lr_at(&self, step: usize) -> f64 {
        if self.warmup_steps > 0 && step < self.warmup_steps {
            return self.base_lr * ((step + 1) as f64 / self.warmup_steps as f64);
        }
        let decay_steps = ((self.total_steps as f64) * self.decay_fraction).round() as usize;
        let decay_start = self.total_steps.saturating_sub(decay_steps);
        if step < decay_start || decay_steps == 0 {
            self.base_lr
        } else {
            let progress = ((step - decay_start) as f64 / decay_steps as f64).clamp(0.0, 1.0);
            let cosine = 0.5 * (1.0 + (std::f64::consts::PI * progress).cos());
            self.min_lr + (self.base_lr - self.min_lr) * cosine
        }
    }
}

/// Builds Graverburg-1's hybrid optimizer:
/// - **Muon** (`AdjustLrFn::MatchRmsAdamW` + 5-step Newton-Schulz orthogonalization)
///   for all 2D hidden weight matrices inside `layers.*`
/// - **AdamW** (`cautious_weight_decay = true`, `grad_clip = 1.0`)
///   for embeddings, RMSNorm gammas, router biases, and LM/MTP heads.
pub fn build_muon_adamw_optimizer(weight_decay: f32, grad_clip: f32) -> ModuleOptimizer {
    let adamw = AdamWConfig::new()
        .with_beta_1(0.9)
        .with_beta_2(0.95)
        .with_weight_decay(weight_decay)
        .with_cautious_weight_decay(true)
        .with_grad_clipping(Some(GradientClippingConfig::Norm(grad_clip)))
        .init();

    let muon = MuonConfig::new()
        .with_weight_decay(Some(WeightDecayConfig::new(weight_decay)))
        .with_adjust_lr_fn(AdjustLrFn::MatchRmsAdamW)
        .build();

    let hidden_2d_group = ParamGroup::from_predicates(vec!["layers", "weight"]);
    adamw.with_group(
        hidden_2d_group,
        muon,
        Some(GradientClippingConfig::Norm(grad_clip).init()),
    )
}
