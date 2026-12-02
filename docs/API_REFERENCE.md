# Graverburg-1 HTTP API Reference

Start the inference server from a saved checkpoint:

```bash
graverburg --device auto serve \
  --ckpt artifacts/demo/ckpt \
  --tokenizer artifacts/demo/tokenizer.json \
  --addr 127.0.0.1:8080
```

---

## Endpoints

### 1. `GET /health`
Returns `200 OK` with plain text `"graverburg-1 ok"`.

### 2. `GET /metrics`
Returns JSON runtime counters and model dimensions:
```json
{
  "model": "graverburg-1",
  "total_requests": 12,
  "total_generated_tokens": 384,
  "n_layers": 4,
  "vocab_size": 384
}
```

### 3. `POST /v1/messages` *(Anthropic Messages API Compatible)*
Separates `<|think_start|>...<|think_end|>` reasoning blocks into `"type": "thinking"` content items and final responses into `"type": "text"` content items.

**Request:**
```bash
curl -s http://127.0.0.1:8080/v1/messages \
  -H "Content-Type: application/json" \
  -d '{
    "model": "graverburg-1",
    "system": "Answer concisely.",
    "messages": [{"role": "user", "content": "Explain MLA compression."}],
    "max_tokens": 64,
    "temperature": 0.7
  }'
```

**Response:**
```json
{
  "id": "msg_graverburg_1",
  "type": "message",
  "role": "assistant",
  "model": "graverburg-1",
  "content": [
    {"type": "thinking", "thinking": "..."},
    {"type": "text", "text": "..."}
  ],
  "stop_reason": "end_turn",
  "usage": {"input_tokens": 24, "output_tokens": 32}
}
```

### 4. `POST /v1/messages/count_tokens`
Counts exact input tokens using the loaded `BpeTokenizer`:
```bash
curl -s http://127.0.0.1:8080/v1/messages/count_tokens \
  -H "Content-Type: application/json" \
  -d '{"system": "Answer concisely.", "messages": [{"role": "user", "content": "Hello"}]}'
```

### 5. `POST /v1/chat/completions` *(OpenAI Chat Completions Compatible)*
```bash
curl -s http://127.0.0.1:8080/v1/chat/completions \
  -H "Content-Type: application/json" \
  -d '{
    "model": "graverburg-1",
    "messages": [{"role": "user", "content": "Summarize Gated DeltaNet."}],
    "max_tokens": 64,
    "temperature": 0.7
  }'
```
