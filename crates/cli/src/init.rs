//! `ciel init`: the hub-side half of the onboarding.
//!
//! Takes the user by the hand on the machine that runs Hermes Agent: finds the Hermes
//! profile, fills the hub configuration from it (API key, state database), mints the hub
//! token and a pairing code, installs the hub as a user service, and registers the stdio
//! MCP server in Hermes through `hermes mcp add` — the native path, so Hermes validates and
//! saves the server itself instead of us hand-editing its config.

use anyhow::{anyhow, bail, Context, Result};
use ciel_core::{config::Config, pairing};
use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct InitArgs {
    pub profile: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub no_service: bool,
    pub no_mcp: bool,
    pub yes: bool,
    pub rotate_pair: bool,
}

/// One Hermes installation the hub can attach to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HermesTarget {
    /// Profile name as `hermes --profile` calls it ("default" for the root installation).
    profile: String,
    /// Directory holding config.yaml, .env and state.db.
    dir: PathBuf,
}

fn hermes_home() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("HERMES_HOME") {
        let p = PathBuf::from(h);
        if p.is_dir() {
            return Some(p);
        }
    }
    let p = PathBuf::from(std::env::var_os("HOME")?).join(".hermes");
    p.is_dir().then_some(p)
}

/// Every Hermes profile under `home`: the root installation and `profiles/*`.
fn discover_targets(home: &Path) -> Vec<HermesTarget> {
    let mut out = Vec::new();
    if home.join("config.yaml").is_file() {
        out.push(HermesTarget {
            profile: "default".to_string(),
            dir: home.to_path_buf(),
        });
    }
    if let Ok(entries) = std::fs::read_dir(home.join("profiles")) {
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter(|e| e.path().join("config.yaml").is_file())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            out.push(HermesTarget {
                profile: name.clone(),
                dir: home.join("profiles").join(name),
            });
        }
    }
    out
}

/// Parses a `.env` file (KEY=VALUE lines, `export ` prefix and quotes tolerated).
fn parse_env_file(path: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return out;
    };
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        out.insert(key.trim().to_string(), value.to_string());
    }
    out
}

/// What the hub needs from the Hermes installation it sits next to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HermesSettings {
    hermes_url: String,
    hermes_key: String,
    hermes_db: Option<String>,
}

fn hermes_settings_for(target: &HermesTarget) -> HermesSettings {
    let env = parse_env_file(&target.dir.join(".env"));
    let port = env
        .get("API_SERVER_PORT")
        .filter(|v| !v.is_empty())
        .cloned()
        .unwrap_or_else(|| "8642".to_string());
    let db = target.dir.join("state.db");
    HermesSettings {
        hermes_url: format!("http://127.0.0.1:{port}/v1/chat/completions"),
        hermes_key: env.get("API_SERVER_KEY").cloned().unwrap_or_default(),
        hermes_db: db.is_file().then(|| db.to_string_lossy().to_string()),
    }
}

fn is_tty() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn ask(question: &str, default: &str, yes: bool) -> Result<String> {
    if yes || !is_tty() {
        return Ok(default.to_string());
    }
    print!("  {question} [{default}]: ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? == 0 {
        return Ok(default.to_string());
    }
    let answer = line.trim();
    if answer.is_empty() {
        return Ok(default.to_string());
    }
    Ok(answer.to_string())
}

fn confirm(question: &str, default: bool, yes: bool) -> Result<bool> {
    if yes || !is_tty() {
        return Ok(default);
    }
    let hint = if default { "Y/n" } else { "y/N" };
    print!("  {question} [{hint}]: ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? == 0 {
        return Ok(default);
    }
    let answer = line.trim().to_lowercase();
    if answer.is_empty() {
        return Ok(default);
    }
    Ok(answer == "y" || answer == "yes" || answer == "o" || answer == "oui")
}

