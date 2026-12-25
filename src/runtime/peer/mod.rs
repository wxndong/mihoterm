//! A peer changes how a server reaches a subscribed node, never the exit node.
//! The companion receives the upstream hostname or IP and the node protocol's bytes.
//! It does not receive the subscription or act as the application's proxy.
pub(crate) mod activity;
mod config;
mod enrollment;
mod guard;
mod link;
pub(crate) mod pool;
mod progress;
mod projection;
mod recovery;
mod supervisor;
mod transport;

use super::{RuntimeError as Error, process::read_private_profile};
use crate::mihomo::ApiClient;
use config::ADAPTER;
pub use config::{Preference, Settings, TRANSPORT};
pub use enrollment::inspect;
pub(super) use enrollment::wait_for_endpoint;
pub use guard::IdleGuard;
pub use link::{attach, socket_dir};
use projection::Endpoint;
use secrecy::SecretString;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
pub(super) use supervisor::Bridge;

const KEY_FILE: &str = "peer-endpoint.json";
const PATH_FILE: &str = "peer-path.json";

/// A rolling upgrade can stage a private directory alongside a legacy
/// transport. The old owner keeps its listener, lock and SSH lease until
/// its streams finish. The managed session and runtime.yaml remain shared.
pub(super) fn workspace(root: &Path) -> Result<PathBuf, Error> {
    // Upgrade slots isolate each new watcher from leases that are draining.
    for slot in ["peer-recovery.d", "peer-pools.d", "peer-v2.d", "peer.d"] {
        let path = root.join(slot);
        match fs::symlink_metadata(&path) {
            Ok(m)
                if m.is_dir()
                    && m.mode() & 0o077 == 0
                    && m.uid() == rustix::process::geteuid().as_raw() =>
            {
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => return Err(Error::PeerDirectory),
        }
    }
    Ok(root.to_owned())
}

/// The observed first hop. A fallback keeps the user's desktop preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkPath {
    #[default]
    Starting,
    Server,
    Desktop,
    Fallback,
}

impl std::fmt::Display for NetworkPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Starting => "starting",
            Self::Server => "server",
            Self::Desktop => "desktop",
            Self::Fallback => "server (fallback)",
        })
    }
}

/// Require a managed session with its private endpoint and the exact generated
/// group. Never hide a user selector just because the name happens to match.
#[must_use]
pub fn selection(
    client: &ApiClient,
    proxies: &crate::mihomo::ProxiesResponse,
) -> Option<NetworkPath> {
    let dir = workspace(client.managed_runtime()?).ok()?;
    let group = proxies.proxies.get(TRANSPORT)?;
    if group.all != [ADAPTER] || !dir.join(KEY_FILE).is_file() {
        return None;
    }
    Some(
        fs::read(dir.join(PATH_FILE))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default(),
    )
}

// A profile reload can run in a different process. Reuse the supervisor's
// private endpoint instead of allocating a new listener or editing the source.
pub(super) fn project(
    state: &Path,
    runtime: &Path,
    profile: &str,
    bytes: Vec<u8>,
) -> Result<Vec<u8>, Error> {
    let Some(settings) = Settings::load(state)?.filter(|s| s.profile == profile) else {
        return Ok(bytes);
    };
    load_endpoint(runtime)?.apply(&settings, bytes)
}

fn load_endpoint(runtime: &Path) -> Result<Endpoint, Error> {
    let encoded = read_private_profile(&workspace(runtime)?.join(KEY_FILE))?;
    let (port, password): (u16, String) =
        serde_json::from_slice(&encoded).map_err(|_| Error::PeerSettings)?;
    if port == 0 || password.is_empty() {
        return Err(Error::PeerSettings);
    }
    Ok(Endpoint {
        port,
        password: SecretString::from(password),
    })
}

fn check_capture(state: &Path) -> Result<(), Error> {
    if super::tun::TunSettings::load(state)?.enabled {
        return Err(Error::PeerTun);
    }
    Ok(())
}

pub(super) fn set_guard(
    root: &Path,
    session: Option<(&str, &Path)>,
    guard: Option<IdleGuard>,
) -> Result<(), Error> {
    let mut settings = Settings::load(root)?.ok_or(Error::PeerUnavailable)?;
    if guard.is_some()
        && !session.is_some_and(|(profile, dir)| {
            profile == settings.profile
                && workspace(dir).is_ok_and(|dir| dir.join(activity::FILE).is_file())
        })
    {
        return Err(Error::PeerGuardUnavailable);
    }
    settings.guard = guard;
    settings.save(root)
}

pub(super) fn select(root: &Path, preference: Preference) -> Result<(), Error> {
    let Some(mut settings) = Settings::load(root)? else {
        return match preference {
            Preference::Server => Ok(()),
            Preference::Peer => Err(Error::PeerUnavailable),
        };
    };
    settings.preference = preference;
    settings.save(root)
}

pub(super) fn toggle(root: &Path, profile: &str) -> Result<Preference, Error> {
    let mut settings = Settings::load(root)?
        .filter(|s| s.profile == profile)
        .ok_or(Error::PeerUnavailable)?;
    settings.preference = match settings.preference {
        Preference::Server => Preference::Peer,
        Preference::Peer => Preference::Server,
    };
    settings.save(root)?;
    Ok(settings.preference)
}

