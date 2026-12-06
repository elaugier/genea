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

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;
use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use genea_ai_api::{
    AiError, AiResult, ChatMessage, EventStream, FinishReason, GenerateRequest, GenerateResponse,
    ModelCapabilities, ModelProvider, ResponseFormat, Role, StreamEvent, ToolCall, Usage,
};
use reqwest::Url;
use serde_json::{Value, json};

#[derive(Clone)]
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
    /// Server-sent events streaming. Disable for endpoints that reject the
    /// `stream` parameter.
    pub streaming: bool,
}

/// Masks a secret in `Debug` output while still showing whether it is set.
fn masked(secret: Option<&String>) -> &'static str {
    if secret.is_some() { "<set>" } else { "<unset>" }
}

impl std::fmt::Debug for OpenAiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiConfig")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &masked(self.api_key.as_ref()))
            .field("allow_remote_data", &self.allow_remote_data)
            .field("timeout_secs", &self.timeout_secs)
            .finish_non_exhaustive()
    }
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
            streaming: true,
        }
    }
}

pub struct OpenAiCompatibleProvider {
    client: reqwest::Client,
    endpoint: String,
    api_key: Option<String>,
    capabilities: ModelCapabilities,
    temperature: Option<f32>,
    vision: bool,
    /// Total budget of a non-streamed request.
    timeout: Duration,
}

impl std::fmt::Debug for OpenAiCompatibleProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiCompatibleProvider")
            .field("endpoint", &self.endpoint)
            .field("api_key", &masked(self.api_key.as_ref()))
            .field("capabilities", &self.capabilities)
            .finish_non_exhaustive()
    }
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
        if !url.username().is_empty() || url.password().is_some() {
            // They would be echoed in every error message naming the endpoint.
            return Err(AiError::InvalidRequest(
                "AI base URL must not embed credentials; use ai.api_key_env".to_owned(),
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
        let timeout = Duration::from_secs(config.timeout_secs.max(1));
        let client = reqwest::Client::builder()
            // A stream may legitimately last longer than any total budget:
            // bound the connection and each period of silence instead.
            .connect_timeout(timeout)
            .read_timeout(timeout)
            // The loopback / `allow_remote_data` decision is made on the
            // configured URL only: following a redirect would send the
            // conversation (and the API key) to a host that was never checked.
            .redirect(reqwest::redirect::Policy::none())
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
                tool_calling: config.tool_calling,
                structured_output: config.structured_output,
                vision: config.vision,
                audio: false,
                streaming: config.streaming,
            },
            temperature: config.temperature,
            vision: config.vision,
            timeout,
        })
    }

    /// Sends a request, retrying a bounded number of times when the server is
    /// starting or saturated (connection refused, 429, 502, 503, 504). The
    /// user message is already stored at this point: failing on the first
    /// hiccup would make the user send it twice.
    async fn send_with_retry(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> AiResult<reqwest::Response> {
        const MAX_RETRIES: u32 = 2;
        const MAX_DELAY: Duration = Duration::from_secs(10);
        let mut attempt = 0;
        loop {
            let retryable = attempt < MAX_RETRIES;
            let Some(request) = builder.try_clone().filter(|_| retryable) else {
                return builder
                    .send()
                    .await
                    .map_err(|error| self.unreachable(&error));
            };
            let mut delay = Duration::from_millis(500 * 2_u64.pow(attempt));
            match request.send().await {
                Ok(response) if matches!(response.status().as_u16(), 429 | 502 | 503 | 504) => {
                    if let Some(seconds) = response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.trim().parse::<u64>().ok())
                    {
                        delay = Duration::from_secs(seconds);
                    }
                }
                Ok(response) => return Ok(response),
                Err(error) if error.is_connect() => {}
                Err(error) => return Err(self.unreachable(&error)),
            }
            tokio::time::sleep(delay.min(MAX_DELAY)).await;
            attempt += 1;
        }
    }

    fn unreachable(&self, error: &reqwest::Error) -> AiError {
        AiError::Transport(format!("could not reach {}: {error}", self.endpoint))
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
            for call in calls {
                let function = call.get("function").ok_or_else(|| {
                    AiError::Provider("tool call has no function object".to_owned())
                })?;
                let name = function
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| AiError::Provider("tool call has no name".to_owned()))?;
                // Most servers send the arguments as a JSON string; some send
                // the object itself.
                let arguments = match function.get("arguments") {
                    None | Some(Value::Null) => json!({}),
                    Some(Value::String(raw)) if raw.trim().is_empty() => json!({}),
                    Some(Value::String(raw)) => serde_json::from_str(raw).map_err(|error| {
                        AiError::Provider(format!(
                            "tool call {name} returned invalid JSON arguments: {error}"
                        ))
                    })?,
                    Some(object) => object.clone(),
                };
                tool_calls.push(ToolCall {
                    id: call
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map_or_else(fallback_call_id, ToOwned::to_owned),
                    name: name.to_owned(),
                    arguments,
                });
            }
        }
        let finish_reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map_or(FinishReason::Stop, parse_finish_reason);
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
    // Reject locally rather than letting the provider answer a bare 400.
    message.validate()?;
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

