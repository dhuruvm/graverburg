use std::collections::{HashMap, HashSet};

/// Two-stage document deduplicator:
/// 1. Exact cryptographic deduplication via BLAKE3.
/// 2. Fuzzy near-duplicate detection via 64-hash MinHash LSH (16 bands x 4 rows).
pub struct DedupPipeline {
    exact_hashes: HashSet<[u8; 32]>,
    lsh_buckets: Vec<HashMap<u64, Vec<usize>>>,
    signatures: Vec<[u64; 64]>,
    shingle_sets: Vec<HashSet<u64>>,
    jaccard_threshold: f64,
}

impl DedupPipeline {
    const NUM_BANDS: usize = 16;
    const ROWS_PER_BAND: usize = 4;

    pub fn new(jaccard_threshold: f64) -> Self {
        Self {
            exact_hashes: HashSet::new(),
            lsh_buckets: (0..Self::NUM_BANDS).map(|_| HashMap::new()).collect(),
            signatures: Vec::new(),
            shingle_sets: Vec::new(),
            jaccard_threshold,
        }
    }

    /// Returns `true` if the document is novel and accepted into the index; `false` if duplicate.
    pub fn check_and_insert(&mut self, text: &str) -> bool {
        let normalized = normalize_text(text);
        let digest = *blake3::hash(normalized.as_bytes()).as_bytes();
        if !self.exact_hashes.insert(digest) {
            return false;
        }

        let shingles = word_5gram_shingles(&normalized);
        if shingles.is_empty() {
            return true;
        }

        let sig = compute_minhash(&shingles);
        let mut candidates = HashSet::new();
        for (band_idx, bucket_map) in self.lsh_buckets.iter().enumerate() {
            let key = band_key(&sig, band_idx);
            if let Some(ids) = bucket_map.get(&key) {
                candidates.extend(ids.iter().copied());
            }
        }

        for cand_id in candidates {
            let sim = jaccard_similarity(&shingles, &self.shingle_sets[cand_id]);
            if sim >= self.jaccard_threshold {
                return false;
            }
        }

        let doc_id = self.signatures.len();
        for (band_idx, bucket_map) in self.lsh_buckets.iter_mut().enumerate() {
            let key = band_key(&sig, band_idx);
            bucket_map.entry(key).or_default().push(doc_id);
        }
        self.signatures.push(sig);
        self.shingle_sets.push(shingles);
        true
    }

    pub fn deduplicate_corpus<'a>(&mut self, docs: &[&'a str]) -> Vec<&'a str> {
        docs.iter()
            .copied()
            .filter(|doc| self.check_and_insert(doc))
            .collect()
    }
}

fn normalize_text(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn word_5gram_shingles(normalized: &str) -> HashSet<u64> {
    let words: Vec<&str> = normalized.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return HashSet::new();
    }
    let mut set = HashSet::new();
    if words.len() < 5 {
        set.insert(fnv1a_64(normalized.as_bytes()));
        return set;
    }
    for win in words.windows(5) {
        let joined = win.join(" ");
        set.insert(fnv1a_64(joined.as_bytes()));
    }
    set
}

fn compute_minhash(shingles: &HashSet<u64>) -> [u64; 64] {
    let mut sig = [u64::MAX; 64];
    for &shingle in shingles {
        for (i, slot) in sig.iter_mut().enumerate() {
            let seed = (i as u64)
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(0xBF58_476D_1CE4_E5B9);
            let h = splitmix64(shingle ^ seed);
            if h < *slot {
                *slot = h;
            }
        }
    }
    sig
}

fn band_key(sig: &[u64; 64], band_idx: usize) -> u64 {
    let start = band_idx * DedupPipeline::ROWS_PER_BAND;
    let mut acc = 0xcbf2_9ce4_8422_2325u64;
    for &val in &sig[start..start + DedupPipeline::ROWS_PER_BAND] {
        acc ^= val;
        acc = acc.wrapping_mul(0x1000_0000_01b3);
    }
    acc
}

fn jaccard_similarity(a: &HashSet<u64>, b: &HashSet<u64>) -> f64 {
    let inter = a.intersection(b).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        1.0
    } else {
        inter as f64 / union as f64
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}