pub(super) fn configure(
    root: &Path,
    enrollment: Option<(&Settings, &Path)>,
) -> Result<usize, Error> {
    let Some((settings, profile)) = enrollment else {
        Settings::clear(root)?;
        return Ok(0);
    };
    check_capture(root)?;
    link::private_directory(root)?;
    let (targets, _) = plan(settings, profile)?;
    settings.save(root)?;
    Ok(targets.len())
}

fn plan(
    settings: &Settings,
    profile: &Path,
) -> Result<(BTreeSet<String>, yaml_serde::Value), Error> {
    plan_bytes(settings, &read_private_profile(profile)?)
}

fn plan_bytes(
    settings: &Settings,
    bytes: &[u8],
) -> Result<(BTreeSet<String>, yaml_serde::Value), Error> {
    settings.validate()?;
    let doc: yaml_serde::Value =
        yaml_serde::from_slice(bytes).map_err(|_| Error::InvalidProfile)?;
    let targets = settings.targets(&doc);
    if targets.is_empty() || settings.nodes.iter().any(|node| !targets.contains(node)) {
        return Err(Error::PeerSettings);
    }
    projection::validate(&doc)?;
    Ok((targets, doc))
}

/// Show every static reference, including transitive parents, since sharing
/// belongs to the leaf and therefore follows it across policy groups.
pub fn preview(settings: &Settings, profile: &Path) -> Result<String, Error> {
    let (targets, doc) = plan(settings, profile)?;
    let mut parents = BTreeMap::<&str, Vec<&str>>::new();
    let mut automatic = BTreeSet::new();
    for group in config::sequence(&doc, "proxy-groups") {
        let Some(name) = group["name"].as_str() else {
            continue;
        };
        if name.chars().any(char::is_control) {
            continue;
        }
        if group["include-all"].as_bool() == Some(true)
            || group["include-all-proxies"].as_bool() == Some(true)
        {
            automatic.insert(name);
        }
        for item in config::sequence(group, "proxies")
            .iter()
            .filter_map(yaml_serde::Value::as_str)
        {
            parents.entry(item).or_default().push(name);
        }
    }
    let mut lines = vec![format!(
        "Eligible nodes ({}) | sharing follows each node across all groups, including GLOBAL",
        targets.len()
    )];
    for node in targets {
        let mut seen = BTreeSet::new();
        let mut queue = vec![node.as_str()];
        while let Some(item) = queue.pop() {
            for &g in parents.get(item).into_iter().flatten() {
                if seen.insert(g) {
                    queue.push(g);
                }
            }
        }
        let groups = seen.into_iter().collect::<Vec<_>>().join(", ");
        lines.push(if groups.is_empty() {
            node
        } else {
            format!("{node} | {groups}")
        });
    }
    if !automatic.is_empty() {
        lines.push(format!(
            "May also match dynamic groups | {}",
            automatic.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    lines.push(
        "Only static nodes are eligible. Downloads using them also use the desktop. No changes made.".to_owned(),
    );
    Ok(lines.join("\n"))
}

pub async fn report(
    state: &Path,
    session: Option<&super::ManagedSession>,
) -> Result<String, Error> {
    let Some(settings) = Settings::load(state)? else {
        return Ok("Network lending disabled".into());
    };
    let Some(session) = session else {
        return Ok(format!(
            "Network enrolled | {} | managed proxy stopped",
            settings.profile
        ));
    };
    if settings.profile != session.profile() {
        return Ok(format!(
            "Network inactive | configured for {}",
            settings.profile
        ));
    }
    let client = session.api_client(Duration::from_secs(2))?;
    let proxies = client
        .proxies()
        .await
        .map_err(|_| Error::ControllerUnavailable)?;
    let status = selection(&client, &proxies)
        .map_or_else(|| "no eligible nodes".to_owned(), |p| p.to_string());
    let link = if link::alive(&workspace(state)?.join("peer.sock")).await {
        "ready"
    } else {
        "offline"
    };
    let scope = if settings.nodes.is_empty() {
        "all eligible nodes".to_owned()
    } else {
        format!("{} selected", settings.nodes.len())
    };
    let preference = if settings.preference == Preference::Server {
        "server"
    } else {
        "desktop"
    };
    let mut message = format!(
        "Network | {} | prefer {preference} | link {link} | new upstream connections via {status} | {scope}",
        settings.profile
    );
    if let Some(dir) = client.managed_runtime().and_then(|r| workspace(r).ok())
        && let Ok(bytes) = read_private_profile(&dir.join("peer-health.json"))
        && let Ok(last) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let (Some(node), Some(ok), Some(ts)) = (
            last["node"].as_str(),
            last["ok"].as_bool(),
            last["unix"].as_u64(),
        )
    {
        let age = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .saturating_sub(ts);
        message.push_str(&format!(
            " | last desktop HTTPS {node}: {} ({age}s ago)",
            if ok { "ok" } else { "failed" }
        ));
        if let (Some(d), Some(s), Some(ms)) = (
            last["desktop"].as_u64(),
            last["server"].as_u64(),
            last["elapsed_ms"].as_u64(),
        ) {
            message.push_str(&format!(" | HTTPS desktop {d}/2 server {s}/2 in {ms}ms"));
        }
    }
    if let Some(guard) = settings.guard {
        message.push_str(&format!(
            " | idle guard: {} → {} ({}s)",
            guard.process, guard.host, guard.idle_seconds
        ));
    }
    Ok(message)
}
