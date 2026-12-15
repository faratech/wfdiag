//! Optional Windows local assistant setup. No model identifier, download
//! address, executable, installer arguments or settings values come from AI.
//! Installation reuses the contained `WinGet` runner and its cancellation tree.

use super::{
    INSTALL_TIMEOUT, InstallProcess, ProcessPlan, ProcessPurpose, RealInstallProcess,
    winget_candidates,
};
use reqwest::{Client, Response};
use serde_json::{Value, json};
use std::{future::Future, path::Path, pin::Pin, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use wfdiag_native_ai_provider::OLLAMA_DEFAULT_ENDPOINT;

const LIGHT: &str = "qwen2.5:1.5b";
const STANDARD: &str = "qwen2.5:3b";
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const RESPONSE_LIMIT: usize = 1024 * 1024;
const LINE_LIMIT: usize = 64 * 1024;
const UNREACHABLE: &str =
    "Open Ollama from Start, wait for it to finish starting, then try setup again.";
const BAD_RESPONSE: &str =
    "The local server returned an unexpected response. Check that Ollama is running on port 11434.";
const CANCELLED: &str = "Setup cancelled. Installed software or downloaded model data may remain. Your provider settings have not changed.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    model: &'static str,
    install: bool,
    pull: bool,
    ram_gib: Option<u64>,
    free_gb: Option<u64>,
}
impl Plan {
    /// Select a small local model, reusing an installed one when possible.
    /// The memory thresholds are conservative application recommendations.
    /// # Errors
    /// Returns actionable guidance if setup is unsuitable or unavailable.
    pub fn recommend(
        ram_bytes: u64,
        free_bytes: Option<u64>,
        models: Option<&[String]>,
        installed: bool,
        winget: bool,
    ) -> Result<Self, String> {
        if ram_bytes > 0 && ram_bytes < 4_000_000_000 {
            return Err("This PC has limited memory. WFDiag recommends at least 4 GB of RAM for this local setup. You can still use the built-in checks without AI.".into());
        }
        let install = models.is_none();
        if install && installed {
            return Err(UNREACHABLE.into());
        }
        if install && !winget {
            return Err("Windows Package Manager is unavailable. Install or update App Installer in Microsoft Store, or install Ollama from its official site, then retry.".into());
        }
        let available = |name: &str| models.is_some_and(|models| models.iter().any(|m| m == name));
        let mut model = if ram_bytes >= 8_000_000_000 && (!available(LIGHT) || available(STANDARD))
        {
            STANDARD
        } else {
            LIGHT
        };
        let software = if install { 4_000_000_000_u64 } else { 0 };
        if !available(model) && free_bytes.is_some_and(|free| free < software + 2_100_000_000) {
            model = LIGHT;
        }
        let pull = !available(model);
        let required = software
            + if !pull {
                0
            } else if model == LIGHT {
                1_100_000_000
            } else {
                2_100_000_000
            };
        if free_bytes.is_some_and(|free| free < required) {
            return Err(format!(
                "Free at least {} MB on the local app drive, then try again.",
                required / 1_000_000
            ));
        }
        Ok(Self {
            model,
            install,
            pull,
            ram_gib: (ram_bytes > 0).then(|| ram_bytes.saturating_add(1 << 29) >> 30),
            free_gb: free_bytes.map(|n| n / 1_000_000_000),
        })
    }
    #[must_use]
    pub const fn model(&self) -> &'static str {
        self.model
    }
    #[must_use]
    pub fn description(&self) -> String {
        let size = if self.model == LIGHT {
            "986 MB"
        } else {
            "1.9 GB"
        };
        let mut lines = vec![format!(
            "{} · {} · {}. No NPU or account required.",
            self.model,
            self.ram_gib.map_or_else(
                || "RAM unknown (4 GB recommended)".into(),
                |gib| format!("{gib} GiB RAM")
            ),
            self.free_gb.map_or_else(
                || "Free space unknown".into(),
                |n| format!("{n} GB free on the app drive")
            )
        )];
        if self.install {
            lines.push("Install Ollama.Ollama with Windows Package Manager. This accepts the source and package agreements and uses at least 4 GB of disk space. Ollama can run in the background.".into());
        }
        if self.pull {
            lines.push(format!("Download a local model of about {size} from the Ollama registry. Allow several minutes depending on the connection."));
        } else {
            lines.push("Use the existing local model. No download is needed.".into());
        }
        lines.push("Load the model with an empty test request. After it works, enable AI, turn off web grounding and select Ollama at 127.0.0.1:11434. Setup sends no diagnostic data.".into());
        lines.push("Cancel any time before saving. Completed installs and downloaded files may remain. You can switch providers in Settings or uninstall Ollama in Windows.".into());
        lines.join("\n\n")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Installing,
    Waiting,
    Downloading { completed_mb: u64, total_mb: u64 },
    Verifying,
}
impl Stage {
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Installing => "Installing Ollama with Windows Package Manager…".into(),
            Self::Waiting => "Waiting for Ollama. If needed, open it from Start.".into(),
            Self::Downloading {
                completed_mb,
                total_mb,
            } if total_mb > 0 => {
                format!("Downloading a model layer · {completed_mb} of {total_mb} MB")
            }
            Self::Downloading { .. } => "Downloading the model…".into(),
            Self::Verifying => "Checking the model and testing local loading…".into(),
        }
    }
}

