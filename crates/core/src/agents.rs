//! Agents a user can talk to: the profiles of the Hermes installation next to the hub.
//!
//! Nothing is listed by hand. The hub reads the profiles from disk on every request and asks the
//! Hermes API server which ones answer, so a profile created or removed shows up without a restart.

use crate::protocol::{AgentInfo, AgentStatus};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A Hermes profile found on disk.
#[derive(Debug, Clone)]
pub struct HermesProfile {
    /// Name as `hermes --profile` calls it ("default" for the root installation).
    pub name: String,
    /// Directory holding config.yaml, .env and state.db.
    pub dir: PathBuf,
}

/// Root of the Hermes installation. `HERMES_HOME` may point at a profile
/// (`<root>/profiles/<name>`): the root is what lists every profile.
pub fn hermes_root() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("HERMES_HOME") {
        let p = PathBuf::from(h);
        if p.is_dir() {
            return Some(root_of(&p));
        }
    }
    let p = PathBuf::from(std::env::var_os("HOME")?).join(".hermes");
    p.is_dir().then_some(p)
}

fn root_of(dir: &Path) -> PathBuf {
    match dir.parent() {
        Some(parent) if parent.file_name().is_some_and(|n| n == "profiles") => {
            parent.parent().unwrap_or(dir).to_path_buf()
        }
        _ => dir.to_path_buf(),
    }
}

/// Every Hermes profile under `home`: the root installation and `profiles/*`.
pub fn discover_profiles(home: &Path) -> Vec<HermesProfile> {
    let mut out = Vec::new();
    if home.join("config.yaml").is_file() {
        out.push(HermesProfile {
            name: "default".to_string(),
            dir: home.to_path_buf(),
        });
    }
    if let Ok(entries) = std::fs::read_dir(home.join("profiles")) {
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter(|e| e.path().join("config.yaml").is_file())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| valid_profile_name(n))
            .collect();
        names.sort();
        for name in names {
            let dir = home.join("profiles").join(&name);
            out.push(HermesProfile { name, dir });
        }
    }
    out
}

/// The name goes into a URL path, so only plain characters are accepted.
fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Parses a `.env` file (KEY=VALUE lines, `export ` prefix and quotes tolerated).
pub fn parse_env_file(path: &Path) -> HashMap<String, String> {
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

/// One-line `description:` of `profile.yaml`, continuation lines folded, quotes removed.
fn profile_description(dir: &Path) -> String {
    let raw = std::fs::read_to_string(dir.join("profile.yaml")).unwrap_or_default();
    let mut lines = raw.lines();
    let Some(first) = lines.by_ref().find_map(|l| l.strip_prefix("description:")) else {
        return String::new();
    };
    let mut value = first.trim().to_string();
    if matches!(value.as_str(), "|" | ">" | "|-" | ">-") {
        value.clear();
    }
    for line in lines.take_while(|l| l.starts_with(' ')) {
        if !value.is_empty() {
            value.push(' ');
        }
        value.push_str(line.trim());
    }
    if let Some(v) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return v.replace("''", "'");
    }
    if let Some(v) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        return v.replace("\\\"", "\"");
    }
    value
}

/// Whether the profile's `mcp_servers` block mentions ciel, i.e. the agent can reach the folders.
fn has_ciel_tools(dir: &Path) -> bool {
    let raw = std::fs::read_to_string(dir.join("config.yaml")).unwrap_or_default();
    raw.lines()
        .skip_while(|l| !l.starts_with("mcp_servers:"))
        .skip(1)
        .take_while(|l| l.is_empty() || l.starts_with([' ', '-', '#']))
        .any(|l| !l.trim_start().starts_with('#') && l.contains("ciel"))
}

/// Where and how the hub talks to one agent. Never leaves the hub: it carries the API key.
#[derive(Debug, Clone)]
pub struct AgentRoute {
    pub info: AgentInfo,
    /// API root, without `/v1` (`http://127.0.0.1:8642/p/coder`).
    pub base: String,
    pub key: String,
    pub db: Option<PathBuf>,
}

/// API root of the configured Hermes URL (`…/v1/chat/completions` → `…`).
pub fn api_base(hermes_url: &str) -> String {
    let url = hermes_url.trim_end_matches('/');
    url.strip_suffix("/v1/chat/completions")
        .unwrap_or(url)
        .to_string()
}

