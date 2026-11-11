//! OpenAI-compatible HTTP provider.
//!
//! This adapter works with:
//! * `llama-server` from llama.cpp serving a local GGUF model;
//! * Ollama's `/v1` compatibility endpoint;
//! * any OpenAI-compatible remote API, when explicit remote-data consent is
//!   configured.
//!
//! It is not a GGUF runtime by itself. See `docs/providers.md` and ADR 0003 for
//! the rationale and the concrete local setup.

use std::net::IpAddr;
use std::time::Duration;

use async_trait::async_trait;
use genea_ai_api::{
    AiError, AiResult, ChatMessage, FinishReason, GenerateRequest, GenerateResponse,
    ModelCapabilities, ModelProvider, ResponseFormat, Role, ToolCall, Usage,
};
use reqwest::Url;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct OpenAiConfig {
    /// Base URL ending at the API root, e.g. `http://127.0.0.1:8080/v1`.
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// Required for non-loopback hosts. Prevents accidental data exfiltration.
    pub allow_remote_data: bool,
    pub max_context_tokens: usize,
    pub max_output_tokens: Option<usize>,
    pub temperature: Option<f32>,
    pub tool_calling: bool,
    pub structured_output: bool,
    pub vision: bool,
    pub timeout_secs: u64,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8080/v1".to_owned(),
            model: "local-model".to_owned(),
            api_key: None,
            allow_remote_data: false,
            max_context_tokens: 4096,
            max_output_tokens: Some(1024),
            temperature: Some(0.2),
            tool_calling: true,
            structured_output: false,
            vision: false,
            timeout_secs: 120,
        }
    }
}

#[derive(Debug)]
pub struct OpenAiCompatibleProvider {
    client: reqwest::Client,
    endpoint: String,
    api_key: Option<String>,
    capabilities: ModelCapabilities,
    temperature: Option<f32>,
    vision: bool,
}

