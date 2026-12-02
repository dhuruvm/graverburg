# `graverburg-tokenizer`

Pure-Rust Byte-Level BPE trainer and spoof-proof encoder/decoder for **Graverburg-1**.

- Reserves token IDs `0..11` for `ControlToken` delimiters (`Pad`, `Bos`, `Eos`, `DocSep`, `System`, `User`, `Assistant`, `ThinkStart`, `ThinkEnd`, `ToolCall`, `ToolResult`).
- `encode_untrusted` strictly prevents user-supplied text from forging control tokens.
- `encode_structured` and `decode_split_thinking` operate cleanly across trusted control spans and align vocabularies to hardware multiples.
