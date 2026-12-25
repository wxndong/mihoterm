//! Native AnyTLS clients own their idle sessions. Each enrolled leaf gets
//! two clients and a private selector. Changing it never closes a stream.
use super::{
    ApiClient, Error, NetworkPath,
    config::sequence,
    projection::{Endpoint, as_yaml},
};
use crate::mihomo::{ProxiesResponse, ProxyInfo};
use secrecy::ExposeSecret;
use serde_json::json;
use yaml_serde::{Mapping, Value};

const IDLE: u64 = 45;
const SWEEP: u64 = 8;
pub(super) const DRAIN: std::time::Duration = std::time::Duration::from_secs(IDLE + SWEEP + 5);

pub(crate) const PREFIX: &str = "MihoTerm.Pool.";
pub(super) const HOME: &str = "MihoTerm.Pool.Home";
pub(super) const DESK: &str = "MihoTerm.Pool.Desk";

pub(super) fn provider(name: &str) -> String {
    format!("{PREFIX}{}", crate::state::profile_digest(name.as_bytes()))
}

pub(super) fn members(name: &str) -> [String; 2] {
    let key = provider(name);
    [format!("{key}.Server"), format!("{key}.Desktop")]
}

pub(super) fn pair(root: &Value, name: &str) -> Option<[String; 2]> {
    let names = members(name);
    let payload = sequence(&root["proxy-providers"][provider(name).as_str()], "payload");
    if payload.len() != 2
        || !payload
            .iter()
            .zip([HOME, DESK])
            .zip(&names)
            .all(|((node, path), id)| {
                node["type"].as_str() == Some("anytls")
                    && node["dialer-proxy"].as_str() == Some(path)
                    && node["name"].as_str() == Some(id.as_str())
            })
    {
        return None;
    }
    Some(names)
}

pub(super) fn install(root: &mut Mapping, peer: &Endpoint, nodes: Vec<Value>) -> Result<(), Error> {
    if nodes.is_empty() {
        return Ok(());
    }
    let mut selectors = Vec::new();
    let providers = root
        .get_mut("proxy-providers")
        .and_then(Value::as_mapping_mut)
        .ok_or(Error::InvalidProfile)?;
    for (path, user) in [(HOME, "home"), (DESK, "desk")] {
        let key = format!("{path}.Adapter");
        let dialer = json!({"type":"socks5","name":key,"server":"127.0.0.1","port":peer.port,
            "username":user,"password":peer.password.expose_secret(),"udp":false});
        providers.insert(
            key.clone().into(),
            as_yaml(json!({"type":"inline","payload":[dialer]}))?,
        );
        selectors.push(as_yaml(
            json!({"name":path,"type":"select","hidden":true,"use":[key]}),
        )?);
    }
    for node in nodes {
        let name = node["name"].as_str().ok_or(Error::InvalidProfile)?;
        let key = provider(name);
        let mut payload = Vec::new();
        for (id, path) in members(name).into_iter().zip([HOME, DESK]) {
            let mut leaf = node.clone();
            // Bound the native sweep so a quarantined pool can drain without
            // closing ongoing streams. Never pin a stale minimum idle count.
            leaf["idle-session-timeout"] = IDLE.into();
            leaf["idle-session-check-interval"] = SWEEP.into();
            leaf["min-idle-session"] = 0.into();
            leaf["name"] = id.into();
            leaf["dialer-proxy"] = path.into();
            payload.push(leaf);
        }
        providers.insert(
            key.clone().into(),
            as_yaml(json!({"type":"inline","payload":payload}))?,
        );
        selectors.push(as_yaml(
            json!({"name":name,"type":"select","hidden":true,"use":[key]}),
        )?);
    }
    root.get_mut("proxy-groups")
        .and_then(Value::as_sequence_mut)
        .ok_or(Error::InvalidProfile)?
        .extend(selectors);
    Ok(())
}

pub(crate) fn internal(name: &str, p: &ProxyInfo) -> bool {
    name.starts_with(PREFIX) || (p.all.len() == 2 && p.all == members(name))
}

pub(crate) fn normalize_chain(chain: &mut Vec<String>) {
    let [leaf, node, ..] = chain.as_slice() else {
        return;
    };
    if !leaf.starts_with(PREFIX) {
        return;
    }
    if (node == HOME || node == DESK) && leaf == &format!("{node}.Adapter") {
        *chain = vec![super::ADAPTER.to_string(), super::TRANSPORT.to_string()];
    } else if members(node).contains(leaf) {
        chain.remove(0);
    }
}

pub(crate) fn public_view(response: &mut ProxiesResponse) {
    if !response.proxies.contains_key(DESK) || !response.proxies.contains_key(HOME) {
        return;
    }
    response.proxies.retain(|name, info| {
        if name.starts_with(PREFIX) {
            return false;
        }
        if internal(name, info) {
            info.kind = "AnyTLS".into();
            info.now = None;
            info.all.clear();
        }
        true
    });
}

pub(super) async fn select(
    client: &ApiClient,
    plan: &super::supervisor::Plan,
    runtime: &std::path::Path,
) -> bool {
    if plan.routes.pools.is_empty() {
        return true;
    }
    let Ok(raw) = client.raw_proxies().await else {
        return false;
    };
    let index = usize::from(plan.path == NetworkPath::Desktop);
    for name in plan.routes.pools.iter() {
        let Some(info) = raw.proxies.get(name) else {
            return false;
        };
        let ids = members(name);
        if info.all != ids || !plan.is_current(runtime) {
            return false;
        }
        if info.now.as_ref() != Some(&ids[index])
            && client.select_proxy(name, &ids[index]).await.is_err()
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_normalization_requires_the_generated_node_pair() {
        let [home, desk] = members("Node β");
        for leaf in [home, desk] {
            let mut chain = vec![leaf.clone(), "Node β".into(), "Group".into()];
            normalize_chain(&mut chain);
            assert_eq!(chain, ["Node β", "Group"]);
            let mut other = vec![leaf, "User setting".into()];
            normalize_chain(&mut other);
            assert_eq!(other.len(), 2);
        }
    }
}
