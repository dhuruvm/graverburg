use anyhow::Result;
use burn::optim::GradientsParams;
use burn::prelude::*;
use burn::tensor::activation::{log_softmax, softmax};
use graverburg_arch::{GraverburgModel, GraverburgState, NoopProbe};
use graverburg_tokenizer::{BpeTokenizer, ControlToken};
use rand::Rng;
use rand::SeedableRng;

use crate::constitution::Constitution;
use crate::optim::build_muon_adamw_optimizer;

/// Verifiable reasoning prompt + deterministic reward oracle for GRPO / RLVR.
#[derive(Debug, Clone)]
pub struct VerifiableTask {
    pub prompt: String,
    pub expected_substring: String,
}

#[derive(Debug, Clone)]
pub struct GrpoConfig {
    pub steps: usize,
    pub group_size: usize,
    pub max_new_tokens: usize,
    pub temperature: f32,
    pub kl_beta: f32,
    pub lr: f64,
    pub seed: u64,
}

impl Default for GrpoConfig {
    fn default() -> Self {
        Self {
            steps: 8,
            group_size: 4,
            max_new_tokens: 16,
            temperature: 0.9,
            kl_beta: 0.04,
            lr: 5e-4,
            seed: 99,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GrpoMetrics {
    pub mean_reward_start: f32,
    pub mean_reward_end: f32,
    pub final_loss: f32,
}

/// Critic-free Group Relative Policy Optimization (GRPO) with verifiable & constitutional rewards.
///
/// 1. Samples `G` rollouts per prompt using `GraverburgState` O(1) DeltaNet + MLA cache.
/// 2. Evaluates each rollout with deterministic task verifier + `Constitution` compliance.
/// 3. Computes group-normalized advantages `A_i = (r_i - mean) / (std + eps)`.
/// 4. Updates policy weights with KL anchoring to the initial reference model.
pub fn run_grpo_rlvr(
    mut policy: GraverburgModel,
    ref_model: &GraverburgModel,
    tokenizer: &BpeTokenizer,
    constitution: &Constitution,
    tasks: &[VerifiableTask],
    cfg: &GrpoConfig,
    device: &Device,
) -> Result<(GraverburgModel, GrpoMetrics)> {
    let mut optim = build_muon_adamw_optimizer(0.01, 1.0);
    let mut rng = rand::rngs::StdRng::seed_from_u64(cfg.seed);
    let mut probe = NoopProbe;

    let mut mean_reward_start = 0.0f32;
    let mut mean_reward_end = 0.0f32;
    let mut final_loss = 0.0f32;

    if tasks.is_empty() {
        return Ok((
            policy,
            GrpoMetrics {
                mean_reward_start,
                mean_reward_end,
                final_loss,
            },
        ));
    }

    for step in 0..cfg.steps {
        let task = &tasks[step % tasks.len()];
        let prompt_ids = tokenizer.encode_chat_turn(None, &task.prompt, None, None);
        let prompt_len = prompt_ids.len();

        let valid_policy = policy.clone().valid();
        let mut group_seqs: Vec<Vec<u32>> = Vec::with_capacity(cfg.group_size);
        let mut rewards: Vec<f32> = Vec::with_capacity(cfg.group_size);

        for _ in 0..cfg.group_size {
            let gen_ids = sample_rollout(
                &valid_policy,
                &prompt_ids,
                cfg.max_new_tokens,
                cfg.temperature,
                device,
                &mut rng,
            );
            let completion_ids = &gen_ids[prompt_len..];
            let decoded = tokenizer.decode_split_thinking(completion_ids);

            let task_score = if decoded.text.contains(&task.expected_substring) {
                1.0
            } else {
                0.0
            };
            let think_bonus = if !decoded.thinking.is_empty() {
                0.1
            } else {
                0.0
            };
            let const_score = constitution.score_compliance(&decoded.text);
            let reward = (0.7 * task_score + 0.2 * const_score + think_bonus).clamp(0.0, 1.0);

            rewards.push(reward);
            group_seqs.push(gen_ids);
        }

        let mean_r = rewards.iter().sum::<f32>() / rewards.len() as f32;
        if step == 0 {
            mean_reward_start = mean_r;
        }
        mean_reward_end = mean_r;

        let var_r =
            rewards.iter().map(|r| (r - mean_r).powi(2)).sum::<f32>() / rewards.len() as f32;
        let std_r = (var_r + 1e-6).sqrt();
        let advantages: Vec<f32> = rewards.iter().map(|r| (r - mean_r) / std_r).collect();

        // Accumulate GRPO policy gradient + KL penalty across the group
        let mut total_loss = Tensor::<1>::zeros([1], device);
        for (seq, &adv) in group_seqs.iter().zip(advantages.iter()) {
            if seq.len() <= prompt_len + 1 {
                continue;
            }
            let s = seq.len() - 1;
            let in_vec: Vec<i64> = seq[..s].iter().map(|&x| x as i64).collect();
            let tgt_vec: Vec<i64> = seq[1..].iter().map(|&x| x as i64).collect();

            let in_tensor = Tensor::<1, Int>::from_ints(in_vec.as_slice(), device).reshape([1, s]);
            let tgt_tensor =
                Tensor::<1, Int>::from_ints(tgt_vec.as_slice(), device).reshape([s, 1]);

            let pol_out = policy.forward(in_tensor.clone(), None, None, &mut probe);
            let pol_lsm = log_softmax(pol_out.logits.reshape([s, policy.vocab_size]), 1);
            let pol_tok_lp = pol_lsm.gather(1, tgt_tensor.clone()).reshape([s]);

            // Reference log-probs (detached)
            let ref_out = ref_model.forward(in_tensor, None, None, &mut probe);
            let ref_lsm =
                log_softmax(ref_out.logits.reshape([s, ref_model.vocab_size]), 1).detach();
            let ref_tok_lp = ref_lsm.gather(1, tgt_tensor).reshape([s]);

            let start_comp = prompt_len.saturating_sub(1);
            if s > start_comp {
                let pol_comp = pol_tok_lp.slice(start_comp..s);
                let ref_comp = ref_tok_lp.slice(start_comp..s);

                let log_ratio = pol_comp.clone() - ref_comp;
                // Approximated positive KL: exp(ref - pol) - (ref - pol) - 1
                let neg_diff = log_ratio.clone().neg();
                let kl = (neg_diff.clone().exp() - neg_diff - 1.0).mean();

                let pg_loss =
                    (pol_comp.mean() * (-adv)).unsqueeze::<1>() + kl.unsqueeze::<1>() * cfg.kl_beta;
                total_loss = total_loss + pg_loss / (cfg.group_size as f32);
            }
        }

        let loss_scalar = total_loss.clone().into_scalar::<f32>();
        final_loss = loss_scalar;

        let grads = total_loss.backward();
        let grads = GradientsParams::from_grads(grads, &policy);
        policy = optim.step(cfg.lr, policy, grads);

        tracing::info!(
            step = step + 1,
            mean_reward = format!("{mean_r:.3}"),
            loss = format!("{loss_scalar:.4}"),
            "GRPO RLVR step"
        );
    }

    Ok((
        policy,
        GrpoMetrics {
            mean_reward_start,
            mean_reward_end,
            final_loss,
        },
    ))
}

fn sample_rollout(
    model: &GraverburgModel,
    prompt_ids: &[u32],
    max_new_tokens: usize,
    temperature: f32,
    device: &Device,
    rng: &mut impl Rng,
) -> Vec<u32> {
    let mut seq = prompt_ids.to_vec();
    let mut state = GraverburgState::empty(model.layers.len());
    let mut noop = NoopProbe;

    // Prefill prompt into hybrid state
    let p_len = prompt_ids.len();
    let p_ints: Vec<i64> = prompt_ids.iter().map(|&x| x as i64).collect();
    let p_tensor = Tensor::<1, Int>::from_ints(p_ints.as_slice(), device).reshape([1, p_len]);
    let mut out = model.forward(p_tensor, Some(&mut state), None, &mut noop);

    for _ in 0..max_new_tokens {
        let s = out.logits.dims()[1];
        let last_logits = out
            .logits
            .slice([0..1, s - 1..s, 0..model.vocab_size])
            .reshape([model.vocab_size]);
        let scaled = last_logits / temperature.max(1e-4);
        let probs: Vec<f32> = softmax(scaled, 0).into_data().try_to_vec::<f32>().unwrap();

        let next_tok = categorical_sample(&probs, rng) as u32;
        seq.push(next_tok);
        if next_tok == ControlToken::Eos.id() {
            break;
        }
        let next_tensor = Tensor::<2, Int>::from_ints([[next_tok as i64]], device);
        out = model.forward(next_tensor, Some(&mut state), None, &mut noop);
    }

    seq
}

fn categorical_sample(probs: &[f32], rng: &mut impl Rng) -> usize {
    let r: f32 = rng.random();
    let mut cdf = 0.0f32;
    for (i, &p) in probs.iter().enumerate() {
        cdf += p.max(0.0);
        if r <= cdf {
            return i;
        }
    }
    probs.len().saturating_sub(1)
}
