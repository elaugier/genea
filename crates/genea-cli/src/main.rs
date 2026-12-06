//! `genea` command line.
//!
//! Every command works offline against the local `SQLite` database and media
//! directory. The default model provider is deterministic and rule-based; a
//! real OpenAI-compatible provider is opt-in. AI writes always become
//! proposals and require confirmation.

#![forbid(unsafe_code)]

mod approvals;
mod config;
mod launch;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use config::{AiConfig, Config};
use genea_ai_api::{ChatMessage, GenerateRequest, ModelCapabilities, ModelProvider, ToolSpec};
use genea_ai_fake::FakeProvider;
use genea_ai_openai::{OpenAiCompatibleProvider, OpenAiConfig};
use genea_application::gedcom::MAX_GEDCOM_BYTES;
use genea_application::{
    Actor, Application, ApplicationError, NewEvent, NewPerson, NewRelationship, NewSource,
    PersonDetail, PersonSummary, ProposalView,
};
use genea_domain::{
    EventKind, EventParticipant, GenealogicalDate, ParentChildKind, ParticipantRole, PersonId,
    Place, RelationshipKind, RelationshipParticipant, RelationshipRole, Sex, SiblingKind,
    SourceKind, SpousalKind,
};
use genea_extensions::{ExtensionHost, ExtensionManifest, TrustDecision};
use genea_media_local::LocalMediaStore;
use genea_orchestrator::{Orchestrator, SYSTEM_PROMPT};
use genea_storage_api::{GenealogyRepository, ProposalStatus};
use genea_storage_sqlite::SqliteStore;
use serde::Serialize;
use serde_json::{Value, json};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "genea",
    version,
    about = "Généalogie locale, conversationnelle et vérifiable",
    long_about = None
)]
struct Cli {
    /// Fichier de configuration TOML (défaut : ./genea.toml s'il existe, sinon
    /// celui du dossier de données utilisateur).
    #[arg(long, global = true, value_name = "FICHIER")]
    config: Option<PathBuf>,
    /// Sortie JSON lisible par une machine.
    #[arg(long, global = true)]
    json: bool,
    /// Journalisation détaillée sur la sortie d'erreur.
    #[arg(long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Ouvre Genea dans le terminal, avec des vues web à la demande.
    Launch {
        /// Ouvre directement l’interface web.
        #[arg(long)]
        web: bool,
        /// Lance l’interface web et affiche son adresse, sans ouvrir le navigateur.
        #[arg(long)]
        no_browser: bool,
        /// Ouvre une démonstration temporaire dans le terminal.
        #[arg(long, conflicts_with_all = ["web", "no_browser"])]
        demo: bool,
    },
    /// Crée la configuration, la base et le répertoire de médias.
    Init {
        /// Ajoute le jeu de données fictif de démonstration.
        #[arg(long)]
        demo: bool,
    },
    /// Vérifie la configuration, le stockage, les médias et le fournisseur.
    Doctor,
    /// Charge le jeu de données fictif (refusé si la base contient déjà des personnes).
    Demo {
        /// Autorise un second chargement (crée des doublons volontaires).
        #[arg(long)]
        force: bool,
    },
    /// Ouvre l'interface terminal.
    Tui,
    /// Démarre l'interface web locale (propositions et décisions uniquement).
    Serve {
        /// Remplace l'adresse de configuration (loopback uniquement).
        #[arg(long, value_name = "ADRESSE")]
        address: Option<String>,
    },
    /// Opérations sur les personnes.
    People {
        #[command(subcommand)]
        command: PeopleCommand,
    },
    /// Opérations sur les relations.
    Relationships {
        #[command(subcommand)]
        command: RelationshipCommand,
    },
    /// Opérations sur les événements.
    Events {
        #[command(subcommand)]
        command: EventCommand,
    },
    /// Opérations sur les sources.
    Sources {
        #[command(subcommand)]
        command: SourceCommand,
    },
    /// Recherche multi-entités.
    Search {
        query: String,
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Liste ou décide les propositions.
    Proposals {
        #[command(subcommand)]
        command: ProposalCommand,
    },
    /// Exporte toutes les données structurées en JSON.
    Export {
        /// Écrit dans ce fichier au lieu de la sortie standard (format JSON).
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Inclut les octets des médias en base64 pour un export JSON portable.
        #[arg(long)]
        include_media: bool,
        #[command(subcommand)]
        command: Option<ExportCommand>,
    },
    /// Importe des données depuis un format externe.
    Import {
        #[command(subcommand)]
        command: ImportCommand,
    },
    /// Sauvegarde composite (base `SQLite` + médias) dans un nouveau répertoire.
    Backup { destination: PathBuf },
    /// Reconstruit les colonnes de recherche dérivées après une mise à jour.
    Reindex,
    /// Liste les fichiers médias que plus rien ne référence ; --apply les supprime.
    MediaGc {
        /// Supprime réellement les fichiers listés.
        #[arg(long)]
        apply: bool,
    },
    /// Restaure une sauvegarde (répertoire composite ou fichier `.db`) après validation explicite.
    Restore {
        source: PathBuf,
        /// Confirme le remplacement de la base courante.
        #[arg(long)]
        yes: bool,
    },
    /// Écrit un paquet de diagnostic JSON sans contenu généalogique.
    SupportBundle { destination: PathBuf },
    /// Outils d'extension.
    Ext {
        #[command(subcommand)]
        command: ExtCommand,
    },
    /// État et conversation avec le fournisseur de modèle.
    Ai {
        #[command(subcommand)]
        command: AiCommand,
    },
}

#[derive(Debug, Subcommand)]
enum PeopleCommand {
    /// Liste ou recherche des personnes.
    List {
        #[arg(long, short)]
        query: Option<String>,
        #[arg(long, default_value_t = 100)]
        limit: u32,
    },
    /// Affiche la fiche complète d'une personne.
    Show { query: String },
    /// Crée une personne (action humaine directe).
    Add {
        name: String,
        #[arg(long, value_name = "femme|homme|autre|inconnu")]
        sex: Option<String>,
        #[arg(long)]
        notes: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum RelationshipCommand {
    /// Crée une relation entre deux personnes.
    Add {
        #[arg(long, value_name = "parent|conjoint|fratrie")]
        kind: String,
        /// Premier participant (identifiant ou nom).
        a: String,
        /// Second participant (identifiant ou nom).
        b: String,
        /// Nature : biologique, adoptive, step, tuteur, mariage, civil, demi…
        #[arg(long)]
        nature: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum EventCommand {
    /// Crée un événement et ses participants.
    Add {
        #[arg(long, value_name = "naissance|décès|mariage|…")]
        kind: String,
        /// Participant, répétable (identifiant ou nom).
        #[arg(long = "person", required = true)]
        people: Vec<String>,
        #[arg(long)]
        date: Option<String>,
        #[arg(long)]
        place: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum SourceCommand {
    /// Liste les sources.
    List {
        #[arg(long, default_value_t = 100)]
        limit: u32,
    },
    /// Crée une source documentaire.
    Add {
        title: String,
        #[arg(long, value_name = "document|registre|acte|témoignage|web|livre")]
        kind: Option<String>,
        #[arg(long)]
        repository: Option<String>,
        #[arg(long)]
        reference: Option<String>,
        #[arg(long)]
        url: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ExportCommand {
    /// Exporte les données au format GEDCOM 5.5.1 (personnes, familles,
    /// sources ; sous-ensemble symétrique de l'import).
    Gedcom {
        /// Écrit dans ce fichier au lieu de la sortie standard.
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum ImportCommand {
    /// Importe un fichier GEDCOM 5.x (sous-ensemble : INDI, FAM, SOUR).
    Gedcom {
        file: PathBuf,
        /// Affiche ce qui serait importé sans rien écrire.
        #[arg(long)]
        dry_run: bool,
        /// Ignore les enregistrements dont l'identifiant gedcom- existe déjà.
        #[arg(long)]
        skip_existing: bool,
    },
    /// Importe un export JSON genea (v1 métadonnées, v2 avec médias embarqués).
    Json {
        file: PathBuf,
        /// Valide et affiche ce qui serait importé sans rien écrire.
        #[arg(long)]
        dry_run: bool,
        /// Ignore les entités dont l'identifiant existe déjà.
        #[arg(long)]
        skip_existing: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ProposalCommand {
    /// Liste les propositions, éventuellement filtrées.
    List {
        #[arg(long, value_name = "pending|accepted|rejected|failed")]
        status: Option<String>,
    },
    /// Accepte et applique une proposition.
    Accept {
        id: String,
        /// Mot de confirmation exigé pour accepter une purge définitive (PURGER).
        #[arg(long)]
        confirmation: Option<String>,
    },
    /// Rejette une proposition.
    Reject { id: String },
}

#[derive(Debug, Subcommand)]
enum ExtCommand {
    /// Lit les manifestes sans exécuter l'extension.
    List {
        /// Manifeste explicite ; sinon les chemins de la configuration.
        #[arg(long)]
        manifest: Option<PathBuf>,
    },
    /// Exécute une extension approuvée et appelle un de ses outils.
    Call(ExtCallArgs),
    /// Retire l'approbation enregistrée d'une extension.
    Revoke {
        /// Identifiant de l'extension (champ `id` du manifeste).
        #[arg(long)]
        id: String,
    },
}

#[derive(Debug, Args)]
struct ExtCallArgs {
    #[arg(long)]
    manifest: PathBuf,
    #[arg(long)]
    tool: String,
    /// Arguments JSON de l'outil (objet), utilisé sans --person.
    #[arg(long, default_value = "{}")]
    input: String,
    /// Fournit le contexte personne/événements (permissions vérifiées).
    #[arg(long, value_name = "ID|NOM")]
    person: Option<String>,
    /// Chemin d'exécutable explicite, pour le développement et les tests.
    #[arg(long, value_name = "CHEMIN")]
    entrypoint: Option<PathBuf>,
    /// Reconnaît explicitement que l'extension va s'exécuter.
    #[arg(long)]
    approve: bool,
}

#[derive(Debug, Subcommand)]
enum AiCommand {
    /// Affiche le fournisseur, le modèle et ses capacités.
    Status,
    /// Teste si le modèle émet un appel d'outil structuré compatible avec genea.
    Probe,
    /// Envoie un message sans interface terminal.
    Chat {
        message: String,
        #[arg(long)]
        conversation: Option<String>,
    },
}

struct Runtime {
    application: Arc<Application>,
    orchestrator: Arc<Orchestrator>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let filter = if cli.verbose { "info" } else { "warn" };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(filter));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
    // A broken `.env` must not block every subcommand, `doctor` included:
    // report it and continue with the existing environment.
    if Path::new(".env").is_file()
        && let Err(error) = dotenvy::from_path(".env")
    {
        eprintln!("Avertissement : .env ignoré ({error}).");
    }
    run(cli).await
}

async fn run(cli: Cli) -> Result<()> {
    let json_output = cli.json;
    match cli.command {
        Command::Launch {
            web,
            no_browser,
            demo,
        } => launch::run(cli.config.as_deref(), web, no_browser, demo).await,
        Command::Init { demo } => cmd_init(cli.config.as_deref(), demo, json_output).await,
        Command::Doctor => {
            let config = Config::load_optional(cli.config.as_deref())?;
            cmd_doctor(&config, json_output).await
        }
        Command::Demo { force } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            cmd_demo(&config, force, json_output).await
        }
        Command::Tui => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            genea_tui::Tui::new(runtime.application, runtime.orchestrator)
                .await
                .run()
                .await
                .context("interface terminal")
        }
        Command::Serve { address } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            let address = address.unwrap_or_else(|| config.web.address.clone());
            let address: SocketAddr = address
                .parse()
                .with_context(|| format!("adresse web invalide : {address}"))?;
            println!("Interface web locale : http://{address}");
            genea_web::serve_with_chat(runtime.application, runtime.orchestrator, address)
                .await
                .context("serveur web")
        }
        Command::People { command } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            cmd_people(&runtime, command, json_output).await
        }
        Command::Relationships { command } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            cmd_relationships(&runtime, command, json_output).await
        }
        Command::Events { command } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            cmd_events(&runtime, command, json_output).await
        }
        Command::Sources { command } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            cmd_sources(&runtime, command, json_output).await
        }
        Command::Search { query, limit } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            cmd_search(&runtime, &query, limit, json_output).await
        }
        Command::Proposals { command } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            cmd_proposals(&runtime, command, json_output).await
        }
        Command::Export {
            output,
            include_media,
            command,
        } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            cmd_export(&runtime, output.as_deref(), include_media, command).await
        }
        Command::Import { command } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            cmd_import(&runtime, command, json_output).await
        }
        Command::Reindex => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            let report = runtime.application.reindex().await?;
            if json_output {
                print_json(&report)?;
            } else {
                println!(
                    "Index reconstruit : {} personnes, {} événements, {} relations, {} sources, {} assertions, {} médias.",
                    report.people,
                    report.events,
                    report.relationships,
                    report.sources,
                    report.assertions,
                    report.media
                );
            }
            Ok(())
        }
        Command::MediaGc { apply } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            let report = runtime
                .application
                .collect_media_garbage(apply, &Actor::user())
                .await?;
            if json_output {
                print_json(&json!({"apply": apply, "report": report}))?;
            } else if report.unreferenced.is_empty() {
                println!("Aucun fichier média orphelin.");
            } else {
                for key in &report.unreferenced {
                    println!("{key}");
                }
                if apply {
                    println!("{} fichier(s) orphelin(s) supprimé(s).", report.deleted);
                } else {
                    println!(
                        "{} fichier(s) orphelin(s) ; relancez avec --apply pour les supprimer.",
                        report.unreferenced.len()
                    );
                }
            }
            Ok(())
        }
        Command::Backup { destination } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            let runtime = Runtime::build(&config).await?;
            let report = runtime.application.backup(&destination).await?;
            if json_output {
                print_json(&json!({"backup": destination, "report": report}))?;
            } else {
                println!(
                    "Sauvegarde écrite : {} ({} médias, {} octets).",
                    destination.display(),
                    report.media_files,
                    report.media_bytes
                );
            }
            Ok(())
        }
        Command::Restore { source, yes } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            cmd_restore(&config, &source, yes, json_output).await
        }
        Command::SupportBundle { destination } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            cmd_support_bundle(&config, &destination, json_output).await
        }
        Command::Ext { command } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            cmd_ext(&config, command, json_output).await
        }
        Command::Ai { command } => {
            let config = Config::load_optional(cli.config.as_deref())?;
            cmd_ai(&config, command, json_output).await
        }
    }
}

