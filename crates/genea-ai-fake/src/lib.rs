//! A deterministic, rule-based provider for tests and offline demonstrations.
//!
//! This is **not** an AI model. It recognises a small set of French and English
//! command patterns and emits the same typed tool calls a real model could
//! emit. Its purpose is to exercise the full conversation, tool and proposal
//! pipeline without a model file, GPU or network access.

use async_trait::async_trait;
use genea_ai_api::{
    AiResult, ChatMessage, EventStream, FinishReason, GenerateRequest, GenerateResponse,
    ModelCapabilities, ModelProvider, Role, StreamEvent, ToolCall, Usage, estimate_tokens,
};
use serde_json::{Value, json};
use std::fmt::Write as _;

#[derive(Debug, Clone)]
pub struct FakeProvider {
    capabilities: ModelCapabilities,
}

impl FakeProvider {
    #[must_use]
    pub fn new() -> Self {
        Self {
            capabilities: ModelCapabilities {
                provider_id: "fake".to_owned(),
                model: "deterministic-rule-based".to_owned(),
                max_context_tokens: 8192,
                max_output_tokens: Some(1024),
                streaming: true,
                tool_calling: true,
                structured_output: true,
                vision: false,
                audio: false,
            },
        }
    }

    fn response(content: impl Into<String>, prompt: &str) -> GenerateResponse {
        let content = content.into();
        GenerateResponse {
            usage: Usage {
                input_tokens: estimate_tokens(prompt) as u64,
                output_tokens: estimate_tokens(&content) as u64,
            },
            message: ChatMessage::assistant(content),
            finish_reason: FinishReason::Stop,
        }
    }

    fn tool_call_response(call: ToolCall, prompt: &str) -> GenerateResponse {
        GenerateResponse {
            usage: Usage {
                input_tokens: estimate_tokens(prompt) as u64,
                output_tokens: 0,
            },
            message: ChatMessage {
                role: Role::Assistant,
                content: String::new(),
                tool_calls: vec![call],
                tool_call_id: None,
                attachments: Vec::new(),
            },
            finish_reason: FinishReason::ToolCalls,
        }
    }

    fn decide(request: &GenerateRequest) -> GenerateResponse {
        let Some(user_index) = request
            .messages
            .iter()
            .rposition(|message| message.role == Role::User)
        else {
            return Self::response(
                "Je suis le fournisseur factice déterministe de genea. Posez une question sur vos données.",
                "",
            );
        };
        let user_text = request.messages[user_index].content.clone();
        let after = &request.messages[user_index + 1..];
        let calls: Vec<&ToolCall> = after
            .iter()
            .flat_map(|message| message.tool_calls.iter())
            .collect();
        let results: Vec<&ChatMessage> = after
            .iter()
            .filter(|message| message.role == Role::Tool)
            .collect();
        let intent = Intent::parse(&user_text);

        let parsed_result = results
            .last()
            .and_then(|message| serde_json::from_str::<Value>(&message.content).ok());

        let has_call = |name: &str| calls.iter().any(|call| call.name == name);

        match &intent {
            Intent::Help | Intent::Unknown => {
                if let Some(result) = parsed_result {
                    return Self::response(Self::summarize(&result), &user_text);
                }
                Self::response(help_text(), &user_text)
            }
            Intent::Search(name) => {
                if let Some(result) = parsed_result {
                    return Self::response(Self::summarize(&result), &user_text);
                }
                if name.is_empty() {
                    return Self::response("Quel nom souhaitez-vous rechercher ?", &user_text);
                }
                Self::tool_call_response(
                    ToolCall {
                        id: format!("fake-call-{}", calls.len() + 1),
                        name: "person.search".to_owned(),
                        arguments: json!({"query": name, "limit": 10}),
                    },
                    &user_text,
                )
            }
            Intent::Tree(name) | Intent::Timeline(name) => {
                let is_tree = matches!(intent, Intent::Tree(_));
                if is_tree && has_call("tree.render") {
                    return Self::response(
                        parsed_result.map_or_else(
                            || "Visualisation demandée.".to_owned(),
                            |value| Self::summarize(&value),
                        ),
                        &user_text,
                    );
                }
                if !is_tree && has_call("timeline.render") {
                    return Self::response(
                        parsed_result.map_or_else(
                            || "Chronologie demandée.".to_owned(),
                            |value| Self::summarize(&value),
                        ),
                        &user_text,
                    );
                }
                if is_tree && has_call("person.search") {
                    if let Some(id) = parsed_result
                        .as_ref()
                        .and_then(|value| value.pointer("/data/people/0/id"))
                        .and_then(Value::as_str)
                    {
                        return Self::tool_call_response(
                            ToolCall {
                                id: format!("fake-call-{}", calls.len() + 1),
                                name: "tree.render".to_owned(),
                                arguments: json!({"person_id": id, "depth": 3}),
                            },
                            &user_text,
                        );
                    }
                    return Self::response(
                        "Je n'ai trouvé aucune personne correspondant à ce nom.",
                        &user_text,
                    );
                }
                if !is_tree && has_call("person.search") {
                    if let Some(id) = parsed_result
                        .as_ref()
                        .and_then(|value| value.pointer("/data/people/0/id"))
                        .and_then(Value::as_str)
                    {
                        return Self::tool_call_response(
                            ToolCall {
                                id: format!("fake-call-{}", calls.len() + 1),
                                name: "timeline.render".to_owned(),
                                arguments: json!({"person_id": id, "limit": 100}),
                            },
                            &user_text,
                        );
                    }
                    return Self::response(
                        "Je n'ai trouvé aucune personne correspondant à ce nom.",
                        &user_text,
                    );
                }
                if name.is_empty() {
                    if is_tree {
                        return Self::response(
                            "De qui souhaitez-vous voir l'arbre ? Donnez un nom ou un identifiant.",
                            &user_text,
                        );
                    }
                    return Self::tool_call_response(
                        ToolCall {
                            id: format!("fake-call-{}", calls.len() + 1),
                            name: "timeline.render".to_owned(),
                            arguments: json!({"limit": 100}),
                        },
                        &user_text,
                    );
                }
                Self::tool_call_response(
                    ToolCall {
                        id: format!("fake-call-{}", calls.len() + 1),
                        name: "person.search".to_owned(),
                        arguments: json!({"query": name, "limit": 10}),
                    },
                    &user_text,
                )
            }
            Intent::CreatePerson(name) => {
                if let Some(result) = parsed_result {
                    return Self::response(Self::summarize(&result), &user_text);
                }
                if name.is_empty() {
                    return Self::response(
                        "Quel nom donner à cette personne ? Exemple : « crée une personne Jeanne Martin ».",
                        &user_text,
                    );
                }
                Self::tool_call_response(
                    ToolCall {
                        id: format!("fake-call-{}", calls.len() + 1),
                        name: "person.create".to_owned(),
                        arguments: json!({"name": name}),
                    },
                    &user_text,
                )
            }
        }
    }

