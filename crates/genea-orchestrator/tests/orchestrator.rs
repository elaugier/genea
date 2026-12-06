//! End-to-end tests of the conversation loop with the deterministic provider.
//! These tests exercise the real application services, `SQLite` and local media.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use genea_ai_api::{
    AiError, AiResult, EventStream, GenerateRequest, GenerateResponse, ModelCapabilities,
    ModelProvider, Role,
};
use genea_ai_fake::FakeProvider;
use genea_application::demo::seed_demo;
use genea_application::{Actor, Application};
use genea_media_local::LocalMediaStore;
use genea_orchestrator::tools::{ToolContext, ToolRegistry};
use genea_orchestrator::{ChatOutcome, Orchestrator};
use genea_storage_sqlite::SqliteStore;
use tempfile::TempDir;

struct Harness {
    application: Arc<Application>,
    orchestrator: Orchestrator,
    _directory: TempDir,
}

async fn harness() -> Harness {
    let directory = tempfile::tempdir().expect("temp directory");
    let store = Arc::new(SqliteStore::open_in_memory().expect("sqlite"));
    let media = Arc::new(
        LocalMediaStore::open(directory.path().join("media"))
            .await
            .expect("media"),
    );
    let application = Arc::new(Application::new(
        store.clone(),
        media,
        store.clone(),
        store.clone(),
        store,
    ));
    application.migrate().await.expect("migrate");
    let orchestrator = Orchestrator::new(application.clone(), Arc::new(FakeProvider::new()));
    Harness {
        application,
        orchestrator,
        _directory: directory,
    }
}

fn tool_names(outcome: &ChatOutcome) -> Vec<&str> {
    outcome
        .tool_calls
        .iter()
        .map(|trace| trace.name.as_str())
        .collect()
}

struct RecordingFake {
    provider: FakeProvider,
    capabilities: ModelCapabilities,
    requests: Arc<Mutex<Vec<GenerateRequest>>>,
}

#[async_trait]
impl ModelProvider for RecordingFake {
    fn id(&self) -> &'static str {
        "fake-recording"
    }

    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    async fn generate(&self, request: GenerateRequest) -> AiResult<GenerateResponse> {
        self.requests
            .lock()
            .expect("requests")
            .push(request.clone());
        self.provider.generate(request).await
    }
}

#[tokio::test]
async fn every_model_turn_starts_with_the_genea_system_prompt() {
    let directory = tempfile::tempdir().expect("temp directory");
    let store = Arc::new(SqliteStore::open_in_memory().expect("sqlite"));
    let application = Arc::new(Application::new(
        store.clone(),
        Arc::new(
            LocalMediaStore::open(directory.path().join("media"))
                .await
                .expect("media"),
        ),
        store.clone(),
        store.clone(),
        store,
    ));
    application.migrate().await.expect("migrate");

    let mut capabilities = FakeProvider::new().capabilities().clone();
    capabilities.provider_id = "fake-recording".to_owned();
    capabilities.streaming = false;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let orchestrator = Orchestrator::new(
        application,
        Arc::new(RecordingFake {
            provider: FakeProvider::new(),
            capabilities,
            requests: Arc::clone(&requests),
        }),
    );

    orchestrator
        .chat(None, "bonjour")
        .await
        .expect("chat must succeed");
    let requests = requests.lock().expect("requests");
    let first = requests
        .first()
        .and_then(|request| request.messages.first())
        .expect("first message");
    assert_eq!(first.role, Role::System);
    assert!(first.content.contains("N'invente jamais"));
    assert!(first.content.contains("Utilise les outils"));
}

#[tokio::test]
async fn the_registry_exposes_nine_typed_tools() {
    let registry = ToolRegistry::standard();
    let mut names: Vec<_> = registry.specs().into_iter().map(|spec| spec.name).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "event.create",
            "person.create",
            "person.get",
            "person.search",
            "relationship.create",
            "source.attach",
            "source.create",
            "timeline.render",
            "tree.render",
        ]
    );
    for spec in registry.specs() {
        assert_eq!(spec.parameters["type"], "object");
        assert!(!spec.description.is_empty());
    }
}

#[tokio::test]
async fn search_is_answered_from_data_and_stored_in_history() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed");
    let outcome = harness
        .orchestrator
        .chat(None, "cherche Aurélie")
        .await
        .expect("chat");
    assert_eq!(tool_names(&outcome), vec!["person.search"]);
    assert!(
        outcome.reply.contains("Aurélie Verdier"),
        "{}",
        outcome.reply
    );
    assert!(outcome.proposals.is_empty());
    assert!(outcome.usage.input_tokens > 0);

    let messages = harness
        .application
        .conversation_messages(&outcome.conversation_id)
        .await
        .expect("history");
    assert_eq!(messages.len(), 4, "user, tool call, tool result, answer");
    let conversation = harness
        .application
        .get_conversation(&outcome.conversation_id)
        .await
        .expect("get")
        .expect("exists");
    assert_eq!(conversation.title, "cherche Aurélie");
}

