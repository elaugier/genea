//! Extension process host.
//!
//! Security properties:
//! * a manifest alone never starts a process; [`TrustDecision::Approved`] is
//!   required for every launch;
//! * manifest entrypoints are relative and may not escape the extension
//!   directory (an explicit override exists for development);
//! * the child starts from an empty environment plus a short allowlist, so
//!   secrets held by the host process (API keys) are never inherited;
//! * genealogical data is only forwarded after checking declared permissions;
//! * every request has a timeout and the child is killed when the host drops.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use genea_application::PersonDetail;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::error::{ExtensionError, ExtensionResult};
use crate::manifest::{ExtensionManifest, PROTOCOL_VERSION, Permission, TrustDecision};
use crate::protocol::{
    InitializeResult, Request, Response, ToolCallResult, ToolDefinition, ToolList, host_info,
};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

pub struct ExtensionHost {
    manifest: ExtensionManifest,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    request_timeout: Duration,
    initialized: bool,
    /// Set after a timeout: the response stream is no longer in a known
    /// state, so the process is killed and every later request refused.
    poisoned: bool,
}

impl std::fmt::Debug for ExtensionHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtensionHost")
            .field("extension", &self.manifest.id)
            .field("pid", &self.child.id())
            .field("initialized", &self.initialized)
            .finish_non_exhaustive()
    }
}

impl ExtensionHost {
    /// Launches a trusted extension using the entrypoint from its manifest.
    pub fn launch(manifest: ExtensionManifest, trust: TrustDecision) -> ExtensionResult<Self> {
        Self::launch_with_entrypoint(manifest, trust, None)
    }