fn parse_finish_reason(reason: &str) -> FinishReason {
    match reason {
        "stop" => FinishReason::Stop,
        "length" => FinishReason::Length,
        "tool_calls" => FinishReason::ToolCalls,
        "content_filter" => FinishReason::ContentFilter,
        _ => FinishReason::Other,
    }
}

/// Upper bounds protecting the process from a runaway or faulty server.
const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Identifier for a tool call the server left unnamed. It must be unique
/// across turns, because the whole history is sent back with these ids.
fn fallback_call_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!(
        "call-{nanos:x}-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// Incremental tool call assembled from streamed `delta.tool_calls` fragments.
#[derive(Debug, Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

/// Incremental decoder for the `OpenAI` server-sent-events format.
///
/// Feed raw bytes with [`SseDecoder::push_bytes`]; complete SSE events are
/// translated into [`StreamEvent`]s. Call [`SseDecoder::finish`] once the
/// transport ends to flush the terminal `Completed` event. This type is pure
/// (no I/O) so the wire format can be unit-tested without a server.
#[derive(Debug, Default)]
struct SseDecoder {
    buffer: Vec<u8>,
    data_lines: Vec<String>,
    content: String,
    tool_calls: BTreeMap<usize, PartialToolCall>,
    finish_reason: Option<FinishReason>,
    usage: Usage,
    completed: bool,
    /// Bytes accumulated in `content` and tool-call arguments.
    accumulated: usize,
    overflowed: bool,
}

impl SseDecoder {
    fn push_bytes(&mut self, bytes: &[u8]) -> Vec<StreamEvent> {
        if self.completed {
            return Vec::new();
        }
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        if self.overflowed {
            self.buffer.clear();
            return events;
        }
        if self.buffer.len() > MAX_SSE_LINE_BYTES && !self.buffer.contains(&b'\n') {
            self.overflow(&mut events, "a server-sent event line");
            return events;
        }
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let raw: Vec<u8> = self.buffer.drain(..=position).collect();
            let line = String::from_utf8_lossy(&raw);
            self.handle_line(line.trim_end_matches(['\r', '\n']), &mut events);
        }
        events
    }

    /// Stops accumulating and reports the failure once; the orchestrator
    /// turns an error before completion into a failed turn.
    fn overflow(&mut self, events: &mut Vec<StreamEvent>, what: &str) {
        if !self.overflowed {
            self.overflowed = true;
            self.buffer.clear();
            events.push(StreamEvent::Error {
                message: format!("model stream aborted: {what} exceeds the size limit"),
            });
        }
    }

    /// Flushes any pending bytes and emits the terminal `Completed` event.
    fn finish(&mut self) -> Vec<StreamEvent> {
        if self.completed {
            return Vec::new();
        }
        self.completed = true;
        let mut events = Vec::new();
        if !self.buffer.is_empty() {
            let rest = std::mem::take(&mut self.buffer);
            let text = String::from_utf8_lossy(&rest);
            for line in text.lines() {
                self.handle_line(line.trim_end_matches('\r'), &mut events);
            }
            self.dispatch(&mut events);
        }
        let mut tool_calls = Vec::new();
        for (_, partial) in std::mem::take(&mut self.tool_calls) {
            let arguments = if partial.arguments.trim().is_empty() {
                json!({})
            } else {
                match serde_json::from_str(&partial.arguments) {
                    Ok(value) => value,
                    Err(error) => {
                        events.push(StreamEvent::Error {
                            message: format!(
                                "tool call {} returned invalid JSON arguments: {error}",
                                partial.name
                            ),
                        });
                        continue;
                    }
                }
            };
            tool_calls.push(ToolCall {
                id: if partial.id.is_empty() {
                    fallback_call_id()
                } else {
                    partial.id
                },
                name: partial.name,
                arguments,
            });
        }
        let finish_reason = self.finish_reason.unwrap_or(if tool_calls.is_empty() {
            FinishReason::Stop
        } else {
            FinishReason::ToolCalls
        });
        events.push(StreamEvent::Completed {
            response: GenerateResponse {
                message: ChatMessage {
                    role: Role::Assistant,
                    content: std::mem::take(&mut self.content),
                    tool_calls,
                    tool_call_id: None,
                    attachments: Vec::new(),
                },
                usage: self.usage,
                finish_reason,
            },
        });
        events
    }

    fn handle_line(&mut self, line: &str, events: &mut Vec<StreamEvent>) {
        if line.is_empty() {
            self.dispatch(events);
        } else if let Some(payload) = line.strip_prefix("data:") {
            self.data_lines.push(payload.trim_start().to_owned());
        }
        // `event:`, `id:` and comment lines carry no payload we need.
    }

    fn dispatch(&mut self, events: &mut Vec<StreamEvent>) {
        if self.data_lines.is_empty() {
            return;
        }
        let payload = self.data_lines.join("\n");
        self.data_lines.clear();
        let payload = payload.trim();
        if payload == "[DONE]" {
            return;
        }
        match serde_json::from_str::<Value>(payload) {
            Ok(chunk) => self.handle_chunk(&chunk, events),
            Err(error) => events.push(StreamEvent::Error {
                message: format!("invalid SSE payload from model endpoint: {error}"),
            }),
        }
    }

    fn handle_chunk(&mut self, chunk: &Value, events: &mut Vec<StreamEvent>) {
        if let Some(usage) = chunk.get("usage") {
            self.usage.input_tokens = usage
                .get("prompt_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(self.usage.input_tokens);
            self.usage.output_tokens = usage
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(self.usage.output_tokens);
        }
        let Some(choice) = chunk.pointer("/choices/0") else {
            return;
        };
        if let Some(delta) = choice.get("delta") {
            if self.overflowed {
                return;
            }
            if self.accumulated > MAX_RESPONSE_BYTES {
                self.overflow(events, "the response");
                return;
            }
            if let Some(text) = delta.get("content").and_then(Value::as_str)
                && !text.is_empty()
            {
                self.accumulated += text.len();
                if self.accumulated > MAX_RESPONSE_BYTES {
                    self.overflow(events, "the response");
                    return;
                }
                self.content.push_str(text);
                events.push(StreamEvent::TextDelta {
                    text: text.to_owned(),
                });
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty());
                    let index = match call
                        .get("index")
                        .and_then(Value::as_u64)
                        .and_then(|index| usize::try_from(index).ok())
                    {
                        Some(index) => index,
                        // Servers that omit `index`: a fragment carrying a new
                        // id opens a new call, anything else continues the
                        // latest one.
                        None => match self.tool_calls.iter().next_back() {
                            Some((last, partial)) if id.is_none_or(|id| id == partial.id) => *last,
                            Some((last, _)) => last + 1,
                            None => 0,
                        },
                    };
                    let partial = self.tool_calls.entry(index).or_default();
                    // `id` and `name` are sent whole; servers that repeat them
                    // on every fragment must not have them concatenated.
                    if let Some(id) = id
                        && partial.id.is_empty()
                    {
                        partial.id.push_str(id);
                    }
                    if let Some(function) = call.get("function") {
                        if let Some(name) = function.get("name").and_then(Value::as_str)
                            && partial.name.is_empty()
                        {
                            partial.name.push_str(name);
                        }
                        if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                            self.accumulated += arguments.len();
                            partial.arguments.push_str(arguments);
                        }
                    }
                }
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(parse_finish_reason(reason));
        }
    }
}