impl Runtime {
    async fn build(config: &Config) -> Result<Self> {
        let store =
            SqliteStore::open(&config.storage.database).context("ouverture de la base SQLite")?;
        Self::with_store(store, &config.storage.media, &config.ai).await
    }

    async fn with_store(store: SqliteStore, media_directory: &Path, ai: &AiConfig) -> Result<Self> {
        let store = Arc::new(store);
        let media = Arc::new(
            LocalMediaStore::open(media_directory)
                .await
                .context("ouverture du magasin de médias")?,
        );
        let application = Arc::new(Application::new(
            store.clone(),
            media,
            store.clone(),
            store.clone(),
            store,
        ));
        application
            .migrate()
            .await
            .context("migration de la base")?;
        let provider = build_provider(ai)?;
        let orchestrator = Arc::new(Orchestrator::new(Arc::clone(&application), provider));
        Ok(Self {
            application,
            orchestrator,
        })
    }
}

fn build_provider(config: &AiConfig) -> Result<Arc<dyn ModelProvider>> {
    match config.provider.to_ascii_lowercase().as_str() {
        "fake" | "deterministic" => Ok(Arc::new(FakeProvider::new())),
        "openai" | "openai-compatible" | "llama" | "ollama" => {
            let api_key = match config.api_key_env.as_deref() {
                Some(variable) => Some(std::env::var(variable).with_context(|| {
                    format!("la variable d'environnement {variable} n'est pas définie")
                })?),
                None => None,
            };
            let provider = OpenAiCompatibleProvider::new(OpenAiConfig {
                base_url: config.base_url.clone(),
                model: config.model.clone(),
                api_key,
                allow_remote_data: config.allow_remote_data,
                max_context_tokens: config.max_context_tokens,
                max_output_tokens: config.max_output_tokens,
                temperature: config.temperature,
                tool_calling: config.tool_calling,
                structured_output: config.structured_output,
                vision: config.vision,
                timeout_secs: config.timeout_secs,
                streaming: config.streaming,
            })
            .context("configuration du fournisseur OpenAI compatible")?;
            Ok(Arc::new(provider))
        }
        other => bail!("fournisseur inconnu « {other} » : utilisez « fake » ou « openai »"),
    }
}