    fn summarize(result: &Value) -> String {
        let mut text = result
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("Opération terminée.")
            .to_owned();
        if let Some(people) = result.pointer("/data/people").and_then(Value::as_array) {
            if people.is_empty() {
                text.push_str("\n\nAucune personne trouvée.");
            } else {
                text.push_str("\n\nRésultats :");
                for person in people.iter().take(10) {
                    let name = person
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("(sans nom)");
                    let id = person.get("id").and_then(Value::as_str).unwrap_or("?");
                    let _ = write!(text, "\n- {name} ({id})");
                }
            }
        }
        if result
            .pointer("/data/proposal_id")
            .and_then(Value::as_str)
            .is_some()
        {
            text.push_str(
                "\n\nUne proposition de modification attend votre confirmation dans la TUI.",
            );
        }
        text.push_str("\n\n(fournisseur factice déterministe — ce n'est pas un modèle IA)");
        text
    }
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Intent {
    Help,
    Search(String),
    Tree(String),
    Timeline(String),
    CreatePerson(String),
    Unknown,
}

impl Intent {
    fn parse(input: &str) -> Self {
        let lower = input.trim().to_lowercase();
        if lower.is_empty() {
            return Self::Unknown;
        }
        if lower.contains("aide") || lower == "help" || lower.contains("que peux-tu") {
            return Self::Help;
        }
        if lower.contains("arbre") || lower.contains("tree") {
            return Self::Tree(extract_name(
                input,
                &[
                    "arbre généalogique de ",
                    "arbre genealogique de ",
                    "arbre de ",
                    "arbre ",
                    "tree of ",
                    "tree ",
                    "montre l'arbre de ",
                ],
            ));
        }
        if lower.contains("chronologie") || lower.contains("timeline") {
            if matches!(lower.trim(), "chronologie" | "timeline") {
                return Self::Timeline(String::new());
            }
            return Self::Timeline(extract_name(
                input,
                &[
                    "chronologie de ",
                    "chronologie ",
                    "timeline de ",
                    "timeline ",
                    "montre la chronologie de ",
                ],
            ));
        }
        if lower.contains("crée")
            || lower.contains("cree")
            || lower.contains("ajoute")
            || lower.contains("nouvelle personne")
            || lower.contains("create person")
            || lower.contains("add person")
        {
            // "ajoute une source" or "ajoute un événement" is not a person.
            if !(lower.contains("relation")
                || lower.contains("source")
                || lower.contains("événement")
                || lower.contains("evenement"))
            {
                return Self::CreatePerson(extract_name(
                    input,
                    &[
                        "crée une personne ",
                        "cree une personne ",
                        "crée la personne ",
                        "cree la personne ",
                        "ajoute une personne ",
                        "ajoute la personne ",
                        "ajoute ",
                        "crée ",
                        "cree ",
                        "nouvelle personne ",
                        "create person ",
                        "add person ",
                    ],
                ));
            }
        }
        if lower.contains("cherche")
            || lower.contains("recherche")
            || lower.contains("trouve")
            || lower.contains("search")
            || lower.starts_with("qui est ")
        {
            return Self::Search(extract_name(
                input,
                &[
                    "cherche la personne ",
                    "cherche ",
                    "recherche ",
                    "trouve ",
                    "search for ",
                    "search ",
                    "qui est ",
                ],
            ));
        }
        Self::Unknown
    }
}

fn extract_name(input: &str, prefixes: &[&str]) -> String {
    let lower = input.to_lowercase();
    // The command may be preceded by a polite preamble (« Peux-tu créer une
    // personne nommée Zoé »): take what follows the phrase wherever it is,
    // never the whole sentence.
    for prefix in prefixes {
        if let Some(position) = lower.find(prefix)
            && let Some(rest) = input.get(position + prefix.len()..)
        {
            return clean_name(rest);
        }
    }
    clean_name(input)
}

fn clean_name(value: &str) -> String {
    value
        .trim()
        .trim_matches(|ch: char| {
            matches!(
                ch,
                '"' | '\'' | '«' | '»' | '?' | '!' | '.' | ',' | ';' | ':'
            )
        })
        .trim()
        .to_owned()
}

fn help_text() -> String {
    "Fournisseur factice déterministe de genea (pas un modèle IA).\n\n\
     Exemples :\n\
     - « cherche Martin »\n\
     - « crée une personne Jeanne Dupont »\n\
     - « arbre de Jeanne Dupont »\n\
     - « chronologie de Jeanne Dupont »\n\n\
     Les commandes explicites restent disponibles sans IA : /help."
        .to_owned()
}

#[async_trait]
impl ModelProvider for FakeProvider {
    fn id(&self) -> &'static str {
        "fake"
    }

    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    async fn generate(&self, request: GenerateRequest) -> AiResult<GenerateResponse> {
        Ok(Self::decide(&request))
    }