/// State driving the SSE byte stream inside `futures::stream::unfold`.
struct SseStreamState {
    inner: Pin<Box<dyn Stream<Item = std::result::Result<Vec<u8>, String>> + Send>>,
    decoder: SseDecoder,
    queue: VecDeque<StreamEvent>,
    ended: bool,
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
        let mut builder = self
            .client
            .post(&self.endpoint)
            .timeout(self.timeout)
            .json(&body);
        if let Some(key) = &self.api_key {
            builder = builder.bearer_auth(key);
        }
        let response = self.send_with_retry(builder).await?;
        let status = response.status();
        if response
            .content_length()
            .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
        {
            return Err(AiError::Provider(format!(
                "model response larger than {MAX_RESPONSE_BYTES} bytes"
            )));
        }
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

    async fn stream(&self, request: GenerateRequest) -> AiResult<EventStream> {
        if !self.capabilities.streaming {
            return Err(AiError::Unsupported(
                "streaming is disabled in the provider configuration".to_owned(),
            ));
        }
        let mut body = self.build_body(&request)?;
        body["stream"] = Value::Bool(true);
        // Requests real token usage in the final chunk; servers that ignore
        // this option simply report zero usage.
        body["stream_options"] = json!({"include_usage": true});
        let mut builder = self.client.post(&self.endpoint).json(&body);
        if let Some(key) = &self.api_key {
            builder = builder.bearer_auth(key);
        }
        let response = self.send_with_retry(builder).await?;
        let status = response.status();
        if !status.is_success() {
            let text = response
                .text()
                .await
                .map_err(|error| AiError::Transport(error.to_string()))?;
            let preview: String = text.chars().take(2000).collect();
            return Err(AiError::Provider(format!(
                "model endpoint returned HTTP {status}: {preview}"
            )));
        }
        let inner = Box::pin(response.bytes_stream().map(|item| {
            item.map(|bytes| bytes.to_vec())
                .map_err(|error| error.to_string())
        }));
        let state = SseStreamState {
            inner,
            decoder: SseDecoder::default(),
            queue: VecDeque::new(),
            ended: false,
        };
        Ok(Box::pin(futures::stream::unfold(
            state,
            |mut state| async move {
                loop {
                    if let Some(event) = state.queue.pop_front() {
                        return Some((event, state));
                    }
                    if state.ended {
                        return None;
                    }
                    match state.inner.next().await {
                        Some(Ok(bytes)) => {
                            state.queue.extend(state.decoder.push_bytes(&bytes));
                        }
                        Some(Err(message)) => {
                            state.queue.push_back(StreamEvent::Error { message });
                            state.ended = true;
                        }
                        None => {
                            state.queue.extend(state.decoder.finish());
                            state.ended = true;
                        }
                    }
                }
            },
        )))
    }