// ------------------------------------------------------------------- commands

async fn cmd_init(explicit: Option<&Path>, demo: bool, json_output: bool) -> Result<()> {
    let path = explicit.map_or_else(|| PathBuf::from("genea.toml"), Path::to_path_buf);
    let created = Config::ensure_file(&path)?;
    if created {
        println!("Configuration créée : {}", path.display());
    } else {
        println!("Configuration existante conservée : {}", path.display());
    }
    let config = Config::load(&path)?;
    let runtime = Runtime::build(&config).await?;
    let seeded = if demo {
        Some(genea_application::demo::seed_demo(&runtime.application).await?)
    } else {
        None
    };
    let stats = runtime.application.stats().await?;
    if json_output {
        print_json(&json!({
            "config": path,
            "created": created,
            "database": config.storage.database,
            "media": config.storage.media,
            "stats": stats,
            "demo": seeded.is_some(),
        }))?;
    } else {
        println!("Base : {}", config.storage.database.display());
        println!("Médias : {}", config.storage.media.display());
        println!(
            "{} personnes, {} événements, {} relations, {} sources.",
            stats.people, stats.events, stats.relationships, stats.sources
        );
        if seeded.is_some() {
            println!("Jeu de démonstration fictif chargé.");
        }
        println!("Essayez : cargo run -p genea-cli -- tui");
    }
    Ok(())
}

