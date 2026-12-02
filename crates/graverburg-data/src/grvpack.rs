use anyhow::{Context, Result, bail};
use graverburg_tokenizer::{BpeTokenizer, ControlToken};
use memmap2::Mmap;
use rand::Rng;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"GRVPACK1";
const HEADER_LEN: usize = 32;

/// Packed training batch ready for device upload.
/// `doc_ids` prevents cross-document attention and resets Gated DeltaNet recurrent states.
#[derive(Debug, Clone)]
pub struct PackedBatch {
    pub input_ids: Vec<i64>,
    pub target_ids: Vec<i64>,
    pub loss_mask: Vec<f32>,
    pub doc_ids: Vec<i64>,
    pub batch_size: usize,
    pub seq_len: usize,
}

/// Builder that packs variable-length documents into a zero-copy `.grvpack` binary shard.
pub struct GrvpackWriter {
    vocab_size: u32,
    tokens: Vec<u32>,
    loss_bits: Vec<u8>,
    cu_seqlens: Vec<u32>,
}

impl GrvpackWriter {
    pub fn new(vocab_size: u32) -> Self {
        Self {
            vocab_size,
            tokens: Vec::new(),
            loss_bits: Vec::new(),
            cu_seqlens: vec![0],
        }
    }

    pub fn push_document(&mut self, token_ids: &[u32], train_mask: Option<&[bool]>) {
        if token_ids.len() < 2 {
            return;
        }
        let start = self.tokens.len();
        self.tokens.extend_from_slice(token_ids);

        let needed_bytes = self.tokens.len().div_ceil(8);
        if self.loss_bits.len() < needed_bytes {
            self.loss_bits.resize(needed_bytes, 0);
        }

        for (offset, _) in token_ids.iter().enumerate() {
            let idx = start + offset;
            let active = train_mask
                .map(|m| m.get(offset).copied().unwrap_or(true))
                .unwrap_or(true);
            if active {
                self.loss_bits[idx / 8] |= 1 << (idx % 8);
            }
        }

        self.cu_seqlens.push(self.tokens.len() as u32);
    }

    pub fn push_text_corpus(&mut self, tokenizer: &BpeTokenizer, docs: &[&str]) {
        for doc in docs {
            let mut ids = Vec::new();
            ids.push(ControlToken::Bos.id());
            ids.extend(tokenizer.encode_untrusted(doc));
            ids.push(ControlToken::Eos.id());
            self.push_document(&ids, None);
        }
    }

    pub fn total_tokens(&self) -> usize {
        self.tokens.len()
    }

    pub fn doc_count(&self) -> usize {
        self.cu_seqlens.len().saturating_sub(1)
    }

    /// Binary layout (all little-endian):
    /// - `[0..8]`   MAGIC ("GRVPACK1")
    /// - `[8..12]`  vocab_size (u32)
    /// - `[12..16]` num_cu_seqlens (u32)
    /// - `[16..24]` total_tokens (u64)
    /// - `[24..32]` loss_mask_bytes (u64)
    /// - tokens `[u32; total_tokens]`
    /// - cu_seqlens `[u32; num_cu_seqlens]`
    /// - loss_bits `[u8; loss_mask_bytes]`
    pub fn write_to_file(&self, path: impl AsRef<Path>) -> Result<()> {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path.as_ref())
            .with_context(|| format!("failed to open {}", path.as_ref().display()))?;
        let mut w = BufWriter::new(file);

        let total_tokens = self.tokens.len() as u64;
        let num_cu = self.cu_seqlens.len() as u32;
        let mask_len = self.loss_bits.len() as u64;

        w.write_all(MAGIC)?;
        w.write_all(&self.vocab_size.to_le_bytes())?;
        w.write_all(&num_cu.to_le_bytes())?;
        w.write_all(&total_tokens.to_le_bytes())?;
        w.write_all(&mask_len.to_le_bytes())?;

        for &tok in &self.tokens {
            w.write_all(&tok.to_le_bytes())?;
        }
        for &offset in &self.cu_seqlens {
            w.write_all(&offset.to_le_bytes())?;
        }
        w.write_all(&self.loss_bits)?;
        w.flush()?;
        Ok(())
    }
}

/// Zero-copy memory-mapped `.grvpack` dataset reader.
pub struct MmapGrvpackDataset {
    mmap: Mmap,
    pub vocab_size: u32,
    pub total_tokens: usize,
    pub num_cu_seqlens: usize,
    tokens_offset: usize,
    cu_offset: usize,
    mask_offset: usize,
    mask_len: usize,
}