    /// Launches a trusted extension with an explicit executable path. The
    /// override is intended for development and tests; it still requires
    /// explicit approval.
    pub fn launch_with_entrypoint(
        manifest: ExtensionManifest,
        trust: TrustDecision,
        entrypoint_override: Option<&Path>,
    ) -> ExtensionResult<Self> {
        if trust != TrustDecision::Approved {
            return Err(ExtensionError::Untrusted(format!(
                "l'extension {} n'a pas été approuvée par l'utilisateur",
                manifest.id
            )));
        }
        let entrypoint = match entrypoint_override {
            Some(path) => resolve_override(path)?,
            None => manifest.resolve_entrypoint()?,
        };
        info!(
            extension = %manifest.id,
            entrypoint = %entrypoint.display(),
            "starting extension process"
        );
        let mut child = Command::new(&entrypoint)
            .env_clear()
            .envs(
                INHERITED_ENVIRONMENT
                    .iter()
                    .filter_map(|name| std::env::var_os(name).map(|value| (name, value))),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| {
            ExtensionError::Protocol(
                "impossible d'ouvrir l'entrée standard de l'extension".to_owned(),
            )
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ExtensionError::Protocol(
                "impossible d'ouvrir la sortie standard de l'extension".to_owned(),
            )
        })?;
        if let Some(stderr) = child.stderr.take() {
            let extension_id = manifest.id.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    debug!(extension = %extension_id, "{line}");
                }
            });
        }
        Ok(Self {
            manifest,
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            request_timeout: DEFAULT_TIMEOUT,
            initialized: false,
            poisoned: false,
        })
    }

    #[must_use]
    pub fn manifest(&self) -> &ExtensionManifest {
        &self.manifest
    }

    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    #[must_use]
    pub fn with_timeout(mut self, duration: Duration) -> Self {
        self.request_timeout = duration.max(Duration::from_millis(100));
        self
    }

    pub async fn initialize(&mut self) -> ExtensionResult<InitializeResult> {
        if self.initialized {
            return Err(ExtensionError::Protocol(
                "l'extension est déjà initialisée".to_owned(),
            ));
        }
        let result = self
            .request(
                "initialize",
                json!({
                    "protocol_version": PROTOCOL_VERSION,
                    "host": host_info(),
                }),
            )
            .await?;
        let initialized: InitializeResult = serde_json::from_value(result)?;
        if initialized.protocol_version != PROTOCOL_VERSION {
            return Err(ExtensionError::Protocol(format!(
                "l'extension {} parle le protocole {} (attendu : {PROTOCOL_VERSION})",
                self.manifest.id, initialized.protocol_version
            )));
        }
        if initialized.extension.id != self.manifest.id {
            return Err(ExtensionError::Protocol(format!(
                "identité incohérente : manifeste {}, processus {}",
                self.manifest.id, initialized.extension.id
            )));
        }
        self.initialized = true;
        info!(
            extension = %self.manifest.id,
            version = %initialized.extension.version,
            "extension initialized"
        );
        Ok(initialized)
    }

    pub async fn list_tools(&mut self) -> ExtensionResult<Vec<ToolDefinition>> {
        self.ensure_initialized()?;
        let result = self.request("tools/list", json!({})).await?;
        let list: ToolList = serde_json::from_value(result)?;
        Ok(list.tools)
    }

    pub async fn call_tool(
        &mut self,
        name: &str,
        arguments: Value,
    ) -> ExtensionResult<ToolCallResult> {
        self.ensure_initialized()?;
        let result = self
            .request(
                "tools/call",
                json!({
                    "name": name,
                    "arguments": arguments,
                }),
            )
            .await?;
        let call: ToolCallResult = serde_json::from_value(result)?;
        Ok(call)
    }

    /// Calls a tool with the canonical person/event context. Both `person:read`
    /// and `event:read` must be declared in the manifest.
    pub async fn call_person_tool(
        &mut self,
        name: &str,
        detail: &PersonDetail,
    ) -> ExtensionResult<ToolCallResult> {
        self.require_permission(Permission::PersonRead)?;
        self.require_permission(Permission::EventRead)?;
        let events = detail
            .events
            .iter()
            .map(|view| {
                json!({
                    "id": view.event.id,
                    "kind": view.event.kind,
                    "date": view.event.date,
                    "place": view.event.place,
                    "description": view.event.description,
                    "participants": view.event.participants.iter().map(|participant| json!({
                        "person_id": participant.person_id,
                        "role": participant.role,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect::<Vec<_>>();
        let arguments = json!({
            "person": {
                "id": detail.person.id,
                "name": detail.person.display_name(),
                "sex": detail.person.sex,
                "notes": detail.person.notes,
            },
            "events": events,
        });
        self.call_tool(name, arguments).await
    }

    fn require_permission(&self, permission: Permission) -> ExtensionResult<()> {
        if self.manifest.has_permission(permission) {
            Ok(())
        } else {
            Err(ExtensionError::PermissionDenied {
                extension: self.manifest.id.clone(),
                permission: permission.as_str().to_owned(),
            })
        }
    }

    fn ensure_initialized(&self) -> ExtensionResult<()> {
        if self.initialized {
            Ok(())
        } else {
            Err(ExtensionError::Protocol(
                "appelez initialize avant tools/list ou tools/call".to_owned(),
            ))
        }
    }

    /// Sends a request and waits for the matching response. Notifications from
    /// the extension are ignored.
    pub async fn request(&mut self, method: &str, params: Value) -> ExtensionResult<Value> {
        if self.poisoned {
            return Err(ExtensionError::Protocol(format!(
                "l'extension {} a été arrêtée après un délai dépassé ; relancez-la",
                self.manifest.id
            )));
        }
        let duration = self.request_timeout;
        if let Ok(result) = timeout(duration, self.request_inner(method, params)).await {
            return result;
        }
        // The cancelled read may have consumed part of a response, and a late
        // answer would be mistaken for the next one.
        self.poisoned = true;
        let _ = self.child.start_kill();
        Err(ExtensionError::Timeout(format!(
            "{method} ({})",
            self.manifest.id
        )))
    }

    async fn request_inner(&mut self, method: &str, params: Value) -> ExtensionResult<Value> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let request = Request::new(id, method, params);
        let line = serde_json::to_string(&request)?;
        debug!(extension = %self.manifest.id, method, id, "extension request");
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.write_all(b"\n").await?;
        self.stdin.flush().await?;

        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).await?;
            if read == 0 {
                return Err(ExtensionError::Protocol(format!(
                    "l'extension {} a fermé sa sortie avant de répondre à {method}",
                    self.manifest.id
                )));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let response: Response = serde_json::from_str(trimmed).map_err(|error| {
                ExtensionError::Protocol(format!("réponse JSON invalide : {error}"))
            })?;
            if response.id.as_ref() != Some(&Value::from(id)) {
                debug!(
                    extension = %self.manifest.id,
                    "ignoring extension notification or stale response"
                );
                continue;
            }
            if let Some(error) = response.error {
                return Err(ExtensionError::Rpc {
                    code: error.code,
                    message: error.message,
                });
            }
            return response.result.ok_or_else(|| {
                ExtensionError::Protocol("réponse JSON-RPC sans result ni error".to_owned())
            });
        }
    }

    /// Requests a graceful shutdown and waits briefly for the process to exit.
    pub async fn shutdown(mut self) -> ExtensionResult<()> {
        if self.initialized {
            let _ = self.request("shutdown", json!({})).await;
        }
        match timeout(Duration::from_secs(2), self.child.wait()).await {
            Ok(Ok(status)) => {
                debug!(
                    extension = %self.manifest.id,
                    status = ?status.code(),
                    "extension exited"
                );
            }
            Ok(Err(error)) => warn!(extension = %self.manifest.id, %error, "wait failed"),
            Err(_) => {
                warn!(
                    extension = %self.manifest.id,
                    "extension did not exit; killing it"
                );
                let _ = self.child.start_kill();
            }
        }
        Ok(())
    }
}

impl Drop for ExtensionHost {
    fn drop(&mut self) {
        // `kill_on_drop(true)` is the real guarantee; this makes the intent
        // explicit and avoids leaving a child behind on early returns.
        let _ = self.child.start_kill();
    }
}

/// The only variables an extension inherits: what a process needs to start
/// and behave normally (library lookup, temporary files, locale). Anything
/// else, including provider API keys, stays in the host.
const INHERITED_ENVIRONMENT: &[&str] = &[
    "PATH",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "USERPROFILE",
    "LANG",
    "LC_ALL",
    "TZ",
];

fn resolve_override(path: &Path) -> ExtensionResult<PathBuf> {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if candidate.is_file() {
        return Ok(candidate);
    }
    if path.extension().is_none() {
        let with_suffix = PathBuf::from(format!(
            "{}{}",
            candidate.display(),
            std::env::consts::EXE_SUFFIX
        ));
        if with_suffix.is_file() {
            return Ok(with_suffix);
        }
    }
    Err(ExtensionError::EntrypointNotFound(
        candidate.display().to_string(),
    ))
}
