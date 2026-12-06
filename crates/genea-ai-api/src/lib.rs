//! Model provider contract.
//!
//! No provider feature is assumed. Consumers must consult
//! [`ModelCapabilities`] before relying on streaming, tool calling,
//! structured output, images or audio.

use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AiError {
    #[error("model provider is unavailable: {0}")]
    Unavailable(String),
    #[error("unsupported feature: {0}")]
    Unsupported(String),
    #[error("invalid model request: {0}")]
    InvalidRequest(String),
    #[error("model transport error: {0}")]
    Transport(String),
    #[error("model provider error: {0}")]
    Provider(String),
    #[error("model generation was cancelled")]
    Cancelled,
}

pub type AiResult<T> = std::result::Result<T, AiError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub provider_id: String,
    pub model: String,
    pub max_context_tokens: usize,
    pub max_output_tokens: Option<usize>,
    pub streaming: bool,
    pub tool_calling: bool,
    pub structured_output: bool,
    pub vision: bool,
    pub audio: bool,
}

impl ModelCapabilities {
    #[must_use]
    pub fn minimal(provider_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            model: model.into(),
            max_context_tokens: 4096,
            max_output_tokens: Some(1024),
            streaming: false,
            tool_calling: false,
            structured_output: false,
            vision: false,
            audio: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub mime_type: String,
    /// Base64-encoded bytes. Providers that do not support the media type must
    /// reject the request explicitly rather than silently dropping it.
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

impl ChatMessage {
    #[must_use]
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: Vec::new(),
        }
    }

    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: Vec::new(),
        }
    }

    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: Vec::new(),
        }
    }

    #[must_use]
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            attachments: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_tool_calls(mut self, tool_calls: Vec<ToolCall>) -> Self {
        self.tool_calls = tool_calls;
        self
    }

    /// Role invariants a provider may rely on: only an assistant carries
    /// tool calls, only a tool result carries a tool call id (and must), and
    /// attachments are user input. The fields are public for serde, so this
    /// is enforced at the wire boundary rather than by construction.
    pub fn validate(&self) -> Result<(), AiError> {
        let invalid = match self.role {
            Role::System | Role::User => !self.tool_calls.is_empty() || self.tool_call_id.is_some(),
            Role::Assistant => self.tool_call_id.is_some(),
            Role::Tool => self.tool_call_id.is_none() || !self.tool_calls.is_empty(),
        };
        if invalid {
            return Err(AiError::InvalidRequest(format!(
                "malformed {:?} message: tool_calls={} tool_call_id={:?}",
                self.role,
                self.tool_calls.len(),
                self.tool_call_id
            )));
        }
        if !self.attachments.is_empty() && self.role != Role::User {
            return Err(AiError::InvalidRequest(
                "attachments are only valid on user messages".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments object.
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {
    Text,
    JsonObject { schema: Option<Value> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerateRequest {
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
    pub temperature: Option<f32>,
    pub max_output_tokens: Option<u32>,
    pub response_format: Option<ResponseFormat>,
    #[serde(default)]
    pub stop_sequences: Vec<String>,
}

impl GenerateRequest {
    #[must_use]
    pub fn new(messages: Vec<ChatMessage>) -> Self {
        Self {
            messages,
            tools: Vec::new(),
            temperature: None,
            max_output_tokens: None,
            response_format: None,
            stop_sequences: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_tools(mut self, tools: Vec<ToolSpec>) -> Self {
        self.tools = tools;
        self
    }

    #[must_use]
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerateResponse {
    pub message: ChatMessage,
    pub usage: Usage,
    pub finish_reason: FinishReason,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StreamEvent {
    TextDelta { text: String },
    ToolCall { call: ToolCall },
    Completed { response: GenerateResponse },
    Error { message: String },
}

pub type EventStream = Pin<Box<dyn Stream<Item = StreamEvent> + Send>>;

/// A replaceable inference engine.
///
/// `generate` is the minimum; streaming is optional and must fail explicitly
/// when unsupported. No implementation may send data off-device unless its
/// construction already required explicit remote consent.
#[async_trait]
pub trait ModelProvider: Send + Sync {
    fn id(&self) -> &str;
    fn capabilities(&self) -> &ModelCapabilities;

    async fn generate(&self, request: GenerateRequest) -> AiResult<GenerateResponse>;

    async fn stream(&self, request: GenerateRequest) -> AiResult<EventStream> {
        let _ = request;
        Err(AiError::Unsupported(
            "this provider does not implement streaming".to_owned(),
        ))
    }

    async fn health_check(&self) -> AiResult<()> {
        Ok(())
    }
}

/// Estimate token usage cheaply for context budgeting. Providers should return
/// real usage when available; this is a conservative fallback (4 bytes/token).
#[must_use]
pub fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}
