//! `install`, `uninstall`, `start`, `stop`, `status`: the Windows installer and
//! service manager, built into the agent itself.
//!
//! These replace the PowerShell setup scripts. A script that downloads and runs
//! executables, writes a Run key and registers a service is exactly what AV
//! heuristics look for in a "trojan downloader", so ESET and others kept
//! blocking it. The same steps done by our own exe carry none of that.
//!
//! Every binary comes from the Backupr server the agent code points at
//! (`/api/agent/dl/<asset>`), which mirrors the latest GitHub release, and each
//! one is checked against the release signing key before it is written.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl, ServiceFailureActions,
    ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

use crate::lib::config::{AgentConfig, ConfigManager};
use crate::service::{SERVICE_DISPLAY_NAME, SERVICE_NAME};

const INSTALL_DIR: &str = r"C:\ProgramData\backupr";
const AGENT_EXE: &str = "backupr-agent.exe";
const TRAY_EXE: &str = "backupr-tray.exe";
const SEVEN_ZIP_ASSET: &str = "7za.exe";
const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "BackuprTray";
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;
const ERROR_SERVICE_MARKED_FOR_DELETE: i32 = 1072;

// ─── Console colors ───────────────────────────────────────────────────────────
// Only where the console understands ANSI escapes (Windows 10+, once VT
// processing is switched on); Windows 7's console would print them literally.

static COLOR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn enable_colors() {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE,
        SetConsoleMode,
    };
    // SAFETY: plain console API calls on this process's own stdout handle.
    let on = unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        GetConsoleMode(h, &mut mode) != 0
            && SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    };
    COLOR.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn paint(code: &str, text: &str) -> String {
    if COLOR.load(std::sync::atomic::Ordering::Relaxed) {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}
fn green(t: &str) -> String {
    paint("32", t)
}
fn yellow(t: &str) -> String {
    paint("33", t)
}
fn red(t: &str) -> String {
    paint("31", t)
}
fn gray(t: &str) -> String {
    paint("90", t)
}

fn step(msg: &str) {
    println!("  {msg}");
}
fn ok(msg: &str) {
    println!("  {}", green(msg));
}
fn warn(msg: &str) {
    println!("  {}", yellow(msg));
}

fn install_dir() -> PathBuf {
    PathBuf::from(INSTALL_DIR)
}

pub fn usage() -> &'static str {
    "Usage:\n  \
     backupr-agent install [<agentCode>] [--no-tray]   install or repair, pair, and start\n  \
     backupr-agent uninstall                           remove the service and tray startup\n  \
     backupr-agent start | stop | restart | status\n  \
     backupr-agent vss on|off                          use shadow copies or copy live files"
}

/// Dispatches the service-management subcommands. Returns `None` when `cmd`
/// isn't one of them.
pub async fn run_command(cmd: &str, rest: &[String]) -> Option<Result<()>> {
    if matches!(cmd, "install" | "uninstall" | "start" | "stop" | "restart" | "status" | "vss") {
        enable_colors();
    }
    let result = match cmd {
        "install" => install(rest).await,
        "uninstall" => require_admin().and_then(|m| uninstall(&m)),
        "start" => require_admin().and_then(|m| start_service(&m)),
        "stop" => require_admin().and_then(|m| stop_service(&m)),
        "restart" => require_admin().and_then(|m| {
            stop_service(&m)?;
            start_service(&m)
        }),
        "status" => status(),
        "vss" => vss(rest).await,
        _ => return None,
    };
    Some(result)
}

// ─── Admin / service manager ──────────────────────────────────────────────────

fn require_admin() -> Result<ServiceManager> {
    ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .map_err(|e| {
        if winapi_code(&e) == Some(ERROR_ACCESS_DENIED) {
            anyhow!("This needs Administrator rights. Open PowerShell with \"Run as administrator\" and try again.")
        } else {
            anyhow!("Cannot open the Service Control Manager: {e}")
        }
    })
}

fn winapi_code(e: &windows_service::Error) -> Option<i32> {
    match e {
        windows_service::Error::Winapi(io) => io.raw_os_error(),
        _ => None,
    }
}

