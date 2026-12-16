#![allow(special_module_name)]

/// Like `println!` but prepends a UTC timestamp to every line.
macro_rules! raccoon {
    ($($arg:tt)*) => {
        println!("[{}] {}", chrono::Utc::now().format("%Y-%m-%d %H:%M:%S"), format_args!($($arg)*))
    };
}

mod backup;
mod instance;
mod ipc;
mod ipc_server;
mod lib;
mod notifications;
mod setup;
mod update;
#[cfg(windows)]
mod install;
#[cfg(windows)]
mod service;

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use ipc::StatusState;
use lib::config::{AgentConfig, ConfigManager};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::env;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::{interval, sleep};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

const RECONNECT_TIMEOUT_MS: u64 = 5000;
const MAX_RECONNECT_TIMEOUT_MS: u64 = 30000;
const HEARTBEAT_INTERVAL_MS: u64 = 30000;
const STATUS_REPORT_INTERVAL_MS: u64 = 15000;
/// Backups waiting behind the running one. More than this means the server is
/// misbehaving (or the agent is badly behind), so extra jobs are refused.
const MAX_QUEUED_JOBS: usize = 50;
/// A dry run must answer before the server's 30s request timeout.
const DRY_RUN_BUDGET: Duration = Duration::from_secs(20);

/// Interrupted-backup recovery (lockfile, orphaned 7z, VSS shadows) only makes
/// sense for a previous process. Reconnects of this process must skip it: the
/// lockfile then belongs to a backup that is still running.
static STARTUP_RECOVERY_DONE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

static IPC: std::sync::OnceLock<std::sync::Arc<ipc_server::IpcHandle>> = std::sync::OnceLock::new();