impl MmapGrvpackDataset {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let file = File::open(path.as_ref())
            .with_context(|| format!("failed to open grvpack {}", path.as_ref().display()))?;
        // Safety: The .grvpack file is immutable while mapped for training reads.
        let mmap = unsafe { Mmap::map(&file)? };
        if mmap.len() < HEADER_LEN {
            bail!("corrupt grvpack: file shorter than header");
        }
        if &mmap[0..8] != MAGIC {
            bail!("invalid grvpack magic");
        }

        let vocab_size = u32::from_le_bytes(mmap[8..12].try_into()?);
        let num_cu_seqlens = u32::from_le_bytes(mmap[12..16].try_into()?) as usize;
        let total_tokens = u64::from_le_bytes(mmap[16..24].try_into()?) as usize;
        let mask_len = u64::from_le_bytes(mmap[24..32].try_into()?) as usize;

        let tokens_offset = HEADER_LEN;
        let cu_offset = tokens_offset + total_tokens * 4;
        let mask_offset = cu_offset + num_cu_seqlens * 4;
        let expected_end = mask_offset + mask_len;
        if mmap.len() < expected_end {
            bail!(
                "truncated grvpack: expected at least {expected_end} bytes, found {}",
                mmap.len()
            );
        }

        Ok(Self {
            mmap,
            vocab_size,
            total_tokens,
            num_cu_seqlens,
            tokens_offset,
            cu_offset,
            mask_offset,
            mask_len,
        })
    }

    pub fn token_at(&self, idx: usize) -> u32 {
        let base = self.tokens_offset + idx * 4;
        u32::from_le_bytes(self.mmap[base..base + 4].try_into().unwrap())
    }

    pub fn loss_mask_at(&self, idx: usize) -> bool {
        let byte_idx = idx / 8;
        if byte_idx >= self.mask_len {
            return true;
        }
        (self.mmap[self.mask_offset + byte_idx] & (1 << (idx % 8))) != 0
    }

    pub fn cu_seqlen_at(&self, doc_boundary_idx: usize) -> usize {
        let base = self.cu_offset + doc_boundary_idx * 4;
        u32::from_le_bytes(self.mmap[base..base + 4].try_into().unwrap()) as usize
    }

    pub fn doc_count(&self) -> usize {
        self.num_cu_seqlens.saturating_sub(1)
    }

    /// Finds the document ID containing `token_pos` via binary search over `cu_seqlens`.
    pub fn doc_id_for_pos(&self, token_pos: usize) -> usize {
        let docs = self.doc_count();
        if docs == 0 {
            return 0;
        }
        let mut lo = 0;
        let mut hi = docs;
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if self.cu_seqlen_at(mid) <= token_pos {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Samples a packed training batch `[batch_size, seq_len]` with next-token targets and document IDs.
    pub fn sample_batch(
        &self,
        batch_size: usize,
        seq_len: usize,
        rng: &mut impl Rng,
    ) -> Result<PackedBatch> {
        if self.total_tokens < 2 {
            bail!("dataset has fewer than 2 tokens");
        }
        let max_start = self.total_tokens.saturating_sub(seq_len + 1);
        let mut input_ids = Vec::with_capacity(batch_size * seq_len);
        let mut target_ids = Vec::with_capacity(batch_size * seq_len);
        let mut loss_mask = Vec::with_capacity(batch_size * seq_len);
        let mut doc_ids = Vec::with_capacity(batch_size * seq_len);

        for _ in 0..batch_size {
            let start = if max_start == 0 {
                0
            } else {
                rng.random_range(0..=max_start)
            };
            for step in 0..seq_len {
                let pos = (start + step).min(self.total_tokens - 2);
                let next_pos = pos + 1;
                let doc_cur = self.doc_id_for_pos(pos);
                let doc_next = self.doc_id_for_pos(next_pos);

                input_ids.push(self.token_at(pos) as i64);
                target_ids.push(self.token_at(next_pos) as i64);
                doc_ids.push(doc_cur as i64);

                // Mask out loss if target crosses into the next packed document.
                let active = (doc_cur == doc_next) && self.loss_mask_at(next_pos);
                loss_mask.push(if active { 1.0 } else { 0.0 });
            }
        }

        Ok(PackedBatch {
            input_ids,
            target_ids,
            loss_mask,
            doc_ids,
            batch_size,
            seq_len,
        })
    }
}