const SERVICE_RIGHTS: ServiceAccess = ServiceAccess::QUERY_STATUS
    .union(ServiceAccess::QUERY_CONFIG)
    .union(ServiceAccess::CHANGE_CONFIG)
    .union(ServiceAccess::START)
    .union(ServiceAccess::STOP)
    .union(ServiceAccess::DELETE);

fn open_service(manager: &ServiceManager) -> Result<Option<windows_service::service::Service>> {
    match manager.open_service(SERVICE_NAME, SERVICE_RIGHTS) {
        Ok(s) => Ok(Some(s)),
        Err(e) if winapi_code(&e) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => Ok(None),
        Err(e) => Err(anyhow!("Cannot open service '{SERVICE_NAME}': {e}")),
    }
}

fn wait_for_state(
    service: &windows_service::service::Service,
    want: ServiceState,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match service.query_status() {
            Ok(s) if s.current_state == want => return true,
            Ok(_) => std::thread::sleep(Duration::from_millis(250)),
            Err(_) => return false,
        }
    }
    false
}

fn stop_if_running(service: &windows_service::service::Service) -> Result<()> {
    let state = service.query_status()?.current_state;
    if state == ServiceState::Stopped {
        return Ok(());
    }
    step("Stopping the service...");
    if state != ServiceState::StopPending {
        // Fails harmlessly if it stopped in the meantime.
        let _ = service.stop();
    }
    if !wait_for_state(service, ServiceState::Stopped, Duration::from_secs(30)) {
        bail!("The service did not stop within 30 seconds.");
    }
    Ok(())
}

// ─── Platform detection ───────────────────────────────────────────────────────

fn windows_major_version() -> u32 {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    // CurrentMajorVersionNumber only exists from Windows 10 on.
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            KEY_READ | KEY_WOW64_64KEY,
        )
        .and_then(|k| k.get_value::<u32, _>("CurrentMajorVersionNumber"))
        .unwrap_or(6)
}

fn os_is_64bit() -> bool {
    // PROCESSOR_ARCHITEW6432 is set when a 32-bit process runs on a 64-bit OS,
    // which is what the bootstrap (a 32-bit build, so it runs anywhere) is.
    let arch = std::env::var("PROCESSOR_ARCHITEW6432")
        .or_else(|_| std::env::var("PROCESSOR_ARCHITECTURE"))
        .unwrap_or_default();
    arch.eq_ignore_ascii_case("AMD64")
}

struct Assets {
    agent: String,
    tray: Option<String>,
}

fn assets_for_this_machine(want_tray: bool) -> Assets {
    let arch = if os_is_64bit() { "x86_64" } else { "i686" };
    // The regular build needs Windows 10 (Rust std imports ProcessPrng,
    // WaitOnAddress...); older Windows gets the win7 build, which has no tray.
    if windows_major_version() >= 10 {
        Assets {
            agent: format!("backupr-agent-{arch}-windows.exe"),
            tray: want_tray.then(|| format!("backupr-tray-{arch}-windows.exe")),
        }
    } else {
        Assets {
            agent: format!("backupr-agent-{arch}-win7-windows.exe"),
            tray: None,
        }
    }
}

// ─── Files ────────────────────────────────────────────────────────────────────

/// Downloads `asset` from the server, verifies its signature, and puts it at
/// `dest`, renaming any existing file out of the way first (so it also works
/// when `dest` is the exe that is running right now).
async fn fetch_asset(
    client: &reqwest::Client,
    server_url: &str,
    asset: &str,
    dest: &Path,
) -> Result<()> {
    let url = format!("{server_url}/api/agent/dl/{asset}");
    let tmp = dest.with_extension("download");
    let _ = std::fs::remove_file(&tmp);
    crate::update::download_file(client, &url, &format!("{url}.sig"), &tmp).await?;
    if dest.exists() {
        crate::update::replace_binary(dest, &tmp)?;
        // Fails while the old file is still running (this exe, on a repair);
        // the agent removes that one itself on its next start.
        let bak = format!("{}.bak", dest.display());
        let _ = std::fs::remove_file(bak);
    } else {
        std::fs::rename(&tmp, dest)
            .with_context(|| format!("Cannot move {} into place", dest.display()))?;
    }
    Ok(())
}

