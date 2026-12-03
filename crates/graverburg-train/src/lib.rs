pub mod constitution;
pub mod optim;
pub mod pretrain;
pub mod rlvr;
pub mod sae_probe;

pub use constitution::{Constitution, ConstitutionPrinciple};
pub use optim::{WsdScheduler, build_muon_adamw_optimizer};
pub use pretrain::{
    TrainConfig, TrainMetrics, load_checkpoint, masked_cross_entropy, save_checkpoint,
    train_pretrain,
};
pub use rlvr::{GrpoConfig, GrpoMetrics, VerifiableTask, run_grpo_rlvr};
pub use sae_probe::{SaeAuditReport, train_sae_probe};

#[cfg(test)]
mod tests {
    use super::*;
    use burn::prelude::*;
    use graverburg_arch::{GraverburgConfig, GraverburgModel};
    use graverburg_data::{GrvpackWriter, MmapGrvpackDataset};
    use graverburg_tokenizer::BpeTokenizer;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn end_to_end_pretrain_checkpoint_and_sae() {
        let device = Device::default().autodiff().gradient_checkpointing();
        let corpus = [
            "Graverburg-1 unifies Gated DeltaNet and Multi-Head Latent Attention in Rust.",
            "Graverburg-1 unifies Gated DeltaNet and Multi-Head Latent Attention in Rust.",
            "Fine-grained experts balance load without auxiliary losses.",
            "Muon orthogonalizes 2D weight updates using Newton-Schulz iterations.",
        ];
        let tok = BpeTokenizer::train(&corpus, 320, 1, 64);
        let mut writer = GrvpackWriter::new(tok.vocab_size() as u32);
        writer.push_text_corpus(&tok, &corpus);

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let syn_path = std::env::temp_dir().join(format!("graverburg_train_{stamp}.grvpack"));
        let ckpt_dir = std::env::temp_dir().join(format!("graverburg_ckpt_{stamp}"));
        writer.write_to_file(&syn_path).unwrap();

        let ds = MmapGrvpackDataset::open(&syn_path).unwrap();
        let cfg = GraverburgConfig::micro_test(tok.vocab_size());
        let model = GraverburgModel::new(&cfg, &device);

        let train_cfg = TrainConfig {
            steps: 6,
            batch_size: 2,
            gradient_accumulation_steps: 2,
            seq_len: 12,
            base_lr: 5e-3,
            warmup_steps: 2,
            ..Default::default()
        };

        let invalid_cfg = TrainConfig {
            gradient_accumulation_steps: 0,
            ..train_cfg.clone()
        };
        assert!(train_pretrain(model.clone(), &ds, &invalid_cfg, &device).is_err());

        let (trained, metrics) = train_pretrain(model, &ds, &train_cfg, &device).unwrap();
        assert!(metrics.final_loss.is_finite());
        assert_eq!(metrics.tokens_processed, 6 * 2 * 2 * 12);

        save_checkpoint(&trained, &cfg, &ckpt_dir).unwrap();
        let (reloaded, reloaded_cfg) = load_checkpoint(&ckpt_dir, &device).unwrap();
        assert_eq!(reloaded_cfg.d_model, cfg.d_model);

        let (_sae, sae_report) = train_sae_probe(&reloaded, &ds, 4, 2, 0.01, &device).unwrap();
        assert!(sae_report.final_loss.is_finite());

        let _ = std::fs::remove_file(&syn_path);
        let _ = std::fs::remove_dir_all(&ckpt_dir);
    }
}