/// Resolves every agent without touching the network; `status` is a first guess (`Offline`
/// until probed, `NoKey` when Hermes would refuse the profile anyway).
///
/// The profile the hub was configured with comes first and is the default one. It keeps the
/// configured URL and key, so a hub set up by hand behaves as before.
pub fn routes(
    root: Option<&Path>,
    hermes_url: &str,
    hermes_key: &str,
    hermes_db: Option<&Path>,
) -> Vec<AgentRoute> {
    let base = api_base(hermes_url);
    // The configured URL may itself name a profile; the others are its siblings, not below it.
    let server = match base.rsplit_once("/p/") {
        Some((server, name)) if !name.is_empty() && !name.contains('/') => server,
        _ => base.as_str(),
    };
    let configured_dir = hermes_db.and_then(Path::parent);
    let profiles = root.map(discover_profiles).unwrap_or_default();
    let is_configured = |p: &HermesProfile| match configured_dir {
        Some(dir) => same_dir(dir, &p.dir),
        None => {
            !hermes_key.is_empty()
                && parse_env_file(&p.dir.join(".env"))
                    .get("API_SERVER_KEY")
                    .is_some_and(|k| k == hermes_key)
        }
    };
    let configured = profiles.iter().find(|p| is_configured(p)).cloned();
    let mut out = vec![AgentRoute {
        info: AgentInfo {
            id: configured
                .as_ref()
                .map_or_else(|| "default".to_string(), |p| p.name.clone()),
            description: configured
                .as_ref()
                .map(|p| profile_description(&p.dir))
                .unwrap_or_default(),
            is_default: true,
            workspace_tools: configured.as_ref().is_none_or(|p| has_ciel_tools(&p.dir)),
            status: if hermes_key.is_empty() {
                AgentStatus::NoKey
            } else {
                AgentStatus::Offline
            },
        },
        base: base.clone(),
        key: hermes_key.to_string(),
        db: hermes_db.map(Path::to_path_buf),
    }];
    for p in profiles {
        if out[0].info.id == p.name {
            continue;
        }
        let key = parse_env_file(&p.dir.join(".env"))
            .remove("API_SERVER_KEY")
            .unwrap_or_default();
        let db = p.dir.join("state.db");
        out.push(AgentRoute {
            info: AgentInfo {
                id: p.name.clone(),
                description: profile_description(&p.dir),
                is_default: false,
                workspace_tools: has_ciel_tools(&p.dir),
                status: if key.is_empty() {
                    AgentStatus::NoKey
                } else {
                    AgentStatus::Offline
                },
            },
            base: format!("{server}/p/{}", p.name),
            key,
            db: db.is_file().then_some(db),
        });
    }
    out
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Whether a URL points at this machine.
pub fn is_loopback(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.host_str().is_some_and(|h| {
            h == "localhost"
                || h.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
    })
}

/// Asks Hermes whether it serves this agent with this key.
pub async fn probe(http: &reqwest::Client, route: &AgentRoute) -> AgentStatus {
    if route.key.is_empty() {
        return AgentStatus::NoKey;
    }
    let sent = http
        .get(format!("{}/v1/models", route.base))
        .bearer_auth(&route.key)
        .timeout(Duration::from_secs(5))
        .send()
        .await;
    match sent.map(|r| r.status().as_u16()) {
        Ok(200..=299) => AgentStatus::Ready,
        Ok(401 | 403) => AgentStatus::KeyRefused,
        Ok(404) => AgentStatus::NotServed,
        _ => AgentStatus::Offline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ciel init` writes a URL that already names the profile.
    #[test]
    fn other_agents_are_not_nested_under_the_configured_profile() {
        let home = home();
        let all = routes(
            Some(&home),
            "http://127.0.0.1:8642/p/coder/v1/chat/completions",
            "coder-key",
            None,
        );
        assert_eq!(all[0].info.id, "coder");
        assert_eq!(all[0].base, "http://127.0.0.1:8642/p/coder");
        let default = all.iter().find(|a| a.info.id == "default").unwrap();
        assert_eq!(default.base, "http://127.0.0.1:8642/p/default");
        std::fs::remove_dir_all(home).ok();
    }

    fn home() -> PathBuf {
        let home = std::env::temp_dir().join(format!("ciel-agents-{}", uuid::Uuid::new_v4()));
        for (name, env, extra) in [
            ("", "API_SERVER_KEY=root-key\n", ""),
            (
                "profiles/coder",
                "export API_SERVER_KEY=\"coder-key\"\n",
                "mcp_servers:\n  files:\n    command: /usr/bin/ciel\n",
            ),
            ("profiles/writer", "", "# ciel\nmcp_servers: {}\n"),
            ("profiles/.deleted", "", ""),
        ] {
            let dir = home.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.yaml"), extra).unwrap();
            std::fs::write(dir.join(".env"), env).unwrap();
            std::fs::write(dir.join("state.db"), "").unwrap();
        }
        std::fs::write(
            home.join("profiles/coder/profile.yaml"),
            "description: 'Writes code: it''s\n  the one'\nother: 1\n",
        )
        .unwrap();
        home
    }

    #[test]
    fn profiles_become_agents_with_their_own_key() {
        let home = home();
        let db = home.join("state.db");
        let url = "http://h:1/v1/chat/completions";
        let r = routes(Some(&home), url, "root-key", Some(&db));
        let ids: Vec<_> = r.iter().map(|a| a.info.id.as_str()).collect();
        assert_eq!(ids, ["default", "coder", "writer"]);
        assert_eq!(r[0].base, "http://h:1");
        assert!(r[0].info.is_default);
        assert_eq!(r[1].base, "http://h:1/p/coder");
        assert_eq!(r[1].key, "coder-key");
        assert_eq!(r[1].info.description, "Writes code: it's the one");
        assert!(r[1].info.workspace_tools);
        assert_eq!(r[2].info.status, AgentStatus::NoKey);
        assert!(!r[2].info.workspace_tools);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn configured_profile_is_the_default_agent() {
        let home = home();
        let db = home.join("profiles/coder/state.db");
        let r = routes(Some(&home), "http://h:1", "coder-key", Some(&db));
        assert_eq!(r[0].info.id, "coder");
        assert_eq!(r[0].base, "http://h:1");
        assert_eq!(r.iter().filter(|a| a.info.id == "coder").count(), 1);
        // Without a state.db path, the key tells which profile the hub was set up with.
        let r = routes(Some(&home), "http://h:1", "coder-key", None);
        assert_eq!(r[0].info.id, "coder");
        assert_eq!(root_of(&home.join("profiles/coder")), home);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn no_installation_still_gives_the_configured_agent() {
        let r = routes(None, "http://h:1", "k", None);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].info.id, "default");
    }
}