/// Ends every other agent process: a console run, or an old version left
/// running next to the service, would otherwise fight it for the same session.
/// This process is spared: on a repair it is backupr-agent.exe itself.
fn kill_other_agents() {
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/T", "/FI"])
        .arg(format!("IMAGENAME eq {AGENT_EXE}"))
        .arg("/FI")
        .arg(format!("PID ne {}", std::process::id()))
        .output();
    std::thread::sleep(Duration::from_millis(500));
}

fn kill_tray() {
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/IM", TRAY_EXE, "/T"])
        .output();
    std::thread::sleep(Duration::from_millis(500));
}

fn register_tray_startup(tray: &Path) -> Result<()> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_SET_VALUE, KEY_WOW64_64KEY};
    // HKLM\...\Run starts the tray in every user's session at logon. The 64-bit
    // view is used explicitly: this may be the 32-bit bootstrap.
    let (key, _) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE | KEY_WOW64_64KEY)?;
    key.set_value(RUN_VALUE, &format!("\"{}\"", tray.display()))?;
    Ok(())
}

fn unregister_tray_startup() {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_SET_VALUE, KEY_WOW64_64KEY};
    if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE | KEY_WOW64_64KEY)
    {
        let _ = key.delete_value(RUN_VALUE);
    }
}

fn tray_registered() -> bool {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(RUN_KEY, KEY_READ | KEY_WOW64_64KEY)
        .and_then(|k| k.get_value::<String, _>(RUN_VALUE))
        .is_ok()
}

// ─── Agent code ───────────────────────────────────────────────────────────────

/// The server URL inside an agent code (base64 of `{serverUrl, agentCode}`).
fn server_url_from_code(code: &str) -> Result<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let json = STANDARD
        .decode(code.trim())
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .ok_or_else(|| anyhow!("That doesn't look like an agent code. Copy it again from the Backupr web UI."))?;
    let v: serde_json::Value = serde_json::from_str(&json)
        .map_err(|_| anyhow!("That doesn't look like an agent code. Copy it again from the Backupr web UI."))?;
    v["serverUrl"]
        .as_str()
        .map(|s| s.trim_end_matches('/').to_string())
        .ok_or_else(|| anyhow!("The agent code has no server URL."))
}

/// Config of an existing install, if any. Read directly from the install dir:
/// ConfigManager resolves its path from the running exe, which for the
/// bootstrap is in %TEMP%.
fn existing_config() -> Option<AgentConfig> {
    let content = std::fs::read_to_string(install_dir().join("backupr.conf")).ok()?;
    serde_json::from_str(&content).ok()
}

// ─── install ──────────────────────────────────────────────────────────────────