#[tokio::test]
async fn tree_flow_chains_search_then_render() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed");
    let outcome = harness
        .orchestrator
        .chat(None, "arbre de Nour")
        .await
        .expect("chat");
    assert_eq!(
        tool_names(&outcome),
        vec!["person.search", "tree.render"],
        "reply: {}",
        outcome.reply
    );
    assert!(outcome.reply.contains("Arbre de Nour Haddad"));
    assert!(outcome.reply.contains("fournisseur factice"));
    assert!(outcome.proposals.is_empty());
    let traces = serde_json::to_value(&outcome.tool_calls).expect("serializable tool traces");
    assert_eq!(traces[0]["view"]["kind"], "search");
    assert_eq!(traces[0]["view"]["query"], "Nour");
    assert_eq!(traces[1]["view"]["kind"], "tree");
    assert_eq!(
        traces[1]["view"]["person_id"],
        traces[1]["arguments"]["person_id"]
    );
}

#[tokio::test]
async fn timeline_flow_chains_search_then_render() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed");
    let outcome = harness
        .orchestrator
        .chat(None, "chronologie de Marcel")
        .await
        .expect("chat");
    assert_eq!(
        tool_names(&outcome),
        vec!["person.search", "timeline.render"]
    );
    assert!(outcome.reply.contains("Chronologie de Marcel Verdier"));
}

#[tokio::test]
async fn a_global_timeline_needs_no_person() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed");
    let outcome = harness
        .orchestrator
        .chat(None, "chronologie")
        .await
        .expect("chat");
    assert_eq!(tool_names(&outcome), vec!["timeline.render"]);
    assert!(outcome.reply.contains("Chronologie générale"));
    let traces = serde_json::to_value(&outcome.tool_calls).expect("serializable tool traces");
    assert_eq!(traces[0]["view"]["kind"], "timeline");
    assert!(traces[0]["view"]["person_id"].is_null());
}

#[tokio::test]
async fn model_writes_become_proposals_and_do_not_touch_data() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed");
    let before = harness.application.stats().await.expect("stats").people;
    let outcome = harness
        .orchestrator
        .chat(None, "crée une personne Camille Test")
        .await
        .expect("chat");
    assert_eq!(tool_names(&outcome), vec!["person.create"]);
    assert_eq!(outcome.proposals.len(), 1);
    assert_eq!(
        outcome.proposals[0].status,
        genea_storage_api::ProposalStatus::Pending
    );
    assert_eq!(outcome.proposals[0].actor, "ai:fake");
    assert!(outcome.reply.contains("attend votre confirmation"));

    let after = harness.application.stats().await.expect("stats").people;
    assert_eq!(before, after, "a proposal must not create data");

    harness
        .application
        .accept_proposal(&outcome.proposals[0].id, &Actor::user())
        .await
        .expect("accept");
    let accepted = harness.application.stats().await.expect("stats").people;
    assert_eq!(accepted, before + 1);
}

#[tokio::test]
async fn continuing_a_conversation_keeps_its_history() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed");
    let first = harness
        .orchestrator
        .chat(None, "cherche Aurélie")
        .await
        .expect("first");
    let second = harness
        .orchestrator
        .chat(Some(&first.conversation_id), "arbre de Nour")
        .await
        .expect("second");
    assert_eq!(second.conversation_id, first.conversation_id);
    let messages = harness
        .application
        .conversation_messages(&first.conversation_id)
        .await
        .expect("history");
    assert_eq!(messages.len(), 10);
}

#[tokio::test]
async fn unknown_conversation_is_reported() {
    let harness = harness().await;
    let error = harness
        .orchestrator
        .chat(Some("missing-conversation"), "bonjour")
        .await
        .expect_err("must fail");
    assert!(error.to_string().contains("missing-conversation"));
}

#[tokio::test]
async fn direct_tool_invocation_returns_structured_data_and_errors() {
    let harness = harness().await;
    let demo = seed_demo(&harness.application).await.expect("seed");
    let context = ToolContext {
        application: harness.application.as_ref(),
        proposer: &Actor::ai("fake"),
        conversation_id: None,
    };
    let registry = ToolRegistry::standard();
    let outcome = registry
        .execute(
            "person.get",
            serde_json::json!({"person_id": demo.root.to_string()}),
            &context,
        )
        .await
        .expect("person.get");
    assert_eq!(
        outcome.data["person"]["names"][0]["value"],
        "Aurélie Verdier"
    );
    assert!(outcome.proposal.is_none());

    let missing = registry
        .execute("person.get", serde_json::json!({}), &context)
        .await;
    assert!(matches!(
        missing,
        Err(genea_orchestrator::error::ToolError::InvalidArguments { .. })
    ));

    let unknown = registry
        .execute("person.explode", serde_json::json!({}), &context)
        .await;
    assert!(matches!(
        unknown,
        Err(genea_orchestrator::error::ToolError::UnknownTool(_))
    ));

    let invalid_date = registry
        .execute(
            "event.create",
            serde_json::json!({
                "kind": "naissance",
                "participant_ids": [demo.root.to_string()],
                "date": "not-a-date"
            }),
            &context,
        )
        .await;
    assert!(invalid_date.is_err());
}

