use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use genea_application::demo::seed_demo;
use genea_web::{Workspace, serve_listener, workspace_router};
use tokio::net::TcpListener;

use crate::{AiConfig, Config, Runtime, SqliteStore};

pub async fn run(explicit: Option<&Path>, no_browser: bool) -> Result<()> {
    let path = match explicit {
        Some(path) => path.to_path_buf(),
        None => data_directory()?.join("genea.toml"),
    };
    let path = std::path::absolute(path)?;
    Config::ensure_file(&path)?;
    let config = Config::load(&path)?;
    let address: SocketAddr = config.web.address.parse().context("adresse web invalide")?;
    if !address.ip().is_loopback() {
        bail!("Genea doit écouter sur une adresse locale (127.0.0.1 ou [::1]).");
    }

    let home_listener = TcpListener::bind(address).await.with_context(|| {
        format!("impossible d’ouvrir http://{address} ; vérifiez si Genea est déjà en cours")
    })?;
    let home = home_listener.local_addr()?;
    let runtime = Runtime::build(&config).await?;
    let assistant = (!matches!(
        config.ai.provider.to_ascii_lowercase().as_str(),
        "fake" | "deterministic"
    ))
    .then_some(runtime.orchestrator);

    let temporary = tempfile::Builder::new().prefix("genea-demo-").tempdir()?;
    let demo = Runtime::with_store(
        SqliteStore::open_in_memory().context("base de démonstration")?,
        temporary.path(),
        &AiConfig::default(),
    )
    .await?;
    seed_demo(&demo.application).await?;
    let demo_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let demo_address = demo_listener.local_addr()?;

    let home_router = workspace_router(
        runtime.application,
        assistant,
        Workspace::Home {
            demo: demo_address,
            config_path: path.clone(),
        },
    );
    let demo_router = workspace_router(
        demo.application,
        Some(demo.orchestrator),
        Workspace::Demo { home },
    );

    let url = format!("http://{home}");
    println!("Genea est ouvert à l’adresse {url}");
    println!("Configuration : {}", path.display());
    println!("Gardez cette fenêtre ouverte pendant votre utilisation de Genea.");
    if !no_browser && let Err(error) = open_browser(&url) {
        eprintln!(
            "Ouverture du navigateur impossible. Ouvrez {url} dans votre navigateur. ({error})"
        );
    }
    tokio::select! {
        result = serve_listener(home_router, home_listener) => result.context("serveur Genea"),
        result = serve_listener(demo_router, demo_listener) => result.context("serveur de démonstration"),
        result = tokio::signal::ctrl_c() => result.context("arrêt de Genea"),
    }
}

fn data_directory() -> Result<PathBuf> {
    #[cfg(windows)]
    let path = std::env::var_os("LOCALAPPDATA").map(|home| PathBuf::from(home).join("Genea"));
    #[cfg(target_os = "macos")]
    let path = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support/Genea"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let path = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| Path::new(value).is_absolute())
        .map(|home| PathBuf::from(home).join("genea"))
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/genea"))
        });
    path.context("dossier de données utilisateur introuvable ; indiquez --config")
}

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    let program = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()))
        .join("explorer.exe");
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let program = "xdg-open";
    std::process::Command::new(program).arg(url).spawn()?;
    Ok(())
}