async fn install(args: &[String]) -> Result<()> {
    let want_tray = !args.iter().any(|a| a == "--no-tray");
    let code = args.iter().find(|a| !a.starts_with("--")).cloned();

    println!();
    println!(
        "  {} {}",
        paint("1", "Backupr Agent installer"),
        gray(&format!("v{}", env!("CARGO_PKG_VERSION")))
    );
    println!();

    let manager = require_admin()?;

    let existing = existing_config();
    let server_url = match (&code, &existing) {
        (Some(c), _) => server_url_from_code(c)?,
        (None, Some(AgentConfig { server_url: Some(url), .. })) => url.trim_end_matches('/').to_string(),
        _ => bail!(
            "No agent code given. Copy the install command from the Backupr web UI \
             (Agents > Agent code), or run: backupr-agent install <agentCode>"
        ),
    };

    let dir = install_dir();
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("Cannot create {}", dir.display()))?;
    let agent_path = dir.join(AGENT_EXE);
    let tray_path = dir.join(TRAY_EXE);

    // 1. Stop whatever is installed now, so its files can be replaced.
    let existing_service = open_service(&manager)?;
    if let Some(ref svc) = existing_service {
        stop_if_running(svc)?;
    }
    kill_other_agents();
    kill_tray();

    // 2. Binaries, from the server, signature-checked.
    let assets = assets_for_this_machine(want_tray);
    let client = crate::update::http_client()?;
    step(&format!("Downloading the agent from {server_url} ..."));
    fetch_asset(&client, &server_url, &assets.agent, &agent_path).await?;
    ok(&format!("Agent saved to {}", agent_path.display()));

    if let Some(ref tray) = assets.tray {
        step("Downloading the tray app...");
        fetch_asset(&client, &server_url, tray, &tray_path).await?;
        ok(&format!("Tray app saved to {}", tray_path.display()));
    }

    let seven_zip = dir.join(SEVEN_ZIP_ASSET);
    step("Downloading 7-Zip (7za.exe)...");
    match fetch_asset(&client, &server_url, SEVEN_ZIP_ASSET, &seven_zip).await {
        Ok(()) => ok(&format!("7-Zip saved to {}", seven_zip.display())),
        Err(e) if seven_zip.exists() || dir.join(r"7zip\7z.exe").exists() => {
            warn(&format!("Could not update 7-Zip ({e}); keeping the one already installed."))
        }
        Err(e) => return Err(e.context("Backups need 7-Zip and it could not be downloaded")),
    }

    // 3. Service: native, replacing an older WinSW registration.
    let service_info = ServiceInfo {
        name: SERVICE_NAME.into(),
        display_name: SERVICE_DISPLAY_NAME.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: agent_path.clone(),
        launch_arguments: vec!["service".into()],
        dependencies: vec![],
        account_name: None, // LocalSystem
        account_password: None,
    };

    let service = match existing_service {
        Some(svc) => {
            let legacy = svc
                .query_config()
                .map(|c| c.executable_path.to_string_lossy().to_lowercase().contains("winsw"))
                .unwrap_or(false);
            if legacy {
                step("Replacing the old WinSW service registration...");
                svc.delete().context("Cannot remove the old service")?;
                drop(svc);
                let created = create_service(&manager, &service_info)?;
                let _ = std::fs::remove_dir_all(dir.join("winsw"));
                created
            } else {
                svc.change_config(&service_info).context("Cannot update the service")?;
                svc
            }
        }
        None => create_service(&manager, &service_info)?,
    };

    let _ = service.set_description("Runs Backupr backups on this computer.");
    // Restart on crash: 5s, 5s, 30s; the count resets after an hour.
    let restart = |secs| ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(secs),
    };
    let _ = service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(3600)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart(5), restart(5), restart(30)]),
    });
    let _ = service.set_failure_actions_on_non_crash_failures(true);
    ok("Service registered (starts automatically with Windows).");

    // 4. Pair. Done by the installed exe so the config lands next to it.
    let paired = match code {
        Some(ref c) => {
            step("Pairing with the server...");
            let status = std::process::Command::new(&agent_path)
                .arg("setup")
                .arg(c)
                .current_dir(&dir)
                .status()
                .context("Cannot run the installed agent")?;
            if !status.success() {
                bail!(
                    "Pairing failed (see above). Get a new code from the web UI and run:\n  \
                     {} install <agentCode>",
                    agent_path.display()
                );
            }
            true
        }
        None => existing.map(|c| c.agent_token.is_some()).unwrap_or(false),
    };

    // 5. Tray.
    if tray_path.exists() && assets.tray.is_some() {
        register_tray_startup(&tray_path)?;
        // Its own output (e.g. "no desktop" over SSH) isn't the installer's.
        let _ = std::process::Command::new(&tray_path)
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        ok("Tray app running, and set to start at every logon.");
    } else if !want_tray {
        unregister_tray_startup();
    }

    // 6. Start.
    if paired {
        start_service(&manager)?;
        println!();
        ok("Done. The agent is installed, paired and running.");
    } else {
        println!();
        warn("Installed, but not paired yet. Get an agent code from the web UI and run:");
        println!("    {} install <agentCode>", agent_path.display());
    }
    println!(
        "  {}",
        gray(&format!(
            "Manage it later with: {} status | stop | start | uninstall",
            agent_path.display()
        ))
    );
    println!();
    Ok(())
}