    async fn stream(&self, request: GenerateRequest) -> AiResult<EventStream> {
        let response = Self::decide(&request);
        let text = response.message.content.clone();
        let events = if text.is_empty() {
            vec![StreamEvent::Completed { response }]
        } else {
            vec![
                StreamEvent::TextDelta { text },
                StreamEvent::Completed { response },
            ]
        };
        Ok(Box::pin(futures::stream::iter(events)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(text: &str) -> GenerateRequest {
        GenerateRequest::new(vec![ChatMessage::user(text)])
    }

    #[tokio::test]
    async fn recognises_search_intent() {
        let provider = FakeProvider::new();
        let response = provider
            .generate(request("cherche Jeanne Dupont"))
            .await
            .expect("response");
        assert_eq!(response.message.tool_calls.len(), 1);
        assert_eq!(response.message.tool_calls[0].name, "person.search");
        assert_eq!(
            response.message.tool_calls[0].arguments["query"],
            "Jeanne Dupont"
        );
    }

    #[tokio::test]
    async fn recognises_person_creation() {
        let provider = FakeProvider::new();
        let response = provider
            .generate(request("crée une personne Jeanne Dupont"))
            .await
            .expect("response");
        assert_eq!(response.message.tool_calls[0].name, "person.create");
        assert_eq!(
            response.message.tool_calls[0].arguments["name"],
            "Jeanne Dupont"
        );
    }

    #[tokio::test]
    async fn summarises_tool_results_without_inventing_data() {
        let provider = FakeProvider::new();
        let messages = vec![
            ChatMessage::user("cherche Martin"),
            ChatMessage {
                role: Role::Assistant,
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "c1".to_owned(),
                    name: "person.search".to_owned(),
                    arguments: json!({"query": "Martin"}),
                }],
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage::tool_result(
                "c1",
                json!({
                    "summary": "1 personne trouvée",
                    "data": {"people": [{"id": "p1", "name": "Alice Martin"}]}
                })
                .to_string(),
            ),
        ];
        let response = provider
            .generate(GenerateRequest::new(messages))
            .await
            .expect("response");
        assert!(response.message.content.contains("Alice Martin"));
        assert!(response.message.content.contains("fournisseur factice"));
    }
}
