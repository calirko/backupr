## Installing

### Windows

In the web UI, open an agent's **Agent Code** dialog and copy the install command. Paste it into
PowerShell **as Administrator**. It looks like this:

```powershell
curl.exe -fLo $env:TEMP\backupr.exe https://<your-server>/api/i; & $env:TEMP\backupr.exe install <agentCode>
```

That downloads the bootstrap from your own Backupr server and runs it. The bootstrap is the agent
exe itself. `install` picks the right build for the machine (x64/x86, Windows 10+ or Windows 7),
downloads it, the tray app and 7-Zip (`7za.exe`) from the server, checks each one against the
release signing key, registers the `backupr-agent` Windows service, pairs it with the code, and
starts it. It's safe to run again: it repairs and upgrades in place, and migrates old WinSW installs
to the native service.

Windows 7/8 and Server 2016 or older have no `curl.exe`; the dialog also gives this variant:

```powershell
[Net.ServicePointManager]::SecurityProtocol=3072; (New-Object Net.WebClient).DownloadFile('https://<your-server>/api/i', "$env:TEMP\backupr.exe"); & $env:TEMP\backupr.exe install <agentCode>
```

After that, manage it with the installed exe:

```powershell
C:\ProgramData\backupr\backupr-agent.exe status          # also: start | stop | restart
C:\ProgramData\backupr\backupr-agent.exe install <code>  # re-pair, or repair without a code
C:\ProgramData\backupr\backupr-agent.exe install --no-tray
C:\ProgramData\backupr\backupr-agent.exe vss on|off
C:\ProgramData\backupr\backupr-agent.exe uninstall       # keeps config and logs
```

Service logs: `C:\ProgramData\backupr\backupr-agent.out.log` and `.err.log` (moved to `.old` past 20 MB).

#### Why not a PowerShell script?

We used to install with `iex (New-Object Net.WebClient).DownloadString(...)` plus `setup.ps1`. A script
that downloads and runs executables, writes a Run key and registers a service is, to an antivirus,
indistinguishable from a trojan downloader. ESET kept blocking it
(`PowerShell/TrojanDownloader.Agent.NHU`), and every script edit produced a new fingerprint for its
heuristics to catch. The installer now lives in the agent binary and nothing is piped into `iex`.

#### Where the files come from

The server mirrors the latest GitHub release (`GET /api/agent/dl/<asset>`, `GET /api/i` for the
bootstrap) into a local cache (`AGENT_CACHE_DIR`, default `$TMPDIR/backupr-agent-cache`). It checks for
a new release every 10 minutes, so a new release reaches fresh installs without touching any
machine. Files are served exactly as published: the agent verifies every binary's `.sig` against the
key embedded in it, so a tampered server or cache can't hand it a modified binary.

`scripts/setup*.ps1` are kept for old WinSW installs and for their `diagnose` action; new installs
don't need them.

## Building

There are two binaries. Build them separately so `build.rs` can embed the correct icon in each exe.

### Windows targets (cross-compile from Linux or build natively)

```bash
# One-time: add cross-compilation targets
rustup target add x86_64-pc-windows-gnu
rustup target add i686-pc-windows-gnu

# Backupr Service - the headless Windows service (icon-service.ico embedded)
cargo build --release --bin agent --target x86_64-pc-windows-gnu
cargo build --release --bin agent --target i686-pc-windows-gnu

# Backupr Agent - the per-user tray app (icon-agent.ico embedded, requires --features tray)
cargo build --release --bin tray --features tray --target x86_64-pc-windows-gnu
cargo build --release --bin tray --features tray --target i686-pc-windows-gnu
```

### Linux target

```bash
rustup target add x86_64-unknown-linux-gnu
cargo build --release --bin agent --target x86_64-unknown-linux-gnu
```
