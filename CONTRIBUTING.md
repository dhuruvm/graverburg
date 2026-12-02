# Contributing to Graverburg

Thank you for helping build **Graverburg-1** and advancing **Graverburg-2**!

## Development Setup
1. Install Rust (`1.95+`, Edition `2024`) via [rustup](https://rustup.rs/).
2. Fork and clone the repository.
3. Run formatting, linting, and CPU tests locally before opening a PR:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
BURN_DEVICE=flex cargo test --workspace -j 1
```

## Coding Standards
- **Zero Python Runtime:** Keep core data, modeling, training, and serving pure Rust.
- **No Unbounded Unsafe:** Isolate `unsafe` solely to verified zero-copy boundaries (e.g., `memmap2::Mmap` on immutable `.grvpack` shards) with explicit safety comments.
- **Tests Required:** Every new architectural block or kernel must include numerical parity/shape tests (e.g., comparing full-sequence forward outputs against incremental `GraverburgState` decoding).
- **Documentation:** Update crate `README.md` files, `docs/`, and doc comments (`///`) for public structs and functions.

## Licensing
By contributing, you agree that your contributions will be dual-licensed under **MIT OR Apache-2.0** as described in [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