/// Addresses a client on another machine can reach, when the hub listens on all interfaces.
fn reachable_urls(host: &str, port: u16) -> Vec<String> {
    if host != "0.0.0.0" && host != "::" {
        return vec![format!("http://{host}:{port}")];
    }
    let mut urls = Vec::new();
    if let Ok(out) = Command::new("tailscale").args(["ip", "-4"]).output() {
        if out.status.success() {
            for ip in String::from_utf8_lossy(&out.stdout).split_whitespace() {
                urls.push(format!("http://{ip}:{port}"));
            }
        }
    }
    if let Ok(out) = Command::new("hostname").arg("-I").output() {
        if out.status.success() {
            for ip in String::from_utf8_lossy(&out.stdout).split_whitespace() {
                if !ip.contains(':') {
                    urls.push(format!("http://{ip}:{port}"));
                }
            }
        }
    }
    if urls.is_empty() {
        urls.push(format!("http://127.0.0.1:{port}"));
    }
    urls
}

/// The listen address lands in a systemd unit and a launchd plist verbatim: accept only what an
/// IP address or a hostname can contain.
fn valid_listen_address(host: &str) -> bool {
    !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '[' | ']'))
}

/// `XDG_CONFIG_HOME` when the caller set one: a service starts with a clean environment and
/// would otherwise look for `config.toml` in `~/.config` while `ciel init` wrote it elsewhere.
fn xdg_config_home_env() -> Option<String> {
    std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|v| !v.is_empty())
}

fn service_unit_linux(exe: &Path, host: &str, port: u16) -> String {
    let env = xdg_config_home_env()
        .map(|v| format!("Environment=XDG_CONFIG_HOME={v}\n"))
        .unwrap_or_default();
    format!(
        "[Unit]\n\
         Description=Ciel hub (remote workspace bridge for Hermes Agent)\n\
         After=network-online.target\n\
         \n\
         [Service]\n\
         {env}\
         ExecStart={} serve --host {} --port {}\n\
         Restart=on-failure\n\
         RestartSec=3\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        exe.display(),
        host,
        port
    )
}

fn plist_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn launchd_plist(exe: &Path, host: &str, port: u16) -> String {
    let env = xdg_config_home_env()
        .map(|v| {
            format!(
                "  <key>EnvironmentVariables</key>\n  <dict>\n    <key>XDG_CONFIG_HOME</key><string>{}</string>\n  </dict>\n",
                plist_escape(&v)
            )
        })
        .unwrap_or_default();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
           <key>Label</key><string>com.nabil.ciel.hub</string>\n\
           <key>ProgramArguments</key>\n\
           <array>\n\
             <string>{}</string>\n\
             <string>serve</string>\n\
             <string>--host</string>\n\
             <string>{}</string>\n\
             <string>--port</string>\n\
             <string>{}</string>\n\
           </array>\n\
         {env}\
           <key>RunAtLoad</key><true/>\n\
           <key>KeepAlive</key><true/>\n\
         </dict>\n\
         </plist>\n",
        plist_escape(&exe.to_string_lossy()),
        host,
        port
    )
}

