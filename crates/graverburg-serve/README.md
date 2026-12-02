# `graverburg-serve`

Hybrid-state autoregressive inference engine and Axum HTTP server for **Graverburg-1**.

- `GraverburgEngine`: Stateful `DeltaNetState` + `MlaKvCache` decoding with Top-$k$, Top-$p$, temperature, repetition penalty, and constitutional compliance scoring.
- `build_router`: Exposes `/health`, `/metrics`, Anthropic-compatible `/v1/messages` + `/v1/messages/count_tokens`, and OpenAI-compatible `/v1/chat/completions`.
