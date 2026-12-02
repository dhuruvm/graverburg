pub mod dedup;
pub mod grvpack;

pub use dedup::DedupPipeline;
pub use grvpack::{GrvpackWriter, MmapGrvpackDataset, PackedBatch};

#[cfg(test)]
mod tests {
    use super::*;
    use graverburg_tokenizer::BpeTokenizer;
    use rand::SeedableRng;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn dedup_and_mmap_grvpack_roundtrip() {
        let docs = [
            "Rust 2024 makes systems engineering safe and fast for transformers.",
            "Rust 2024 makes systems engineering safe and fast for transformers.", // exact dup
            "rust 2024 makes systems engineering safe and fast for transformers!", // near dup
            "Multi-head latent attention compresses key-value caches dramatically.",
        ];
        let mut dedup = DedupPipeline::new(0.75);
        let unique = dedup.deduplicate_corpus(&docs);
        assert_eq!(unique.len(), 2);

        let tok = BpeTokenizer::train(&unique, 320, 1, 64);
        let mut writer = GrvpackWriter::new(tok.vocab_size() as u32);
        writer.push_text_corpus(&tok, &unique);
        assert_eq!(writer.doc_count(), 2);

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("graverburg_test_{stamp}.grvpack"));
        writer.write_to_file(&path).unwrap();

        let ds = MmapGrvpackDataset::open(&path).unwrap();
        assert_eq!(ds.doc_count(), 2);
        assert_eq!(ds.total_tokens, writer.total_tokens());

        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        let batch = ds.sample_batch(2, 16, &mut rng).unwrap();
        assert_eq!(batch.input_ids.len(), 32);
        assert_eq!(batch.doc_ids.len(), 32);

        let _ = std::fs::remove_file(&path);
    }
}
