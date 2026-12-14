//! Profile enrollment, compatibility checks and provider-side name resolution.
use super::super::{RuntimeError as Error, session::replace_private};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, net::IpAddr, os::unix::fs::MetadataExt, path::Path};
use yaml_serde::Value;

pub const TRANSPORT: &str = "MihoTerm.Transport";
pub(super) const ADAPTER: &str = "MihoTerm.Adapter";
const FILE: &str = "peer.json";
const MAX_SETTINGS_SIZE: usize = 64 * 1024;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preference {
    Server,
    Peer,
}

impl Preference {
    pub fn description(self) -> &'static str {
        match self {
            Self::Server => "服务器网络 · Server network",
            Self::Peer => "借用电脑网络 · Automatic server fallback",
        }
    }
}

/// An empty node set opts in to every compatible leaf on this profile.
/// Names bind to the subscription, never to an application or a hostname.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub(super) profile: String,
    pub(super) nodes: BTreeSet<String>,
    pub(super) preference: Preference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) guard: Option<super::IdleGuard>,
}

impl Settings {
    pub fn new(profile: String, nodes: Vec<String>) -> Self {
        Self {
            profile,
            nodes: nodes.into_iter().collect(),
            preference: Preference::Peer,
            guard: None,
        }
    }

    pub(super) fn validate(&self) -> Result<(), Error> {
        if let Some(guard) = &self.guard {
            guard.validate()?;
        }
        crate::profile::validate_id(&self.profile).map_err(|_| Error::PeerSettings)?;
        if self
            .nodes
            .iter()
            .any(|s| s.trim().is_empty() || s.len() > 256 || s.chars().any(char::is_control))
        {
            return Err(Error::PeerSettings);
        }
        Ok(())
    }

    pub fn load(root: &Path) -> Result<Option<Self>, Error> {
        let path = super::workspace(root)?.join(FILE);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Error::PeerSettings),
        };
        if !metadata.is_file()
            || metadata.mode() & 0o077 != 0
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.len() > MAX_SETTINGS_SIZE as u64
        {
            return Err(Error::PeerSettings);
        }
        let settings: Self =
            serde_json::from_slice(&fs::read(path).map_err(|_| Error::PeerSettings)?)
                .map_err(|_| Error::PeerSettings)?;
        settings.validate()?;
        Ok(Some(settings))
    }

    pub(super) fn save(&self, root: &Path) -> Result<(), Error> {
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|_| Error::PeerSettings)?;
        if bytes.len() > MAX_SETTINGS_SIZE {
            return Err(Error::PeerSettings);
        }
        replace_private(&super::workspace(root)?.join(FILE), &bytes)
    }

    pub(super) fn clear(root: &Path) -> Result<(), Error> {
        match fs::remove_file(super::workspace(root)?.join(FILE)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Error::PersistentState),
        }
    }

    pub(super) fn targets(&self, root: &Value) -> BTreeSet<String> {
        sequence(root, "proxies")
            .iter()
            .filter_map(|node| {
                let name = node["name"].as_str()?;
                ((self.nodes.is_empty() || self.nodes.contains(name)) && supported(root, node))
                    .then(|| name.to_owned())
            })
            .collect()
    }
}

pub(super) fn sequence<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_sequence)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The controller's /dns/query API bypasses listener middleware. Resolve
/// exact hosts mappings on the server before querying the provider's DNS.
/// Preserve independent split-DNS configurations by leaving them native.
pub(super) fn lookup(root: &Value, host: &str) -> Option<String> {
    if host.parse::<IpAddr>().is_ok() {
        return Some(host.to_owned());
    }
    let dns = &root["dns"];
    let managed = dns["enable"].as_bool() == Some(true);
    let local = managed && super::super::dns::node_dns_is_local(dns);
    let mut name = host;
    let mut seen = BTreeSet::new();
    while let Some(mapping) = root["hosts"].get(name) {
        if !seen.insert(name) || seen.len() > 16 {
            return None;
        }
        let mapped = mapping
            .as_str()
            .or_else(|| mapping.as_sequence()?.first()?.as_str())?;
        if mapped.parse::<IpAddr>().is_ok() {
            return Some(mapped.to_owned());
        }
        if !local || dns["use-hosts"].as_bool() == Some(false) {
            return None;
        }
        name = mapped;
    }
    if managed
        && (dns["proxy-server-nameserver-policy"]
            .as_mapping()
            .is_some_and(|m| !m.is_empty())
            || (!local
                && !sequence(dns, "proxy-server-nameserver").is_empty()
                && dns["proxy-server-nameserver"] != dns["nameserver"]))
    {
        return None;
    }
    if name.is_empty() {
        return None;
    }
    Some(name.to_owned())
}

pub(super) fn supported(root: &Value, node: &Value) -> bool {
    let Some(host) = node["server"].as_str() else {
        return false;
    };
    eligible(node)
        && lookup(root, host).is_some()
        && root["interface-name"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
        && root["routing-mark"].as_i64().unwrap_or_default() == 0
        && node["smux"]["enabled"].as_bool() != Some(true)
        && node["name"]
            .as_str()
            .is_some_and(|n| !n.chars().any(char::is_control))
}

fn eligible(node: &Value) -> bool {
    // Only protocols whose entry connection is TCP. Never override a dialer,
    // network binding, fixed routing mark or an explicitly UDP-based transport.
    let plain_auth = matches!(node["type"].as_str(), Some("http" | "socks5"))
        && node["tls"].as_bool() != Some(true)
        && ["username", "password"]
            .iter()
            .any(|key| node[*key].as_str().is_some_and(|s| !s.is_empty()));
    !plain_auth
        && matches!(
            node["ip-version"].as_str(),
            None | Some("" | "dual" | "ipv4-prefer")
        )
        && (node["udp"].as_bool() != Some(true) || node["type"].as_str() == Some("anytls"))
        && matches!(
            node["type"].as_str(),
            Some("anytls" | "socks5" | "http" | "trojan" | "vmess" | "vless" | "ss")
        )
        && matches!(
            node["network"].as_str(),
            None | Some("" | "tcp" | "ws" | "grpc" | "h2" | "http")
        )
        && ["dialer-proxy", "interface-name", "routing-mark", "plugin"]
            .iter()
            .all(|k| node.get(*k).is_none())
        && node["server"].as_str().is_some_and(|s| !s.is_empty())
        && node["port"]
            .as_u64()
            .is_some_and(|p| (1..=65535).contains(&p))
}
