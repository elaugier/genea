use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use genea_application::{Application, demo::seed_demo};
use genea_orchestrator::tools::ToolView;
use genea_tui::{CompanionView, Tui};
use genea_web::{Workspace, serve_listener, workspace_router};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::{AiConfig, Config, Runtime, SqliteStore};

pub async fn run(explicit: Option<&Path>, web: bool, no_browser: bool, demo: bool) -> Result<()> {
    if demo {
        let temporary = tempfile::Builder::new().prefix("genea-demo-").tempdir()?;
        return run_terminal(demo_runtime(temporary.path()).await?, None).await;
    }

    let path = match explicit {
        Some(path) => path.to_path_buf(),
        None => crate::config::default_config_path()
            .context("dossier de données utilisateur introuvable ; indiquez --config")?,
    };
    let path = std::path::absolute(path)?;
    Config::ensure_file(&path)?;
    let config = Config::load(&path)?;
    eprintln!("Configuration : {}", path.display());
    if web || no_browser {
        return run_web(path, config, no_browser).await;
    }

    run_terminal(Runtime::build(&config).await?, Some(&path)).await
}

async fn run_terminal(runtime: Runtime, config_path: Option<&Path>) -> Result<()> {
    let mut companion = Companion {
        application: runtime.application.clone(),
        demo: config_path.is_none(),
        server: None,
    };
    Tui::new(runtime.application, runtime.orchestrator)
        .await
        .with_companion(move |view| companion.open(view), config_path)
        .run()
        .await
        .context("interface terminal")
}

struct Companion {
    application: Arc<Application>,
    demo: bool,
    server: Option<(SocketAddr, JoinHandle<Result<(), genea_web::WebError>>)>,
}

impl Companion {
    fn open(&mut self, view: CompanionView) -> Result<String, String> {
        let address = self.address().map_err(|error| error.to_string())?;
        let url = companion_url(address, view);
        open_browser(&url).map_err(|error| {
            format!(
                "Ouverture du navigateur impossible. Ouvrez {url} dans votre navigateur. ({error})"
            )
        })?;
        Ok(url)
    }

    fn address(&mut self) -> std::io::Result<SocketAddr> {
        if let Some((address, server)) = &self.server
            && !server.is_finished()
        {
            return Ok(*address);
        }
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let listener = TcpListener::from_std(listener)?;
        let router = workspace_router(
            self.application.clone(),
            None,
            Workspace::Companion { demo: self.demo },
        );
        self.server = Some((address, tokio::spawn(serve_listener(router, listener))));
        Ok(address)
    }
}

impl Drop for Companion {
    fn drop(&mut self) {
        if let Some((_, server)) = &self.server {
            server.abort();
        }
    }
}

fn companion_url(address: SocketAddr, view: CompanionView) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    match view {
        CompanionView::Result(ToolView::Search { query: text }) => {
            query.append_pair("view", "search").append_pair("q", &text);
        }
        CompanionView::Result(ToolView::Person { person_id }) => {
            query
                .append_pair("view", "person")
                .append_pair("person", person_id.as_str());
        }
        CompanionView::Result(ToolView::Tree { person_id, depth }) => {
            query
                .append_pair("view", "tree")
                .append_pair("person", person_id.as_str())
                .append_pair("depth", &depth.to_string());
        }
        CompanionView::Result(ToolView::Timeline { person_id }) => {
            query.append_pair("view", "timeline");
            if let Some(id) = person_id {
                query.append_pair("person", id.as_str());
            }
        }
        CompanionView::Media(id) => {
            query
                .append_pair("view", "media")
                .append_pair("person", id.as_str());
        }
        CompanionView::Files => {
            query.append_pair("view", "files");
        }
    }
    format!("http://{address}/?{}", query.finish())
}

async fn demo_runtime(directory: &Path) -> Result<Runtime> {
    let demo = Runtime::with_store(
        SqliteStore::open_in_memory().context("base de démonstration")?,
        directory,
        &AiConfig::default(),
    )
    .await?;
    seed_demo(&demo.application).await?;
    Ok(demo)
}

async fn run_web(path: PathBuf, config: Config, no_browser: bool) -> Result<()> {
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
    let demo = demo_runtime(temporary.path()).await?;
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

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    let program = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()))
        .join("explorer.exe");
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let program = "xdg-open";
    let mut child = std::process::Command::new(program)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    // `open` and `xdg-open` exit quickly and report failure through their
    // status; wait briefly so the caller can show the URL to open by hand.
    // `explorer.exe` returns a non-zero status even on success, so its status
    // says nothing and is not consulted.
    #[cfg(not(windows))]
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        loop {
            match child.try_wait()? {
                Some(status) if status.success() => return Ok(()),
                Some(status) => {
                    return Err(std::io::Error::other(format!(
                        "{program} a échoué ({status})"
                    )));
                }
                None if std::time::Instant::now() >= deadline => break,
                None => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
    }
    // Reap the child whenever it ends instead of leaving a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn companion_search_links_preserve_user_text() {
        let address = "127.0.0.1:23456".parse().expect("local address");
        let url = companion_url(
            address,
            CompanionView::Result(ToolView::Search {
                query: "Éric & Anne #2".to_owned(),
            }),
        );
        let url = url::Url::parse(&url).expect("projection link");
        let fields = url.query_pairs().collect::<Vec<_>>();
        assert_eq!(fields[0].0, "view");
        assert_eq!(fields[0].1, "search");
        assert_eq!(fields[1].1, "Éric & Anne #2");
    }
}
