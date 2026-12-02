use burn::prelude::*;
use burn::tensor::activation::softmax;
use graverburg_arch::{GraverburgConfig, GraverburgModel, GraverburgState, NoopProbe};
use graverburg_tokenizer::{BpeTokenizer, ControlToken, DecodedResponse};
use graverburg_train::Constitution;
use rand::Rng;
use rand::SeedableRng;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct GenerationParams {
    pub max_new_tokens: usize,
    pub temperature: f32,
    pub top_k: usize,
    pub top_p: f32,
    pub repetition_penalty: f32,
    pub seed: u64,
    pub enable_thinking: bool,
}

impl Default for GenerationParams {
    fn default() -> Self {
        Self {
            max_new_tokens: 64,
            temperature: 0.7,
            top_k: 40,
            top_p: 0.92,
            repetition_penalty: 1.08,
            seed: 2026,
            enable_thinking: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GenerationResult {
    pub decoded: DecodedResponse,
    pub output_tokens: Vec<u32>,
    pub input_token_count: usize,
    pub output_token_count: usize,
    pub tokens_per_second: f64,
    pub constitutional_score: f32,
}

/// Thread-safe inference engine combining `GraverburgModel`, `BpeTokenizer`, and `Constitution`.
pub struct GraverburgEngine {
    pub model: GraverburgModel,
    pub config: GraverburgConfig,
    pub tokenizer: BpeTokenizer,
    pub constitution: Constitution,
    pub device: Device,
}

impl GraverburgEngine {
    pub fn new(
        model: GraverburgModel,
        config: GraverburgConfig,
        tokenizer: BpeTokenizer,
        constitution: Constitution,
        device: Device,
    ) -> Self {
        Self {
            model: model.valid(),
            config,
            tokenizer,
            constitution,
            device,
        }
    }

    pub fn count_tokens(&self, system: Option<&str>, user: &str) -> usize {
        self.tokenizer
            .encode_chat_turn(system, user, None, None)
            .len()
    }

    /// Generates a completion using `GraverburgState` (O(1) DeltaNet matrices + compressed MLA cache).
    pub fn generate(
        &self,
        system: Option<&str>,
        user: &str,
        params: &GenerationParams,
    ) -> GenerationResult {
        let mut prompt_ids = self.tokenizer.encode_chat_turn(system, user, None, None);
        if params.enable_thinking {
            prompt_ids.push(ControlToken::ThinkStart.id());
        }
        let input_token_count = prompt_ids.len();

        let mut state = GraverburgState::empty(self.config.n_layers);
        let mut noop = NoopProbe;
        let mut rng = rand::rngs::StdRng::seed_from_u64(params.seed);

        let t0 = Instant::now();
        let p_ints: Vec<i64> = prompt_ids.iter().map(|&x| x as i64).collect();
        let p_tensor = Tensor::<1, Int>::from_ints(p_ints.as_slice(), &self.device)
            .reshape([1, prompt_ids.len()]);
        let mut out = self
            .model
            .forward(p_tensor, Some(&mut state), None, &mut noop);

        let mut generated = Vec::with_capacity(params.max_new_tokens);
        let mut seen = prompt_ids.clone();

        for _ in 0..params.max_new_tokens {
            let s = out.logits.dims()[1];
            let raw_logits: Vec<f32> = out
                .logits
                .slice([0..1, s - 1..s, 0..self.model.vocab_size])
                .reshape([self.model.vocab_size])
                .into_data()
                .try_to_vec::<f32>()
                .unwrap();

            let next_id =
                sample_next_token(&raw_logits, &seen, params, &self.device, &mut rng) as u32;
            if next_id == ControlToken::Eos.id() {
                break;
            }
            generated.push(next_id);
            seen.push(next_id);

            let next_tensor = Tensor::<2, Int>::from_ints([[next_id as i64]], &self.device);
            out = self
                .model
                .forward(next_tensor, Some(&mut state), None, &mut noop);
        }

        let elapsed = t0.elapsed().as_secs_f64().max(1e-6);
        let tps = generated.len() as f64 / elapsed;

        let mut decode_ids = Vec::new();
        if params.enable_thinking {
            decode_ids.push(ControlToken::ThinkStart.id());
        }
        decode_ids.extend_from_slice(&generated);
        let decoded = self.tokenizer.decode_split_thinking(&decode_ids);
        let constitutional_score = self.constitution.score_compliance(&decoded.text);

        GenerationResult {
            output_token_count: generated.len(),
            decoded,
            output_tokens: generated,
            input_token_count,
            tokens_per_second: tps,
            constitutional_score,
        }
    }
}

fn sample_next_token(
    raw_logits: &[f32],
    history: &[u32],
    params: &GenerationParams,
    device: &Device,
    rng: &mut impl Rng,
) -> usize {
    let mut logits = raw_logits.to_vec();

    // Repetition penalty
    if (params.repetition_penalty - 1.0).abs() > 1e-4 {
        for &tok in history {
            let idx = tok as usize;
            if let Some(val) = logits.get_mut(idx) {
                if *val > 0.0 {
                    *val /= params.repetition_penalty;
                } else {
                    *val *= params.repetition_penalty;
                }
            }
        }
    }

    if params.temperature <= 1e-4 {
        return logits
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(i, _)| i)
            .unwrap_or(0);
    }

    let temp = params.temperature;
    for v in &mut logits {
        *v /= temp;
    }

    // Sort indices descending for Top-K & Top-P nucleus filtering
    let mut indexed: Vec<(usize, f32)> = logits.into_iter().enumerate().collect();
    indexed.sort_by(|a, b| b.1.total_cmp(&a.1));

    if params.top_k > 0 && params.top_k < indexed.len() {
        indexed.truncate(params.top_k);
    }

    let kept_vals: Vec<f32> = indexed.iter().map(|&(_, v)| v).collect();
    let probs_tensor = softmax(Tensor::<1>::from_floats(kept_vals.as_slice(), device), 0);
    let probs: Vec<f32> = probs_tensor.into_data().try_to_vec::<f32>().unwrap();

    // Top-P cumulative probability cutoff
    let mut cutoff = probs.len();
    let mut cum = 0.0f32;
    for (i, &p) in probs.iter().enumerate() {
        cum += p;
        if cum >= params.top_p {
            cutoff = i + 1;
            break;
        }
    }

    let slice_probs = &probs[..cutoff];
    let norm_sum: f32 = slice_probs.iter().sum::<f32>().max(1e-8);
    let r: f32 = rng.random::<f32>() * norm_sum;
    let mut acc = 0.0f32;
    for (i, &p) in slice_probs.iter().enumerate() {
        acc += p;
        if r <= acc {
            return indexed[i].0;
        }
    }
    indexed[0].0
}