fn create_service(
    manager: &ServiceManager,
    info: &ServiceInfo,
) -> Result<windows_service::service::Service> {
    // A just-deleted service lingers while anything (services.msc, Task
    // Manager) holds a handle to it.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match manager.create_service(info, SERVICE_RIGHTS) {
            Ok(s) => return Ok(s),
            Err(e)
                if winapi_code(&e) == Some(ERROR_SERVICE_MARKED_FOR_DELETE)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) if winapi_code(&e) == Some(ERROR_SERVICE_MARKED_FOR_DELETE) => bail!(
                "Windows is still removing the old service. Close the Services window \
                 (services.msc) and Task Manager, then run the install command again."
            ),
            Err(e) => return Err(anyhow!("Cannot create the service: {e}")),
        }
    }
}

// ─── Other commands ───────────────────────────────────────────────────────────

fn start_service(manager: &ServiceManager) -> Result<()> {
    let svc = open_service(manager)?.ok_or_else(|| anyhow!("The service is not installed."))?;
    if svc.query_status()?.current_state != ServiceState::Running {
        step("Starting the service...");
        svc.start::<&str>(&[]).context("Cannot start the service")?;
        if !wait_for_state(&svc, ServiceState::Running, Duration::from_secs(20)) {
            bail!(
                "The service did not reach Running. Check {}",
                install_dir().join(crate::service::ERR_LOG).display()
            );
        }
    }
    ok("Service is running.");
    Ok(())
}

fn stop_service(manager: &ServiceManager) -> Result<()> {
    let svc = open_service(manager)?.ok_or_else(|| anyhow!("The service is not installed."))?;
    stop_if_running(&svc)?;
    ok("Service stopped.");
    Ok(())
}

fn uninstall(manager: &ServiceManager) -> Result<()> {
    if let Some(svc) = open_service(manager)? {
        stop_if_running(&svc)?;
        svc.delete().context("Cannot remove the service")?;
        ok("Service removed.");
    } else {
        warn("The service was not installed.");
    }
    unregister_tray_startup();
    kill_tray();
    ok("Tray app removed from startup.");
    println!(
        "  {}",
        gray(&format!(
            "Files in {INSTALL_DIR} (config, logs) were left in place. Delete the folder to remove them."
        ))
    );
    Ok(())
}

fn status() -> Result<()> {
    let dir = install_dir();
    let show = |label: &str, path: PathBuf| {
        let state = if path.exists() {
            path.display().to_string()
        } else {
            gray("(not found)")
        };
        println!("  {label:<12}: {state}");
    };
    show("Install dir", dir.clone());
    show("Agent", dir.join(AGENT_EXE));
    show("Tray", dir.join(TRAY_EXE));
    show("7-Zip", dir.join(SEVEN_ZIP_ASSET));
    show("Config", dir.join("backupr.conf"));
    let paired = existing_config().and_then(|c| c.agent_token).is_some();
    println!(
        "  {:<12}: {}",
        "Paired",
        if paired { green("yes") } else { red("no") }
    );
    println!(
        "  {:<12}: {}",
        "Tray startup",
        if tray_registered() { "registered" } else { "not registered" }
    );

    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let line = match manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
        Ok(s) => match s.query_status()?.current_state {
            ServiceState::Running => green("running"),
            ServiceState::Stopped => red("stopped"),
            other => yellow(&format!("{other:?}")),
        },
        Err(_) => gray("not installed"),
    };
    println!("  {:<12}: {line}", "Service");
    Ok(())
}

async fn vss(args: &[String]) -> Result<()> {
    let enabled = match args.first().map(String::as_str) {
        Some("on") => true,
        Some("off") => false,
        _ => {
            let current = ConfigManager::load().await?.vss_enabled.unwrap_or(true);
            println!("  VSS is {}.", if current { "on" } else { "off" });
            println!(
                "  {}",
                gray("backupr-agent vss on|off  (off copies live files; use it if AV/EDR kills the service during backups)")
            );
            return Ok(());
        }
    };
    ConfigManager::update(AgentConfig { vss_enabled: Some(enabled), ..Default::default() }).await?;
    ok(&format!("VSS turned {}. Restart the service to apply it.", if enabled { "on" } else { "off" }));
    Ok(())
}
