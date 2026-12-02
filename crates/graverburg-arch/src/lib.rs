pub mod config;
pub mod deltanet;
pub mod mla;
pub mod model;
pub mod moe;
pub mod probe;

pub use config::GraverburgConfig;
pub use deltanet::{DeltaNetState, GatedDeltaNet};
pub use mla::{MlaAttention, MlaKvCache};
pub use model::{
    GraverburgBlock, GraverburgForwardOutput, GraverburgModel, GraverburgState, MtpHead,
};
pub use moe::{FineGrainedMoe, RouterTelemetry, SwiGluExpert};
pub use probe::{ActivationRecorder, NoopProbe, ProbeHook, SparseAutoencoder};

#[cfg(test)]
mod tests {
    use super::*;
    use burn::prelude::*;

    #[test]
    fn hybrid_forward_and_incremental_state_parity() {
        let device = Device::default();
        let cfg = GraverburgConfig::micro_test(128);
        let model = GraverburgModel::new(&cfg, &device);

        // Full sequence pass
        let tokens = Tensor::<2, Int>::from_ints([[1, 15, 22, 7, 30, 8]], &device);
        let mut rec = ActivationRecorder::new(true);
        let out_full = model.forward(tokens.clone(), None, None, &mut rec);
        assert_eq!(out_full.logits.dims(), [1, 6, 128]);
        assert_eq!(rec.layer_residual_rms.len(), 4);

        // Token-by-token incremental pass with hybrid state (3 DeltaNet + 1 MLA cache)
        let mut state = GraverburgState::empty(cfg.n_layers);
        let mut noop = NoopProbe;
        let mut last_logits = None;
        for t in 0..6 {
            let tok = tokens.clone().slice([0..1, t..t + 1]);
            let step_out = model.forward(tok, Some(&mut state), None, &mut noop);
            last_logits = Some(step_out.logits);
        }
        assert_eq!(state.seen_tokens, 6);
        let final_step = last_logits.unwrap().squeeze_dim::<2>(1);
        let full_last = out_full
            .logits
            .slice([0..1, 5..6, 0..128])
            .squeeze_dim::<2>(1);
        let max_diff = (final_step - full_last).abs().max().into_scalar::<f32>();
        assert!(
            max_diff < 1e-4,
            "incremental hybrid state diverged from full pass: max_diff={max_diff}"
        );
    }

    #[test]
    fn sparse_autoencoder_probe_runs() {
        let device = Device::default();
        let sae = SparseAutoencoder::new(64, 4, 0.01, &device);
        let acts = Tensor::<2>::random(
            [16, 64],
            burn::tensor::Distribution::Normal(0.0, 1.0),
            &device,
        );
        let (recon, latents, loss, l0) = sae.forward_loss(acts);
        assert_eq!(recon.dims(), [16, 64]);
        assert_eq!(latents.dims(), [16, 256]);
        assert_eq!(loss.dims(), [1]);
        assert!((0.0..=1.0).contains(&l0));
    }
}
