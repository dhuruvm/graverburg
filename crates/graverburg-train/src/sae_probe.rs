use anyhow::Result;
use burn::optim::{AdamWConfig, GradientsParams};
use burn::prelude::*;
use graverburg_arch::{ActivationRecorder, GraverburgModel, SparseAutoencoder};
use graverburg_data::MmapGrvpackDataset;
use rand::SeedableRng;

#[derive(Debug, Clone)]
pub struct SaeAuditReport {
    pub initial_loss: f32,
    pub final_loss: f32,
    pub final_l0_sparsity: f32,
    pub layer_residual_rms: Vec<(usize, f32)>,
}

/// Captures residual-stream activations from `GraverburgModel` via `ActivationRecorder`
/// and trains a `SparseAutoencoder` to decompose polysemantic features into sparse latents.
pub fn train_sae_probe(
    model: &GraverburgModel,
    dataset: &MmapGrvpackDataset,
    steps: usize,
    expansion_factor: usize,
    l1_coeff: f32,
    device: &Device,
) -> Result<(SparseAutoencoder, SaeAuditReport)> {
    let valid_model = model.clone().valid();
    let mut sae = SparseAutoencoder::new(model.d_model, expansion_factor, l1_coeff, device);
    let mut optim = AdamWConfig::new().init();
    let mut rng = rand::rngs::StdRng::seed_from_u64(777);

    let mut initial_loss = 0.0f32;
    let mut final_loss = 0.0f32;
    let mut final_l0 = 0.0f32;
    let mut last_rms = Vec::new();

    for step in 0..steps {
        let batch = dataset.sample_batch(2, 16, &mut rng)?;
        let b = batch.batch_size;
        let s = batch.seq_len;
        let input_ids =
            Tensor::<1, Int>::from_ints(batch.input_ids.as_slice(), device).reshape([b, s]);

        let mut recorder = ActivationRecorder::new(true);
        let _ = valid_model.forward(input_ids, None, None, &mut recorder);
        last_rms = recorder.layer_residual_rms.clone();

        // Collect all captured layer residuals into [N_total, d_model]
        let flat_blocks: Vec<Tensor<2>> = recorder
            .captured_residuals
            .into_iter()
            .map(|(_, t)| t.reshape([b * s, model.d_model]))
            .collect();
        let acts = Tensor::cat(flat_blocks, 0);

        let (_recon, _latents, loss, l0) = sae.forward_loss(acts);
        let loss_val = loss.clone().into_scalar::<f32>();
        if step == 0 {
            initial_loss = loss_val;
        }
        final_loss = loss_val;
        final_l0 = l0;

        let grads = loss.backward();
        let grads = GradientsParams::from_grads(grads, &sae);
        sae = optim.step(2e-3, sae, grads);
    }

    Ok((
        sae,
        SaeAuditReport {
            initial_loss,
            final_loss,
            final_l0_sparsity: final_l0,
            layer_residual_rms: last_rms,
        },
    ))
}
