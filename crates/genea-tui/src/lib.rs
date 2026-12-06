//! Terminal user interface.
//!
//! The TUI is a client of the application services and of the orchestrator.
//! Explicit slash commands work without any AI; free text is sent to the
//! configured provider, whose writes always arrive as proposals to confirm.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::io::{self, stdout};
use std::path::Path;
use std::sync::Arc;

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use genea_application::{
    Actor, Application, EventView, NewEvent, NewPerson, NewRelationship, NewSource, PersonDetail,
    PersonSummary, ProposalView, TimelineView, TreeView, UiEvent,
};
use genea_domain::{
    EventKind, EventParticipant, GenealogicalDate, Media, ParentChildKind, ParticipantRole,
    PersonId, Place, RelationshipKind, RelationshipParticipant, RelationshipRole, SiblingKind,
    Source, SourceKind, SpousalKind,
};
use genea_orchestrator::Orchestrator;
use genea_orchestrator::tools::ToolView;
use genea_storage_api::{PageRequest, PersonFilter, ProposalStatus, StoreStats};
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Position};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};

const HELP: &str = "\
Commandes explicites (aucune IA requise) :
  /aide                       cette aide
  /personnes [filtre]         liste ou recherche des personnes
  /personne <nom|id>          fiche complète
  /arbre [nom|id]             arbre (utilise la sélection courante)
  /chronologie [nom|id]       chronologie d'une personne, ou globale
  /voir [nom|id]              ouvre le résultat de la conversation ou une fiche dans le navigateur
  /medias [nom|id]            ouvre les pièces jointes de la personne et permet d’en joindre
  /fichiers                  ouvre l’import, l’export et la sauvegarde dans le navigateur
  /sources                    liste des sources
  /propositions               toutes les propositions
  /accepter [id]              accepte une proposition (une seule en attente = id facultatif)
  /rejeter [id]               rejette une proposition
  /nouveau <nom>              crée une personne (action humaine directe)
  /relation <parent|conjoint|fratrie> <a> <b> [nature]
  /evenement <type> <nom> [date] [lieu]
  /source <titre> [type]
  /conversations              liste les conversations
  /reprendre <id>             reprend une conversation enregistrée
  /nouvelle                   démarre une nouvelle conversation
  /etat                       état du stockage et du fournisseur
  /quitter                    quitte
Texte libre : envoyé au fournisseur configuré. Ses écritures restent des propositions.";

#[derive(Debug, Clone)]
enum ChatRole {
    User,
    Assistant,
    System,
    Error,
}

#[derive(Debug, Clone)]
struct ChatLine {
    role: ChatRole,
    text: String,
}

enum View {
    Chat,
    People(Vec<PersonSummary>),
    Person(Box<PersonDetail>),
    Tree(Box<TreeView>),
    Timeline(Box<TimelineView>),
    Proposals(Vec<ProposalView>),
    Sources(Vec<Source>),
}

pub enum CompanionView {
    Result(ToolView),
    Media(PersonId),
    Files,
}

type OpenCompanion = Box<dyn FnMut(CompanionView) -> Result<String, String> + Send>;

pub struct Tui {
    application: Arc<Application>,
    orchestrator: Arc<Orchestrator>,
    view: View,
    messages: Vec<ChatLine>,
    input: String,
    conversation_id: Option<String>,
    selected_person: Option<PersonId>,
    last_result: Option<ToolView>,
    companion: Option<OpenCompanion>,
    stats: Option<StoreStats>,
    pending_proposals: usize,
    scroll: u16,
    auto_scroll: bool,
    history: Vec<String>,
    history_index: Option<usize>,
    should_quit: bool,
}

impl Tui {
    /// Builds the TUI and restores the most recent conversation, if any.
    pub async fn new(application: Arc<Application>, orchestrator: Arc<Orchestrator>) -> Self {
        let mut tui = Self {
            application,
            orchestrator,
            view: View::Chat,
            messages: Vec::new(),
            input: String::new(),
            conversation_id: None,
            selected_person: None,
            last_result: None,
            companion: None,
            stats: None,
            pending_proposals: 0,
            scroll: 0,
            auto_scroll: true,
            history: Vec::new(),
            history_index: None,
            should_quit: false,
        };
        tui.restore_recent_conversation().await;
        tui.refresh_status().await;
        if tui.messages.is_empty() {
            tui.push_system(
                "Bienvenue dans genea. Tapez /aide pour les commandes explicites, \
                 ou posez une question en français. Les écritures proposées par \
                 l'assistant doivent être confirmées (/accepter).",
            );
        }
        tui
    }

    #[must_use]
    pub fn with_companion(
        mut self,
        open: impl FnMut(CompanionView) -> Result<String, String> + Send + 'static,
        config_path: Option<&Path>,
    ) -> Self {
        self.companion = Some(Box::new(open));
        if self.orchestrator.provider_id() == "fake" {
            if let Some(path) = config_path {
                self.push_system(format!(
                    "Mode hors ligne : quelques commandes simulées. Pour connecter une IA, configurez [ai] dans {} puis relancez Genea.",
                    path.display()
                ));
            } else {
                self.push_system(
                    "Démo : arbre fictif. Essayez « arbre de Marcel Verdier », puis /voir.",
                );
            }
        }
        self.push_system(
            "Pour visualiser le dernier résultat : /voir. Pour importer un GEDCOM : /fichiers.",
        );
        self
    }

    async fn restore_recent_conversation(&mut self) {
        let Ok(page) = self.application.list_conversations(1).await else {
            return;
        };
        let Some(conversation) = page.items.first() else {
            return;
        };
        let _ = self.resume_conversation(&conversation.id).await;
    }

    async fn resume_conversation(&mut self, id: &str) -> Result<(), String> {
        let conversation = self
            .application
            .get_conversation(id)
            .await
            .map_err(|error| error.user_message())?
            .ok_or_else(|| format!("Conversation introuvable : {id}"))?;
        let messages = self
            .application
            .conversation_messages(id)
            .await
            .map_err(|error| error.user_message())?;
        self.messages.clear();
        self.last_result = None;
        self.selected_person = None;
        for message in messages.into_iter().rev().take(40).rev() {
            let role = match message.role {
                genea_storage_api::MessageRole::User => ChatRole::User,
                genea_storage_api::MessageRole::Assistant => ChatRole::Assistant,
                genea_storage_api::MessageRole::System => ChatRole::System,
                genea_storage_api::MessageRole::Tool => continue,
            };
            if message.content.trim().is_empty() {
                continue;
            }
            self.messages.push(ChatLine {
                role,
                text: message.content,
            });
        }
        self.conversation_id = Some(conversation.id);
        self.set_view(View::Chat);
        Ok(())
    }

