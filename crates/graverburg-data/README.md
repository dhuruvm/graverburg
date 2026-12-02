# `graverburg-data`

High-throughput Rust data curation and zero-copy packed dataset crate for **Graverburg-1**.

- `DedupPipeline`: Two-stage BLAKE3 exact deduplication + 64-hash MinHash LSH fuzzy deduplication (`16 bands × 4 rows`).
- `GrvpackWriter` & `MmapGrvpackDataset`: Writes and memory-maps flat `.grvpack` (`GRVPACK1`) binary shards with `tokens`, `cu_seqlens` document boundaries, and bit-packed `loss_mask`.
