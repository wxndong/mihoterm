//! Add one private dialer to the derived runtime YAML. The original profile
//! remains usable by an unmodified Mihomo installation.
use super::{
    Error, Settings,
    config::{ADAPTER, TRANSPORT, sequence},
    pool,
};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use yaml_serde::{Mapping, Value};

pub(super) struct Endpoint {
    pub port: u16,
    pub password: SecretString,
}

pub(super) fn as_yaml(value: serde_json::Value) -> Result<Value, Error> {
    yaml_serde::to_value(value).map_err(|_| Error::ConfigurationSerialization)
}

fn user_entries(doc: &Value) -> impl Iterator<Item = &Value> {
    sequence(doc, "proxies")
        .iter()
        .chain(sequence(doc, "proxy-groups"))
}

/// Reserve names before editing any state. A provider or user selector with
/// a matching name must never silently acquire a route to the private adapter.
pub(super) fn validate(doc: &Value) -> Result<(), Error> {
    let reserved = |name: &Value| {
        matches!(name.as_str(), Some(TRANSPORT | ADAPTER))
            || name.as_str().is_some_and(|s| s.starts_with(pool::PREFIX))
    };
    let conflict = user_entries(doc).any(|entry| {
        reserved(&entry["name"])
            || reserved(&entry["dialer-proxy"])
            || sequence(entry, "use").iter().any(reserved)
            || sequence(entry, "proxies").iter().any(reserved)
    }) || doc["proxy-providers"]
        .as_mapping()
        .is_some_and(|p| p.keys().any(reserved));
    if conflict {
        return Err(Error::PeerConflict);
    }
    Ok(())
}

// Mihomo's implicit GLOBAL includes even hidden groups. Preserve its candidate
// order before adding the transport. Leave an explicit GLOBAL alone.
fn implicit_global(doc: &Value) -> Option<Vec<Value>> {
    let mut members = vec!["DIRECT".into(), "REJECT".into()];
    for entry in user_entries(doc) {
        let Some(name) = entry["name"].as_str() else {
            continue;
        };
        if name == "GLOBAL" {
            return None;
        }
        if !matches!(entry["type"].as_str(), Some("pass" | "pass-rule")) {
            members.push(name.into());
        }
    }
    Some(members)
}

impl Endpoint {
    pub fn apply(&self, settings: &Settings, bytes: Vec<u8>) -> Result<Vec<u8>, Error> {
        let mut doc: Value = yaml_serde::from_slice(&bytes).map_err(|_| Error::InvalidProfile)?;
        validate(&doc)?;
        let targets = settings.targets(&doc);
        if targets.is_empty() {
            return Ok(bytes);
        }
        let global = implicit_global(&doc);
        // A filtered include-all list is evaluated by the core against static
        // leaves only. Keep that representation when the filter is opaque.
        let dynamic = |g: &Value| {
            g["include-all"].as_bool() == Some(true)
                || g["include-all-proxies"].as_bool() == Some(true)
        };
        let compatible = !sequence(&doc, "proxy-groups").iter().any(|g| {
            dynamic(g)
                && ["filter", "exclude-type"]
                    .iter()
                    .any(|k| g[*k].as_str().is_some_and(|s| !s.is_empty()))
        });
        let mut ordered: Vec<_> = sequence(&doc, "proxies")
            .iter()
            .filter_map(|n| n["name"].as_str().map(str::to_owned))
            .collect();
        ordered.sort_unstable();
        let mut pooled = Vec::new();
        let root = doc.as_mapping_mut().ok_or(Error::InvalidProfile)?;
        let nodes = root
            .get_mut("proxies")
            .and_then(Value::as_sequence_mut)
            .ok_or(Error::InvalidProfile)?;
        nodes.retain_mut(|node| {
            if !node["name"].as_str().is_some_and(|n| targets.contains(n)) {
                return true;
            }
            if node["type"].as_str() == Some("anytls") {
                if compatible && node["disable-reuse"].as_bool() != Some(true) {
                    pooled.push(node.clone());
                    return false;
                }
                node["disable-reuse"] = true.into();
            }
            node["dialer-proxy"] = TRANSPORT.into();
            true
        });
        let providers = self.add_provider(root)?;
        add_selector(root, providers, global)?;
        if !pooled.is_empty() {
            let groups = root
                .get_mut("proxy-groups")
                .and_then(Value::as_sequence_mut)
                .ok_or(Error::InvalidProfile)?;
            for g in groups.iter_mut().filter(|g| dynamic(g)) {
                let mut names = sequence(g, "proxies").to_vec();
                names.extend(ordered.iter().cloned().map(Value::from));
                g["proxies"] = Value::Sequence(names);
                g["include-all-proxies"] = false.into();
            }
            pool::install(root, self, pooled)?;
        }
        yaml_serde::to_string(&doc)
            .map(String::into_bytes)
            .map_err(|_| Error::ConfigurationSerialization)
    }