fn parse_pct_from_msg(s: &str) -> Option<f32> {
    s.split_whitespace()
        .find(|t| t.ends_with('%'))
        .and_then(|t| t.trim_end_matches('%').parse::<f32>().ok())
        .map(|p| (p / 100.0).clamp(0.0, 1.0))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupJobState {
    id: String,
    job_id: String,
    status: JobStatus,
    files: Vec<String>,
    compression_level: u8,
    use_password: bool,
    // Never serialized: this struct is sent to the server in status reports,
    // which the server shows on every open dashboard.
    #[serde(skip_serializing)]
    password: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct BackupJobPayload {
    id: String,
    #[serde(rename = "jobId")]
    job_id: String,
    #[serde(rename = "jobName")]
    job_name: String,
    files: Vec<String>,
    compression_level: u8,
    use_password: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
#[allow(non_snake_case)]
enum ServerMessage {
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "pong")]
    Pong,
    #[serde(rename = "connected")]
    Connected { sessionId: String },
    #[serde(rename = "start_backup")]
    StartBackup { backupJob: BackupJobPayload },
    #[serde(rename = "dry_run")]
    DryRun {
        requestId: String,
        files: Vec<String>,
        compression_level: u8,
    },
    #[serde(rename = "error")]
    Error { message: String },
    #[serde(rename = "update")]
    Update,
    #[serde(rename = "get_logs")]
    GetLogs { requestId: String },
}

struct BackuprAgent {
    config: AgentConfig,
    job_queue: Arc<Mutex<VecDeque<BackupJobState>>>,
    current_job: Arc<Mutex<Option<BackupJobState>>>,
    shutdown: Arc<tokio::sync::broadcast::Sender<()>>,
}

impl BackuprAgent {
    async fn new() -> Result<Self> {
        let config = ConfigManager::load().await?;

        if config.agent_token.is_none() || config.server_url.is_none() {
            eprintln!(
                "\x1b[31m[Error] Agent is not configured. Run: agent setup <agentCode>\x1b[0m"
            );
            std::process::exit(1);
        }

        let (shutdown, _) = tokio::sync::broadcast::channel(10);
        let _ = IPC.set(std::sync::Arc::new(ipc_server::IpcHandle::new()));

        Ok(Self {
            config,
            job_queue: Arc::new(Mutex::new(VecDeque::new())),
            current_job: Arc::new(Mutex::new(None)),
            shutdown: Arc::new(shutdown),
        })
    }

    async fn start(&self) -> Result<()> {
        let mut reconnect_attempts = 0u32;

        // Graceful shutdown handler
        let shutdown_tx = self.shutdown.clone();
        tokio::spawn(async move {
            tokio::signal::ctrl_c().await.ok();
            raccoon!("\n[Agent] Shutting down gracefully...");
            let _ = shutdown_tx.send(());
        });

        // Also handle SIGTERM (Unix-only)
        #[cfg(unix)]
        {
            let shutdown_tx2 = self.shutdown.clone();
            tokio::spawn(async move {
                use tokio::signal::unix::{SignalKind, signal};
                let mut sigterm =
                    signal(SignalKind::terminate()).expect("Failed to register SIGTERM handler");
                sigterm.recv().await;
                raccoon!("\n[Agent] Received SIGTERM, shutting down...");
                let _ = shutdown_tx2.send(());
            });
        }

        let mut shutdown_rx = self.shutdown.subscribe();

        if let Some(ipc) = IPC.get() {
            let ipc = ipc.clone();
            tokio::spawn(ipc_server::run_ipc_server(ipc));
        }

        loop {
            tokio::select! {
                result = self.connect() => {
                    match result {
                        Ok(_) => {
                            reconnect_attempts = 0;
                        }
                        Err(e) => {
                            eprintln!("[Agent] Connection error: {}", e);
                        }
                    }
                }
                _ = shutdown_rx.recv() => {
                    raccoon!("[Agent] Received shutdown signal");
                    break;
                }
            }

            // Exponential backoff with jitter
            let backoff_ms = (RECONNECT_TIMEOUT_MS as f64 * 1.5_f64.powi(reconnect_attempts as i32))
                .min(MAX_RECONNECT_TIMEOUT_MS as f64) as u64;
            let jitter_ms = rand::random::<u64>() % 1000;
            let delay_ms = backoff_ms + jitter_ms;

            raccoon!(
                "[Agent] Reconnecting in {}ms (attempt {})...",
                delay_ms,
                reconnect_attempts + 1
            );
            reconnect_attempts += 1;

            tokio::select! {
                _ = sleep(Duration::from_millis(delay_ms)) => {}
                _ = shutdown_rx.recv() => {
                    raccoon!("[Agent] Received shutdown signal during backoff");
                    break;
                }
            }
        }

        raccoon!("[Agent] Shutdown complete");
        Ok(())
    }

    async fn connect(&self) -> Result<()> {
        let _shutdown_rx = self.shutdown.subscribe();
        let ws_base = self
            .config
            .ws_url
            .as_ref()
            .or(self.config.server_url.as_ref())
            .unwrap()
            .replace("http://", "ws://")
            .replace("https://", "wss://");

        let ws_url = format!("{}/api/agent/ws", ws_base);
        raccoon!("[Agent] Connecting to {}...", ws_url);

        // The long-lived agent token goes in a header, not the URL, so it never
        // shows up in proxy access logs.
        let mut request = ws_url.as_str().into_client_request()?;
        request.headers_mut().insert(
            "Authorization",
            HeaderValue::from_str(&format!(
                "Bearer {}",
                self.config.agent_token.as_ref().unwrap()
            ))?,
        );

        let (ws_stream, _) = connect_async(request).await?;
        raccoon!("\x1b[32m[Agent] Connected and authenticated.\x1b[0m");

        let (mut write, mut read) = ws_stream.split();

        // Create a shutdown channel for spawned tasks
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::broadcast::channel::<()>(10);

        // Liveness tracking: every inbound frame (pong, text, ping, close, …)
        // stamps this with the current time. A watchdog task tears the
        // connection down if the server goes silent, so a half-open TCP
        // connection can't leave us "connected" for the OS timeout while
        // dispatched backups are silently lost.
        let last_inbound = Arc::new(AtomicI64::new(chrono::Utc::now().timestamp_millis()));

        // Heartbeat task
        let mut heartbeat_timer = interval(Duration::from_millis(HEARTBEAT_INTERVAL_MS));
        let (heartbeat_tx, mut heartbeat_rx) = tokio::sync::mpsc::channel::<Message>(10);
        let mut shutdown_rx_hb = shutdown_tx.subscribe();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = heartbeat_timer.tick() => {
                        let msg = serde_json::json!({"type": "ping"});
                        if heartbeat_tx
                            .send(Message::Text(msg.to_string()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    _ = shutdown_rx_hb.recv() => {
                        break;
                    }
                }
            }
        });

        // Status reporting task
        let mut status_timer = interval(Duration::from_millis(STATUS_REPORT_INTERVAL_MS));
        let (status_tx, mut status_rx) = tokio::sync::mpsc::channel::<Message>(10);
        let current_job_clone = self.current_job.clone();
        let job_queue_clone = self.job_queue.clone();
        let mut shutdown_rx_status = shutdown_tx.subscribe();

        tokio::spawn(async move {
            // Send immediately on connection
            let status = Self::build_status_report(&current_job_clone, &job_queue_clone).await;
            let _ = status_tx.send(Message::Text(status)).await;

            loop {
                tokio::select! {
                    _ = status_timer.tick() => {
                        let status = Self::build_status_report(&current_job_clone, &job_queue_clone).await;
                        if status_tx.send(Message::Text(status)).await.is_err() {
                            break;
                        }

                    }
                    _ = shutdown_rx_status.recv() => {
                        break;
                    }
                }
            }
        });

        // Job processor task
        let mut job_timer = interval(Duration::from_millis(100));
        let (job_tx, mut job_rx) = tokio::sync::mpsc::channel::<()>(10);
        let mut shutdown_rx_job = shutdown_tx.subscribe();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = job_timer.tick() => {
                        let _ = job_tx.send(()).await;
                    }
                    _ = shutdown_rx_job.recv() => {
                        break;
                    }
                }
            }
        });

        // Message handler
        let config_clone = self.config.clone();
        let job_queue_clone = self.job_queue.clone();
        let current_job_clone = self.current_job.clone();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::channel::<Message>(10);
        let cmd_tx_for_select = cmd_tx.clone();
        let mut shutdown_rx_msg = shutdown_tx.subscribe();
        let last_inbound_read = last_inbound.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    msg = read.next() => {
                        // Any inbound frame proves the server is still alive.
                        if matches!(msg, Some(Ok(_))) {
                            last_inbound_read
                                .store(chrono::Utc::now().timestamp_millis(), Ordering::Relaxed);
                        }
                        match msg {
                            Some(Ok(Message::Text(text))) => {
                                if let Err(e) = Self::handle_message(
                                    &text,
                                    &config_clone,
                                    &job_queue_clone,
                                    &current_job_clone,
                                    &cmd_tx,
                                )
                                .await
                                {
                                    eprintln!("[Agent] Error handling message: {}", e);
                                }
                            }
                            Some(Ok(Message::Close(_))) => {
                                raccoon!("[Agent] Connection closed by server");
                                break;
                            }
                            Some(Err(e)) => {
                                eprintln!("[Agent] WebSocket error: {}", e);
                                break;
                            }
                            None => break,
                            _ => {}
                        }
                    }
                    _ = shutdown_rx_msg.recv() => {
                        break;
                    }
                }
            }
        });

        // Liveness watchdog: if the server stops sending anything (pongs,
        // status acks, …) for longer than the tolerance, the connection is
        // dead or half-open. Signal shutdown so the outgoing loop breaks and
        // start() reconnects with backoff.
        let last_inbound_wd = last_inbound.clone();
        let watchdog_shutdown_tx = shutdown_tx.clone();
        let mut shutdown_rx_wd = shutdown_tx.subscribe();
        tokio::spawn(async move {
            const TOLERANCE_MS: i64 = (2 * HEARTBEAT_INTERVAL_MS) as i64;
            let mut check_timer = interval(Duration::from_millis(5000));
            loop {
                tokio::select! {
                    _ = check_timer.tick() => {
                        let now = chrono::Utc::now().timestamp_millis();
                        let last = last_inbound_wd.load(Ordering::Relaxed);
                        if now - last > TOLERANCE_MS {
                            eprintln!(
                                "[Agent] No server traffic for {}ms (>{}ms) - connection appears dead, reconnecting.",
                                now - last,
                                TOLERANCE_MS
                            );
                            let _ = watchdog_shutdown_tx.send(());
                            break;
                        }
                    }
                    _ = shutdown_rx_wd.recv() => {
                        break;
                    }
                }
            }
        });

        // Multiplex outgoing messages. On a write error we break rather than
        // propagate with `?`, so the shutdown signal below always fires and the
        // spawned tasks are torn down deterministically before we reconnect.
        loop {
            let write_result = tokio::select! {
                Some(msg) = heartbeat_rx.recv() => write.send(msg).await,
                Some(msg) = status_rx.recv() => write.send(msg).await,
                Some(msg) = cmd_rx.recv() => write.send(msg).await,
                Some(_) = job_rx.recv() => {
                    Self::process_next_job(&self.job_queue, &self.current_job, &cmd_tx_for_select).await;
                    Ok(())
                }
                _ = shutdown_rx.recv() => break,
                else => break,
            };

            if let Err(e) = write_result {
                eprintln!("[Agent] WebSocket write error: {}", e);
                break;
            }
        }

        // Signal shutdown to all tasks
        let _ = shutdown_tx.send(());

        raccoon!("[Agent] Connection closed");
        Ok(())
    }

    async fn handle_message(
        text: &str,
        config: &AgentConfig,
        job_queue: &Arc<Mutex<VecDeque<BackupJobState>>>,
        current_job: &Arc<Mutex<Option<BackupJobState>>>,
        cmd_tx: &tokio::sync::mpsc::Sender<Message>,
    ) -> Result<()> {
        let msg: ServerMessage = serde_json::from_str(text)?;

        match msg {
            ServerMessage::Ping => {
                let pong = serde_json::json!({"type": "pong"});
                cmd_tx.send(Message::Text(pong.to_string())).await?;
            }
            ServerMessage::Pong => {}
            ServerMessage::Connected { sessionId } => {
                raccoon!(
                    "[Agent] Server acknowledged connection (session: {})",
                    sessionId
                );
                // Report any stale lockfile left over from an interrupted backup.
                // The server will also auto-detect stuck IN_PROGRESS records on
                // reconnect, but this gives it the exact backup_id immediately.
                // Only on the first connection of this process, and never while
                // a job is running: the lockfile would be that live job's.
                let first_connect = !STARTUP_RECOVERY_DONE.swap(true, Ordering::SeqCst);
                let stale = if first_connect && current_job.lock().await.is_none() {
                    backup::read_stale_lockfile()
                } else {
                    None
                };
                if let Some(stale) = stale {
                    // The previous process was killed mid-backup, so its 7z may
                    // still be running. Kill it before reporting the failure so
                    // it isn't left chewing CPU/disk.
                    backup::kill_orphan_7z();

                    raccoon!(
                        "[Agent] Stale lockfile found – backup {} was interrupted, reporting to server",
                        stale.backup_id
                    );
                    // Any VSS shadow copies the interrupted job created were never
                    // released. Windows only allows one ClientAccessible shadow per
                    // volume, so if we leave these dangling, the next backup's
                    // Create() call silently hands back this same old shadow
                    // instead of a fresh one, resulting in a backup of stale data.
                    for shadow_id in &stale.shadow_ids {
                        backup::delete_vss_shadow_by_id(shadow_id).await;
                    }
                    let msg = serde_json::json!({
                        "type": "stale_backup",
                        "backupId": stale.backup_id,
                        "jobId": stale.job_id
                    });
                    let _ = cmd_tx.send(Message::Text(msg.to_string())).await;
                    backup::remove_lockfile();
                }
                // Refresh session info on the server (version, hostname, RAM, disk …).
                // Fire-and-forget - a failure here is non-fatal.
                let cfg = config.clone();
                tokio::spawn(async move {
                    if let Err(e) = update::refresh_session_info(&cfg).await {
                        eprintln!("[Agent] Warning: could not refresh session info: {}", e);
                    }
                });
            }
            ServerMessage::StartBackup { backupJob } => {
                // Log without the payload: it carries the archive password.
                raccoon!(
                    "[Agent] Received start_backup command: backup {} (job {}, {} path(s))",
                    backupJob.id,
                    backupJob.job_id,
                    backupJob.files.len()
                );
                let job_state = BackupJobState {
                    id: backupJob.id,
                    job_id: backupJob.job_id,
                    status: JobStatus::Queued,
                    files: backupJob.files,
                    compression_level: backupJob.compression_level,
                    use_password: backupJob.use_password,
                    password: backupJob.password,
                    started_at: None,
                    completed_at: None,
                    error: None,
                    status_message: None,
                };
                Self::queue_backup_job(job_state, job_queue, current_job, cmd_tx).await;
            }
            ServerMessage::DryRun {
                requestId,
                files,
                compression_level,
            } => {
                Self::handle_dry_run(requestId, files, compression_level, cmd_tx).await?;
            }
            ServerMessage::Update => {
                raccoon!("[Agent] Received update command from server");

                // Never interrupt an in-progress or queued backup - the update
                // restarts the process, which would fail the running job. Decline
                // and report so the operator can retry once backups finish.
                let busy = current_job.lock().await.is_some() || !job_queue.lock().await.is_empty();
                if busy {
                    raccoon!("[Agent] Update declined: a backup is running or queued.");
                    let msg = serde_json::json!({
                        "type": "update_failed",
                        "reason": "A backup is running or queued; retry once it finishes.",
                    });
                    let _ = cmd_tx.send(Message::Text(msg.to_string())).await;
                    return Ok(());
                }

                // Acknowledge receipt immediately so the UI gets feedback before
                // the potentially long download + restart sequence begins.
                let ack = serde_json::json!({"type": "update_ack", "status": "acknowledged"});
                let _ = cmd_tx.send(Message::Text(ack.to_string())).await;

                // Report failures back to the server so a botched update is
                // visible instead of dying silently in the agent's local log.
                // On a successful update the process exits/restarts before this
                // task returns, so no message is sent on the happy path.
                let cmd_tx_update = cmd_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = update::run_update().await {
                        eprintln!("[Update] Update failed: {}", e);
                        let msg = serde_json::json!({
                            "type": "update_failed",
                            "reason": e.to_string(),
                        });
                        let _ = cmd_tx_update.send(Message::Text(msg.to_string())).await;
                    }
                });
            }
            ServerMessage::GetLogs { requestId } => {
                raccoon!("[Agent] Received get_logs request (id: {})", requestId);
                let content = update::read_agent_logs();
                let resp = serde_json::json!({
                    "type": "logs_data",
                    "requestId": requestId,
                    "content": content,
                });
                let _ = cmd_tx.send(Message::Text(resp.to_string())).await;
            }
            ServerMessage::Error { message } => {
                if message == "Invalid token" {
                    // Re-running `agent setup` while the service is up revokes the
                    // token we hold in memory, but the file already has the new one.
                    // Leave it alone and exit so the service restarts with it.
                    let on_disk = ConfigManager::load().await.ok().and_then(|c| c.agent_token);
                    if on_disk.is_some() && on_disk != config.agent_token {
                        eprintln!(
                            "[Agent] The token was replaced by a new pairing. Restarting with the new config."
                        );
                    } else {
                        eprintln!(
                            "[Agent] The token was invalidated. Clearing config and shutting down."
                        );
                        ConfigManager::clear().await?;
                    }
                    std::process::exit(1);
                } else {
                    eprintln!("[Agent] Unknown error message: {}", message);
                }
            }
        }

        Ok(())
    }

    async fn handle_dry_run(
        request_id: String,
        paths: Vec<String>,
        compression_level: u8,
        cmd_tx: &tokio::sync::mpsc::Sender<Message>,
    ) -> Result<()> {
        use std::fs;

        raccoon!(
            "[Agent] Received dry_run request ({}) for {} path(s): {:?}",
            request_id,
            paths.len(),
            paths
        );

        let compression_ratios = [
            (1, 0.7),
            (2, 0.65),
            (3, 0.6),
            (4, 0.55),
            (5, 0.5),
            (6, 0.45),
            (7, 0.4),
            (8, 0.35),
            (9, 0.3),
        ]
        .iter()
        .cloned()
        .collect::<std::collections::HashMap<u8, f64>>();

        let compression_ratio = compression_ratios.get(&compression_level).unwrap_or(&0.5);

        #[derive(Serialize)]
        struct PathResult {
            path: String,
            exists: bool,
            readable: bool,
            #[serde(rename = "type")]
            file_type: String,
            size_bytes: u64,
            #[serde(skip_serializing_if = "Option::is_none")]
            error: Option<String>,
        }

        /// Sums file sizes under `dir` without following symlinks (a link
        /// loop would otherwise recurse forever and overflow the stack),
        /// iteratively, and giving up at `deadline`. Returns (bytes, complete).
        fn get_dir_size(dir: &std::path::Path, deadline: std::time::Instant) -> (u64, bool) {
            let mut total = 0u64;
            let mut stack = vec![dir.to_path_buf()];
            while let Some(current) = stack.pop() {
                if std::time::Instant::now() > deadline {
                    return (total, false);
                }
                let Ok(entries) = fs::read_dir(&current) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                        continue;
                    };
                    if metadata.is_dir() {
                        stack.push(entry.path());
                    } else if metadata.is_file() {
                        total = total.saturating_add(metadata.len());
                    }
                }
            }
            (total, true)
        }

        // Walking large trees is slow blocking I/O: keep it off the async
        // runtime so heartbeats and the socket keep flowing meanwhile.
        let deadline = std::time::Instant::now() + DRY_RUN_BUDGET;
        let walk_paths = paths.clone();
        let (path_results, total_bytes) = tokio::task::spawn_blocking(move || {
            let mut path_results = Vec::new();
            let mut total_bytes = 0u64;

            for p in &walk_paths {
                let path = std::path::Path::new(p);
                let mut result = PathResult {
                    path: p.clone(),
                    exists: false,
                    readable: false,
                    file_type: "unknown".to_string(),
                    size_bytes: 0,
                    error: None,
                };

                if let Ok(metadata) = fs::metadata(path) {
                    result.exists = true;
                    result.file_type = if metadata.is_dir() {
                        "directory"
                    } else {
                        "file"
                    }
                    .to_string();

                    // Check readability
                    if fs::File::open(path).is_ok() || metadata.is_dir() {
                        result.readable = true;
                        result.size_bytes = if metadata.is_dir() {
                            let (size, complete) = get_dir_size(path, deadline);
                            if !complete {
                                result.error = Some(
                                    "Size estimate incomplete (directory too large to scan in time)"
                                        .to_string(),
                                );
                            }
                            size
                        } else {
                            metadata.len()
                        };
                        total_bytes = total_bytes.saturating_add(result.size_bytes);
                    } else {
                        result.error = Some("Not readable".to_string());
                    }
                } else {
                    result.error = Some("Path does not exist".to_string());
                }

                raccoon!(
                    "[Agent] dry_run path \"{}\": exists={} readable={} type={} size={}B{}",
                    result.path,
                    result.exists,
                    result.readable,
                    result.file_type,
                    result.size_bytes,
                    result
                        .error
                        .as_ref()
                        .map(|e| format!(" error=\"{}\"", e))
                        .unwrap_or_default()
                );

                path_results.push(result);
            }
            (path_results, total_bytes)
        })
        .await?;

        let reachable: Vec<_> = path_results
            .iter()
            .filter(|r| r.exists && r.readable)
            .map(|r| r.path.clone())
            .collect();

        let compressed_estimate = (total_bytes as f64 * compression_ratio).ceil() as u64;
        let storage_required = total_bytes
            .saturating_add(total_bytes)
            .saturating_add(compressed_estimate);

        let response = serde_json::json!({
            "type": "dry_run_result",
            "requestId": request_id,
            "files_found": !reachable.is_empty(),
            "file_count": reachable.len(),
            "files": reachable,
            "storage_required": storage_required,
            "path_results": path_results,
        });

        raccoon!(
            "[Agent] Sending dry_run_result ({}): {}/{} paths reachable, storage_required={}B",
            request_id,
            reachable.len(),
            paths.len(),
            storage_required
        );

        cmd_tx.send(Message::Text(response.to_string())).await?;

        Ok(())
    }

    async fn queue_backup_job(
        job: BackupJobState,
        job_queue: &Arc<Mutex<VecDeque<BackupJobState>>>,
        current_job: &Arc<Mutex<Option<BackupJobState>>>,
        cmd_tx: &tokio::sync::mpsc::Sender<Message>,
    ) {
        let already_running = current_job
            .lock()
            .await
            .as_ref()
            .is_some_and(|j| j.id == job.id);
        {
            let mut queue = job_queue.lock().await;
            // A resent command (e.g. after a reconnect) must not run twice.
            if already_running || queue.iter().any(|j| j.id == job.id) {
                raccoon!("[Agent] Backup {} is already queued or running; ignoring.", job.id);
                return;
            }
            if queue.len() >= MAX_QUEUED_JOBS {
                drop(queue);
                eprintln!(
                    "[Agent] Queue full ({} jobs); refusing backup {}.",
                    MAX_QUEUED_JOBS, job.id
                );
                Self::send_backup_status(
                    &job.id,
                    "failed",
                    Some(format!("Agent queue is full ({} jobs waiting)", MAX_QUEUED_JOBS)),
                    None,
                    cmd_tx,
                )
                .await;
                return;
            }
            queue.push_back(job.clone());
            raccoon!(
                "[Agent] Backup job {} queued. Queue length: {}",
                job.id,
                queue.len()
            );
        }

        // Process if nothing is running
        if current_job.lock().await.is_none() {
            Self::process_next_job(job_queue, current_job, cmd_tx).await;
        }
    }

    async fn process_next_job(
        job_queue: &Arc<Mutex<VecDeque<BackupJobState>>>,
        current_job: &Arc<Mutex<Option<BackupJobState>>>,
        cmd_tx: &tokio::sync::mpsc::Sender<Message>,
    ) {
        let mut queue = job_queue.lock().await;
        let mut current = current_job.lock().await;

        if current.is_some() || queue.is_empty() {
            return;
        }

        let mut job = queue.pop_front().unwrap();
        job.status = JobStatus::Running;
        job.started_at = Some(chrono::Utc::now().to_rfc3339());
        *current = Some(job.clone());
        drop(current);
        drop(queue);

        raccoon!("[Agent] Starting backup job {}...", job.id);
        notifications::notify_started();
        if let Some(ipc) = IPC.get() {
            ipc.notify_started();
            ipc.set_status(StatusState::Running { progress: None });
        }

        // Send status update
        Self::send_backup_status(&job.id, "running", None, None, cmd_tx).await;

        // Send full status report to update UI immediately
        let full_status = Self::build_status_report(current_job, job_queue).await;
        let _ = cmd_tx.send(Message::Text(full_status)).await;

        // Progress updates → update status_message and push agent_status
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel::<String>(32);
        let current_job_for_progress = current_job.clone();
        let job_queue_for_progress = job_queue.clone();
        let cmd_tx_for_progress = cmd_tx.clone();
        tokio::spawn(async move {
            while let Some(msg) = progress_rx.recv().await {
                if let Some(ipc) = IPC.get() {
                    ipc.set_status(StatusState::Running {
                        progress: parse_pct_from_msg(&msg),
                    });
                }
                {
                    let mut cur = current_job_for_progress.lock().await;
                    if let Some(ref mut j) = *cur {
                        j.status_message = Some(msg);
                    }
                }
                let status =
                    Self::build_status_report(&current_job_for_progress, &job_queue_for_progress)
                        .await;
                let _ = cmd_tx_for_progress.send(Message::Text(status)).await;
            }
        });

        // Spawn backup task
        let job_clone = job.clone();
        let cmd_tx_clone = cmd_tx.clone();
        let current_job_clone = current_job.clone();
        let job_queue_clone = job_queue.clone();

        tokio::spawn(async move {
            let result = backup::run_backup_job(&job_clone, progress_tx).await;

            {
                let mut current = current_job_clone.lock().await;
                match result {
                    Ok(size_bytes) => {
                        raccoon!(
                            "[Agent] Backup job {} completed successfully.",
                            job_clone.id
                        );
                        notifications::notify_finished(size_bytes);
                        if let Some(ipc) = IPC.get() {
                            ipc.notify_finished(size_bytes);
                            ipc.set_status(StatusState::Idle);
                        }
                        if let Some(ref mut j) = *current {
                            j.status = JobStatus::Completed;
                            j.completed_at = Some(chrono::Utc::now().to_rfc3339());
                        }
                        Self::send_backup_status(
                            &job_clone.id,
                            "completed",
                            None,
                            Some(size_bytes),
                            &cmd_tx_clone,
                        )
                        .await;
                    }
                    Err(e) => {
                        eprintln!("[Agent] Backup job {} failed: {}", job_clone.id, e);
                        notifications::notify_failed(&e.to_string());
                        if let Some(ipc) = IPC.get() {
                            ipc.notify_failed(e.to_string());
                            ipc.set_status(StatusState::Idle);
                        }
                        if let Some(ref mut j) = *current {
                            j.status = JobStatus::Failed;
                            j.error = Some(e.to_string());
                            j.completed_at = Some(chrono::Utc::now().to_rfc3339());
                        }
                        Self::send_backup_status(
                            &job_clone.id,
                            "failed",
                            Some(e.to_string()),
                            None,
                            &cmd_tx_clone,
                        )
                        .await;
                    }
                }
            }

            // Send full status report immediately to update UI
            let full_status = Self::build_status_report(&current_job_clone, &job_queue_clone).await;
            let _ = cmd_tx_clone.send(Message::Text(full_status)).await;

            // Clear current job and immediately push the cleared status
            {
                let mut current = current_job_clone.lock().await;
                *current = None;
            }
            let full_status = Self::build_status_report(&current_job_clone, &job_queue_clone).await;
            let _ = cmd_tx_clone.send(Message::Text(full_status)).await;
        });
    }

    async fn send_backup_status(
        backup_id: &str,
        status: &str,
        error: Option<String>,
        size_bytes: Option<u64>,
        cmd_tx: &tokio::sync::mpsc::Sender<Message>,
    ) {
        let mut metadata = serde_json::json!({});

        if let Some(err) = error {
            metadata["error"] = serde_json::Value::String(err);
        }
        if let Some(size) = size_bytes {
            metadata["size_bytes"] = serde_json::Value::Number(size.into());
        }

        let msg = serde_json::json!({
            "type": "backup_status",
            "backupId": backup_id,
            "status": status,
            "metadata": metadata
        });

        let _ = cmd_tx.send(Message::Text(msg.to_string())).await;
        raccoon!("[Agent] Sent backup status: {} = {}", backup_id, status);
    }

    async fn build_status_report(
        current_job: &Arc<Mutex<Option<BackupJobState>>>,
        job_queue: &Arc<Mutex<VecDeque<BackupJobState>>>,
    ) -> String {
        let current = current_job.lock().await.clone();
        let queue: Vec<_> = job_queue.lock().await.iter().cloned().collect();

        serde_json::json!({
            "type": "agent_status",
            "currentJob": current,
            "jobQueue": queue,
            "timestamp": chrono::Utc::now().to_rfc3339()
        })
        .to_string()
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();

    // Started by the Service Control Manager. Must not be inside a tokio
    // runtime: the dispatcher blocks this thread and builds its own.
    #[cfg(windows)]
    if args.get(1).map(String::as_str) == Some("service") {
        return service::run();
    }

    tokio::runtime::Runtime::new()?.block_on(async_main(args))
}