impl OpenAiCompatibleProvider {
    pub fn new(config: OpenAiConfig) -> AiResult<Self> {
        let url = Url::parse(&config.base_url)
            .map_err(|error| AiError::InvalidRequest(format!("invalid AI base URL: {error}")))?;
        if url.scheme() != "http" && url.scheme() != "https" {
            return Err(AiError::InvalidRequest(
                "AI base URL must use http:// or https://".to_owned(),
            ));
        }
        let host = url
            .host_str()
            .ok_or_else(|| AiError::InvalidRequest("AI base URL has no host".to_owned()))?;
        let loopback = is_loopback(host);
        if !loopback && !config.allow_remote_data {
            return Err(AiError::Unavailable(format!(
                "refusing to contact non-loopback model host {host}: set ai.allow_remote_data = true \
                 after reviewing docs/security.md"
            )));
        }
        let endpoint = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs.max(1)))
            .build()
            .map_err(|error| AiError::Transport(error.to_string()))?;
        Ok(Self {
            client,
            endpoint,
            api_key: config.api_key,
            capabilities: ModelCapabilities {
                provider_id: "openai-compatible".to_owned(),
                model: config.model,
                max_context_tokens: config.max_context_tokens,
                max_output_tokens: config.max_output_tokens,
                streaming: false,
                tool_calling: config.tool_calling,
                structured_output: config.structured_output,
                vision: config.vision,
                audio: false,
            },
            temperature: config.temperature,
            vision: config.vision,
        })
    }

    fn build_body(&self, request: &GenerateRequest) -> AiResult<Value> {
        if !request.tools.is_empty() && !self.capabilities.tool_calling {
            return Err(AiError::Unsupported(
                "this configured model is declared without tool-calling support".to_owned(),
            ));
        }
        if !self.vision
            && request
                .messages
                .iter()
                .any(|message| !message.attachments.is_empty())
        {
            return Err(AiError::Unsupported(
                "this configured model does not accept image/audio attachments".to_owned(),
            ));
        }
        if request.response_format.is_some() && !self.capabilities.structured_output {
            return Err(AiError::Unsupported(
                "this configured model is declared without structured-output support".to_owned(),
            ));
        }

        let messages = request
            .messages
            .iter()
            .map(|message| wire_message(message, self.vision))
            .collect::<AiResult<Vec<_>>>()?;
        let mut body = json!({
            "model": self.capabilities.model,
            "messages": messages,
            "stream": false,
        });
        if !request.tools.is_empty() {
            let tools = request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        }
                    })
                })
                .collect::<Vec<_>>();
            body["tools"] = Value::Array(tools);
            body["tool_choice"] = Value::String("auto".to_owned());
        }
        let temperature = request.temperature.or(self.temperature);
        if let Some(temperature) = temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(max_tokens) = request.max_output_tokens.or(self
            .capabilities
            .max_output_tokens
            .map(|value| value as u32))
        {
            body["max_tokens"] = json!(max_tokens);
        }
        if let Some(format) = &request.response_format {
            match format {
                ResponseFormat::Text => {}
                ResponseFormat::JsonObject { schema: None } => {
                    body["response_format"] = json!({"type": "json_object"});
                }
                ResponseFormat::JsonObject {
                    schema: Some(schema),
                } => {
                    body["response_format"] = json!({
                        "type": "json_schema",
                        "json_schema": {
                            "name": "genea_response",
                            "schema": schema,
                            "strict": false
                        }
                    });
                }
            }
        }
        if !request.stop_sequences.is_empty() {
            body["stop"] = json!(request.stop_sequences);
        }
        Ok(body)
    }

    fn parse_response(value: &Value) -> AiResult<GenerateResponse> {
        let choice = value
            .pointer("/choices/0")
            .ok_or_else(|| AiError::Provider("response has no choices".to_owned()))?;
        let message = choice
            .get("message")
            .ok_or_else(|| AiError::Provider("response choice has no message".to_owned()))?;
        let content = message
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let mut tool_calls = Vec::new();
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for (index, call) in calls.iter().enumerate() {
                let function = call.get("function").ok_or_else(|| {
                    AiError::Provider("tool call has no function object".to_owned())
                })?;
                let name = function
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| AiError::Provider("tool call has no name".to_owned()))?;
                let raw_arguments = function
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                let arguments = if raw_arguments.trim().is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(raw_arguments).map_err(|error| {
                        AiError::Provider(format!(
                            "tool call {name} returned invalid JSON arguments: {error}"
                        ))
                    })?
                };
                tool_calls.push(ToolCall {
                    id: call
                        .get("id")
                        .and_then(Value::as_str)
                        .map_or_else(|| format!("call-{index}"), ToOwned::to_owned),
                    name: name.to_owned(),
                    arguments,
                });
            }
        }
        let finish_reason = match choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .unwrap_or("stop")
        {
            "stop" => FinishReason::Stop,
            "length" => FinishReason::Length,
            "tool_calls" => FinishReason::ToolCalls,
            "content_filter" => FinishReason::ContentFilter,
            _ => FinishReason::Other,
        };
        Ok(GenerateResponse {
            message: ChatMessage {
                role: Role::Assistant,
                content,
                tool_calls,
                tool_call_id: None,
                attachments: Vec::new(),
            },
            usage: Usage {
                input_tokens: value
                    .pointer("/usage/prompt_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                output_tokens: value
                    .pointer("/usage/completion_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            },
            finish_reason,
        })
    }
}

fn wire_message(message: &ChatMessage, vision: bool) -> AiResult<Value> {
    let role = match message.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };
    let content = if message.attachments.is_empty() {
        Value::String(message.content.clone())
    } else if vision {
        let mut parts = Vec::new();
        if !message.content.is_empty() {
            parts.push(json!({"type": "text", "text": message.content}));
        }
        for attachment in &message.attachments {
            parts.push(json!({
                "type": "image_url",
                "image_url": {
                    "url": format!(
                        "data:{};base64,{}",
                        attachment.mime_type, attachment.data_base64
                    )
                }
            }));
        }
        Value::Array(parts)
    } else {
        return Err(AiError::Unsupported(
            "attachments require a vision-capable provider".to_owned(),
        ));
    };
    let mut wire = json!({"role": role, "content": content});
    if !message.tool_calls.is_empty() {
        wire["tool_calls"] = Value::Array(
            message
                .tool_calls
                .iter()
                .map(|call| {
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": {
                            "name": call.name,
                            "arguments": call.arguments.to_string(),
                        }
                    })
                })
                .collect(),
        );
    }
    if let Some(tool_call_id) = &message.tool_call_id {
        wire["tool_call_id"] = Value::String(tool_call_id.clone());
    }
    Ok(wire)
}