    pub async fn run(mut self) -> io::Result<()> {
        let _guard = TerminalGuard::enter()?;
        let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
        self.event_loop(&mut terminal).await
    }

    async fn event_loop(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    ) -> io::Result<()> {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            while let Ok(event) = event::read() {
                if sender.send(event).is_err() {
                    break;
                }
            }
        });
        let mut ui_events = self.application.ui().subscribe();
        let mut ui_closed = false;
        loop {
            terminal.draw(|frame| self.draw(frame))?;
            tokio::select! {
                maybe_event = receiver.recv() => {
                    let Some(event) = maybe_event else { break };
                    self.handle_terminal_event(event).await;
                }
                ui_event = async {
                    if ui_closed {
                        std::future::pending::<Option<Result<UiEvent, tokio::sync::broadcast::error::RecvError>>>().await
                    } else {
                        Some(ui_events.recv().await)
                    }
                } => {
                    match ui_event {
                        Some(Ok(event)) => self.handle_ui_event(event).await,
                        Some(Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped))) => {
                            self.push_system(format!(
                                "{skipped} notification(s) d'interface ignorée(s) ; l'état a été rafraîchi."
                            ));
                            self.refresh_status().await;
                        }
                        Some(Err(tokio::sync::broadcast::error::RecvError::Closed)) | None => {
                            ui_closed = true;
                        }
                    }
                }
            }
            if self.should_quit {
                break;
            }
        }
        Ok(())
    }

    async fn handle_terminal_event(&mut self, event: Event) {
        let Event::Key(key) = event else {
            return;
        };
        if key.kind != KeyEventKind::Press {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'q'))
        {
            self.should_quit = true;
            return;
        }
        let in_chat = matches!(self.view, View::Chat);
        match key.code {
            KeyCode::Esc => {
                if in_chat {
                    self.input.clear();
                } else {
                    self.set_view(View::Chat);
                }
            }
            KeyCode::Enter if in_chat => self.submit().await,
            KeyCode::Backspace if in_chat => {
                self.input.pop();
            }
            KeyCode::Up if in_chat => self.history_back(),
            KeyCode::Down if in_chat => self.history_forward(),
            KeyCode::Up => {
                self.auto_scroll = false;
                self.scroll = self.scroll.saturating_sub(1);
            }
            KeyCode::Down => {
                self.scroll = self.scroll.saturating_add(1);
            }
            KeyCode::PageUp => {
                self.auto_scroll = false;
                self.scroll = self.scroll.saturating_sub(8);
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_add(8);
            }
            KeyCode::Char(character)
                if in_chat
                    && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT) =>
            {
                self.input.push(character);
                self.history_index = None;
            }
            _ => {}
        }
    }

    async fn submit(&mut self) {
        let text = self.input.trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.input.clear();
        self.history_index = None;
        if self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        self.scroll = 0;
        self.auto_scroll = true;
        if text.starts_with('/') {
            self.run_command(&text).await;
        } else {
            self.send_to_assistant(text).await;
        }
    }

    async fn send_to_assistant(&mut self, text: String) {
        self.set_view(View::Chat);
        self.push(ChatRole::User, text.clone());
        match self
            .orchestrator
            .chat(self.conversation_id.as_deref(), &text)
            .await
        {
            Ok(outcome) => {
                self.conversation_id = Some(outcome.conversation_id.clone());
                self.push(ChatRole::Assistant, outcome.reply);
                if self.companion.is_some()
                    && let Some(view) = outcome
                        .tool_calls
                        .iter()
                        .rev()
                        .find_map(|trace| trace.view.clone())
                {
                    if let Some(id) = match &view {
                        ToolView::Person { person_id } | ToolView::Tree { person_id, .. } => {
                            Some(person_id)
                        }
                        ToolView::Timeline { person_id } => person_id.as_ref(),
                        ToolView::Search { .. } => None,
                    } {
                        self.selected_person = Some(id.clone());
                    }
                    self.last_result = Some(view);
                    self.push_system("Tapez /voir pour ouvrir ce résultat dans le navigateur.");
                }
                for proposal in &outcome.proposals {
                    self.push_system(format!(
                        "Proposition en attente [{}] : {} — /accepter {} ou /rejeter {}",
                        proposal.id, proposal.title, proposal.id, proposal.id
                    ));
                }
                if !outcome.tool_calls.is_empty() {
                    let names = outcome
                        .tool_calls
                        .iter()
                        .map(|trace| trace.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.push_system(format!("Outils utilisés : {names}."));
                }
                self.refresh_status().await;
            }
            Err(error) => self.push_error(format!("Erreur de l'assistant : {error}")),
        }
    }

    async fn run_command(&mut self, input: &str) {
        let words = split_words(input.trim_start_matches('/'));
        let Some(command) = words.first().map(|word| word.to_lowercase()) else {
            return;
        };
        let args = &words[1..];
        match command.as_str() {
            "aide" | "help" | "?" => self.push_system(HELP),
            "quitter" | "quit" | "q" => self.should_quit = true,
            "personnes" | "people" => {
                let query = args.join(" ");
                self.open_people(&query).await;
            }
            "personne" | "person" => {
                if let Some(query) = first_arg(args) {
                    self.open_person(&query).await;
                } else {
                    self.push_error("Usage : /personne <nom|id>");
                }
            }
            "arbre" | "tree" => {
                let query = first_arg(args);
                self.open_tree(query.as_deref()).await;
            }
            "chronologie" | "timeline" => {
                let query = first_arg(args);
                self.open_timeline(query.as_deref()).await;
            }
            "sources" => self.open_sources().await,
            "voir" => self.open_result(args.join(" ").trim()).await,
            "medias" | "médias" => self.open_media(args.join(" ").trim()).await,
            "fichiers" => self.open_companion(CompanionView::Files),
            "propositions" | "proposals" => self.open_proposals().await,
            "accepter" | "accept" => {
                let confirmation = args.get(1).cloned();
                self.decide_proposal(true, args.first().cloned(), confirmation)
                    .await;
            }
            "rejeter" | "reject" => self.decide_proposal(false, first_arg(args), None).await,
            "nouveau" | "new" => {
                if args.is_empty() {
                    self.push_error("Usage : /nouveau <nom>");
                } else {
                    self.create_person(&args.join(" ")).await;
                }
            }
            "relation" | "rel" => self.create_relationship(args).await,
            "evenement" | "événement" | "event" => self.create_event(args).await,
            "source" => self.create_source(args).await,
            "conversations" => self.list_conversations().await,
            "reprendre" => {
                if let Some(id) = first_arg(args) {
                    if let Err(message) = self.resume_conversation(&id).await {
                        self.push_error(message);
                    }
                } else {
                    self.push_error(
                        "Usage : /reprendre <id>. Tapez /conversations pour trouver l’identifiant.",
                    );
                }
            }
            "nouvelle" | "newchat" => {
                self.conversation_id = None;
                self.last_result = None;
                self.selected_person = None;
                self.push_system(
                    "Nouvelle conversation : le prochain message commencera un fil neuf.",
                );
            }
            "etat" | "état" | "status" => self.show_status(),
            other => self.push_error(format!(
                "Commande inconnue : /{other}. Tapez /aide pour la liste."
            )),
        }
    }

    async fn open_result(&mut self, query: &str) {
        if query.is_empty() {
            if let Some(view) = self.last_result.clone() {
                self.open_companion(CompanionView::Result(view));
            } else if let Some(id) = self.selected_person.clone() {
                self.open_companion(CompanionView::Result(ToolView::Person { person_id: id }));
            } else {
                self.push_error(
                    "Demandez d’abord un résultat à l’assistant ou indiquez /voir <nom|id>.",
                );
            }
        } else {
            match self.resolve_person(query).await {
                Ok(person) => {
                    self.selected_person = Some(person.id.clone());
                    self.open_companion(CompanionView::Result(ToolView::Person {
                        person_id: person.id,
                    }));
                }
                Err(message) => self.push_error(message),
            }
        }
    }

    async fn open_media(&mut self, query: &str) {
        let id = if query.is_empty() {
            let Some(id) = self.selected_person.clone() else {
                self.push_error("Précisez la personne : /medias <nom|id>.");
                return;
            };
            id
        } else {
            match self.resolve_person(query).await {
                Ok(person) => person.id,
                Err(message) => {
                    self.push_error(message);
                    return;
                }
            }
        };
        self.selected_person = Some(id.clone());
        self.open_companion(CompanionView::Media(id));
    }

    fn open_companion(&mut self, view: CompanionView) {
        self.set_view(View::Chat);
        if let Some(companion) = self.companion.as_mut() {
            match companion(view) {
                Ok(url) => self.push_system(format!("Vue ouverte dans le navigateur. {url}")),
                Err(message) => self.push_error(message),
            }
        } else {
            self.push_error(
                "Pour disposer des vues web, ouvrez Genea avec le lanceur ou genea launch.",
            );
        }
    }

    async fn open_people(&mut self, query: &str) {
        let result = if query.trim().is_empty() {
            self.application
                .list_people(&PersonFilter::default(), PageRequest::default())
                .await
                .map(|page| {
                    page.items
                        .iter()
                        .map(PersonSummary::from_person)
                        .collect::<Vec<_>>()
                })
        } else {
            self.application
                .search_people(query, 100)
                .await
                .map(|page| {
                    page.items
                        .iter()
                        .map(PersonSummary::from_person)
                        .collect::<Vec<_>>()
                })
        };
        match result {
            Ok(people) => {
                if people.is_empty() {
                    self.push_system("Aucune personne trouvée.");
                } else {
                    self.set_view(View::People(people));
                }
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn resolve_person(&self, query: &str) -> Result<genea_domain::Person, String> {
        if let Ok(id) = PersonId::new(query) {
            match self.application.get_person(&id).await {
                Ok(Some(person)) => return Ok(person),
                Ok(None) => {}
                Err(error) => return Err(error.user_message()),
            }
        }
        // Same rule as the CLI: a name designating several people is an
        // error listing the candidates, never an arbitrary first match.
        let mut people = self
            .application
            .search_people(query, 20)
            .await
            .map_err(|error| error.user_message())?
            .items;
        match people.len() {
            0 => Err(format!("Aucune personne ne correspond à « {query} ».")),
            1 => Ok(people.remove(0)),
            _ => Err(format!(
                "« {query} » est ambigu : {}. Précisez avec l'identifiant.",
                people
                    .iter()
                    .map(|person| format!("{} [{}]", person.display_name(), person.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    async fn open_person(&mut self, query: &str) {
        let person = match self.resolve_person(query).await {
            Ok(person) => person,
            Err(message) => {
                self.push_error(message);
                return;
            }
        };
        match self.application.person_detail(&person.id).await {
            Ok(detail) => {
                self.last_result = Some(ToolView::Person {
                    person_id: person.id.clone(),
                });
                self.selected_person = Some(person.id);
                self.set_view(View::Person(Box::new(detail)));
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn open_tree(&mut self, query: Option<&str>) {
        let id = if let Some(query) = query {
            match self.resolve_person(query).await {
                Ok(person) => person.id,
                Err(message) => {
                    self.push_error(message);
                    return;
                }
            }
        } else if let Some(selected) = &self.selected_person {
            selected.clone()
        } else {
            self.push_error("Précisez un nom : /arbre <nom|id>");
            return;
        };
        match self.application.tree(&id, 3).await {
            Ok(tree) => {
                self.last_result = Some(ToolView::Tree {
                    person_id: id.clone(),
                    depth: 3,
                });
                self.selected_person = Some(id);
                self.set_view(View::Tree(Box::new(tree)));
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn open_timeline(&mut self, query: Option<&str>) {
        let person = if let Some(query) = query {
            match self.resolve_person(query).await {
                Ok(person) => Some(person),
                Err(message) => {
                    self.push_error(message);
                    return;
                }
            }
        } else {
            None
        };
        match self
            .application
            .timeline(person.as_ref().map(|person| &person.id), 200)
            .await
        {
            Ok(timeline) => {
                self.last_result = Some(ToolView::Timeline {
                    person_id: person.as_ref().map(|person| person.id.clone()),
                });
                if let Some(person) = person {
                    self.selected_person = Some(person.id);
                }
                self.set_view(View::Timeline(Box::new(timeline)));
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn open_sources(&mut self) {
        match self
            .application
            .repository()
            .list_sources(PageRequest::default())
            .await
        {
            Ok(page) => self.set_view(View::Sources(page.items)),
            Err(error) => self.push_error(error.to_string()),
        }
    }

    async fn open_proposals(&mut self) {
        if self.companion.is_some() {
            match self
                .application
                .list_proposals(Some(ProposalStatus::Pending))
                .await
            {
                Ok(pending) if pending.is_empty() => {
                    self.push_system("Aucune proposition en attente.");
                }
                Ok(pending) => {
                    for view in pending {
                        self.push_system(format!(
                            "{} — /accepter {} ou /rejeter {}",
                            view.proposal.title, view.proposal.id, view.proposal.id
                        ));
                    }
                }
                Err(error) => self.push_error(error.user_message()),
            }
            return;
        }
        match self.application.list_proposals(None).await {
            Ok(proposals) => {
                if proposals.is_empty() {
                    self.push_system("Aucune proposition.");
                } else {
                    self.set_view(View::Proposals(proposals));
                }
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn decide_proposal(
        &mut self,
        accept: bool,
        id: Option<String>,
        confirmation: Option<String>,
    ) {
        let id = match id {
            Some(id) => id,
            None => match self
                .application
                .list_proposals(Some(ProposalStatus::Pending))
                .await
            {
                Ok(pending) if pending.len() == 1 => pending[0].proposal.id.clone(),
                Ok(pending) => {
                    self.push_error(format!(
                        "{} proposition(s) en attente : précisez l'identifiant.",
                        pending.len()
                    ));
                    return;
                }
                Err(error) => {
                    self.push_error(error.user_message());
                    return;
                }
            },
        };
        let actor = Actor::user();
        let result = if accept {
            self.application
                .accept_proposal_confirmed(&id, &actor, confirmation.as_deref())
                .await
        } else {
            self.application.reject_proposal(&id, &actor).await
        };
        match result {
            Ok(()) => {
                self.push_system(format!(
                    "Proposition {id} {}.",
                    if accept {
                        "acceptée et appliquée"
                    } else {
                        "rejetée"
                    }
                ));
                self.refresh_status().await;
                if matches!(self.view, View::Proposals(_)) {
                    self.open_proposals().await;
                }
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn create_person(&mut self, name: &str) {
        let command = match NewPerson::simple(name) {
            Ok(command) => command,
            Err(error) => {
                self.push_error(error.user_message());
                return;
            }
        };
        match self
            .application
            .create_person(command, &Actor::user())
            .await
        {
            Ok(person) => {
                self.selected_person = Some(person.id.clone());
                self.push_system(format!(
                    "Personne créée : {} [{}].",
                    person.display_name(),
                    person.id
                ));
                self.refresh_status().await;
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn create_relationship(&mut self, args: &[String]) {
        if args.len() < 3 {
            self.push_error("Usage : /relation <parent|conjoint|fratrie> <nom a> <nom b> [nature]");
            return;
        }
        let kind = args[0].to_lowercase();
        let detail = args.get(3).map(String::as_str);
        let left = match self.resolve_person(&args[1]).await {
            Ok(person) => person.id,
            Err(message) => {
                self.push_error(message);
                return;
            }
        };
        let right = match self.resolve_person(&args[2]).await {
            Ok(person) => person.id,
            Err(message) => {
                self.push_error(message);
                return;
            }
        };
        let command = match relationship_command(&kind, detail, left, right) {
            Ok(command) => command,
            Err(message) => {
                self.push_error(message);
                return;
            }
        };
        match self
            .application
            .create_relationship(command, &Actor::user())
            .await
        {
            Ok(relationship) => {
                self.push_system(format!(
                    "Relation créée : {} [{}].",
                    relationship.kind.label_fr(),
                    relationship.id
                ));
                self.refresh_status().await;
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn create_event(&mut self, args: &[String]) {
        if args.len() < 2 {
            self.push_error("Usage : /evenement <type> <nom> [date] [lieu]");
            return;
        }
        let kind = match EventKind::parse_user(&args[0]) {
            Ok(kind) => kind,
            Err(error) => {
                self.push_error(error.user_message());
                return;
            }
        };
        let person = match self.resolve_person(&args[1]).await {
            Ok(person) => person.id,
            Err(message) => {
                self.push_error(message);
                return;
            }
        };
        let date = match args.get(2) {
            Some(value) => match GenealogicalDate::parse(value) {
                Ok(date) => Some(date),
                Err(error) => {
                    self.push_error(error.user_message());
                    return;
                }
            },
            None => None,
        };
        let place = match args.get(3) {
            Some(value) => match Place::new(value.clone()) {
                Ok(place) => Some(place),
                Err(error) => {
                    self.push_error(error.user_message());
                    return;
                }
            },
            None => None,
        };
        let role = if matches!(kind, EventKind::Marriage | EventKind::Divorce) {
            ParticipantRole::Spouse
        } else {
            ParticipantRole::Subject
        };
        let command = NewEvent {
            kind,
            date,
            place,
            participants: vec![EventParticipant::new(person, role)],
            description: None,
        };
        match self.application.create_event(command, &Actor::user()).await {
            Ok(event) => {
                self.push_system(format!(
                    "Événement créé : {} [{}].",
                    event.kind.label_fr(),
                    event.id
                ));
                self.refresh_status().await;
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn create_source(&mut self, args: &[String]) {
        if args.is_empty() {
            self.push_error("Usage : /source <titre> [type]");
            return;
        }
        // The last word is the type only when it names a known one; otherwise
        // every word belongs to the title (`/source Acte de naissance`).
        let known_kind = args
            .last()
            .filter(|_| args.len() >= 2)
            .and_then(|value| SourceKind::parse_user(value).ok())
            .filter(|kind| !matches!(kind, SourceKind::Other(_)));
        let (title, kind) = match known_kind {
            Some(kind) => (args[..args.len() - 1].join(" "), kind),
            None => (args.join(" "), SourceKind::Document),
        };
        let command = NewSource::new(kind, title);
        match self
            .application
            .create_source(command, &Actor::user())
            .await
        {
            Ok(source) => {
                self.push_system(format!("Source créée : {} [{}].", source.title, source.id));
                self.refresh_status().await;
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    async fn list_conversations(&mut self) {
        match self.application.list_conversations(20).await {
            Ok(page) if page.items.is_empty() => self.push_system("Aucune conversation."),
            Ok(page) => {
                let current = self.conversation_id.clone().unwrap_or_default();
                let mut text = String::from("Conversations :\n");
                for conversation in page.items {
                    let marker = if conversation.id == current {
                        "* "
                    } else {
                        "  "
                    };
                    let _ = writeln!(text, "{marker}{} [{}]", conversation.title, conversation.id);
                }
                self.push_system(text.trim_end().to_owned());
            }
            Err(error) => self.push_error(error.user_message()),
        }
    }

    fn show_status(&mut self) {
        let mut text = format!(
            "Fournisseur : {} (streaming {}, outils {}, sortie structurée {}).\n",
            self.orchestrator.provider_id(),
            yes_no(self.orchestrator.capabilities().streaming),
            yes_no(self.orchestrator.capabilities().tool_calling),
            yes_no(self.orchestrator.capabilities().structured_output),
        );
        if let Some(stats) = &self.stats {
            let _ = writeln!(
                text,
                "{} personnes, {} événements, {} relations, {} sources, {} assertions, {} médias (schéma v{}).",
                stats.people,
                stats.events,
                stats.relationships,
                stats.sources,
                stats.assertions,
                stats.media,
                stats.schema_version
            );
        } else {
            text.push_str("Statistiques indisponibles.\n");
        }
        let _ = write!(
            text,
            "{} proposition(s) en attente.",
            self.pending_proposals
        );
        self.push_system(text);
    }

    async fn refresh_status(&mut self) {
        if let Ok(stats) = self.application.stats().await {
            self.stats = Some(stats);
        }
        if let Ok(pending) = self
            .application
            .list_proposals(Some(ProposalStatus::Pending))
            .await
        {
            self.pending_proposals = pending.len();
        }
    }

    async fn handle_ui_event(&mut self, event: UiEvent) {
        match event {
            UiEvent::ViewRequested { view, target } if self.companion.is_none() => {
                self.open_requested_view(&view, target.as_deref()).await;
            }
            UiEvent::Status { message } => self.push_system(message),
            UiEvent::DataChanged { .. } => self.refresh_status().await,
            UiEvent::ViewRequested { .. } | UiEvent::SelectionChanged { .. } => {}
        }
    }

    async fn open_requested_view(&mut self, view: &str, target: Option<&str>) {
        match (view, target) {
            ("person", Some(id)) => self.open_person(id).await,
            ("tree", Some(id)) => self.open_tree(Some(id)).await,
            ("tree", None) => self.open_tree(None).await,
            ("timeline", target) => self.open_timeline(target).await,
            (other, _) => self.push_system(format!("Vue demandée inconnue : {other}")),
        }
    }

    fn set_view(&mut self, view: View) {
        self.scroll = 0;
        self.auto_scroll = matches!(view, View::Chat);
        self.view = view;
    }

    fn push(&mut self, role: ChatRole, text: impl Into<String>) {
        self.messages.push(ChatLine {
            role,
            text: text.into(),
        });
    }

    fn push_system(&mut self, text: impl Into<String>) {
        self.push(ChatRole::System, text);
    }

    fn push_error(&mut self, text: impl Into<String>) {
        self.push(ChatRole::Error, text);
    }

    fn history_back(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = match self.history_index {
            Some(0) => 0,
            Some(index) => index - 1,
            None => self.history.len() - 1,
        };
        self.history_index = Some(index);
        self.input = self.history[index].clone();
    }

    fn history_forward(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 >= self.history.len() {
            self.history_index = None;
            self.input.clear();
        } else {
            self.history_index = Some(index + 1);
            self.input = self.history[index + 1].clone();
        }
    }

    // ------------------------------------------------------------------ draw

    fn draw(&mut self, frame: &mut Frame) {
        let chunks = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(4),
            Constraint::Length(3),
        ])
        .split(frame.area());

        let header = Paragraph::new(self.header_text())
            .block(Block::bordered().title(" genea — généalogie locale "))
            .wrap(Wrap { trim: true });
        frame.render_widget(header, chunks[0]);

        let block = Block::bordered().title(format!(" {} ", self.view_title()));
        let lines = self.body_lines();
        let outer = chunks[1];
        let inner_width = outer.width.saturating_sub(2);
        let inner_height = outer.height.saturating_sub(2);
        let line_count = wrapped_line_count(&lines, inner_width);
        let paragraph = Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false });
        let max_scroll = line_count.saturating_sub(inner_height);
        if self.auto_scroll {
            self.scroll = max_scroll;
        } else {
            self.scroll = self.scroll.min(max_scroll);
        }
        frame.render_widget(paragraph.scroll((self.scroll, 0)), outer);

        let (title, hint) = if matches!(self.view, View::Chat) {
            (
                " Message (/aide) ",
                "Entrée envoyer · ↑ historique · Ctrl+C quitter",
            )
        } else {
            (
                " Vue (Échap pour revenir) ",
                "Échap revenir · ↑↓/PgUp PgDn défiler",
            )
        };
        let input = Paragraph::new(Line::from(self.input.clone()))
            .block(Block::bordered().title(title).title_bottom(hint));
        frame.render_widget(input, chunks[2]);
        if matches!(self.view, View::Chat) {
            let width = chunks[2].width.saturating_sub(2);
            let offset = u16::try_from(self.input.chars().count()).unwrap_or(u16::MAX);
            let x = chunks[2].x + 1 + offset.min(width.saturating_sub(1));
            let y = chunks[2].y + 1;
            frame.set_cursor_position(Position::new(x, y));
        }
    }

    fn header_text(&self) -> String {
        let stats = self.stats.as_ref().map_or_else(
            || "stockage ?".to_owned(),
            |stats| {
                format!(
                    "{} personnes · {} événements · {} relations · {} sources",
                    stats.people, stats.events, stats.relationships, stats.sources
                )
            },
        );
        let conversation = self
            .conversation_id
            .as_deref()
            .map_or("aucune", |_| "active");
        format!(
            "Fournisseur : {} · {stats} · {} proposition(s) en attente · conversation {conversation}",
            self.orchestrator.provider_id(),
            self.pending_proposals
        )
    }

    fn view_title(&self) -> String {
        match &self.view {
            View::Chat => "Conversation".to_owned(),
            View::People(people) => format!("Personnes ({})", people.len()),
            View::Person(detail) => detail.person.display_name().to_owned(),
            View::Tree(tree) => format!("Arbre — {}", tree.root.name),
            View::Timeline(timeline) => timeline.subject.as_ref().map_or_else(
                || "Chronologie générale".to_owned(),
                |subject| format!("Chronologie — {}", subject.name),
            ),
            View::Proposals(proposals) => format!("Propositions ({})", proposals.len()),
            View::Sources(sources) => format!("Sources ({})", sources.len()),
        }
    }

    fn body_lines(&self) -> Vec<Line<'static>> {
        match &self.view {
            View::Chat => self.chat_lines(),
            View::People(people) => people_lines(people),
            View::Person(detail) => person_lines(detail),
            View::Tree(tree) => tree_lines(tree),
            View::Timeline(timeline) => timeline_lines(timeline),
            View::Proposals(proposals) => proposal_lines(proposals),
            View::Sources(sources) => source_lines(sources),
        }
    }

    fn chat_lines(&self) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for message in &self.messages {
            let (prefix, style) = match message.role {
                ChatRole::User => ("Vous : ", Style::default().fg(Color::Cyan)),
                ChatRole::Assistant => ("Assistant : ", Style::default().fg(Color::Green)),
                ChatRole::System => (
                    "Système : ",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::DIM),
                ),
                ChatRole::Error => ("Erreur : ", Style::default().fg(Color::Red)),
            };
            for (index, part) in message.text.split('\n').enumerate() {
                if index == 0 {
                    lines.push(Line::from(vec![
                        Span::styled(prefix, style.add_modifier(Modifier::BOLD)),
                        Span::raw(part.to_owned()),
                    ]));
                } else {
                    lines.push(Line::from(part.to_owned()));
                }
            }
            lines.push(Line::from(""));
        }
        lines
    }
}

/// Counts the terminal rows the wrapped paragraph occupies.
///
/// The paragraph wraps on words (`Wrap { trim: false }`), which needs more
/// rows than dividing the text width by the terminal width: a word that does
/// not fit is moved whole to the next row. Counting rows the same way keeps
/// the end of a long message reachable by scrolling.
fn wrapped_line_count(lines: &[Line<'static>], width: u16) -> u16 {
    if width == 0 {
        return 0;
    }
    let width = usize::from(width);
    let mut total = 0usize;
    for line in lines {
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        total = total.saturating_add(wrapped_rows(&text, width));
    }
    u16::try_from(total).unwrap_or(u16::MAX)
}

/// Rows used by one logical line under greedy word wrapping.
fn wrapped_rows(text: &str, width: usize) -> usize {
    let mut rows = 1;
    let mut column = 0;
    let mut rest = text;
    while !rest.is_empty() {
        // One token: a run of whitespace or a run of non-whitespace.
        let whitespace = rest.starts_with(char::is_whitespace);
        let end = rest
            .find(|ch: char| ch.is_whitespace() != whitespace)
            .unwrap_or(rest.len());
        let (token, tail) = rest.split_at(end);
        rest = tail;
        let mut length = Line::from(token).width();
        if column + length <= width {
            column += length;
            continue;
        }
        if whitespace {
            // Trailing whitespace that overflows starts the next row.
            rows += 1;
            column = 0;
            continue;
        }
        if column > 0 {
            rows += 1;
        }
        // A word longer than a row is broken across as many rows as needed.
        while length > width {
            rows += 1;
            length -= width;
        }
        column = length;
    }
    rows
}

fn people_lines(people: &[PersonSummary]) -> Vec<Line<'static>> {
    people
        .iter()
        .map(|person| {
            Line::from(vec![
                Span::styled(
                    person.name.clone(),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!(
                    "   {}  {}{}",
                    person.id,
                    life_span(person),
                    person
                        .sex
                        .as_ref()
                        .map_or(String::new(), |sex| format!(" · {sex}"))
                )),
            ])
        })
        .collect()
}

fn person_lines(detail: &PersonDetail) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let person = &detail.person;
    lines.push(Line::from(Span::styled(
        person.display_name().to_owned(),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(format!("Identifiant : {}", person.id)));
    lines.push(Line::from(format!(
        "Sexe : {}",
        person
            .sex
            .as_ref()
            .map_or("non renseigné".to_owned(), ToString::to_string)
    )));
    for name in &person.names {
        lines.push(Line::from(format!(
            "Nom ({}{}) : {}",
            name.kind.code(),
            if name.is_primary { ", principal" } else { "" },
            name.value
        )));
    }
    if let Some(notes) = &person.notes {
        lines.push(Line::from(format!("Notes : {notes}")));
    }
    lines.push(Line::from(""));
    lines.push(section("Événements"));
    if detail.events.is_empty() {
        lines.push(Line::from("  (aucun)"));
    }
    for view in &detail.events {
        lines.push(event_line(view));
    }
    lines.push(Line::from(""));
    lines.push(section("Relations"));
    if detail.relationships.is_empty() {
        lines.push(Line::from("  (aucune)"));
    }
    for view in &detail.relationships {
        let people = view
            .people
            .iter()
            .map(|person| person.name.clone())
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(Line::from(format!(
            "  {} — {people} [{}]",
            view.relationship.kind.label_fr(),
            view.relationship.id
        )));
    }
    lines.push(Line::from(""));
    lines.push(section("Assertions"));
    if detail.assertions.is_empty() {
        lines.push(Line::from("  (aucune)"));
    }
    for assertion in &detail.assertions {
        lines.push(Line::from(format!(
            "  [{}] {} (sources : {})",
            assertion.status.label_fr(),
            assertion.proposition,
            assertion.source_ids.len()
        )));
    }
    lines.push(Line::from(""));
    lines.push(section("Médias"));
    if detail.media.is_empty() {
        lines.push(Line::from("  (aucun)"));
    }
    for media in &detail.media {
        lines.push(Line::from(media_line(media)));
    }
    lines
}

fn tree_lines(tree: &TreeView) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut nodes = tree.nodes.iter().collect::<Vec<_>>();
    nodes.sort_by(|left, right| {
        left.generation
            .cmp(&right.generation)
            .then_with(|| left.person.name.cmp(&right.person.name))
    });
    let mut current = None;
    for node in nodes {
        if current != Some(node.generation) {
            current = Some(node.generation);
            lines.push(section(&format!("Génération {}", node.generation)));
        }
        let marker = if node.person.id == tree.root.id {
            "★"
        } else {
            "·"
        };
        lines.push(Line::from(format!(
            "  {marker} {}  {}{}",
            node.person.name,
            node.person.id,
            life_span(&node.person)
        )));
    }
    lines.push(Line::from(""));
    lines.push(section("Liens"));
    let names = tree
        .nodes
        .iter()
        .map(|node| (node.person.id.as_str(), node.person.name.as_str()))
        .collect::<std::collections::BTreeMap<_, _>>();
    for edge in tree.edges.iter().take(40) {
        let from = names.get(edge.from.as_str()).copied().unwrap_or(&edge.from);
        let to = names.get(edge.to.as_str()).copied().unwrap_or(&edge.to);
        lines.push(Line::from(format!("  {from} ↔ {to}  ({})", edge.label)));
    }
    if tree.truncated {
        lines.push(Line::from(
            "  Arbre tronqué : approfondissez depuis une autre personne.",
        ));
    }
    lines
}

fn timeline_lines(timeline: &TimelineView) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(subject) = &timeline.subject {
        lines.push(Line::from(format!(
            "Sujet : {} ({})",
            subject.name, subject.id
        )));
        lines.push(Line::from(""));
    }
    for entry in &timeline.entries {
        let date = entry.date_label.as_deref().unwrap_or("(sans date)");
        let kind = entry.event.event.kind.label_fr();
        let participants = entry
            .event
            .participants
            .iter()
            .map(|person| person.name.clone())
            .collect::<Vec<_>>()
            .join(", ");
        let place = entry
            .event
            .event
            .place
            .as_ref()
            .map_or(String::new(), |place| format!(" — {}", place.name));
        lines.push(Line::from(format!(
            "  {date}  {kind}  {participants}{place}"
        )));
    }
    if timeline.entries.is_empty() {
        lines.push(Line::from("  (aucun événement)"));
    }
    lines
}

fn proposal_lines(proposals: &[ProposalView]) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for view in proposals {
        let color = match view.proposal.status {
            ProposalStatus::Pending | ProposalStatus::Applying => Color::Yellow,
            ProposalStatus::Accepted => Color::Green,
            ProposalStatus::Rejected | ProposalStatus::Failed => Color::Red,
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("[{}] ", view.proposal.status.as_str()),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                view.proposal.title.clone(),
                Style::default().add_modifier(Modifier::BOLD),
            ),
        ]));
        lines.push(Line::from(format!(
            "  id : {} · acteur : {} · type : {}",
            view.proposal.id,
            view.proposal.actor,
            view.kind_code()
        )));
        if !view.proposal.rationale.is_empty() {
            lines.push(Line::from(format!("  {}", view.proposal.rationale)));
        }
        lines.push(Line::from(""));
    }
    if lines.is_empty() {
        lines.push(Line::from("Aucune proposition."));
    }
    lines
}

fn source_lines(sources: &[Source]) -> Vec<Line<'static>> {
    if sources.is_empty() {
        return vec![Line::from("Aucune source.")];
    }
    sources
        .iter()
        .map(|source| {
            Line::from(format!(
                "{} — {} [{}]{}",
                source.title,
                source.kind.label_fr(),
                source.id,
                source
                    .repository
                    .as_ref()
                    .map_or(String::new(), |repository| format!(" · {repository}"))
            ))
        })
        .collect()
}

fn event_line(view: &EventView) -> Line<'static> {
    let date = view
        .event
        .date
        .as_ref()
        .map_or("(sans date)".to_owned(), ToString::to_string);
    let place = view
        .event
        .place
        .as_ref()
        .map_or(String::new(), |place| format!(", {}", place.name));
    let participants = view
        .participants
        .iter()
        .map(|person| person.name.clone())
        .collect::<Vec<_>>()
        .join(", ");
    Line::from(format!(
        "  {date} — {}{place} — {participants}",
        view.event.kind.label_fr()
    ))
}

fn media_line(media: &Media) -> String {
    format!(
        "  {} ({}) — {} · {} octets",
        media.file_name,
        media.kind.label_fr(),
        media.id,
        media.byte_size
    )
}

fn section(title: &str) -> Line<'static> {
    Line::from(Span::styled(
        title.to_owned(),
        Style::default()
            .fg(Color::Magenta)
            .add_modifier(Modifier::BOLD),
    ))
}

fn life_span(person: &PersonSummary) -> String {
    match (&person.birth, &person.death) {
        (Some(birth), Some(death)) => format!(" ({birth}–{death})"),
        (Some(birth), None) => format!(" ({birth}–?)"),
        (None, Some(death)) => format!(" (?–{death})"),
        (None, None) => String::new(),
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "oui" } else { "non" }
}

/// Puts the terminal back in its normal state. Safe to call more than once.
fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(
        stdout(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        crossterm::cursor::Show
    );
}

/// Owns the raw mode and the alternate screen: whatever ends the session
/// (normal return, error or panic), the user's shell is restored.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        static PANIC_HOOK: std::sync::Once = std::sync::Once::new();
        // Restore before the panic message is printed, otherwise it is lost
        // in the alternate screen and the shell stays in raw mode.
        PANIC_HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                restore_terminal();
                previous(info);
            }));
        });
        enable_raw_mode()?;
        let guard = Self;
        execute!(stdout(), EnterAlternateScreen, EnableMouseCapture)?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn first_arg(args: &[String]) -> Option<String> {
    if args.is_empty() {
        None
    } else {
        Some(args.join(" "))
    }
}

/// Splits a command line, honouring double quotes so that names with spaces
/// can be passed unambiguously.
fn split_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for character in input.chars() {
        match character {
            '"' => in_quotes = !in_quotes,
            character if character.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn relationship_command(
    kind: &str,
    detail: Option<&str>,
    left: PersonId,
    right: PersonId,
) -> Result<NewRelationship, String> {
    let (kind, left_role, right_role) = match kind {
        "parent" | "parent_child" | "filiation" => (
            RelationshipKind::ParentChild {
                kind: match detail.unwrap_or("biologique").to_lowercase().as_str() {
                    "biologique" | "biological" => ParentChildKind::Biological,
                    "adoptive" | "adoptif" => ParentChildKind::Adoptive,
                    "step" | "belle" => ParentChildKind::Step,
                    "tuteur" | "guardian" => ParentChildKind::Guardian,
                    "inconnu" | "unknown" => ParentChildKind::Unknown,
                    other => {
                        return Err(format!(
                            "Nature inconnue « {other} » : biologique, adoptive, step, tuteur ou inconnu."
                        ));
                    }
                },
            },
            RelationshipRole::Parent,
            RelationshipRole::Child,
        ),
        "conjoint" | "conjoints" | "spouse" | "union" | "mariage" => (
            RelationshipKind::Spousal {
                kind: match detail.unwrap_or("mariage").to_lowercase().as_str() {
                    "civil" | "civil_union" => SpousalKind::CivilUnion,
                    "partenariat" | "partnership" => SpousalKind::Partnership,
                    "mariage" | "marriage" => SpousalKind::Marriage,
                    "libre" | "informal" => SpousalKind::Informal,
                    "inconnu" | "unknown" => SpousalKind::Unknown,
                    other => {
                        return Err(format!(
                            "Nature inconnue « {other} » : mariage, civil, partenariat, libre ou inconnu."
                        ));
                    }
                },
            },
            RelationshipRole::Spouse,
            RelationshipRole::Spouse,
        ),
        "fratrie" | "sibling" | "frere" | "frère" | "soeur" | "sœur" => (
            RelationshipKind::Sibling {
                kind: match detail.unwrap_or("germains").to_lowercase().as_str() {
                    "demi" | "half" => SiblingKind::Half,
                    "adoptive" => SiblingKind::Adoptive,
                    "germains" | "full" => SiblingKind::Full,
                    "step" | "belle" => SiblingKind::Step,
                    "inconnu" | "unknown" => SiblingKind::Unknown,
                    other => {
                        return Err(format!(
                            "Nature inconnue « {other} » : germains, demi, adoptive, step ou inconnu."
                        ));
                    }
                },
            },
            RelationshipRole::Sibling,
            RelationshipRole::Sibling,
        ),
        other => return Err(format!("Type de relation inconnu : {other}")),
    };
    Ok(NewRelationship {
        kind,
        participants: vec![
            RelationshipParticipant::new(left, left_role),
            RelationshipParticipant::new(right, right_role),
        ],
        start_date: None,
        end_date: None,
        notes: None,
    })
}

// Keep imports used by future TUI commands explicit; these are exercised by
// the command parsers above and by tests.
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn terminal_keeps_the_conversation_and_opens_requested_results() {
        let directory = tempfile::tempdir().expect("demo directory");
        let store =
            Arc::new(genea_storage_sqlite::SqliteStore::open_in_memory().expect("database"));
        let media = genea_media_local::LocalMediaStore::open(directory.path())
            .await
            .expect("media");
        let application = Arc::new(Application::new(
            store.clone(),
            Arc::new(media),
            store.clone(),
            store.clone(),
            store,
        ));
        application.migrate().await.expect("schema");
        genea_application::demo::seed_demo(&application)
            .await
            .expect("demo records");
        let orchestrator = Arc::new(Orchestrator::new(
            application.clone(),
            Arc::new(genea_ai_fake::FakeProvider::new()),
        ));
        let actions = Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = actions.clone();
        let mut ui = Tui::new(application, orchestrator).await.with_companion(
            move |view| {
                capture.lock().expect("actions").push(view);
                Ok("http://127.0.0.1:12345/".to_owned())
            },
            None,
        );

        ui.send_to_assistant("arbre de Marcel Verdier".to_owned())
            .await;
        assert!(
            actions.lock().expect("actions").is_empty(),
            "the model cannot open the browser"
        );
        let conversation = ui.conversation_id.clone().expect("conversation");
        let selected = ui.selected_person.clone().expect("tree root");
        ui.run_command("/voir").await;
        ui.run_command("/medias").await;
        ui.run_command("/fichiers").await;
        {
            let actions = actions.lock().expect("actions");
            assert!(
                matches!(&actions[0], CompanionView::Result(ToolView::Tree { person_id, .. }) if *person_id == selected)
            );
            assert!(matches!(&actions[1], CompanionView::Media(id) if *id == selected));
            assert!(matches!(&actions[2], CompanionView::Files));
        }
        assert!(matches!(ui.view, View::Chat));
        ui.run_command("/nouvelle").await;
        assert!(ui.last_result.is_none());
        ui.run_command(&format!("/reprendre {conversation}")).await;
        assert_eq!(ui.conversation_id.as_deref(), Some(conversation.as_str()));
    }

    #[test]
    fn quoted_arguments_keep_spaces() {
        let words = split_words("relation parent \"Marcel Verdier\" \"Nour Haddad\"");
        assert_eq!(
            words,
            vec!["relation", "parent", "Marcel Verdier", "Nour Haddad"]
        );
    }

    #[test]
    fn relationship_command_maps_roles() {
        let command = relationship_command(
            "parent",
            Some("adoptive"),
            PersonId::new("p1").expect("id"),
            PersonId::new("p2").expect("id"),
        )
        .expect("command");
        assert!(matches!(
            command.kind,
            RelationshipKind::ParentChild {
                kind: ParentChildKind::Adoptive
            }
        ));
        assert_eq!(command.participants[0].role, RelationshipRole::Parent);
        assert_eq!(command.participants[1].role, RelationshipRole::Child);
    }

    #[test]
    fn unknown_relationship_kind_is_rejected() {
        let result = relationship_command(
            "cousin",
            None,
            PersonId::new("p1").expect("id"),
            PersonId::new("p2").expect("id"),
        );
        assert!(result.is_err());
    }

    #[test]
    fn a_misspelt_nature_is_an_error_not_a_default() {
        let command = |detail| {
            relationship_command(
                "parent",
                detail,
                PersonId::new("p1").expect("id"),
                PersonId::new("p2").expect("id"),
            )
        };
        assert!(command(Some("adoptiff")).is_err());
        assert!(command(Some("adoptif")).is_ok());
        assert!(command(None).is_ok());
    }

    #[test]
    fn word_wrapping_needs_more_rows_than_dividing_the_width() {
        // 3 words of 6 columns in a 10-column terminal: one word per row,
        // where the naive estimate (20 columns / 10) says 2.
        assert_eq!(wrapped_rows("aaaaaa bbbbbb cccccc", 10), 3);
        assert_eq!(wrapped_rows("", 10), 1);
        assert_eq!(wrapped_rows("court", 10), 1);
        assert_eq!(wrapped_rows(&"x".repeat(25), 10), 3);
    }
}
