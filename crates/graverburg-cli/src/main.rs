use anyhow::Result;
use burn::prelude::*;
use clap::{Parser, Subcommand, ValueEnum};
use graverburg_arch::{GraverburgConfig, GraverburgModel};
use graverburg_data::{DedupPipeline, GrvpackWriter, MmapGrvpackDataset};
use graverburg_serve::{GenerationParams, GraverburgEngine, ServerState, build_router};
use graverburg_tokenizer::BpeTokenizer;
use graverburg_train::{
    Constitution, GrpoConfig, TrainConfig, VerifiableTask, load_checkpoint, run_grpo_rlvr,
    save_checkpoint, train_pretrain, train_sae_probe,
};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

#[derive(Parser)]
#[command(
    name = "graverburg",
    version,
    about = "Graverburg-1: Sustainable Rust-Native 3:1 Hybrid Transformer Pipeline"
)]
struct Cli {
    /// Compute device backend: auto | flex | wgpu | vulkan
    #[arg(long, global = true, default_value = "auto")]
    device: String,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ModelPreset {
    Nano,
    HalfBillion,
}

#[derive(Subcommand)]
enum Commands {
    /// Run a complete end-to-end pipeline showcase (BPE -> Dedup/Grvpack -> Pretrain -> SafeTensors -> GRPO RLVR -> SAE Probe -> Generate)
    Demo {
        #[arg(long, default_value = "artifacts/demo")]
        out_dir: PathBuf,
        #[arg(long, default_value_t = 30)]
        steps: usize,
    },
    /// Train a Byte-Level BPE tokenizer from a text file (one document per line)
    Tokenize {
        #[arg(long)]
        input: PathBuf,
        #[arg(long, default_value = "artifacts/tokenizer.json")]
        out: PathBuf,
        #[arg(long, default_value_t = 512)]
        vocab_size: usize,
    },
    /// Deduplicate and pack a text corpus into a zero-copy .grvpack binary shard
    Pack {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        tokenizer: PathBuf,
        #[arg(long, default_value = "artifacts/corpus.grvpack")]
        out: PathBuf,
    },
    /// Pre-train a Graverburg model preset on a .grvpack shard and save a SafeTensors checkpoint
    Train {
        #[arg(long)]
        data: PathBuf,
        #[arg(long)]
        tokenizer: PathBuf,
        #[arg(long, default_value = "artifacts/ckpt")]
        out_dir: PathBuf,
        #[arg(long, default_value_t = 60)]
        steps: usize,
        #[arg(long, default_value_t = 4)]
        batch_size: usize,
        /// Architecture preset; half-billion is a ~515M-parameter research configuration.
        #[arg(long, value_enum, default_value_t = ModelPreset::Nano)]
        model_preset: ModelPreset,
        /// Micro-batches per optimizer update.
        #[arg(long, default_value_t = 1)]
        gradient_accumulation_steps: usize,
        /// Enable Burn's balanced autodiff activation checkpointing for training.
        #[arg(long, default_value_t = false)]
        gradient_checkpointing: bool,
        #[arg(long, default_value_t = 32)]
        seq_len: usize,
    },
    /// Generate text from a saved Graverburg-1 checkpoint
    Generate {
        #[arg(long)]
        ckpt: PathBuf,
        #[arg(long)]
        tokenizer: PathBuf,
        #[arg(long)]
        prompt: String,
        #[arg(long, default_value_t = 48)]
        max_tokens: usize,
    },
    /// Serve Anthropic (/v1/messages) & OpenAI (/v1/chat/completions) HTTP API
    Serve {
        #[arg(long)]
        ckpt: PathBuf,
        #[arg(long)]
        tokenizer: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: String,
    },
}

fn select_device(flag: &str) -> Device {
    match flag {
        "auto" => {}
        other => {
            // Burn 0.22 Device::default() reads BURN_DEVICE ("flex", "wgpu", "vulkan", etc.)
            unsafe {
                std::env::set_var("BURN_DEVICE", other);
            }
        }
    }
    Device::default()
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let base_device = select_device(&cli.device);

    match cli.command {
        Commands::Demo { out_dir, steps } => run_demo(&base_device, &out_dir, steps),
        Commands::Tokenize {
            input,
            out,
            vocab_size,
        } => {
            let raw = fs::read_to_string(&input)?;
            let docs: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
            let tok = BpeTokenizer::train(&docs, vocab_size, 2, 64);
            if let Some(p) = out.parent() {
                fs::create_dir_all(p)?;
            }
            tok.save_json(&out)?;
            println!(
                "Saved BPE tokenizer (active={}, padded={}) to {}",
                tok.active_vocab_size(),
                tok.vocab_size(),
                out.display()
            );
            Ok(())
        }
        Commands::Pack {
            input,
            tokenizer,
            out,
        } => {
            let raw = fs::read_to_string(&input)?;
            let docs: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
            let mut dedup = DedupPipeline::new(0.8);
            let unique = dedup.deduplicate_corpus(&docs);
            let tok = BpeTokenizer::load_json(&tokenizer)?;
            let mut writer = GrvpackWriter::new(tok.vocab_size() as u32);
            writer.push_text_corpus(&tok, &unique);
            if let Some(p) = out.parent() {
                fs::create_dir_all(p)?;
            }
            writer.write_to_file(&out)?;
            println!(
                "Packed {} unique docs ({} total tokens) into {}",
                writer.doc_count(),
                writer.total_tokens(),
                out.display()
            );
            Ok(())
        }
        Commands::Train {
            data,
            tokenizer,
            out_dir,
            steps,
            batch_size,
            model_preset,
            gradient_accumulation_steps,
            gradient_checkpointing,
            seq_len,
        } => {
            let train_device = if gradient_checkpointing {
                base_device.clone().autodiff().gradient_checkpointing()
            } else {
                base_device.clone().autodiff()
            };
            let tok = BpeTokenizer::load_json(&tokenizer)?;
            let ds = MmapGrvpackDataset::open(&data)?;
            let arch_cfg = match model_preset {
                ModelPreset::Nano => GraverburgConfig::nano(tok.vocab_size()),
                ModelPreset::HalfBillion => GraverburgConfig::half_billion(tok.vocab_size()),
            };
            println!(
                "Training model preset {model_preset:?} (~{} parameters)",
                arch_cfg.estimated_parameter_count()
            );
            let model = GraverburgModel::new(&arch_cfg, &train_device);
            let train_cfg = TrainConfig {
                steps,
                batch_size,
                gradient_accumulation_steps,
                seq_len,
                ..Default::default()
            };
            let (trained, metrics) = train_pretrain(model, &ds, &train_cfg, &train_device)?;
            save_checkpoint(&trained, &arch_cfg, &out_dir)?;
            println!(
                "Training finished: loss {:.4} -> {:.4} ({} tokens). Saved to {}",
                metrics.initial_loss,
                metrics.final_loss,
                metrics.tokens_processed,
                out_dir.display()
            );
            Ok(())
        }
        Commands::Generate {
            ckpt,
            tokenizer,
            prompt,
            max_tokens,
        } => {
            let tok = BpeTokenizer::load_json(&tokenizer)?;
            let (model, cfg) = load_checkpoint(&ckpt, &base_device)?;
            let constitution = Constitution::default_embedded();
            let engine = GraverburgEngine::new(model, cfg, tok, constitution, base_device);
            let res = engine.generate(
                Some("Be concise and truthful."),
                &prompt,
                &GenerationParams {
                    max_new_tokens: max_tokens,
                    ..Default::default()
                },
            );
            println!("--- Thinking ---\n{}", res.decoded.thinking);
            println!("--- Output ---\n{}", res.decoded.text);
            println!(
                "[tokens: {} in / {} out | {:.1} tok/s | constitution={:.2}]",
                res.input_token_count,
                res.output_token_count,
                res.tokens_per_second,
                res.constitutional_score
            );
            Ok(())
        }
        Commands::Serve {
            ckpt,
            tokenizer,
            addr,
        } => {
            let tok = BpeTokenizer::load_json(&tokenizer)?;
            let (model, cfg) = load_checkpoint(&ckpt, &base_device)?;
            let constitution = Constitution::load_toml("constitution.toml")
                .unwrap_or_else(|_| Constitution::default_embedded());
            let engine = GraverburgEngine::new(model, cfg, tok, constitution, base_device);
            let state = Arc::new(ServerState {
                engine,
                total_requests: AtomicU64::new(0),
                total_generated_tokens: AtomicU64::new(0),
            });
            let app = build_router(state);
            let listener = tokio::net::TcpListener::bind(&addr).await?;
            println!("Graverburg-1 server listening on http://{addr}");
            println!("  POST /v1/messages (Anthropic compatible)");
            println!("  POST /v1/messages/count_tokens");
            println!("  POST /v1/chat/completions (OpenAI compatible)");
            axum::serve(listener, app).await?;
            Ok(())
        }
    }
}

fn run_demo(base_device: &Device, out_dir: &PathBuf, steps: usize) -> Result<()> {
    println!("=== Graverburg-1 Full Pipeline Demo ===");
    println!("Active device: {:?}", base_device);
    fs::create_dir_all(out_dir)?;

    let raw_corpus = [
        "Graverburg-1 uses a 3 to 1 hybrid architecture combining Gated DeltaNet and Multi-Head Latent Attention.",
        "Graverburg-1 uses a 3 to 1 hybrid architecture combining Gated DeltaNet and Multi-Head Latent Attention.", // exact duplicate
        "Gated DeltaNet compresses sequence memory into a constant-size matrix state for O(1) decoding.",
        "Multi-Head Latent Attention reduces KV cache memory by projecting keys and values into a shared latent vector.",
        "Fine-grained Mixture-of-Experts activates shared experts plus top-k routed SwiGLU experts with bias balancing.",
        "Muon optimizes 2D hidden matrices via Newton-Schulz orthogonalization while AdamW updates norms and embeddings.",
        "Rust 2024 ensures memory safety, zero-GIL concurrency, and deterministic latency across CPU and GPU.",
        "Group Relative Policy Optimization improves verifiable reasoning without needing a separate critic model.",
    ];

    // 1. Dedup
    let mut dedup = DedupPipeline::new(0.8);
    let unique = dedup.deduplicate_corpus(&raw_corpus);
    println!(
        "[1/6] Deduplication: {} -> {} unique documents",
        raw_corpus.len(),
        unique.len()
    );

    // 2. Tokenizer + Grvpack
    let tok = BpeTokenizer::train(&unique, 384, 2, 64);
    let tok_path = out_dir.join("tokenizer.json");
    tok.save_json(&tok_path)?;

    let mut writer = GrvpackWriter::new(tok.vocab_size() as u32);
    writer.push_text_corpus(&tok, &unique);
    let syn_path = out_dir.join("corpus.grvpack");
    writer.write_to_file(&syn_path)?;
    let ds = MmapGrvpackDataset::open(&syn_path)?;
    println!(
        "[2/6] Tokenized & Mmap-Packed: vocab={} (padded), docs={}, tokens={}",
        tok.vocab_size(),
        ds.doc_count(),
        ds.total_tokens
    );

    // 3. Pre-Training (3:1 Gated DeltaNet + MLA + MoE + MTP + Muon/AdamW + WSD)
    let train_device = base_device.clone().autodiff();
    let arch_cfg = GraverburgConfig::nano(tok.vocab_size());
    let model = GraverburgModel::new(&arch_cfg, &train_device);
    let train_cfg = TrainConfig {
        steps,
        batch_size: 4,
        seq_len: 24,
        base_lr: 4e-3,
        warmup_steps: 4,
        log_every: 10,
        ..Default::default()
    };
    let (trained, metrics) = train_pretrain(model, &ds, &train_cfg, &train_device)?;
    println!(
        "[3/6] Pre-Training (Muon+AdamW+WSD): loss {:.4} -> {:.4} ({} tokens)",
        metrics.initial_loss, metrics.final_loss, metrics.tokens_processed
    );

    let ckpt_dir = out_dir.join("ckpt");
    save_checkpoint(&trained, &arch_cfg, &ckpt_dir)?;
    println!(
        "[4/6] Saved SafeTensors checkpoint to {}",
        ckpt_dir.display()
    );

    // 4. GRPO / RLVR Reasoning Optimization
    let constitution = Constitution::load_toml("constitution.toml")
        .unwrap_or_else(|_| Constitution::default_embedded());
    let tasks = vec![VerifiableTask {
        prompt: "What does MLA compress?".to_string(),
        expected_substring: "KV".to_string(),
    }];
    let ref_model = trained.clone().valid();
    let (rl_model, grpo_metrics) = run_grpo_rlvr(
        trained,
        &ref_model,
        &tok,
        &constitution,
        &tasks,
        &GrpoConfig {
            steps: 3,
            group_size: 3,
            max_new_tokens: 12,
            ..Default::default()
        },
        &train_device,
    )?;
    println!(
        "[5/6] GRPO / RLVR: mean_reward {:.3} -> {:.3}, final_loss {:.4}",
        grpo_metrics.mean_reward_start, grpo_metrics.mean_reward_end, grpo_metrics.final_loss
    );

    // 5. Mechanistic Interpretability (SAE Probe)
    let (_sae, sae_report) = train_sae_probe(&rl_model, &ds, 6, 4, 0.01, &train_device)?;
    println!(
        "[6/6] SAE Interpretability Audit: loss {:.4} -> {:.4}, L0 active fraction={:.3}",
        sae_report.initial_loss, sae_report.final_loss, sae_report.final_l0_sparsity
    );

    // 6. Autoregressive Hybrid Inference Test
    let (reloaded, reloaded_cfg) = load_checkpoint(&ckpt_dir, base_device)?;
    let engine = GraverburgEngine::new(
        reloaded,
        reloaded_cfg,
        tok,
        constitution,
        base_device.clone(),
    );
    let gen_res = engine.generate(
        Some("Answer concisely."),
        "Explain Graverburg-1",
        &GenerationParams {
            max_new_tokens: 24,
            temperature: 0.8,
            enable_thinking: false,
            ..Default::default()
        },
    );
    println!(
        "Generation ({:.1} tok/s, constitution={:.2}): {:?}",
        gen_res.tokens_per_second, gen_res.constitutional_score, gen_res.decoded.text
    );

    Ok(())
}
