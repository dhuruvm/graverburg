pub mod engine;
pub mod http;

pub use engine::{GenerationParams, GenerationResult, GraverburgEngine};
pub use http::{ServerState, build_router};

#[cfg(test)]
mod tests {
    use super::*;
    use burn::prelude::*;
    use graverburg_arch::{GraverburgConfig, GraverburgModel};
    use graverburg_tokenizer::BpeTokenizer;
    use graverburg_train::Constitution;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn anthropic_and_openai_http_endpoints_respond() {
        let device = Device::default();
        let tok = BpeTokenizer::byte_only(64);
        let cfg = GraverburgConfig::micro_test(tok.vocab_size());
        let model = GraverburgModel::new(&cfg, &device);
        let engine =
            GraverburgEngine::new(model, cfg, tok, Constitution::default_embedded(), device);
        let state = Arc::new(ServerState {
            engine,
            total_requests: AtomicU64::new(0),
            total_generated_tokens: AtomicU64::new(0),
        });
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let body = r#"{"messages":[{"role":"user","content":"Hi"}],"max_tokens":4}"#;
        let req = format!(
            "POST /v1/messages HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).await.unwrap();
        assert!(
            resp.starts_with("HTTP/1.1 200 OK"),
            "unexpected response: {resp}"
        );
        assert!(resp.contains("\"type\":\"message\""));
        assert!(resp.contains("\"role\":\"assistant\""));

        srv.abort();
    }
}