#[tokio::test]
async fn accepted_person_proposal_can_be_used_for_a_birth_in_the_same_conversation() {
    let harness = harness().await;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut capabilities = FakeProvider::new().capabilities().clone();
    capabilities.streaming = false;
    let assistant = Orchestrator::new(
        harness.application.clone(),
        Arc::new(RecordingFake {
            provider: FakeProvider::new(),
            capabilities,
            requests: requests.clone(),
        }),
    );
    let first = assistant
        .chat(None, "crée une personne Camille Exemple")
        .await
        .expect("person proposal");
    let conversation = Some(first.conversation_id.as_str());
    let proposal_id = &first.proposals[0].id;
    let birth = serde_json::json!({
        "kind": "naissance",
        "date": "1890-04-03",
        "participants": [{"person_id": proposal_id, "role": "sujet"}]
    });

    assistant
        .chat(conversation, "Je confirme")
        .await
        .expect("plain chat");
    let pending = assistant
        .invoke_tool("event.create", birth.clone(), conversation)
        .await
        .expect_err("plain chat cannot approve the creation");
    assert!(pending.to_string().contains("bouton Accepter"));
    assert_eq!(harness.application.stats().await.expect("stats").people, 0);

    harness
        .application
        .accept_proposal(proposal_id, &Actor::user())
        .await
        .expect("approval");
    let person = harness
        .application
        .find_person_by_name("Camille Exemple")
        .await
        .expect("search")
        .expect("created person");
    assert_ne!(person.id.as_str(), proposal_id);
    assistant
        .chat(conversation, "La proposition est acceptée")
        .await
        .expect("continuation");
    {
        let recorded = requests.lock().expect("recorded model requests");
        let contents: Vec<_> = recorded
            .last()
            .expect("follow-up")
            .messages
            .iter()
            .filter(|message| message.role == Role::Tool)
            .filter_map(|message| serde_json::from_str::<serde_json::Value>(&message.content).ok())
            .collect();
        let refreshed = contents
            .iter()
            .find(|content| content["data"]["proposal_id"] == *proposal_id)
            .expect("updated result of person.create");
        assert_eq!(refreshed["data"]["status"], "accepted");
        assert_eq!(refreshed["data"]["person_id"], person.id.as_str());
    }

    let cross_conversation = assistant
        .invoke_tool(
            "event.create",
            birth.clone(),
            Some("different-conversation"),
        )
        .await
        .expect_err("proposal references are scoped to their conversation");
    assert!(cross_conversation.to_string().contains("person.search"));
    let event = assistant
        .invoke_tool("event.create", birth, conversation)
        .await
        .expect("birth proposal")
        .proposal
        .expect("event proposal");
    assert_eq!(harness.application.stats().await.expect("stats").events, 0);
    harness
        .application
        .accept_proposal(&event.id, &Actor::user())
        .await
        .expect("birth approval");
    let detail = harness
        .application
        .person_detail(&person.id)
        .await
        .expect("detail");
    assert_eq!(detail.events.len(), 1);
    assert_eq!(detail.events[0].event.kind, genea_domain::EventKind::Birth);
    let tree = assistant
        .invoke_tool(
            "tree.render",
            serde_json::json!({"person_id": proposal_id}),
            conversation,
        )
        .await
        .expect("tree for the created person");
    assert_eq!(tree.data["root"]["id"], person.id.as_str());
}

#[tokio::test]
async fn invoke_tool_creates_a_proposal_without_a_model() {
    let harness = harness().await;
    let outcome = harness
        .orchestrator
        .invoke_tool(
            "source.create",
            serde_json::json!({"title": "Registre fictif"}),
            None,
        )
        .await
        .expect("invoke");
    assert!(outcome.proposal.is_some());
    assert_eq!(harness.application.stats().await.expect("stats").sources, 0);
}

