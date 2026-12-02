use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::engine::{GenerationParams, GraverburgEngine};

pub struct ServerState {
    pub engine: GraverburgEngine,
    pub total_requests: AtomicU64,
    pub total_generated_tokens: AtomicU64,
}

#[derive(Deserialize)]
pub struct AnthropicMessageInput {
    pub role: String,
    pub content: String,
}

#[derive(Deserialize)]
pub struct AnthropicMessagesRequest {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub system: Option<String>,
    pub messages: Vec<AnthropicMessageInput>,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,
    #[serde(default = "default_temp")]
    pub temperature: f32,
}

#[derive(Serialize)]
pub struct AnthropicContentBlock {
    #[serde(rename = "type")]
    pub block_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Serialize)]
pub struct AnthropicUsage {
    pub input_tokens: usize,
    pub output_tokens: usize,
}

#[derive(Serialize)]
pub struct AnthropicMessagesResponse {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub role: &'static str,
    pub model: String,
    pub content: Vec<AnthropicContentBlock>,
    pub stop_reason: &'static str,
    pub usage: AnthropicUsage,
}

#[derive(Deserialize)]
pub struct CountTokensRequest {
    #[serde(default)]
    pub system: Option<String>,
    pub messages: Vec<AnthropicMessageInput>,
}

#[derive(Serialize)]
pub struct CountTokensResponse {
    pub input_tokens: usize,
}

#[derive(Deserialize)]
pub struct OpenAiChatRequest {
    #[serde(default)]
    pub model: Option<String>,
    pub messages: Vec<AnthropicMessageInput>,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,
    #[serde(default = "default_temp")]
    pub temperature: f32,
}

#[derive(Serialize)]
pub struct OpenAiChoiceMessage {
    pub role: &'static str,
    pub content: String,
}

#[derive(Serialize)]
pub struct OpenAiChoice {
    pub index: usize,
    pub message: OpenAiChoiceMessage,
    pub finish_reason: &'static str,
}

#[derive(Serialize)]
pub struct OpenAiChatResponse {
    pub id: String,
    pub object: &'static str,
    pub model: String,
    pub choices: Vec<OpenAiChoice>,
    pub usage: AnthropicUsage,
}

fn default_max_tokens() -> usize {
    64
}
fn default_temp() -> f32 {
    0.7
}

pub fn build_router(state: Arc<ServerState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/metrics", get(metrics))
        .route("/v1/messages", post(anthropic_messages))
        .route("/v1/messages/count_tokens", post(anthropic_count_tokens))
        .route("/v1/chat/completions", post(openai_chat))
        .with_state(state)
}

async fn health() -> &'static str {
    "graverburg-1 ok"
}

async fn metrics(State(state): State<Arc<ServerState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "model": "graverburg-1",
        "total_requests": state.total_requests.load(Ordering::Relaxed),
        "total_generated_tokens": state.total_generated_tokens.load(Ordering::Relaxed),
        "n_layers": state.engine.config.n_layers,
        "vocab_size": state.engine.config.vocab_size,
    }))
}

async fn anthropic_count_tokens(
    State(state): State<Arc<ServerState>>,
    Json(req): Json<CountTokensRequest>,
) -> Json<CountTokensResponse> {
    let prompt = join_messages(&req.messages);
    let count = state.engine.count_tokens(req.system.as_deref(), &prompt);
    Json(CountTokensResponse {
        input_tokens: count,
    })
}

async fn anthropic_messages(
    State(state): State<Arc<ServerState>>,
    Json(req): Json<AnthropicMessagesRequest>,
) -> (StatusCode, Json<AnthropicMessagesResponse>) {
    let req_id = state.total_requests.fetch_add(1, Ordering::Relaxed) + 1;
    let prompt = join_messages(&req.messages);
    let params = GenerationParams {
        max_new_tokens: req.max_tokens,
        temperature: req.temperature,
        ..Default::default()
    };

    let res = state
        .engine
        .generate(req.system.as_deref(), &prompt, &params);
    state
        .total_generated_tokens
        .fetch_add(res.output_token_count as u64, Ordering::Relaxed);

    let mut content = Vec::new();
    if !res.decoded.thinking.is_empty() {
        content.push(AnthropicContentBlock {
            block_type: "thinking",
            thinking: Some(res.decoded.thinking),
            text: None,
        });
    }
    content.push(AnthropicContentBlock {
        block_type: "text",
        thinking: None,
        text: Some(res.decoded.text),
    });

    (
        StatusCode::OK,
        Json(AnthropicMessagesResponse {
            id: format!("msg_graverburg_{req_id}"),
            kind: "message",
            role: "assistant",
            model: req.model.unwrap_or_else(|| "graverburg-1".to_string()),
            content,
            stop_reason: "end_turn",
            usage: AnthropicUsage {
                input_tokens: res.input_token_count,
                output_tokens: res.output_token_count,
            },
        }),
    )
}

async fn openai_chat(
    State(state): State<Arc<ServerState>>,
    Json(req): Json<OpenAiChatRequest>,
) -> (StatusCode, Json<OpenAiChatResponse>) {
    let req_id = state.total_requests.fetch_add(1, Ordering::Relaxed) + 1;
    let prompt = join_messages(&req.messages);
    let params = GenerationParams {
        max_new_tokens: req.max_tokens,
        temperature: req.temperature,
        enable_thinking: false,
        ..Default::default()
    };
    let res = state.engine.generate(None, &prompt, &params);
    state
        .total_generated_tokens
        .fetch_add(res.output_token_count as u64, Ordering::Relaxed);

    (
        StatusCode::OK,
        Json(OpenAiChatResponse {
            id: format!("chatcmpl_graverburg_{req_id}"),
            object: "chat.completion",
            model: req.model.unwrap_or_else(|| "graverburg-1".to_string()),
            choices: vec![OpenAiChoice {
                index: 0,
                message: OpenAiChoiceMessage {
                    role: "assistant",
                    content: res.decoded.text,
                },
                finish_reason: "stop",
            }],
            usage: AnthropicUsage {
                input_tokens: res.input_token_count,
                output_tokens: res.output_token_count,
            },
        }),
    )
}

fn join_messages(msgs: &[AnthropicMessageInput]) -> String {
    msgs.iter()
        .map(|m| format!("{}: {}", m.role, m.content))
        .collect::<Vec<_>>()
        .join("\n")
}
