//! Native Windows service runtime.
//!
//! `install` registers the service as `"<dir>\backupr-agent.exe" service`, so
//! the Service Control Manager starts the agent directly. Older installs ran
//! it through WinSW; those keep working, since without the `service` argument
//! the agent still runs as a plain console process.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::Result;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
    ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

pub const SERVICE_NAME: &str = "backupr-agent";
pub const SERVICE_DISPLAY_NAME: &str = "Backupr Service";

pub const OUT_LOG: &str = "backupr-agent.out.log";
pub const ERR_LOG: &str = "backupr-agent.err.log";
/// A log past this size is moved to `<name>.old` (replacing the previous one).
const MAX_LOG_BYTES: u64 = 20 * 1024 * 1024;
const LOG_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

define_windows_service!(ffi_service_main, service_main);

/// Entry point for `agent service`. Blocks until the service stops.
pub fn run() -> Result<()> {
    redirect_logs();
    service_dispatcher::start(SERVICE_NAME, ffi_service_main).map_err(|e| {
        anyhow::anyhow!(
            "Could not start as a Windows service ({e}). The `service` argument is only for \
             the Service Control Manager; run the agent without it to use the console."
        )
    })
}

fn service_main(_args: Vec<OsString>) {
    if let Err(e) = run_service() {
        eprintln!("[Service] {e:#}");
    }
}

fn run_service() -> Result<()> {
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();

    let status_handle = service_control_handler::register(SERVICE_NAME, move |control| {
        match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = stop_tx.send(());
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    })?;

    let set_state = |state: ServiceState, exit_code: u32, wait_hint: Duration| {
        let accepted = if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        };
        let _ = status_handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accepted,
            exit_code: ServiceExitCode::Win32(exit_code),
            checkpoint: 0,
            wait_hint,
            process_id: None,
        });
    };

    // A restart can start this process while the previous one is still
    // exiting, so wait a little for its lock. Anything holding it longer is a
    // second agent: fail, and let the SCM retry.
    set_state(ServiceState::StartPending, 0, Duration::from_secs(35));
    let _instance = match crate::instance::acquire(Duration::from_secs(30)) {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!("[Service] {e:#}");
            set_state(ServiceState::Stopped, 1, Duration::default());
            return Err(e);
        }
    };

    set_state(ServiceState::Running, 0, Duration::default());

    let runtime = tokio::runtime::Runtime::new()?;
    let result: Result<()> = runtime.block_on(async move {
        tokio::spawn(rotate_logs_periodically());

        crate::update::cleanup_stale_artifacts();
        let agent = crate::BackuprAgent::new().await?;

        // Bridge the SCM's stop request into the agent's own shutdown signal.
        let shutdown = agent.shutdown.clone();
        tokio::task::spawn_blocking(move || {
            if stop_rx.recv().is_ok() {
                raccoon!("[Service] Stop requested by the Service Control Manager.");
                let _ = shutdown.send(());
            }
        });

        agent.start().await
    });

    set_state(ServiceState::StopPending, 0, Duration::from_secs(10));
    // A backup interrupted by the stop leaves its 7z child running otherwise.
    crate::backup::kill_orphan_7z();
    runtime.shutdown_timeout(Duration::from_secs(5));

    match result {
        Ok(()) => set_state(ServiceState::Stopped, 0, Duration::default()),
        Err(ref e) => {
            eprintln!("[Service] Agent stopped with an error: {e:#}");
            // A non-zero exit code makes the SCM apply the restart-on-failure
            // actions that `install` configures.
            set_state(ServiceState::Stopped, 1, Duration::default());
        }
    }
    result
}

// ─── Logs ─────────────────────────────────────────────────────────────────────
//
// A service has no console, so stdout/stderr are pointed at files next to the
// exe. Rust's stdio looks the handle up on every write, so SetStdHandle is
// enough for println!/eprintln! everywhere, and child processes inherit it.

/// Open log files. Replaced handles are deliberately leaked, never closed:
/// another thread may have fetched the old handle just before the swap, and
/// writing to a closed (possibly reused) handle could land in some other file.
static LOG_FILES: Mutex<Vec<std::fs::File>> = Mutex::new(Vec::new());

fn log_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn redirect_logs() {
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
    let dir = log_dir();
    for (name, std_handle) in [(OUT_LOG, STD_OUTPUT_HANDLE), (ERR_LOG, STD_ERROR_HANDLE)] {
        let path = dir.join(name);
        if std::fs::metadata(&path).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false) {
            rotate(&path);
        }
        open_and_set(&path, std_handle);
    }
}

fn rotate(path: &std::path::Path) {
    let old = path.with_extension("log.old");
    let _ = std::fs::remove_file(&old);
    let _ = std::fs::rename(path, &old);
}

fn open_and_set(path: &std::path::Path, std_handle: u32) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Console::SetStdHandle;

    let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    // SAFETY: the handle stays valid for the life of the process: the File is
    // kept in LOG_FILES and never dropped.
    unsafe {
        SetStdHandle(std_handle, file.as_raw_handle() as _);
    }
    if let Ok(mut files) = LOG_FILES.lock() {
        files.push(file);
    }
}

async fn rotate_logs_periodically() {
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
    loop {
        tokio::time::sleep(LOG_CHECK_INTERVAL).await;
        let dir = log_dir();
        for (name, std_handle) in [(OUT_LOG, STD_OUTPUT_HANDLE), (ERR_LOG, STD_ERROR_HANDLE)] {
            let path = dir.join(name);
            if std::fs::metadata(&path).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false) {
                rotate(&path);
                open_and_set(&path, std_handle);
            }
        }
    }
}