/// Installs the hub as a per-user service (systemd --user on Linux, LaunchAgent on macOS)
/// and starts it. Returns whether the service is now running.
fn install_service(exe: &Path, host: &str, port: u16) -> Result<bool> {
    if cfg!(target_os = "macos") {
        let dir = PathBuf::from(std::env::var("HOME")?)
            .join("Library")
            .join("LaunchAgents");
        std::fs::create_dir_all(&dir)?;
        let plist = dir.join("com.nabil.ciel.hub.plist");
        std::fs::write(&plist, launchd_plist(exe, host, port))?;
        let uid = Command::new("id").arg("-u").output()?;
        let uid = String::from_utf8_lossy(&uid.stdout).trim().to_string();
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("gui/{uid}/com.nabil.ciel.hub")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        // `bootout` returns before launchd has finished tearing the old job down; bootstrap
        // right after it is refused with "already in use". Retry for a few seconds.
        let mut status = Command::new("launchctl")
            .args(["bootstrap", &format!("gui/{uid}"), &plist.to_string_lossy()])
            .status();
        for _ in 0..10 {
            if matches!(&status, Ok(s) if s.success()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
            status = Command::new("launchctl")
                .args(["bootstrap", &format!("gui/{uid}"), &plist.to_string_lossy()])
                .status();
        }
        match status {
            Ok(s) if s.success() => Ok(true),
            Ok(_) => {
                eprintln!("  launchd refused the service; start it yourself with: ciel serve --host {host} --port {port}");
                Ok(false)
            }
            Err(e) => {
                eprintln!("  launchctl unavailable ({e}); start it yourself with: ciel serve --host {host} --port {port}");
                Ok(false)
            }
        }
    } else if cfg!(target_os = "linux") {
        // `systemctl --user` always reads `~/.config/systemd/user`, whatever XDG_CONFIG_HOME says
        // in the invoking shell.
        let dir = PathBuf::from(std::env::var("HOME")?)
            .join(".config")
            .join("systemd")
            .join("user");
        std::fs::create_dir_all(&dir)?;
        let unit = dir.join("ciel-hub.service");
        std::fs::write(&unit, service_unit_linux(exe, host, port))?;
        let reload = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        if !matches!(reload, Ok(s) if s.success()) {
            eprintln!("  systemd --user unavailable; start the hub yourself with: ciel serve --host {host} --port {port}");
            return Ok(false);
        }
        let enable = Command::new("systemctl")
            .args(["--user", "enable", "--now", "ciel-hub.service"])
            .status();
        // A unit that was already running keeps its old arguments until restarted.
        if matches!(enable, Ok(s) if s.success()) {
            let _ = Command::new("systemctl")
                .args(["--user", "restart", "ciel-hub.service"])
                .status();
        }
        match enable {
            Ok(s) if s.success() => Ok(true),
            _ => {
                eprintln!("  could not enable ciel-hub.service; run: systemctl --user enable --now ciel-hub.service");
                Ok(false)
            }
        }
    } else {
        Ok(false)
    }
}

/// Reads the answer of `loginctl show-user <uid> -p Linger --value`. Anything but a plain yes
/// or no is unknown, and gets no warning.
fn parse_linger(value: &str) -> Option<bool> {
    match value.trim() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// Whether systemd keeps this user's services running without an open session. `None` when
/// the question does not apply (not Linux) or `loginctl` cannot answer.
fn linger_enabled() -> Option<bool> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let uid = Command::new("id").arg("-u").output().ok()?;
    let uid = String::from_utf8_lossy(&uid.stdout).trim().to_string();
    let out = Command::new("loginctl")
        .args(["show-user", &uid, "-p", "Linger", "--value"])
        .output()
        .ok()?;
    parse_linger(&String::from_utf8_lossy(&out.stdout))
}

/// Waits for `GET /health` to answer on the loopback port.
async fn wait_for_health(port: u16, timeout: Duration) -> bool {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .expect("http client");
    let deadline = Instant::now() + timeout;
    let url = format!("http://127.0.0.1:{port}/health");
    while Instant::now() < deadline {
        if let Ok(resp) = client.get(&url).send().await {
            if resp.status().is_success() {
                return true;
            }
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    false
}

/// Registers (or leaves alone) the `ciel` MCP server in Hermes through `hermes mcp add`.
/// Returns a line describing what happened. `hermes_home` is the profile directory: Hermes
/// picks its profile from `HERMES_HOME`, so the server lands in the profile the user chose.
///
/// Nothing is passed with `--env`: `ciel mcp` reads the hub address and token from
/// `config.toml` itself, which keeps the token out of `hermes mcp add`'s command line.
fn register_mcp(exe: &Path, hermes_home: &Path, yes: bool) -> Result<String> {
    let hermes = which("hermes")
        .ok_or_else(|| anyhow!("`hermes` not found on PATH: register the MCP server later"))?;
    if hermes_already_has(&hermes, hermes_home, "ciel") {
        return Ok("already registered in Hermes (left untouched)".to_string());
    }
    if !confirm(
        "Register the `ciel` MCP server in Hermes now? (runs `hermes mcp add` with its agent)",
        true,
        yes,
    )? {
        return Ok("skipped (register it later with `hermes mcp add ciel ...`)".to_string());
    }
    let exe_str = exe.to_string_lossy().to_string();
    let args = [
        "mcp",
        "add",
        "ciel",
        "--command",
        exe_str.as_str(),
        "--args",
        "mcp",
    ];
    let mut child = Command::new(&hermes)
        .args(args)
        .env("HERMES_HOME", hermes_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .context("could not start `hermes mcp add`")?;
    if let Some(mut stdin) = child.stdin.take() {
        // `hermes mcp add` probes the server, then asks "Enable all N tools? [Y/n/select]".
        let _ = stdin.write_all(b"y\n");
        let _ = stdin.flush();
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("`hermes mcp add` exited with {status}");
    }
    Ok("registered in Hermes as MCP server `ciel`".to_string())
}

fn hermes_already_has(hermes: &Path, hermes_home: &Path, name: &str) -> bool {
    let Ok(out) = Command::new(hermes)
        .args(["mcp", "list", "--json"])
        .env("HERMES_HOME", hermes_home)
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    mcp_list_has(&text, name)
}

/// Reads `hermes mcp list --json` output: an array of `{name, ...}`, or a `{"servers": [...]}`
/// wrapper in older builds.
fn mcp_list_has(json: &str, name: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|v| {
            let arr = v
                .as_array()
                .cloned()
                .or_else(|| v.get("servers").and_then(|s| s.as_array()).cloned())?;
            Some(arr.iter().any(|s| {
                let n = s["name"].as_str().unwrap_or_default();
                n == name || n == format!("mcp_{name}")
            }))
        })
        .unwrap_or(false)
}

fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub async fn run(args: InitArgs) -> Result<()> {
    let home = hermes_home().ok_or_else(|| {
        anyhow!(
            "Hermes Agent not found (~/.hermes is missing). Install Hermes first: this hub lives next to it."
        )
    })?;
    let targets = discover_targets(&home);
    if targets.is_empty() {
        bail!(
            "no Hermes profile found under {} (expected config.yaml there or in profiles/<name>/)",
            home.display()
        );
    }
    let target = match args.profile.as_deref() {
        Some(name) => targets
            .iter()
            .find(|t| t.profile == name)
            .cloned()
            .ok_or_else(|| anyhow!("unknown Hermes profile `{name}`"))?,
        None if targets.len() == 1 => targets[0].clone(),
        None => {
            if args.yes || !is_tty() {
                targets[0].clone()
            } else {
                println!("  Hermes profiles found:");
                for (i, t) in targets.iter().enumerate() {
                    println!("    {}) {}", i + 1, t.profile);
                }
                let pick = ask("Profile to attach the hub to", "1", false)?;
                let idx = pick.parse::<usize>().unwrap_or(1).saturating_sub(1);
                targets
                    .get(idx)
                    .cloned()
                    .unwrap_or_else(|| targets[0].clone())
            }
        }
    };
    let settings = hermes_settings_for(&target);

    println!("Ciel setup");
    println!("  Hermes profile : {}", target.profile);
    println!("  Hermes dir     : {}", target.dir.display());
    println!("  Hermes API     : {}", settings.hermes_url);
    println!(
        "  Hermes API key : {}",
        if settings.hermes_key.is_empty() {
            "MISSING (set API_SERVER_KEY in the profile .env)"
        } else {
            "found"
        }
    );
    println!(
        "  Session db     : {}",
        settings
            .hermes_db
            .as_deref()
            .unwrap_or("not found (session list will be empty)")
    );
    println!();

    let port: u16 = match args.port {
        Some(p) => p,
        None => ask("Hub port", "7790", args.yes)?
            .parse()
            .context("port must be a number")?,
    };
    let host = match args.host {
        Some(h) => h,
        None => {
            println!(
                "  Listen address: 127.0.0.1 keeps the hub on this machine only; 0.0.0.0 lets"
            );
            println!("  other devices (Tailscale, LAN) reach it.");
            ask("Listen address", "127.0.0.1", args.yes)?
        }
    };

    if !valid_listen_address(&host) {
        bail!("listen address `{host}` is not an IP address or a hostname");
    }

    let mut cfg = Config::load().unwrap_or_default();
    if cfg.token.is_empty() {
        cfg.token = pairing::generate_token();
    }
    cfg.server_url = format!("http://127.0.0.1:{port}");
    cfg.hermes_url = settings.hermes_url.clone();
    cfg.hermes_key = settings.hermes_key.clone();
    cfg.hermes_db = settings.hermes_db.clone();
    let cfg_path = cfg.save()?;
    println!("  Config written : {}", cfg_path.display());

    let pair_path = pairing::pairing_path();
    let code = if args.rotate_pair || pairing::read_pairing_file(&pair_path).is_none() {
        let code = pairing::generate_code();
        pairing::write_pairing_file(&pair_path, &code)?;
        code
    } else {
        pairing::format_code(
            &pairing::read_pairing_file(&pair_path).unwrap_or_else(pairing::generate_code),
        )
    };
    println!("  Pairing file   : {}", pair_path.display());
    println!();

    let exe = std::env::current_exe().context("cannot resolve the ciel binary path")?;
    let service_ok = if args.no_service {
        println!("  Service: skipped (--no-service)");
        false
    } else if confirm(
        "Install the hub as a per-user service (starts now and at every login)?",
        true,
        args.yes,
    )? {
        let ok = install_service(&exe, &host, port)?;
        println!(
            "  Service: {}",
            if ok {
                "installed and started"
            } else {
                "not started"
            }
        );
        if ok && linger_enabled() == Some(false) {
            println!();
            println!(
                "  Warning: lingering is off for your user, so systemd stops the hub when you"
            );
            println!(
                "  log out and only starts it at your next login. To keep it running, and start"
            );
            println!("  it at boot, run:");
            println!("    sudo loginctl enable-linger \"$(id -un)\"");
        }
        ok
    } else {
        false
    };
    println!();

    let local_url = format!("http://127.0.0.1:{port}");
    // A hub the user already runs answers right away; one the service just started needs a
    // moment; neither is an error worth stopping for.
    let mut healthy =
        wait_for_health(port, Duration::from_secs(if service_ok { 15 } else { 3 })).await;
    if !healthy {
        println!(
            "  The hub is not answering on {local_url} yet. Start it in another terminal with:"
        );
        println!("    {} serve --host {host} --port {port}", exe.display());
        if is_tty() && !args.no_mcp {
            print!("  Press Enter once it is running (anything else skips the Hermes step): ");
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            healthy = wait_for_health(port, Duration::from_secs(3)).await;
        }
    }
    println!();

    // The pairing code comes before the Hermes step: if the user interrupts the MCP
    // registration, they still leave with what they need to set up their devices.
    println!("──────────────────────────────────────────────────────────");
    println!("  Open Ciel on your Mac or PC and enter:");
    println!();
    println!(
        "    Hub address  {}",
        reachable_urls(&host, port).join("   or   ")
    );
    println!("    Pairing code {}", code);
    println!();
    println!("  The code stays valid until you re-run `ciel init --rotate-pair`.");
    println!("──────────────────────────────────────────────────────────");
    println!();

    if args.no_mcp {
        println!("  Hermes MCP: skipped (--no-mcp)");
    } else if healthy {
        match register_mcp(&exe, &target.dir, args.yes) {
            Ok(msg) => println!("  Hermes MCP: {msg}"),
            Err(e) => println!("  Hermes MCP: not registered ({e})"),
        }
    } else {
        println!(
            "  Hermes MCP: not registered yet — once the hub answers, run:\n    hermes mcp add ciel --command {} --args mcp",
            exe.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_file_parsing_handles_quotes_and_export() {
        let dir = std::env::temp_dir().join(format!("ciel-init-{}", uuid_like()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".env");
        std::fs::write(
            &path,
            "# comment\nAPI_SERVER_KEY=\"secret value\"\nexport API_SERVER_PORT=8642\nEMPTY=\n",
        )
        .unwrap();
        let env = parse_env_file(&path);
        assert_eq!(
            env.get("API_SERVER_KEY").map(String::as_str),
            Some("secret value")
        );
        assert_eq!(env.get("API_SERVER_PORT").map(String::as_str), Some("8642"));
        assert_eq!(env.get("EMPTY").map(String::as_str), Some(""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn linger_is_only_off_when_loginctl_says_no() {
        assert_eq!(parse_linger("no\n"), Some(false));
        assert_eq!(parse_linger("yes\n"), Some(true));
        assert_eq!(parse_linger(""), None);
    }

    #[test]
    fn settings_fall_back_to_the_default_port_and_skip_missing_db() {
        let dir = std::env::temp_dir().join(format!("ciel-init-{}", uuid_like()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = HermesTarget {
            profile: "default".to_string(),
            dir: dir.clone(),
        };
        let s = hermes_settings_for(&target);
        assert_eq!(s.hermes_url, "http://127.0.0.1:8642/v1/chat/completions");
        assert_eq!(s.hermes_key, "");
        assert!(s.hermes_db.is_none());
        std::fs::write(dir.join("state.db"), b"").unwrap();
        let s = hermes_settings_for(&target);
        assert!(s.hermes_db.unwrap().ends_with("state.db"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discover_targets_finds_root_and_profiles_sorted() {
        let home = std::env::temp_dir().join(format!("ciel-init-{}", uuid_like()));
        std::fs::create_dir_all(home.join("profiles").join("b")).unwrap();
        std::fs::create_dir_all(home.join("profiles").join("a")).unwrap();
        std::fs::write(home.join("config.yaml"), "").unwrap();
        std::fs::write(home.join("profiles").join("b").join("config.yaml"), "").unwrap();
        std::fs::write(home.join("profiles").join("a").join("config.yaml"), "").unwrap();
        let names: Vec<String> = discover_targets(&home)
            .into_iter()
            .map(|t| t.profile)
            .collect();
        assert_eq!(names, vec!["default", "a", "b"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn mcp_list_detection_reads_the_json_cli_shape() {
        assert!(mcp_list_has(
            r#"[{"name":"ciel","transport":"stdio","enabled":true}]"#,
            "ciel"
        ));
        assert!(mcp_list_has(r#"{"servers":[{"name":"mcp_ciel"}]}"#, "ciel"));
        assert!(!mcp_list_has(r#"[{"name":"github"}]"#, "ciel"));
        assert!(!mcp_list_has("not json", "ciel"));
    }

    #[test]
    fn reachable_urls_collapse_a_bound_host_to_one_url() {
        assert_eq!(
            reachable_urls("192.168.1.5", 7790),
            vec!["http://192.168.1.5:7790".to_string()]
        );
        assert!(!reachable_urls("0.0.0.0", 7790).is_empty());
    }

    #[test]
    fn linux_unit_points_at_the_binary_and_the_port() {
        let unit = service_unit_linux(Path::new("/usr/local/bin/ciel"), "0.0.0.0", 7790);
        assert!(unit.contains("ExecStart=/usr/local/bin/ciel serve --host 0.0.0.0 --port 7790"));
        assert!(unit.contains("WantedBy=default.target"));
    }

    fn uuid_like() -> String {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{n}-{}", std::process::id())
    }

    #[test]
    fn listen_address_rejects_shell_and_unit_syntax() {
        assert!(valid_listen_address("127.0.0.1"));
        assert!(valid_listen_address("0.0.0.0"));
        assert!(valid_listen_address("::1"));
        assert!(valid_listen_address("hub.tailnet.ts.net"));
        assert!(!valid_listen_address(""));
        assert!(!valid_listen_address("127.0.0.1; rm -rf ~"));
        assert!(!valid_listen_address("host\nExecStart=/bin/sh"));
    }

    #[test]
    fn plist_escape_keeps_xml_well_formed() {
        assert_eq!(plist_escape("/Users/a&b/<c>"), "/Users/a&amp;b/&lt;c&gt;");
    }
}