#[tokio::test]
async fn streamed_deltas_reach_the_sink_and_match_the_reply() {
    let harness = harness().await;
    seed_demo(&harness.application).await.expect("seed");
    let deltas: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let outcome = harness
        .orchestrator
        .chat_streaming(None, "cherche Aurélie", &|delta: &str| {
            deltas.lock().expect("deltas").push(delta.to_owned());
        })
        .await
        .expect("chat");
    let streamed: String = std::mem::take(&mut *deltas.lock().expect("deltas")).concat();
    assert!(!streamed.is_empty(), "the fake provider streams its answer");
    assert_eq!(streamed, outcome.reply);
    assert!(streamed.contains("Aurélie Verdier"));
    // The tool round still executed normally over the streaming path.
    assert_eq!(tool_names(&outcome), vec!["person.search"]);
}

/// A provider that declares no streaming support and fails `stream` loudly,
/// so a successful turn proves the orchestrator fell back to `generate`.
struct NoStreamingFake {
    provider: FakeProvider,
    capabilities: ModelCapabilities,
}

#[async_trait]
impl ModelProvider for NoStreamingFake {
    fn id(&self) -> &'static str {
        "fake-no-streaming"
    }

    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    async fn generate(&self, request: GenerateRequest) -> AiResult<GenerateResponse> {
        self.provider.generate(request).await
    }

    async fn stream(&self, _request: GenerateRequest) -> AiResult<EventStream> {
        Err(AiError::Unsupported(
            "this test provider has no streaming".to_owned(),
        ))
    }
}

#[tokio::test]
async fn providers_without_streaming_fall_back_to_generate() {
    let directory = tempfile::tempdir().expect("temp directory");
    let store = Arc::new(SqliteStore::open_in_memory().expect("sqlite"));
    let application = Arc::new(Application::new(
        store.clone(),
        Arc::new(
            LocalMediaStore::open(directory.path().join("media"))
                .await
                .expect("media"),
        ),
        store.clone(),
        store.clone(),
        store,
    ));
    application.migrate().await.expect("migrate");
    seed_demo(&application).await.expect("seed");

    let mut capabilities = FakeProvider::new().capabilities().clone();
    capabilities.provider_id = "fake-no-streaming".to_owned();
    capabilities.streaming = false;
    let orchestrator = Orchestrator::new(
        application.clone(),
        Arc::new(NoStreamingFake {
            provider: FakeProvider::new(),
            capabilities,
        }),
    );

    let outcome = orchestrator
        .chat(None, "cherche Aurélie")
        .await
        .expect("chat must succeed through generate");
    assert!(outcome.reply.contains("Aurélie Verdier"));

    // A sink still receives the reply, in a single delta once it is ready.
    let deltas: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let outcome = orchestrator
        .chat_streaming(None, "cherche Aurélie", &|delta: &str| {
            deltas.lock().expect("deltas").push(delta.to_owned());
        })
        .await
        .expect("chat with sink");
    assert_eq!(
        std::mem::take(&mut *deltas.lock().expect("deltas")).concat(),
        outcome.reply
    );
}

/// A provider whose stream reports an error and then a (useless) completion,
/// as the `OpenAI` adapter does when tool-call arguments are not valid JSON.
struct FailingStream {
    capabilities: ModelCapabilities,
}

#[async_trait]
impl ModelProvider for FailingStream {
    fn id(&self) -> &'static str {
        "fake-failing-stream"
    }

    fn capabilities(&self) -> &ModelCapabilities {
        &self.capabilities
    }

    async fn generate(&self, _request: GenerateRequest) -> AiResult<GenerateResponse> {
        Err(AiError::Unsupported("stream only".to_owned()))
    }

    async fn stream(&self, _request: GenerateRequest) -> AiResult<EventStream> {
        let events = vec![
            genea_ai_api::StreamEvent::Error {
                message: "arguments d'outil illisibles".to_owned(),
            },
            genea_ai_api::StreamEvent::Completed {
                response: GenerateResponse {
                    message: genea_ai_api::ChatMessage::assistant(""),
                    usage: genea_ai_api::Usage::default(),
                    finish_reason: genea_ai_api::FinishReason::Stop,
                },
            },
        ];
        Ok(Box::pin(futures::stream::iter(events)))
    }
}

#[tokio::test]
async fn a_stream_error_before_completion_fails_the_turn() {
    let harness = harness().await;
    let mut capabilities = FakeProvider::new().capabilities().clone();
    capabilities.streaming = true;
    let orchestrator = Orchestrator::new(
        harness.application.clone(),
        Arc::new(FailingStream { capabilities }),
    );
    let conversation = harness
        .application
        .start_conversation("Test")
        .await
        .expect("conversation");
    let error = orchestrator
        .chat(Some(&conversation.id), "Ajoute Jean Dupont")
        .await
        .expect_err("the model failure must surface");
    assert!(error.to_string().contains("illisibles"), "{error}");
    let history = harness
        .application
        .conversation_messages(&conversation.id)
        .await
        .expect("history");
    assert!(
        history
            .iter()
            .all(|message| message.role != genea_storage_api::MessageRole::Assistant),
        "no fabricated assistant reply may be stored"
    );
}