pub type Progress = Arc<dyn Fn(Stage) + Send + Sync>;
pub type SetupFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;
/// The facade owns the opt-in decision. Mocks never touch `WinGet` or a real server.
pub trait Backend: Send + Sync {
    fn inspect(&self) -> SetupFuture<'_, Plan>;
    fn apply(
        &self,
        plan: Plan,
        confirmed: bool,
        progress: Progress,
        cancel: CancellationToken,
    ) -> SetupFuture<'_, ()>;
}

/// Startup only stores a capacity probe. All work is lazy.
pub struct LocalBackend {
    capacity: fn(&Path) -> (u64, Option<u64>),
}
impl LocalBackend {
    #[must_use]
    pub const fn new(capacity: fn(&Path) -> (u64, Option<u64>)) -> Self {
        Self { capacity }
    }
}
fn client() -> Result<Client, String> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(PROBE_TIMEOUT)
        .read_timeout(Duration::from_secs(120))
        .build()
        .map_err(|_| "Could not start local model setup.".into())
}

fn winget_plan(process: &dyn InstallProcess) -> Option<ProcessPlan> {
    let program = winget_candidates(process)
        .into_iter()
        .find(|p| p.is_absolute() && process.file_exists(p))?;
    Some(ProcessPlan {
        program,
        args: vec![
            "install",
            "--exact",
            "--id",
            "Ollama.Ollama",
            "--source",
            "winget",
            "--silent",
            "--disable-interactivity",
            "--accept-package-agreements",
            "--accept-source-agreements",
        ],
        purpose: ProcessPurpose::InstallWinget,
        timeout: INSTALL_TIMEOUT,
        stdout_limit: 0,
        stderr_limit: 0,
        terminate_entire_tree_on_drop: true,
    })
}