/// Every regular file under `root`, recursively, in stable order. Media
/// keys use forward slashes internally but the backup layout mirrors the
/// store layout on disk, so path components are copied as-is.
fn walkdir_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory)
            .with_context(|| format!("lecture de {}", directory.display()))?
        {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

async fn validate_restore_source(source: &Path) -> Result<u32> {
    if !source.is_file() {
        bail!("sauvegarde introuvable : {}", source.display());
    }
    let probe = std::env::temp_dir().join(format!(
        "genea-restore-check-{}-{}.db",
        std::process::id(),
        chrono::Utc::now().timestamp_millis()
    ));
    std::fs::copy(source, &probe)
        .with_context(|| format!("copie de validation de {}", source.display()))?;
    let result = async {
        let store = SqliteStore::open(&probe).context("ouverture de la sauvegarde")?;
        store
            .schema_version()
            .await
            .context("schéma de la sauvegarde")
    }
    .await;
    let _ = std::fs::remove_file(&probe);
    let _ = std::fs::remove_file(probe.with_extension("db-wal"));
    let _ = std::fs::remove_file(probe.with_extension("db-shm"));
    let version = result?;
    if version == 0 {
        bail!("la sauvegarde ne contient pas un schéma genea initialisé");
    }
    Ok(version)
}

async fn cmd_restore(config: &Config, source: &Path, yes: bool, json_output: bool) -> Result<()> {
    if !yes {
        bail!(
            "restauration refusée : arrêtez genea, vérifiez la sauvegarde puis relancez avec --yes"
        );
    }
    // A composite backup is a directory holding `genea.db`, `manifest.json`
    // and a `media/` tree; a plain `.db` file stays accepted for backups
    // written before the composite format existed.
    let composite = source.is_dir();
    let db_source = if composite {
        let database = source.join("genea.db");
        if !database.is_file() {
            bail!(
                "le répertoire de sauvegarde ne contient pas genea.db : {}",
                source.display()
            );
        }
        database
    } else {
        source.to_path_buf()
    };
    let target = config.storage.database.clone();
    // Compare resolved paths: `./data/genea.db` and `data/genea.db` are the
    // same file, and restoring a database over itself would destroy it.
    if let (Ok(resolved_source), Ok(resolved_target)) = (
        std::fs::canonicalize(&db_source),
        std::fs::canonicalize(&target),
    ) && resolved_source == resolved_target
    {
        bail!("la sauvegarde et la base cible sont le même fichier");
    }
    if !db_source.is_file() {
        bail!("sauvegarde introuvable : {}", db_source.display());
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Stage a private copy next to the target, validate that exact copy, and
    // only then swap it in with an atomic rename: the validated file is the
    // restored file, and an interruption never leaves a truncated database.
    let staged = target.with_file_name(format!(
        "{}.restore-{}.tmp",
        target.file_name().map_or_else(
            || "genea.db".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
        std::process::id()
    ));
    std::fs::copy(&db_source, &staged)
        .with_context(|| format!("copie de {} vers {}", db_source.display(), staged.display()))?;
    let outcome = restore_staged(&target, &staged).await;
    if outcome.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    let (schema_version, safety_backup) = outcome?;

    // Restore the media bytes of a composite backup. Keys are
    // content-addressed, so copying over an existing store is idempotent.
    let mut media_restored = 0_u64;
    if composite {
        let media_source = source.join("media");
        if media_source.is_dir() {
            let media_target = &config.storage.media;
            for entry in walkdir_files(&media_source)? {
                let relative = entry
                    .strip_prefix(&media_source)
                    .expect("entry under media root")
                    .to_path_buf();
                let destination = media_target.join(&relative);
                if destination.exists() {
                    continue;
                }
                if let Some(parent) = destination.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(&entry, &destination).with_context(|| {
                    format!(
                        "copie du média {} vers {}",
                        entry.display(),
                        destination.display()
                    )
                })?;
                media_restored += 1;
            }
        }
    }

    if json_output {
        print_json(&json!({
            "restored": target,
            "source": source,
            "schema_version": schema_version,
            "safety_backup": safety_backup,
            "media_restored": media_restored,
        }))?;
    } else {
        println!(
            "Restauration terminée : {} (schéma v{}).",
            target.display(),
            schema_version
        );
        if let Some(safety) = safety_backup {
            println!("Base précédente conservée : {}", safety.display());
        }
        if composite {
            println!("{media_restored} média(s) restauré(s).");
        }
    }
    Ok(())
}

async fn restore_staged(target: &Path, staged: &Path) -> Result<(u32, Option<PathBuf>)> {
    let schema_version = validate_restore_source(staged).await?;

    let mut safety_backup = None;
    if target.exists() {
        let stamp = chrono::Utc::now().format("%Y%m%d%H%M%S");
        let file_name = target.file_name().map_or_else(
            || "genea.db".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let safety = target.with_file_name(format!("{file_name}.pre-restore-{stamp}.bak"));
        if safety.exists() {
            bail!(
                "la sauvegarde de sécurité existe déjà : {}",
                safety.display()
            );
        }
        let current = SqliteStore::open(target).context("ouverture de la base courante")?;
        current.backup_to(&safety).await?;
        safety_backup = Some(safety);
    }

    // A stale WAL/SHM pair must never be replayed over the restored file.
    for suffix in ["wal", "shm"] {
        let sidecar = target.with_file_name(format!(
            "{}-{suffix}",
            target.file_name().map_or_else(
                || "genea.db".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            )
        ));
        if sidecar.exists() {
            std::fs::remove_file(&sidecar)
                .with_context(|| format!("suppression de {}", sidecar.display()))?;
        }
    }
    std::fs::rename(staged, target).with_context(|| {
        format!(
            "restauration de {} vers {}",
            staged.display(),
            target.display()
        )
    })?;
    Ok((schema_version, safety_backup))
}

async fn cmd_support_bundle(config: &Config, destination: &Path, json_output: bool) -> Result<()> {
    if destination.exists() {
        bail!(
            "le paquet de diagnostic existe déjà : {}",
            destination.display()
        );
    }
    let runtime = Runtime::build(config).await?;
    let stats = runtime.application.stats().await.ok();
    let storage_ok = runtime.application.health_check().await.is_ok();
    let capabilities = runtime.orchestrator.capabilities().clone();
    let bundle = json!({
        "format": "genea-support-bundle",
        "format_version": 1,
        "created_at": chrono::Utc::now(),
        "genea_version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "database": config.storage.database,
        "media": config.storage.media,
        "storage_ok": storage_ok,
        "stats": stats,
        "provider": capabilities,
        "ai_config": {
            "provider": config.ai.provider,
            "base_url": config.ai.base_url,
            "model": config.ai.model,
            "api_key_env": config.ai.api_key_env,
            "allow_remote_data": config.ai.allow_remote_data,
            "timeout_secs": config.ai.timeout_secs,
        },
        "privacy_note": "Ne contient ni noms, ni dates, ni assertions, ni conversations, ni octets de médias. Relisez avant envoi.",
    });
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(destination, serde_json::to_string_pretty(&bundle)?)
        .with_context(|| format!("écriture de {}", destination.display()))?;
    if json_output {
        print_json(&json!({"support_bundle": destination}))?;
    } else {
        println!("Paquet de diagnostic écrit : {}", destination.display());
        println!(
            "Relisez-le avant envoi : il contient les chemins et la configuration non secrète."
        );
    }
    Ok(())
}

async fn cmd_doctor(config: &Config, json_output: bool) -> Result<()> {
    let runtime = Runtime::build(config).await?;
    let mut problems = Vec::new();
    let stats = match runtime.application.stats().await {
        Ok(stats) => Some(stats),
        Err(error) => {
            problems.push(format!("statistiques : {error}"));
            None
        }
    };
    if let Err(error) = runtime.application.health_check().await {
        problems.push(format!("santé du stockage : {error}"));
    }
    let provider_error = match runtime.orchestrator.health_check().await {
        Ok(()) => None,
        Err(error) => {
            let message = format!("santé du fournisseur IA : {error}");
            problems.push(message.clone());
            Some(message)
        }
    };
    let capabilities = runtime.orchestrator.capabilities().clone();
    let mut extensions = Vec::new();
    for path in &config.extensions.paths {
        match ExtensionManifest::load(path) {
            Ok(manifest) => {
                let resolved = manifest.resolve_entrypoint();
                if let Err(error) = &resolved {
                    problems.push(format!(
                        "extension {} ({}) : {error}",
                        manifest.id,
                        path.display()
                    ));
                }
                extensions.push(json!({
                    "path": path,
                    "id": manifest.id,
                    "version": manifest.version,
                    "entrypoint": manifest.entrypoint,
                    "entrypoint_found": resolved.is_ok(),
                    "permissions": manifest.permissions.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
                }));
            }
            Err(error) => problems.push(format!("manifeste {} : {error}", path.display())),
        }
    }

    if json_output {
        print_json(&json!({
            "ok": problems.is_empty(),
            "database": config.storage.database,
            "media": config.storage.media,
            "stats": stats,
            "provider": capabilities,
            "provider_health": {
                "ok": provider_error.is_none(),
                "error": provider_error.clone(),
            },
            "extensions": extensions,
            "problems": problems,
        }))?;
    } else {
        println!("Base : {}", config.storage.database.display());
        println!("Médias : {}", config.storage.media.display());
        if let Some(stats) = &stats {
            println!(
                "Schéma v{} · {} personnes · {} événements · {} relations · {} sources · {} assertions · {} médias",
                stats.schema_version,
                stats.people,
                stats.events,
                stats.relationships,
                stats.sources,
                stats.assertions,
                stats.media
            );
        }
        println!(
            "Fournisseur : {} ({}) · streaming {} · outils {} · sortie structurée {}",
            capabilities.provider_id,
            capabilities.model,
            oui_non(capabilities.streaming),
            oui_non(capabilities.tool_calling),
            oui_non(capabilities.structured_output)
        );
        match &provider_error {
            None => println!("Connexion au fournisseur : opérationnelle."),
            Some(error) => println!("Connexion au fournisseur : {error}"),
        }
        if extensions.is_empty() {
            println!("Extensions configurées : aucune.");
        } else {
            println!("Extensions configurées : {}", extensions.len());
        }
        if problems.is_empty() {
            println!("Diagnostic : tout est opérationnel.");
        } else {
            for problem in &problems {
                println!("Problème : {problem}");
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        bail!("{} problème(s) détecté(s)", problems.len())
    }
}

async fn cmd_demo(config: &Config, force: bool, json_output: bool) -> Result<()> {
    let runtime = Runtime::build(config).await?;
    let stats = runtime.application.stats().await?;
    if stats.people > 0 && !force {
        bail!(
            "la base contient déjà {} personne(s) ; utilisez --force pour créer des doublons volontaires",
            stats.people
        );
    }
    let demo = genea_application::demo::seed_demo(&runtime.application).await?;
    let stats = runtime.application.stats().await?;
    if json_output {
        print_json(&json!({
            "root": demo.root,
            "people": demo.people.len(),
            "events": demo.events.len(),
            "relationships": demo.relationships.len(),
            "sources": demo.sources.len(),
            "conversation": demo.conversation_id,
            "stats": stats,
        }))?;
    } else {
        println!(
            "Démonstration chargée : {} personnes, {} événements, {} relations, {} sources.",
            stats.people, stats.events, stats.relationships, stats.sources
        );
        println!("Racine de l'arbre : Aurélie Verdier [{}]", demo.root);
    }
    Ok(())
}

async fn cmd_people(runtime: &Runtime, command: PeopleCommand, json_output: bool) -> Result<()> {
    match command {
        PeopleCommand::List { query, limit } => {
            let page = match query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                Some(query) => runtime.application.search_people(query, limit).await?,
                None => {
                    runtime
                        .application
                        .list_people(
                            &genea_storage_api::PersonFilter::default(),
                            genea_storage_api::PageRequest::first(limit),
                        )
                        .await?
                }
            };
            let summaries = page
                .items
                .iter()
                .map(PersonSummary::from_person)
                .collect::<Vec<_>>();
            if json_output {
                print_json(&json!({
                    "items": summaries,
                    "total": page.total,
                    "limit": page.limit,
                    "offset": page.offset,
                }))?;
            } else if summaries.is_empty() {
                println!("Aucune personne.");
            } else {
                for person in &summaries {
                    println!("{}  {}  {}", person.name, person.id, summary_dates(person));
                }
                println!("{} personne(s).", page.total);
            }
            Ok(())
        }
        PeopleCommand::Show { query } => {
            let id = resolve_person(&runtime.application, &query).await?;
            let detail = runtime.application.person_detail(&id).await?;
            if json_output {
                print_json(&detail)?;
            } else {
                print_person_detail(&detail);
            }
            Ok(())
        }
        PeopleCommand::Add { name, sex, notes } => {
            let sex = match sex.as_deref() {
                Some(value) => Sex::parse_user(value)?,
                None => None,
            };
            let command = NewPerson::simple(name)?.with_sex(sex).with_notes(notes);
            let person = runtime
                .application
                .create_person(command, &Actor::user())
                .await?;
            if json_output {
                print_json(&person)?;
            } else {
                println!("Personne créée : {} [{}]", person.display_name(), person.id);
            }
            Ok(())
        }
    }
}

async fn cmd_relationships(
    runtime: &Runtime,
    command: RelationshipCommand,
    json_output: bool,
) -> Result<()> {
    match command {
        RelationshipCommand::Add { kind, a, b, nature } => {
            let left = resolve_person(&runtime.application, &a).await?;
            let right = resolve_person(&runtime.application, &b).await?;
            let (kind, left_role, right_role) = relationship_kind(&kind, nature.as_deref())?;
            let command = NewRelationship {
                kind,
                participants: vec![
                    RelationshipParticipant::new(left, left_role),
                    RelationshipParticipant::new(right, right_role),
                ],
                start_date: None,
                end_date: None,
                notes: None,
            };
            let relationship = runtime
                .application
                .create_relationship(command, &Actor::user())
                .await?;
            if json_output {
                print_json(&relationship)?;
            } else {
                println!(
                    "Relation créée : {} [{}]",
                    relationship.kind.label_fr(),
                    relationship.id
                );
            }
            Ok(())
        }
    }
}

async fn cmd_events(runtime: &Runtime, command: EventCommand, json_output: bool) -> Result<()> {
    match command {
        EventCommand::Add {
            kind,
            people,
            date,
            place,
            description,
        } => {
            let kind = EventKind::parse_user(&kind)?;
            let mut participants = Vec::new();
            for (index, person) in people.iter().enumerate() {
                let id = resolve_person(&runtime.application, person).await?;
                let role = match &kind {
                    EventKind::Marriage | EventKind::Divorce => ParticipantRole::Spouse,
                    _ if index == 0 => ParticipantRole::Subject,
                    _ => ParticipantRole::Witness,
                };
                participants.push(EventParticipant::new(id, role));
            }
            let date = date
                .as_deref()
                .map(GenealogicalDate::parse)
                .transpose()
                .context("date généalogique invalide")?;
            let place = place
                .as_deref()
                .map(Place::new)
                .transpose()
                .context("lieu invalide")?;
            let command = NewEvent {
                kind,
                date,
                place,
                participants,
                description,
            };
            let event = runtime
                .application
                .create_event(command, &Actor::user())
                .await?;
            if json_output {
                print_json(&event)?;
            } else {
                println!("Événement créé : {} [{}]", event.kind.label_fr(), event.id);
            }
            Ok(())
        }
    }
}

async fn cmd_sources(runtime: &Runtime, command: SourceCommand, json_output: bool) -> Result<()> {
    match command {
        SourceCommand::List { limit } => {
            let page = runtime
                .application
                .list_sources(genea_storage_api::PageRequest::first(limit))
                .await?;
            if json_output {
                print_json(&page)?;
            } else if page.items.is_empty() {
                println!("Aucune source.");
            } else {
                for source in &page.items {
                    println!(
                        "{}  {}  {}",
                        source.title,
                        source.kind.label_fr(),
                        source.id
                    );
                }
            }
            Ok(())
        }
        SourceCommand::Add {
            title,
            kind,
            repository,
            reference,
            url,
        } => {
            let kind = match kind.as_deref() {
                Some(value) => SourceKind::parse_user(value)?,
                None => SourceKind::Document,
            };
            let mut command = NewSource::new(kind, title);
            command.repository = repository;
            command.archive_reference = reference;
            command.url = url;
            let source = runtime
                .application
                .create_source(command, &Actor::user())
                .await?;
            if json_output {
                print_json(&source)?;
            } else {
                println!("Source créée : {} [{}]", source.title, source.id);
            }
            Ok(())
        }
    }
}

async fn cmd_search(runtime: &Runtime, query: &str, limit: u32, json_output: bool) -> Result<()> {
    let page = runtime
        .application
        .search(
            query,
            Vec::new(),
            genea_storage_api::PageRequest::first(limit),
        )
        .await?;
    if json_output {
        print_json(&page)?;
    } else if page.items.is_empty() {
        println!("Aucun résultat.");
    } else {
        for hit in &page.items {
            println!("[{}] {}  {}  {}", hit.kind, hit.title, hit.id, hit.snippet);
        }
        println!("{} résultat(s).", page.total);
    }
    Ok(())
}

async fn cmd_proposals(
    runtime: &Runtime,
    command: ProposalCommand,
    json_output: bool,
) -> Result<()> {
    match command {
        ProposalCommand::List { status } => {
            let status = status
                .as_deref()
                .map(ProposalStatus::from_code)
                .transpose()
                .context("statut de proposition invalide")?;
            let proposals = runtime.application.list_proposals(status).await?;
            if json_output {
                print_json(&proposals)?;
            } else if proposals.is_empty() {
                println!("Aucune proposition.");
            } else {
                for view in &proposals {
                    print_proposal(view);
                }
            }
            Ok(())
        }
        ProposalCommand::Accept { id, confirmation } => {
            runtime
                .application
                .accept_proposal_confirmed(&id, &Actor::user(), confirmation.as_deref())
                .await?;
            if json_output {
                print_json(&json!({"accepted": id}))?;
            } else {
                println!("Proposition {id} acceptée et appliquée.");
            }
            Ok(())
        }
        ProposalCommand::Reject { id } => {
            runtime
                .application
                .reject_proposal(&id, &Actor::user())
                .await?;
            if json_output {
                print_json(&json!({"rejected": id}))?;
            } else {
                println!("Proposition {id} rejetée.");
            }
            Ok(())
        }
    }
}

async fn cmd_export(
    runtime: &Runtime,
    output: Option<&Path>,
    include_media: bool,
    command: Option<ExportCommand>,
) -> Result<()> {
    match command {
        Some(ExportCommand::Gedcom { output }) => {
            let (text, warnings) = runtime.application.export_gedcom().await?;
            match output {
                Some(path) => {
                    write_text_file(&path, &text)?;
                    println!("Export GEDCOM écrit : {}", path.display());
                }
                None => println!("{text}"),
            }
            if !warnings.is_empty() {
                println!("{} avertissements de conversion.", warnings.len());
            }
            Ok(())
        }
        None => {
            let json = runtime
                .application
                .export_json_with_media(include_media)
                .await?;
            match output {
                Some(path) => {
                    write_text_file(path, &json)?;
                    if include_media {
                        println!("Export portable avec médias écrit : {}", path.display());
                    } else {
                        println!("Export écrit : {}", path.display());
                    }
                }
                None => println!("{json}"),
            }
            Ok(())
        }
    }
}

fn write_text_file(path: &Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, contents).with_context(|| format!("écriture de {}", path.display()))
}

/// Hard cap for imports loaded in memory. This is intentionally generous for
/// real family trees while preventing a pathological file from exhausting RAM.
const MAX_IMPORT_FILE_BYTES: u64 = 256 * 1024 * 1024;

fn read_import_text(file: &Path) -> Result<String> {
    read_import_text_limited(file, MAX_IMPORT_FILE_BYTES)
}

fn read_import_text_limited(file: &Path, max_bytes: u64) -> Result<String> {
    let metadata = std::fs::metadata(file)
        .with_context(|| format!("lecture des métadonnées de {}", file.display()))?;
    if metadata.len() > max_bytes {
        bail!(
            "fichier d'import trop volumineux : {} octets, limite {} octets",
            metadata.len(),
            max_bytes
        );
    }
    std::fs::read_to_string(file).with_context(|| format!("lecture de {}", file.display()))
}

async fn cmd_import(runtime: &Runtime, command: ImportCommand, json_output: bool) -> Result<()> {
    match command {
        ImportCommand::Gedcom {
            file,
            dry_run,
            skip_existing,
        } => {
            let text = read_import_text_limited(&file, MAX_GEDCOM_BYTES as u64)?;
            let import_name = file.file_name().map_or_else(
                || file.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            let parsed = runtime
                .application
                .gedcom_preview(&text, &import_name)
                .context("analyse du fichier GEDCOM")?;
            if dry_run {
                // Same plan as the real import, so `--skip-existing` is
                // reflected in what the simulation announces.
                let plan = runtime
                    .application
                    .gedcom_import_plan(&parsed, skip_existing)
                    .await
                    .context("simulation de l'import GEDCOM")?;
                if json_output {
                    print_json(&json!({
                        "dry_run": true,
                        "stats": parsed.stats,
                        "would_import": plan.imported,
                        "skipped_existing": plan.skipped_existing,
                        "warnings": parsed.warnings,
                    }))?;
                } else {
                    print_gedcom_stats(&parsed.stats, &parsed.warnings);
                    println!(
                        "Seraient importés : {} personnes, {} événements, {} relations, {} sources, {} assertions ({} déjà présents ignorés).",
                        plan.imported.people,
                        plan.imported.events,
                        plan.imported.relationships,
                        plan.imported.sources,
                        plan.imported.assertions,
                        plan.skipped_existing
                    );
                    println!("Simulation : aucune donnée n'a été écrite.");
                }
                return Ok(());
            }
            let report = runtime
                .application
                .import_gedcom(parsed, skip_existing)
                .await
                .context("import GEDCOM")?;
            if json_output {
                print_json(&json!({
                    "imported": report.imported,
                    "skipped_existing": report.skipped_existing,
                    "warnings": report.warnings,
                }))?;
            } else {
                let stats = report.imported;
                println!(
                    "Import GEDCOM terminé : {} personnes, {} événements, {} relations, {} sources, {} assertions.",
                    stats.people,
                    stats.events,
                    stats.relationships,
                    stats.sources,
                    stats.assertions
                );
                if report.skipped_existing > 0 {
                    println!(
                        "{} enregistrements déjà présents ignorés (--skip-existing).",
                        report.skipped_existing
                    );
                }
                if report.warnings > 0 {
                    println!("{} avertissements rencontrés.", report.warnings);
                }
            }
            Ok(())
        }
        ImportCommand::Json {
            file,
            dry_run,
            skip_existing,
        } => {
            let text = read_import_text(&file)?;
            if dry_run {
                let report = runtime
                    .application
                    .json_preview(&text, skip_existing)
                    .await
                    .context("validation de l'import JSON")?;
                if json_output {
                    print_json(&json!({
                        "dry_run": true,
                        "report": report,
                    }))?;
                } else {
                    print_json_import_report(&report);
                    println!("Simulation : aucune donnée n'a été écrite.");
                }
                return Ok(());
            }
            let report = runtime
                .application
                .import_json(&text, skip_existing)
                .await
                .context("import JSON")?;
            if json_output {
                print_json(&report)?;
            } else {
                print_json_import_report(&report);
            }
            Ok(())
        }
    }
}

fn print_json_import_report(report: &genea_application::JsonImportReport) {
    let stats = report.imported;
    println!(
        "Import JSON : {} personnes, {} événements, {} relations, {} sources, {} assertions, {} médias, {} liens médias.",
        stats.people,
        stats.events,
        stats.relationships,
        stats.sources,
        stats.assertions,
        stats.media,
        stats.media_links
    );
    if report.skipped_existing > 0 {
        println!(
            "{} entités déjà présentes ignorées (--skip-existing).",
            report.skipped_existing
        );
    }
    for warning in report.warnings.iter().take(20) {
        println!("  ! {warning}");
    }
    if report.warnings.len() > 20 {
        println!(
            "  … et {} autres avertissements",
            report.warnings.len() - 20
        );
    }
}

fn print_gedcom_stats(stats: &genea_application::GedcomStats, warnings: &[String]) {
    println!(
        "GEDCOM analysé : {} personnes, {} événements, {} relations, {} sources, {} assertions, {} avertissements.",
        stats.people,
        stats.events,
        stats.relationships,
        stats.sources,
        stats.assertions,
        stats.warnings
    );
    for warning in warnings.iter().take(20) {
        println!("  ! {warning}");
    }
    if warnings.len() > 20 {
        println!("  … et {} autres avertissements", warnings.len() - 20);
    }
}

async fn cmd_ext(config: &Config, command: ExtCommand, json_output: bool) -> Result<()> {
    match command {
        ExtCommand::List { manifest } => {
            let paths = match manifest {
                Some(path) => vec![path],
                None => config.extensions.paths.clone(),
            };
            if paths.is_empty() {
                if json_output {
                    print_json(&json!([]))?;
                } else {
                    println!(
                        "Aucune extension configurée. Ajoutez un manifeste à extensions.paths \
                         ou utilisez --manifest."
                    );
                }
                return Ok(());
            }
            let mut results = Vec::new();
            for path in paths {
                let manifest = ExtensionManifest::load(&path)
                    .with_context(|| format!("manifeste {}", path.display()))?;
                let resolved = manifest.resolve_entrypoint();
                let item = json!({
                    "manifest": path,
                    "id": manifest.id,
                    "name": manifest.name,
                    "version": manifest.version,
                    "protocol_version": manifest.protocol_version,
                    "description": manifest.description,
                    "entrypoint": manifest.entrypoint,
                    "entrypoint_found": resolved.is_ok(),
                    "permissions": manifest.permissions.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
                });
                if !json_output {
                    println!(
                        "{} {} — {} [{}]",
                        manifest.name,
                        manifest.version,
                        manifest.description.as_deref().unwrap_or(""),
                        manifest.id
                    );
                    println!(
                        "  exécutable : {}{}",
                        manifest.entrypoint,
                        if resolved.is_ok() {
                            ""
                        } else {
                            " (introuvable)"
                        }
                    );
                    println!(
                        "  permissions : {}",
                        manifest
                            .permissions
                            .iter()
                            .map(|permission| permission.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                results.push(item);
            }
            if json_output {
                print_json(&results)?;
            }
            Ok(())
        }
        ExtCommand::Revoke { id } => {
            if approvals::revoke_approval(id.as_str())? {
                println!("approbation de l'extension {id} retirée");
            } else {
                println!("aucune approbation enregistrée pour l'extension {id}");
            }
            Ok(())
        }
        ExtCommand::Call(args) => {
            let manifest = ExtensionManifest::load(&args.manifest)
                .with_context(|| format!("manifeste {}", args.manifest.display()))?;
            if args.entrypoint.is_some() {
                approvals::ensure_entrypoint_override_allowed()?;
            }
            // An extension with no recorded approval is refused outright, even
            // when its executable is missing or never built.
            if !args.approve
                && approvals::trust_status(&manifest.id, "", "")? == approvals::TrustStatus::Unknown
            {
                bail!(
                    "l'extension {} n'a pas été approuvée : ajoutez --approve après avoir vérifié \
                     son manifeste et ses permissions",
                    manifest.id
                );
            }
            // The approval is bound to the exact bytes of the manifest and of
            // the executable: a modified binary or manifest is not trusted.
            let executable = match args.entrypoint.as_deref() {
                Some(override_path) => override_path.to_path_buf(),
                None => manifest
                    .resolve_entrypoint()
                    .context("exécutable de l'extension")?,
            };
            let manifest_hash = approvals::sha256_file(&args.manifest)?;
            let entrypoint_hash = approvals::sha256_file(&executable)?;
            if args.approve {
                let registry =
                    approvals::record_approval(&manifest.id, &manifest_hash, &entrypoint_hash)?;
                eprintln!(
                    "approbation de l'extension {} enregistrée dans {}",
                    manifest.id,
                    registry.display()
                );
            } else {
                match approvals::trust_status(&manifest.id, &manifest_hash, &entrypoint_hash)? {
                    approvals::TrustStatus::Approved => {}
                    approvals::TrustStatus::Unknown => unreachable!("checked above"),
                    approvals::TrustStatus::Changed => bail!(
                        "le manifeste ou l'exécutable de l'extension {} a changé depuis son \
                         approbation : revérifiez-le puis relancez avec --approve",
                        manifest.id
                    ),
                }
            }
            let input: Value = serde_json::from_str(&args.input)
                .context("--input doit être un objet JSON valide")?;
            if !input.is_object() {
                bail!("--input doit être un objet JSON");
            }
            let mut host = ExtensionHost::launch_with_entrypoint(
                manifest,
                TrustDecision::Approved,
                Some(executable.as_path()),
            )
            .context("lancement de l'extension")?;
            let info = host.initialize().await.context("initialisation")?;
            let tools = host.list_tools().await.context("liste des outils")?;
            if !tools.iter().any(|tool| tool.name == args.tool) {
                bail!(
                    "l'extension {} n'expose pas l'outil « {} » (disponibles : {})",
                    info.extension.id,
                    args.tool,
                    tools
                        .iter()
                        .map(|tool| tool.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            let result = if let Some(person) = args.person.as_deref() {
                let runtime = Runtime::build(config).await?;
                let id = resolve_person(&runtime.application, person).await?;
                let detail = runtime.application.person_detail(&id).await?;
                host.call_person_tool(&args.tool, &detail)
                    .await
                    .context("appel de l'outil avec le contexte personne")?
            } else {
                host.call_tool(&args.tool, input)
                    .await
                    .context("appel de l'outil")?
            };
            if json_output {
                print_json(&json!({
                    "extension": info.extension,
                    "tool": args.tool,
                    "is_error": result.is_error,
                    "result": result,
                }))?;
            } else {
                println!("{}", serde_json::to_string_pretty(&result)?);
            }
            if result.is_error {
                bail!("l'outil {} a signalé une erreur", args.tool);
            }
            Ok(())
        }
    }
}

async fn cmd_ai(config: &Config, command: AiCommand, json_output: bool) -> Result<()> {
    match command {
        AiCommand::Probe => {
            let provider = build_provider(&config.ai)?;
            let tool = ToolSpec {
                name: "person.search".to_owned(),
                description: "Search people by name. Use this instead of answering from memory."
                    .to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Name to search"},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                    },
                    "required": ["query"],
                    "additionalProperties": false
                }),
            };
            let prompt = "cherche Aurélie";
            let request = GenerateRequest::new(vec![
                ChatMessage::system(SYSTEM_PROMPT),
                ChatMessage::user(prompt),
            ])
            .with_tools(vec![tool]);
            let response = provider.generate(request).await?;
            let structured_call =
                response.message.tool_calls.iter().any(|call| {
                    call.name == "person.search" && call.arguments["query"].is_string()
                });
            let preview = response
                .message
                .content
                .chars()
                .take(240)
                .collect::<String>();
            let output = json!({
                "ok": structured_call,
                "provider": provider.id(),
                "model": provider.capabilities().model,
                "probe": "person.search",
                "structured_tool_calls": response.message.tool_calls.len(),
                "content_preview": preview,
            });
            if json_output {
                print_json(&output)?;
            } else if structured_call {
                println!("Sonde IA : réussie — le modèle émet un appel structuré person.search.");
            } else {
                println!(
                    "Sonde IA : échec — le modèle n'a pas émis d'appel structuré person.search."
                );
                if !preview.is_empty() {
                    println!("Début de réponse texte : {preview}");
                }
            }
            if structured_call {
                Ok(())
            } else {
                bail!(
                    "le modèle configuré ne produit pas d'appel d'outil structuré compatible avec genea"
                )
            }
        }
        AiCommand::Status => {
            let provider = build_provider(&config.ai)?;
            let health_error = provider
                .health_check()
                .await
                .err()
                .map(|error| error.to_string());
            let capabilities: &ModelCapabilities = provider.capabilities();
            if json_output {
                let mut output = serde_json::to_value(capabilities)?;
                output["health"] = json!({
                    "ok": health_error.is_none(),
                    "error": health_error.clone(),
                });
                print_json(&output)?;
            } else {
                println!("Fournisseur : {}", capabilities.provider_id);
                println!("Modèle : {}", capabilities.model);
                println!(
                    "Contexte : {} jetons · sortie max : {}",
                    capabilities.max_context_tokens,
                    capabilities
                        .max_output_tokens
                        .map_or_else(|| "non déclarée".to_owned(), |value| value.to_string())
                );
                println!(
                    "Capacités : streaming {}, outils {}, sortie structurée {}, images {}, audio {}",
                    oui_non(capabilities.streaming),
                    oui_non(capabilities.tool_calling),
                    oui_non(capabilities.structured_output),
                    oui_non(capabilities.vision),
                    oui_non(capabilities.audio)
                );
                if config.ai.provider.eq_ignore_ascii_case("fake") {
                    println!(
                        "Mode hors ligne : fournisseur déterministe, aucune connexion réseau."
                    );
                } else {
                    println!(
                        "Point d'accès : {} · données distantes autorisées : {}",
                        config.ai.base_url,
                        oui_non(config.ai.allow_remote_data)
                    );
                    match &health_error {
                        None => println!("Connexion : opérationnelle, modèle annoncé présent."),
                        Some(error) => println!("Connexion : {error}"),
                    }
                }
            }
            Ok(())
        }
        AiCommand::Chat {
            message,
            conversation,
        } => {
            let runtime = Runtime::build(config).await?;
            if json_output {
                // The full outcome is serialisable and includes tool traces.
                let outcome = runtime
                    .orchestrator
                    .chat(conversation.as_deref(), &message)
                    .await?;
                print_json(&outcome)?;
            } else {
                use std::io::Write as _;
                // Progressive rendering: deltas are printed as they arrive,
                // including with the offline provider. The full reply is
                // printed afterwards only when nothing was streamed (for
                // instance on a transport error caught by the orchestrator).
                let streamed = std::sync::Mutex::new(String::new());
                let outcome = runtime
                    .orchestrator
                    .chat_streaming(conversation.as_deref(), &message, &|delta: &str| {
                        streamed.lock().expect("stdout sink").push_str(delta);
                        print!("{delta}");
                        let _ = std::io::stdout().flush();
                    })
                    .await?;
                println!();
                let streamed = streamed.into_inner().expect("stdout sink");
                if !outcome.reply.is_empty() && !streamed.ends_with(&outcome.reply) {
                    println!("{}", outcome.reply);
                }
                for proposal in &outcome.proposals {
                    println!(
                        "\nProposition {} [{}] : {}",
                        proposal.title,
                        proposal.id,
                        proposal.status.as_str()
                    );
                    println!("  /accepter {} ou /rejeter {}", proposal.id, proposal.id);
                }
                if !outcome.tool_calls.is_empty() {
                    println!(
                        "\nOutils : {}",
                        outcome
                            .tool_calls
                            .iter()
                            .map(|trace| trace.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
            Ok(())
        }
    }
}

// -------------------------------------------------------------------- helpers

async fn resolve_person(application: &Application, query: &str) -> Result<PersonId> {
    if let Ok(id) = PersonId::new(query)
        && application.get_person(&id).await?.is_some()
    {
        return Ok(id);
    }
    let page = application
        .search_people(query, 20)
        .await
        .with_context(|| format!("recherche de « {query} »"))?;
    match page.items.len() {
        0 => Err(ApplicationError::NotFound {
            kind: "personne",
            id: query.to_owned(),
        }
        .into()),
        1 => Ok(page
            .items
            .into_iter()
            .next()
            .map(|person| person.id)
            .ok_or_else(|| anyhow::anyhow!("résultat de recherche incohérent"))?),
        _ => {
            let candidates = page
                .items
                .iter()
                .map(|person| format!("{} [{}]", person.display_name(), person.id))
                .collect::<Vec<_>>()
                .join(", ");
            bail!(
                "plusieurs personnes correspondent à « {query} » : {candidates}. Utilisez un identifiant."
            )
        }
    }
}

fn relationship_kind(
    kind: &str,
    nature: Option<&str>,
) -> Result<(RelationshipKind, RelationshipRole, RelationshipRole)> {
    let nature = nature.unwrap_or_default().trim().to_lowercase();
    // A misspelt nature must be an error, never a silent default.
    let unknown =
        |accepted: &str| anyhow::anyhow!("nature inconnue « {nature} » : utilisez {accepted}");
    Ok(match kind.to_lowercase().as_str() {
        "parent" | "parent_child" | "filiation" => (
            RelationshipKind::ParentChild {
                kind: match nature.as_str() {
                    "" | "biologique" | "biological" => ParentChildKind::Biological,
                    "adoptive" | "adoptif" => ParentChildKind::Adoptive,
                    "step" | "belle" => ParentChildKind::Step,
                    "tuteur" | "guardian" => ParentChildKind::Guardian,
                    "inconnu" | "unknown" => ParentChildKind::Unknown,
                    _ => {
                        return Err(unknown("biologique, adoptive, step, tuteur ou inconnu"));
                    }
                },
            },
            RelationshipRole::Parent,
            RelationshipRole::Child,
        ),
        "conjoint" | "spouse" | "union" | "mariage" => (
            RelationshipKind::Spousal {
                kind: match nature.as_str() {
                    "civil" | "civil_union" => SpousalKind::CivilUnion,
                    "partenariat" | "partnership" => SpousalKind::Partnership,
                    "" | "mariage" | "marriage" => SpousalKind::Marriage,
                    "libre" | "informal" => SpousalKind::Informal,
                    "inconnu" | "unknown" => SpousalKind::Unknown,
                    _ => {
                        return Err(unknown("mariage, civil, partenariat, libre ou inconnu"));
                    }
                },
            },
            RelationshipRole::Spouse,
            RelationshipRole::Spouse,
        ),
        "fratrie" | "sibling" | "frere" | "frère" | "soeur" | "sœur" => (
            RelationshipKind::Sibling {
                kind: match nature.as_str() {
                    "demi" | "half" => SiblingKind::Half,
                    "adoptive" => SiblingKind::Adoptive,
                    "" | "germains" | "full" => SiblingKind::Full,
                    "step" | "belle" => SiblingKind::Step,
                    "inconnu" | "unknown" => SiblingKind::Unknown,
                    _ => return Err(unknown("germains, demi, adoptive, step ou inconnu")),
                },
            },
            RelationshipRole::Sibling,
            RelationshipRole::Sibling,
        ),
        other => bail!("type de relation inconnu : {other}"),
    })
}

fn print_person_detail(detail: &PersonDetail) {
    let person = &detail.person;
    println!("{}", person.display_name());
    println!("Identifiant : {}", person.id);
    println!(
        "Sexe : {}",
        person
            .sex
            .as_ref()
            .map_or_else(|| "non renseigné".to_owned(), ToString::to_string)
    );
    for name in &person.names {
        println!(
            "Nom ({}{}) : {}",
            name.kind.code(),
            if name.is_primary { ", principal" } else { "" },
            name.value
        );
    }
    if let Some(notes) = &person.notes {
        println!("Notes : {notes}");
    }
    println!("\nÉvénements :");
    if detail.events.is_empty() {
        println!("  (aucun)");
    }
    for view in &detail.events {
        let participants = view
            .participants
            .iter()
            .map(|participant| participant.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "  {}  {}  {}{}",
            view.event
                .date
                .as_ref()
                .map_or_else(|| "sans date".to_owned(), ToString::to_string),
            view.event.kind.label_fr(),
            participants,
            view.event
                .place
                .as_ref()
                .map_or_else(String::new, |place| format!(" — {}", place.name))
        );
    }
    println!("\nRelations :");
    if detail.relationships.is_empty() {
        println!("  (aucune)");
    }
    for view in &detail.relationships {
        println!(
            "  {} — {} [{}]",
            view.relationship.kind.label_fr(),
            view.people
                .iter()
                .map(|person| person.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            view.relationship.id
        );
    }
    println!("\nAssertions :");
    if detail.assertions.is_empty() {
        println!("  (aucune)");
    }
    for assertion in &detail.assertions {
        println!(
            "  [{}] {} ({} source(s), confiance {} %)",
            assertion.status.label_fr(),
            assertion.proposition,
            assertion.source_ids.len(),
            assertion
                .confidence
                .map_or_else(|| "?".to_owned(), |value| value.to_string())
        );
    }
    println!("\nMédias :");
    if detail.media.is_empty() {
        println!("  (aucun)");
    }
    for media in &detail.media {
        println!(
            "  {} ({}) — {} octets [{}]",
            media.file_name,
            media.kind.label_fr(),
            media.byte_size,
            media.id
        );
    }
}

fn print_proposal(view: &ProposalView) {
    println!(
        "[{}] {}",
        view.proposal.status.as_str(),
        view.proposal.title
    );
    println!(
        "  id : {} · acteur : {} · mutation : {}",
        view.proposal.id,
        view.proposal.actor,
        view.kind_code()
    );
    if !view.proposal.rationale.is_empty() {
        println!("  {}", view.proposal.rationale);
    }
    if view.proposal.status == ProposalStatus::Pending {
        println!(
            "  /accepter {} ou /rejeter {}",
            view.proposal.id, view.proposal.id
        );
    }
}

fn summary_dates(person: &PersonSummary) -> String {
    match (&person.birth, &person.death) {
        (Some(birth), Some(death)) => format!("({birth}–{death})"),
        (Some(birth), None) => format!("({birth}–?)"),
        (None, Some(death)) => format!("(?–{death})"),
        (None, None) => String::new(),
    }
}

fn oui_non(value: bool) -> &'static str {
    if value { "oui" } else { "non" }
}

fn print_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relationship_mapping_covers_the_three_families() {
        assert!(matches!(
            relationship_kind("parent", Some("adoptive")).map(|(kind, _, _)| kind),
            Ok(RelationshipKind::ParentChild {
                kind: ParentChildKind::Adoptive
            })
        ));
        assert!(matches!(
            relationship_kind("conjoint", Some("civil")).map(|(kind, _, _)| kind),
            Ok(RelationshipKind::Spousal {
                kind: SpousalKind::CivilUnion
            })
        ));
        assert!(matches!(
            relationship_kind("fratrie", Some("demi")).map(|(kind, _, _)| kind),
            Ok(RelationshipKind::Sibling {
                kind: SiblingKind::Half
            })
        ));
        assert!(relationship_kind("cousin", None).is_err());
    }
}