fn is_loopback(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    host.parse::<IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

#[async_trait]
impl ModelProvider for OpenAiCompatibleProvider {
    fn id(&self) -> &'static str {
        "openai-compatible"
    }

    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    async fn generate(&self, request: GenerateRequest) -> AiResult<GenerateResponse> {
        let body = self.build_body(&request)?;
        let mut builder = self.client.post(&self.endpoint).json(&body);
        if let Some(key) = &self.api_key {
            builder = builder.bearer_auth(key);
        }
        let response = builder.send().await.map_err(|error| {
            AiError::Transport(format!("could not reach {}: {error}", self.endpoint))
        })?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| AiError::Transport(error.to_string()))?;
        if !status.is_success() {
            let preview: String = text.chars().take(2000).collect();
            return Err(AiError::Provider(format!(
                "model endpoint returned HTTP {status}: {preview}"
            )));
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            AiError::Provider(format!(
                "invalid JSON response from model endpoint: {error}"
            ))
        })?;
        Self::parse_response(&value)
    }

    async fn health_check(&self) -> AiResult<()> {
        let base = self
            .endpoint
            .strip_suffix("/chat/completions")
            .unwrap_or(&self.endpoint);
        let mut builder = self.client.get(format!("{base}/models"));
        if let Some(key) = &self.api_key {
            builder = builder.bearer_auth(key);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| AiError::Transport(format!("model health check failed: {error}")))?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(AiError::Provider(format!(
                "model health check returned HTTP {}",
                response.status()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genea_ai_api::ToolSpec;

    fn provider(config: OpenAiConfig) -> OpenAiCompatibleProvider {
        OpenAiCompatibleProvider::new(config).expect("provider")
    }

    #[test]
    fn remote_hosts_require_explicit_consent() {
        let config = OpenAiConfig {
            base_url: "https://api.example.org/v1".to_owned(),
            ..OpenAiConfig::default()
        };
        assert!(OpenAiCompatibleProvider::new(config).is_err());
        let config = OpenAiConfig {
            base_url: "https://api.example.org/v1".to_owned(),
            allow_remote_data: true,
            ..OpenAiConfig::default()
        };
        assert!(OpenAiCompatibleProvider::new(config).is_ok());
    }

    #[test]
    fn loopback_hosts_do_not_require_consent() {
        for url in [
            "http://127.0.0.1:8080/v1",
            "http://localhost:11434/v1",
            "http://[::1]:8080/v1",
        ] {
            let config = OpenAiConfig {
                base_url: url.to_owned(),
                ..OpenAiConfig::default()
            };
            assert!(
                OpenAiCompatibleProvider::new(config).is_ok(),
                "url {url} should be local"
            );
        }
    }

    #[test]
    fn tool_requests_map_to_openai_shape() {
        let provider = provider(OpenAiConfig::default());
        let request =
            GenerateRequest::new(vec![ChatMessage::user("Bonjour")]).with_tools(vec![ToolSpec {
                name: "person.search".to_owned(),
                description: "Search people".to_owned(),
                parameters: json!({"type": "object"}),
            }]);
        let body = provider.build_body(&request).expect("body");
        assert_eq!(body["tools"][0]["function"]["name"], "person.search");
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["messages"][0]["role"], "user");
    }

    #[test]
    fn parses_tool_calls_and_usage() {
        let value = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "person.search",
                            "arguments": "{\"query\":\"Martin\"}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 12, "completion_tokens": 4}
        });
        let response = OpenAiCompatibleProvider::parse_response(&value).expect("response");
        assert_eq!(response.message.tool_calls[0].name, "person.search");
        assert_eq!(response.message.tool_calls[0].arguments["query"], "Martin");
        assert_eq!(response.finish_reason, FinishReason::ToolCalls);
        assert_eq!(response.usage.input_tokens, 12);
    }

    #[test]
    fn malformed_tool_arguments_are_rejected() {
        let value = json!({
            "choices": [{
                "message": {
                    "content": "",
                    "tool_calls": [{
                        "id": "call_1",
                        "function": {"name": "person.search", "arguments": "{not json"}
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });
        assert!(OpenAiCompatibleProvider::parse_response(&value).is_err());
    }

    #[test]
    fn attachments_are_rejected_without_vision_capability() {
        let provider = provider(OpenAiConfig::default());
        let mut message = ChatMessage::user("Que contient cette image ?");
        message.attachments.push(genea_ai_api::Attachment {
            mime_type: "image/png".to_owned(),
            data_base64: "AAAA".to_owned(),
        });
        let request = GenerateRequest::new(vec![message]);
        assert!(provider.build_body(&request).is_err());
    }
}