async fn bounded_json(mut response: Response) -> Result<Value, String> {
    if !response.status().is_success() {
        return Err(BAD_RESPONSE.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| BAD_RESPONSE)? {
        if bytes.len().saturating_add(chunk.len()) > RESPONSE_LIMIT {
            return Err(BAD_RESPONSE.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| BAD_RESPONSE.into())
}

/// A refused loopback connection is the only situation that can lead to an
/// install offer. Never install over an unrelated, slow or invalid service.
async fn tags(client: &Client, base: &str) -> Result<Option<Vec<String>>, String> {
    let result = client
        .get(format!("{base}/api/tags"))
        .timeout(PROBE_TIMEOUT)
        .send()
        .await;
    let response = match result {
        Ok(r) => r,
        Err(e) if e.is_connect() && !e.is_timeout() => return Ok(None),
        Err(_) => return Err(UNREACHABLE.into()),
    };
    let value = bounded_json(response).await?;
    let rows = value["models"].as_array().ok_or(BAD_RESPONSE)?;
    let mut local = vec![];
    for row in rows {
        if let Some(name) = row["name"].as_str().or_else(|| row["model"].as_str())
            && (name == LIGHT || name == STANDARD)
        {
            if row["remote_model"].is_string() || row["remote_host"].is_string() {
                return Err(
                    "This tag points to a remote model. Choose a local model in Ollama and retry."
                        .into(),
                );
            }
            local.push(name.to_owned());
        }
    }
    Ok(Some(local))
}

#[derive(Default)]
struct PullStream {
    buffer: Vec<u8>,
    previous: Option<Stage>,
    success: bool,
}
impl PullStream {
    fn feed(&mut self, chunk: &[u8], progress: &Progress) -> Result<(), String> {
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            if self.buffer.len().saturating_add(part.len()) > LINE_LIMIT {
                return Err(BAD_RESPONSE.into());
            }
            self.buffer.extend_from_slice(part);
            if self.buffer.last() != Some(&b'\n') {
                continue;
            }
            if self.buffer.iter().all(u8::is_ascii_whitespace) {
                self.buffer.clear();
                continue;
            }
            let row: Value = serde_json::from_slice(&self.buffer).map_err(|_| BAD_RESPONSE)?;
            self.buffer.clear();
            if row.get("error").is_some() {
                return Err("Ollama could not download the model. Check disk space and connectivity, then retry.".into());
            }
            let status = row["status"].as_str().ok_or(BAD_RESPONSE)?;
            self.success = status == "success";
            if let (Some(total), Some(done)) = (row["total"].as_u64(), row["completed"].as_u64())
                && total > 0
            {
                let stage = Stage::Downloading {
                    completed_mb: done.min(total) / 1_000_000,
                    total_mb: total.div_ceil(1_000_000),
                };
                if self.previous != Some(stage) {
                    progress(stage);
                    self.previous = Some(stage);
                }
            }
        }
        Ok(())
    }
}

async fn pull(
    client: &Client,
    base: &str,
    model: &'static str,
    progress: &Progress,
) -> Result<(), String> {
    progress(Stage::Downloading {
        completed_mb: 0,
        total_mb: 0,
    });
    let mut response = client
        .post(format!("{base}/api/pull"))
        .json(&json!({"model":model,"stream":true}))
        .send()
        .await
        .map_err(|_| UNREACHABLE)?;
    if !response.status().is_success() {
        return Err("The local server rejected the download. Update Ollama and try again.".into());
    }
    let mut stream = PullStream::default();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Model download interrupted. Retry to resume.")?
    {
        stream.feed(&chunk, progress)?;
    }
    stream.feed(b"\n", progress)?;
    if !stream.success {
        return Err("The model download did not complete. Retry to resume.".into());
    }
    Ok(())
}

async fn prepare(
    client: &Client,
    base: &str,
    plan: &Plan,
    progress: &Progress,
) -> Result<(), String> {
    let has_model = |names: &[String]| names.iter().any(|m| m == plan.model);
    let names = tags(client, base).await?.ok_or(UNREACHABLE)?;
    if !has_model(&names) {
        if !plan.pull {
            return Err(
                "The selected model is no longer installed. Review setup again before downloading."
                    .into(),
            );
        }
        pull(client, base, plan.model, progress).await?;
    }
    progress(Stage::Verifying);
    if !tags(client, base)
        .await?
        .is_some_and(|models| has_model(&models))
    {
        return Err("Ollama did not list the selected model after setup. Try again.".into());
    }
    let response = client
        .post(format!("{base}/api/generate"))
        .json(&json!({"model":plan.model,"prompt":"","stream":false,"keep_alive":"2m"}))
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(|_| UNREACHABLE)?;
    let value = bounded_json(response)
        .await
        .map_err(|_| "The model would not load. Close memory-intensive apps, then retry.")?;
    if value["done"] != true || value.get("error").is_some() || value["model"] != plan.model {
        return Err("The local model did not complete its loading check.".into());
    }
    Ok(())
}

impl Backend for LocalBackend {
    fn inspect(&self) -> SetupFuture<'_, Plan> {
        Box::pin(async move {
            let capacity = self.capacity;
            let (ram, free, installed, winget) = tokio::task::spawn_blocking(move || {
                let local =
                    dirs::data_local_dir().ok_or("The Windows local app folder is unavailable.")?;
                let (ram, free) = capacity(&local);
                let installed = local
                    .join("Programs")
                    .join("Ollama")
                    .join("ollama.exe")
                    .is_file();
                Ok::<_, String>((
                    ram,
                    free,
                    installed,
                    winget_plan(&RealInstallProcess).is_some(),
                ))
            })
            .await
            .map_err(|_| "Could not check local resources.")??;
            let models = tags(&client()?, OLLAMA_DEFAULT_ENDPOINT).await?;
            Plan::recommend(ram, free, models.as_deref(), installed, winget)
        })
    }
    fn apply(
        &self,
        plan: Plan,
        confirmed: bool,
        progress: Progress,
        cancel: CancellationToken,
    ) -> SetupFuture<'_, ()> {
        Box::pin(async move {
            if !confirmed {
                return Err("Review and confirm setup first.".into());
            }
            let work = async {
                let client = client()?;
                if plan.install && tags(&client, OLLAMA_DEFAULT_ENDPOINT).await?.is_none() {
                    let install = winget_plan(&RealInstallProcess)
                        .ok_or("Windows Package Manager was not found.")?;
                    progress(Stage::Installing);
                    let result = RealInstallProcess.run(install, cancel.clone()).await;
                    if !result.is_ok_and(|output| output.success) {
                        return Err("Windows Package Manager could not finish installing Ollama. Check App Installer or install Ollama manually.".into());
                    }
                    progress(Stage::Waiting);
                    for _ in 0..45 {
                        if tags(&client, OLLAMA_DEFAULT_ENDPOINT).await?.is_some() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
                prepare(&client, OLLAMA_DEFAULT_ENDPOINT, &plan, &progress).await
            };
            tokio::select! {
                biased;
                ()=cancel.cancelled()=>Err(CANCELLED.into()),
                result=tokio::time::timeout(Duration::from_secs(3600),work)=>result.map_err(|_|"Local model setup timed out. Retry to resume the download.".to_string())?,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::Mutex,
    };

    fn high_memory() -> u64 {
        16_000_000_000
    }

    #[test]
    fn selection_accounts_for_capacity_reuse_and_stopped_service() {
        let free = Some(15_000_000_000);
        let high = Plan::recommend(high_memory(), free, None, false, true).unwrap();
        assert!(high.install && high.pull);
        assert_eq!(high.model, STANDARD);
        assert!(high.description().contains("1.9 GB"));
        assert!(Plan::recommend(3_000_000_000, free, None, false, true).is_err());
        assert!(Plan::recommend(high_memory(), Some(900_000_000), None, false, true).is_err());
        assert!(Plan::recommend(high_memory(), free, None, true, true).is_err());
        assert!(Plan::recommend(high_memory(), free, None, false, false).is_err());
        let small = Plan::recommend(6_000_000_000, free, Some(&[]), true, false).unwrap();
        assert_eq!(small.model, LIGHT);
        assert!(!small.install && small.pull);
        let reuse =
            Plan::recommend(high_memory(), Some(0), Some(&[LIGHT.into()]), true, false).unwrap();
        assert_eq!(reuse.model, LIGHT);
        assert!(!reuse.install && !reuse.pull);
    }

    #[test]
    fn fragmented_download_progress_requires_terminal_success_and_never_echoes_server_text() {
        let rows = Arc::new(Mutex::new(vec![]));
        let seen = Arc::clone(&rows);
        let progress: Progress = Arc::new(move |stage| seen.lock().unwrap().push(stage));
        let mut pull = PullStream::default();
        for bytes in b"{\"status\":\"pulling\",\"total\":5555000,\"completed\":2000000}\n".chunks(5)
        {
            pull.feed(bytes, &progress).unwrap();
        }
        assert_eq!(
            *rows.lock().unwrap(),
            [Stage::Downloading {
                completed_mb: 2,
                total_mb: 6
            }]
        );
        assert!(!pull.success);
        pull.feed(b"{\"status\":\"success\"}\n", &progress).unwrap();
        assert!(pull.success);
        let error = pull
            .feed(b"{\"error\":\"PRIVATE\"}\n", &progress)
            .unwrap_err();
        assert!(!error.contains("PRIVATE"));
        assert!(
            PullStream::default()
                .feed(&vec![b'x'; LINE_LIMIT + 1], &progress)
                .is_err()
        );
    }

    #[tokio::test]
    async fn cannot_install_without_confirmation_or_after_pre_cancellation() {
        let backend = LocalBackend::new(|_| panic!("not a preflight"));
        let plan = Plan::recommend(high_memory(), None, None, false, true).unwrap();
        let progress: Progress = Arc::new(|_| panic!("no network or installer"));
        let cancel = CancellationToken::new();
        assert!(
            backend
                .apply(plan.clone(), false, progress.clone(), cancel.clone())
                .await
                .is_err()
        );
        cancel.cancel();
        assert_eq!(
            backend.apply(plan, true, progress, cancel).await,
            Err(CANCELLED.into())
        );
    }

    // Explicit loopback address and ephemeral port. Production uses only
    // OLLAMA_DEFAULT_ENDPOINT. No real model registry or WinGet is touched.
    fn server(
        replies: Vec<(&'static str, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let handle = std::thread::spawn(move || {
            let mut requests = vec![];
            for (expected, body) in replies {
                let start = std::time::Instant::now();
                let mut stream = loop {
                    if let Ok((stream, _)) = listener.accept() {
                        break stream;
                    }
                    assert!(start.elapsed() < Duration::from_secs(10));
                    std::thread::sleep(Duration::from_millis(5));
                };
                // Windows can inherit the listener's nonblocking mode. Only
                // accept is polled. A request may arrive in multiple reads.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut input = vec![];
                loop {
                    let mut buf = [0; 4096];
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0);
                    input.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&input);
                    if let Some((headers, data)) = text.split_once("\r\n\r\n") {
                        let n = headers
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")?
                                    .parse::<usize>()
                                    .ok()
                            })
                            .unwrap_or_default();
                        if data.len() >= n {
                            break;
                        }
                    }
                }
                let request = String::from_utf8(input).unwrap();
                assert!(request.starts_with(expected), "{request}");
                requests.push(request);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            requests
        });
        (endpoint, handle)
    }

    #[test]
    fn fixture_waits_for_delayed_headers_and_a_fragmented_body() {
        let (endpoint, worker) = server(vec![("POST /api/pull", r#"{"status":"success"}"#)]);
        let mut client =
            std::net::TcpStream::connect(endpoint.strip_prefix("http://").unwrap()).unwrap();
        client.set_nodelay(true).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let headers = b"POST /api/pull HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\n\r\n";
        for fragment in [headers.as_slice(), b"te", b"st"] {
            std::thread::sleep(Duration::from_millis(30));
            client.write_all(fragment).unwrap();
        }
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        let requests = worker.join().unwrap();
        assert!(requests[0].ends_with("\r\n\r\ntest"));
    }

    #[tokio::test]
    async fn loopback_download_is_verified_with_tags_and_an_empty_generation() {
        let (endpoint, worker) = server(vec![
            ("GET /api/tags", r#"{"models":[]}"#),
            (
                "POST /api/pull",
                "{\"status\":\"pulling\"}\n{\"status\":\"success\"}",
            ),
            ("GET /api/tags", r#"{"models":[{"name":"qwen2.5:1.5b"}]}"#),
            (
                "POST /api/generate",
                r#"{"model":"qwen2.5:1.5b","done":true}"#,
            ),
        ]);
        let p = Plan::recommend(6_000_000_000, None, Some(&[]), true, false).unwrap();
        let progress: Progress = Arc::new(|_| {});
        prepare(&client().unwrap(), &endpoint, &p, &progress)
            .await
            .unwrap();
        let requests = worker.join().unwrap();
        assert!(requests[1].contains(LIGHT));
        assert!(requests[3].contains("\"prompt\":\"\""));
    }

    #[tokio::test]
    async fn a_remote_alias_or_missing_installed_model_cannot_trigger_an_unapproved_pull() {
        let (endpoint, worker) = server(vec![(
            "GET /api/tags",
            r#"{"models":[{"name":"qwen2.5:1.5b","remote_host":"external"}]}"#,
        )]);
        assert!(tags(&client().unwrap(), &endpoint).await.is_err());
        worker.join().unwrap();
        let (endpoint, worker) = server(vec![("GET /api/tags", r#"{"models":[]}"#)]);
        let plan =
            Plan::recommend(high_memory(), None, Some(&[LIGHT.into()]), true, false).unwrap();
        let progress: Progress = Arc::new(|_| panic!("no new pull allowed"));
        assert!(
            prepare(&client().unwrap(), &endpoint, &plan, &progress)
                .await
                .is_err()
        );
        assert_eq!(worker.join().unwrap().len(), 1);
    }
}