    /// Hiding the adapter inside a private inline provider keeps it out of
    /// ordinary include-all-proxies groups.
    fn add_provider(&self, root: &mut Mapping) -> Result<Vec<Value>, Error> {
        let providers = root
            .entry("proxy-providers".into())
            .or_insert_with(|| Value::Mapping(Mapping::new()))
            .as_mapping_mut()
            .ok_or(Error::InvalidProfile)?;
        let mut names: Vec<_> = providers
            .keys()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        names.sort_unstable();
        let outbound = json!({
            "name": ADAPTER,
            "type": "socks5",
            "server": "127.0.0.1",
            "port": self.port,
            "username": "peer",
            "password": self.password.expose_secret(),
            "udp": false
        });
        providers.insert(
            ADAPTER.into(),
            as_yaml(json!({"type":"inline", "payload":[outbound]}))?,
        );
        Ok(names.into_iter().map(Value::from).collect())
    }
}

fn add_selector(
    root: &mut Mapping,
    original: Vec<Value>,
    global: Option<Vec<Value>>,
) -> Result<(), Error> {
    let groups = root
        .entry("proxy-groups".into())
        .or_insert_with(|| Value::Sequence(Vec::new()))
        .as_sequence_mut()
        .ok_or(Error::InvalidProfile)?;
    for group in &mut *groups {
        let all = group["include-all"].as_bool() == Some(true);
        if all || group["include-all-providers"].as_bool() == Some(true) {
            if all {
                group["include-all-proxies"] = true.into();
            }
            group["include-all"] = false.into();
            group["include-all-providers"] = false.into();
            group["use"] = Value::Sequence(original.clone());
        }
    }
    if let Some(members) = global {
        groups.push(as_yaml(
            json!({"name":"GLOBAL","type":"select","proxies":members}),
        )?);
    }
    groups.push(as_yaml(
        json!({"name":TRANSPORT,"type":"select","hidden":true,"use":[ADAPTER]}),
    )?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::config::lookup;
    use super::*;
    use std::collections::BTreeSet;

    fn options() -> Settings {
        Settings::new("work".into(), vec![])
    }

    fn apply(policy: &Settings, value: &Value) -> Result<Value, Error> {
        let raw = yaml_serde::to_string(value).unwrap().into_bytes();
        let projected = Endpoint {
            port: 18080,
            password: "temporary".to_string().into(),
        }
        .apply(policy, raw)?;
        Ok(yaml_serde::from_slice(&projected).unwrap())
    }

    fn sample() -> Value {
        yaml_serde::from_str(
            r#"
proxies:
  - {name: Edge, type: anytls, server: e.test, port: 443, udp: true}
  - {name: Backup, type: http, server: b.test, port: 443}
  - {name: Restricted, type: ss, server: a.test, port: 443, dialer-proxy: Backup}
  - {name: Quic, type: hysteria2, server: h.test, port: 443}
  - {name: Bound, type: trojan, server: t.test, port: 443, interface-name: en3}
  - {name: Datagram, type: socks5, server: udp.test, port: 123, udp: true}
proxy-groups:
  - {name: Primary, type: select, proxies: [Edge, DIRECT, Quic, Restricted]}
  - {name: Nested, type: select, proxies: [Primary, REJECT]}
  - {name: Dynamic, type: select, include-all: true}
proxy-providers:
  Ext: {type: inline, payload: []}
rules: [ 'DOMAIN,example.test,DIRECT', 'MATCH,Nested' ]
"#,
        )
        .unwrap()
    }

    #[test]
    fn default_covers_only_supported_tcp_nodes() {
        let mut doc = sample();
        assert_eq!(
            options().targets(&doc),
            BTreeSet::from(["Backup".into(), "Edge".into()])
        );
        doc["proxies"][1]["username"] = "user".into();
        assert_eq!(options().targets(&doc).len(), 1);
        doc["proxies"][1]["tls"] = true.into();
        assert_eq!(options().targets(&doc).len(), 2);
        doc["routing-mark"] = 9.into();
        assert!(options().targets(&doc).is_empty());
    }

    #[test]
    fn node_scope_keeps_rules_group_order_and_original_names() {
        let base = sample();
        let mut opts = options();
        opts.nodes.insert("Edge".into());
        let projected = apply(&opts, &base).unwrap();
        assert_eq!(base["rules"], projected["rules"]);
        assert_eq!(base["proxy-groups"][0], projected["proxy-groups"][0]);
        assert_eq!(base["proxy-groups"][1], projected["proxy-groups"][1]);
        let ids = pool::pair(&projected, "Edge").unwrap();
        let provider = pool::provider("Edge");
        for (i, path) in [pool::HOME, pool::DESK].iter().enumerate() {
            let mut leaf = projected["proxy-providers"][provider.as_str()]["payload"][i].clone();
            assert_eq!(leaf["dialer-proxy"], *path);
            assert_eq!(leaf["name"].as_str(), Some(ids[i].as_str()));
            for (key, value) in [
                ("idle-session-timeout", 45),
                ("idle-session-check-interval", 8),
                ("min-idle-session", 0),
            ] {
                assert_eq!(leaf[key], value);
                leaf.as_mapping_mut().unwrap().remove(key);
            }
            leaf["name"] = "Edge".into();
            leaf.as_mapping_mut().unwrap().remove("dialer-proxy");
            assert_eq!(leaf, base["proxies"][0]);
        }
        assert_eq!(
            sequence(&projected, "proxies"),
            &sequence(&base, "proxies")[1..]
        );
        let groups = sequence(&projected, "proxy-groups");
        assert_eq!(groups[2]["use"][0], "Ext");
        assert_eq!(groups[2]["include-all-proxies"], false);
        assert!(sequence(&groups[2], "proxies").iter().any(|v| v == "Edge"));
        assert_eq!(groups[3]["name"], "GLOBAL");
        assert!(
            !sequence(&groups[3], "proxies")
                .iter()
                .any(|v| v == TRANSPORT || v == ADAPTER)
        );
        assert_eq!(groups[4]["hidden"], true);
        assert_eq!(groups[4]["use"][0], ADAPTER);
    }

    #[test]
    fn respect_explicit_opt_out_and_filtered_dynamic_membership() {
        for explicit in [true, false] {
            let mut base = sample();
            if explicit {
                base["proxies"][0]["disable-reuse"] = true.into();
            } else {
                base["proxy-groups"][2]["filter"] = "^Ed".into();
            }
            let projected = apply(&options(), &base).unwrap();
            assert_eq!(projected["proxies"][0]["disable-reuse"], true);
            assert!(pool::pair(&projected, "Edge").is_none());
        }
    }

    #[test]
    fn each_leaf_owns_two_instances_even_for_shared_addresses() {
        let mut base = sample();
        let mut second = base["proxies"][0].clone();
        second["name"] = "Other".into();
        base["proxies"][1] = second;
        let projected = apply(&options(), &base).unwrap();
        let first = pool::pair(&projected, "Edge").unwrap();
        let other = pool::pair(&projected, "Other").unwrap();
        assert_ne!(first, other);
        assert_ne!(first[0], first[1]);
        base["proxies"][1]["name"] = pool::HOME.into();
        assert!(matches!(apply(&options(), &base), Err(Error::PeerConflict)));
    }

    #[test]
    fn missing_scope_never_widens_and_reserved_names_fail_closed() {
        let mut opts = options();
        opts.nodes.insert("removed".into());
        let mut doc = sample();
        assert_eq!(apply(&opts, &doc).unwrap(), doc);
        doc["proxy-groups"][0]["name"] = TRANSPORT.into();
        assert!(matches!(apply(&options(), &doc), Err(Error::PeerConflict)));
        let mut doc = sample();
        doc["proxies"][2]["dialer-proxy"] = TRANSPORT.into();
        assert!(matches!(apply(&options(), &doc), Err(Error::PeerConflict)));
    }

    #[test]
    fn exact_dns_alias_is_respected_and_independent_split_dns_is_never_replaced() {
        let mut doc: Value = yaml_serde::from_str(
            r#"
hosts: {first.test: second.test, second.test: last.test}
dns:
  enable: true
  listen: '127.0.0.1:53535'
  proxy-server-nameserver: ['udp://127.0.0.1:53535']
  nameserver: ['https://resolver.test/dns-query']
"#,
        )
        .unwrap();
        assert_eq!(lookup(&doc, "first.test").as_deref(), Some("last.test"));
        doc["hosts"]["last.test"] = "first.test".into();
        assert!(lookup(&doc, "first.test").is_none());
        doc["dns"]["proxy-server-nameserver"][0] = "tls://resolver2.test".into();
        assert!(lookup(&doc, "other.test").is_none());
        assert_eq!(lookup(&doc, "192.0.2.1").as_deref(), Some("192.0.2.1"));
    }

    #[test]
    fn no_duplicate_global_or_chain_on_reload() {
        let mut doc = sample();
        doc["proxy-groups"][2]["name"] = "GLOBAL".into();
        let projected = apply(&options(), &doc).unwrap();
        assert_eq!(
            sequence(&projected, "proxy-groups")
                .iter()
                .filter(|g| g["name"] == "GLOBAL")
                .count(),
            1
        );
        assert!(apply(&options(), &projected).is_err());
    }
}