async fn async_main(args: Vec<String>) -> Result<()> {
    let cmd = args.get(1).map(String::as_str).unwrap_or("");

    #[cfg(windows)]
    if let Some(result) = install::run_command(cmd, &args[2.min(args.len())..]).await {
        if let Err(e) = result {
            eprintln!("\n  {e:#}\n");
            std::process::exit(1);
        }
        return Ok(());
    }

    if cmd == "setup" {
        if args.len() < 3 {
            eprintln!("\x1b[31m[Setup] Usage: agent setup <agentCode>\x1b[0m");
            std::process::exit(1);
        }
        setup::run_setup(&args[2]).await?;
        Ok(())
    } else if cmd == "apply-update" {
        // Invoked by run_update() as a helper process.
        // Usage: agent apply-update <service> <agent_new_path> [<tray_new_path>]
        if args.len() < 4 {
            eprintln!(
                "[apply-update] Usage: agent apply-update <service> <agent_new_path> [<tray_new_path>]"
            );
            std::process::exit(1);
        }
        let service = args[2].as_str();
        let agent_tmp = std::path::Path::new(args[3].as_str());
        let tray_tmp_buf: Option<std::path::PathBuf> = args.get(4).map(std::path::PathBuf::from);
        let tray_tmp = tray_tmp_buf.as_deref();
        update::run_apply_update_helper(service, agent_tmp, tray_tmp)
    } else if cmd.is_empty() {
        // Exits on failure: a second agent must never start (see instance.rs).
        // A short wait: a Linux self-update starts the new process just before
        // the old one exits.
        let _instance = match instance::acquire(std::time::Duration::from_secs(10)) {
            Ok(guard) => guard,
            Err(e) => {
                eprintln!("\x1b[31m[Agent] {e:#}\x1b[0m");
                std::process::exit(1);
            }
        };
        update::cleanup_stale_artifacts();
        let agent = BackuprAgent::new().await?;
        agent.start().await?;
        // Tasks still running (an in-flight backup) must not keep the
        // process alive after a shutdown request.
        std::process::exit(0);
    } else {
        // Anything else is a typo or a command from a newer version. Never
        // fall back to running the agent: older builds did, and that started
        // a second agent next to the service (e.g. for `status`).
        let known = cmd == "help" || cmd == "--help" || cmd == "-h";
        if !known {
            eprintln!("Unknown command: {cmd}\n");
        }
        #[cfg(windows)]
        println!("{}", install::usage());
        #[cfg(not(windows))]
        println!("Usage: agent              run the agent\n       agent setup <agentCode>");
        std::process::exit(if known { 0 } else { 2 });
    }
}