    async fn health_check(&self) -> AiResult<()> {
        let base = self
            .endpoint
            .strip_suffix("/chat/completions")
            .unwrap_or(&self.endpoint);
        let mut builder = self
            .client
            .get(format!("{base}/models"))
            .timeout(self.timeout);
        if let Some(key) = &self.api_key {
            builder = builder.bearer_auth(key);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| AiError::Transport(format!("model health check failed: {error}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(AiError::Provider(format!(
                "model health check returned HTTP {status}"
            )));
        }
        let text = response
            .text()
            .await
            .map_err(|error| AiError::Transport(error.to_string()))?;
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            AiError::Provider(format!(
                "invalid /models response from model endpoint: {error}"
            ))
        })?;
        let configured = self.capabilities.model.as_str();
        let present = value
            .get("data")
            .and_then(Value::as_array)
            .is_some_and(|models| {
                models
                    .iter()
                    .filter_map(|model| model.get("id"))
                    .filter_map(Value::as_str)
                    .any(|id| id == configured)
            });
        if present {
            Ok(())
        } else {
            Err(AiError::Provider(format!(
                "configured model {configured:?} is not listed by the model endpoint"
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

    async fn spawn_models_server(body: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let address = listener.local_addr().expect("local address");
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut buffer = [0_u8; 4096];
            let _ = socket.read(&mut buffer).await.expect("read request");
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write response");
        });
        format!("http://{address}/v1")
    }

    #[tokio::test]
    async fn health_check_accepts_the_configured_model_when_listed() {
        let base_url = spawn_models_server(
            r#"{"object":"list","data":[{"id":"phi4-mini:latest"},{"id":"autre"}]}"#,
        )
        .await;
        let provider = provider(OpenAiConfig {
            base_url,
            model: "phi4-mini:latest".to_owned(),
            ..OpenAiConfig::default()
        });
        provider.health_check().await.expect("healthy provider");
    }

    #[tokio::test]
    async fn health_check_rejects_a_missing_configured_model() {
        let base_url = spawn_models_server(r#"{"object":"list","data":[{"id":"autre"}]}"#).await;
        let provider = provider(OpenAiConfig {
            base_url,
            model: "phi4-mini:latest".to_owned(),
            ..OpenAiConfig::default()
        });
        let error = provider.health_check().await.expect_err("missing model");
        assert!(error.to_string().contains("phi4-mini:latest"));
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

    #[test]
    fn stream_is_rejected_when_disabled() {
        let config = OpenAiConfig {
            streaming: false,
            ..OpenAiConfig::default()
        };
        let provider = provider(config);
        assert!(!provider.capabilities().streaming);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let result = runtime
            .block_on(provider.stream(GenerateRequest::new(vec![ChatMessage::user("Bonjour")])));
        assert!(matches!(result, Err(AiError::Unsupported(_))));
    }

    fn decode(chunks: &[&str]) -> Vec<StreamEvent> {
        let mut decoder = SseDecoder::default();
        let mut events = Vec::new();
        for chunk in chunks {
            events.extend(decoder.push_bytes(chunk.as_bytes()));
        }
        events.extend(decoder.finish());
        events
    }

    #[test]
    fn sse_decodes_text_deltas_and_usage() {
        let events = decode(&[
            "data: {\"choices\":[{\"delta\":{\"content\":\"Bonjour\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" monde\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n",
        ]);
        assert_eq!(
            events,
            vec![
                StreamEvent::TextDelta {
                    text: "Bonjour".to_owned()
                },
                StreamEvent::TextDelta {
                    text: " monde".to_owned()
                },
                StreamEvent::Completed {
                    response: GenerateResponse {
                        message: ChatMessage {
                            role: Role::Assistant,
                            content: "Bonjour monde".to_owned(),
                            tool_calls: Vec::new(),
                            tool_call_id: None,
                            attachments: Vec::new(),
                        },
                        usage: Usage {
                            input_tokens: 5,
                            output_tokens: 2,
                        },
                        finish_reason: FinishReason::Stop,
                    },
                },
            ]
        );
    }

    #[test]
    fn sse_handles_chunk_boundaries_and_split_lines() {
        // A single SSE event split across arbitrary byte boundaries.
        let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"héllo\"}}]}\n\nda";
        let events = decode(&[&payload[..20], &payload[20..], "ta: [DONE]\n\n"]);
        assert!(matches!(events[0], StreamEvent::TextDelta { .. }));
        assert!(matches!(events.last(), Some(StreamEvent::Completed { .. })));
    }

    #[test]
    fn sse_reassembles_fragmented_tool_calls() {
        let events = decode(&[
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"person.search\",\"arguments\":\"{\\\"que\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"ry\\\":\\\"Martin\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        ]);
        let Some(StreamEvent::Completed { response }) = events.last() else {
            panic!("expected a Completed event, got {events:?}");
        };
        assert_eq!(response.finish_reason, FinishReason::ToolCalls);
        assert_eq!(response.message.tool_calls.len(), 1);
        let call = &response.message.tool_calls[0];
        assert_eq!(call.id, "call_1");
        assert_eq!(call.name, "person.search");
        assert_eq!(call.arguments["query"], "Martin");
    }

    #[test]
    fn sse_reports_invalid_arguments_without_panicking() {
        let events = decode(&[
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c\",\"function\":{\"name\":\"x\",\"arguments\":\"{bad\"}}]}}]}\n\n",
            "data: [DONE]\n\n",
        ]);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::Error { .. }))
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::Completed { .. }))
        );
    }

    fn completed_calls(events: &[StreamEvent]) -> Vec<ToolCall> {
        events
            .iter()
            .find_map(|event| match event {
                StreamEvent::Completed { response } => Some(response.message.tool_calls.clone()),
                _ => None,
            })
            .expect("completed event")
    }

    #[test]
    fn sse_keeps_calls_apart_when_the_server_omits_index() {
        let events = decode(&[
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"a\",\"function\":{\"name\":\"person.search\",\"arguments\":\"{\\\"query\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"arguments\":\"\\\"A\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"b\",\"function\":{\"name\":\"person.search\",\"arguments\":\"{\\\"query\\\":\\\"B\\\"}\"}}]}}]}\n\n",
            "data: [DONE]\n\n",
        ]);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, StreamEvent::Error { .. })),
            "{events:?}"
        );
        let calls = completed_calls(&events);
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(calls[0].id, "a");
        assert_eq!(calls[0].arguments, json!({"query": "A"}));
        assert_eq!(calls[1].id, "b");
        assert_eq!(calls[1].arguments, json!({"query": "B"}));
    }

    #[test]
    fn sse_does_not_concatenate_a_repeated_id_or_name() {
        let events = decode(&[
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"person.search\",\"arguments\":\"{\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"person.search\",\"arguments\":\"}\"}}]}}]}\n\n",
            "data: [DONE]\n\n",
        ]);
        let calls = completed_calls(&events);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "person.search");
    }

    #[test]
    fn an_endless_sse_line_is_reported_instead_of_buffered() {
        let mut decoder = SseDecoder::default();
        let chunk = vec![b'x'; MAX_SSE_LINE_BYTES / 2 + 1];
        let mut events = decoder.push_bytes(&chunk);
        events.extend(decoder.push_bytes(&chunk));
        events.extend(decoder.push_bytes(&chunk));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, StreamEvent::Error { .. }))
                .count(),
            1
        );
        assert!(decoder.buffer.is_empty());
    }

    #[test]
    fn object_arguments_and_missing_ids_are_accepted() {
        let response = json!({
            "choices": [{"message": {"role": "assistant", "content": "", "tool_calls": [
                {"function": {"name": "person.search", "arguments": {"query": "A"}}},
                {"function": {"name": "person.search", "arguments": "{\"query\":\"B\"}"}}
            ]}}]
        });
        let parsed = OpenAiCompatibleProvider::parse_response(&response).expect("response");
        let calls = parsed.message.tool_calls;
        assert_eq!(calls[0].arguments, json!({"query": "A"}));
        assert_eq!(calls[1].arguments, json!({"query": "B"}));
        assert_ne!(calls[0].id, calls[1].id);
    }

    #[test]
    fn secrets_stay_out_of_debug_output_and_urls() {
        let config = OpenAiConfig {
            api_key: Some("sk-secret-value".to_owned()),
            ..OpenAiConfig::default()
        };
        assert!(!format!("{config:?}").contains("sk-secret-value"));
        let provider = OpenAiCompatibleProvider::new(config).expect("provider");
        assert!(!format!("{provider:?}").contains("sk-secret-value"));

        let with_credentials = OpenAiConfig {
            base_url: "http://user:motdepasse@127.0.0.1:8080/v1".to_owned(),
            ..OpenAiConfig::default()
        };
        assert!(OpenAiCompatibleProvider::new(with_credentials).is_err());
    }

    #[tokio::test]
    async fn a_saturated_server_is_retried_before_failing_the_turn() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let body = r#"{"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#;
            let responses = [
                "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            ];
            for response in responses {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut buffer = vec![0_u8; 65_536];
                let mut read = 0;
                // Read the headers and the JSON body of the request.
                loop {
                    let count = socket.read(&mut buffer[read..]).await.expect("read");
                    read += count;
                    let text = String::from_utf8_lossy(&buffer[..read]);
                    if count == 0 || text.trim_end().ends_with('}') {
                        break;
                    }
                }
                socket.write_all(response.as_bytes()).await.expect("write");
                socket.shutdown().await.ok();
            }
        });
        let provider = OpenAiCompatibleProvider::new(OpenAiConfig {
            base_url: format!("http://{address}/v1"),
            streaming: false,
            ..OpenAiConfig::default()
        })
        .expect("provider");
        let response = provider
            .generate(GenerateRequest::new(vec![ChatMessage::user("bonjour")]))
            .await
            .expect("the second attempt succeeds");
        assert_eq!(response.message.content, "ok");
        server.await.expect("server");
    }
}
