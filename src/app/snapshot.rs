use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::runtime::peer::activity::{self, NodePaths};

use crate::mihomo::{
    ApiClient, ApiError, ConnectionMetadata, ConnectionsResponse, ProxiesResponse, RuntimeConfig,
    VersionInfo,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub version: String,
    pub upstream: Option<crate::runtime::peer::NetworkPath>,
    pub mode: String,
    pub groups: Vec<PolicyGroup>,
    pub connections: Vec<ConnectionRow>,
    pub traffic_rate: Option<TrafficRate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyGroup {
    pub name: String,
    pub kind: String,
    pub selected: Option<String>,
    pub proxies: Vec<ProxyRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyRow {
    pub name: String,
    pub kind: String,
    pub alive: Option<bool>,
    pub delay_ms: Option<u32>,
    /// Timestamp of the last probe, not of the controller snapshot.
    pub measured_at: Option<time::OffsetDateTime>,
}

impl ProxyRow {
    /// A probe result is evidence about a past request, never overall connectivity.
    #[must_use]
    pub fn probe_label(&self, now: time::OffsetDateTime) -> String {
        let Some(at) = self.measured_at else {
            return "未检测 / unknown".into();
        };
        let age = (now - at).whole_seconds();
        if age < 0 {
            return "时间异常 / unknown".into();
        }
        if age > 300 {
            return format!("检测已过期 / stale {}m", age / 60);
        }
        match (self.alive, self.delay_ms) {
            (Some(false), _) | (_, Some(0)) => format!("上次检测失败 / failed {age}s ago"),
            (Some(true), Some(delay)) => format!("上次检测 {delay} ms, {age}s ago"),
            _ => "未检测 / unknown".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionRow {
    pub id: String,
    pub host: String,
    pub network: String,
    pub chains: Vec<String>,
    pub rule: String,
    pub node_path: &'static str,
    pub rate: Option<TrafficRate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrafficRate {
    pub up_bytes_per_sec: u64,
    pub down_bytes_per_sec: u64,
}

impl Snapshot {
    fn from_api(
        version: VersionInfo,
        config: RuntimeConfig,
        proxies: ProxiesResponse,
        upstream: Option<crate::runtime::peer::NetworkPath>,
    ) -> Self {
        let groups = proxies
            .proxies
            .iter()
            .filter(|(name, proxy)| {
                proxy.is_group()
                    && (upstream.is_none() || name.as_str() != crate::runtime::peer::TRANSPORT)
            })
            .map(|(map_name, group)| {
                let name = if group.name.is_empty() {
                    map_name.clone()
                } else {
                    group.name.clone()
                };
                let members = group
                    .all
                    .iter()
                    .map(|member_name| {
                        let member = proxies.proxies.get(member_name);
                        ProxyRow {
                            name: member_name.clone(),
                            kind: member.map_or_else(String::new, |proxy| proxy.kind.clone()),
                            alive: member.and_then(|proxy| proxy.alive),
                            delay_ms: member.and_then(|proxy| proxy.latest_delay_ms()),
                            measured_at: member.and_then(|proxy| proxy.history.last()).and_then(
                                |sample| {
                                    time::OffsetDateTime::parse(
                                        &sample.time,
                                        &time::format_description::well_known::Rfc3339,
                                    )
                                    .ok()
                                },
                            ),
                        }
                    })
                    .collect();

                PolicyGroup {
                    name,
                    kind: group.kind.clone(),
                    selected: group.now.clone(),
                    proxies: members,
                }
            })
            .collect();

        Self {
            upstream,
            version: fallback_text(version.version, "unknown"),
            mode: fallback_text(config.mode.unwrap_or_default(), "unknown"),
            groups,
            connections: Vec::new(),
            traffic_rate: None,
        }
    }
}

fn fallback_text(value: String, fallback: &str) -> String {
    if value.trim().is_empty() {
        fallback.into()
    } else {
        value
    }
}

pub async fn fetch_snapshot(client: &ApiClient) -> Result<Snapshot, ApiError> {
    let (version, config, proxies) =
        tokio::join!(client.version(), client.configuration(), client.proxies());

    let proxies = proxies?;
    let upstream = crate::runtime::peer::selection(client, &proxies);
    Ok(Snapshot::from_api(version?, config?, proxies, upstream))
}

#[derive(Clone, Copy)]
struct Bytes {
    up: u64,
    down: u64,
}

impl Bytes {
    fn rate(self, next: Self, elapsed: Duration) -> Option<TrafficRate> {
        if elapsed.is_zero() || next.up < self.up || next.down < self.down {
            return None;
        }
        Some(TrafficRate {
            up_bytes_per_sec: rate_per_sec(self.up, next.up, elapsed),
            down_bytes_per_sec: rate_per_sec(self.down, next.down, elapsed),
        })
    }
}

pub(crate) struct TrafficSample {
    at: Instant,
    total: Bytes,
    rows: HashMap<String, (String, Bytes)>,
}

/// Keep one baseline per live ID. A missing snapshot breaks the sampling
/// interval, and a new connection has no rate until its second observation.
pub(crate) async fn enrich_with_connections(
    client: &ApiClient,
    mut snapshot: Snapshot,
    prev: &mut Option<TrafficSample>,
) -> Snapshot {
    match client.connections().await {
        Ok(response) => {
            let now = Instant::now();
            let paths = snapshot
                .upstream
                .map(|_| activity::read(client).unwrap_or_default());
            let (rows, sample) = connection_rows(response, paths.as_ref(), prev.as_ref(), now);
            snapshot.traffic_rate = prev
                .as_ref()
                .and_then(|p| p.total.rate(sample.total, now - p.at));
            snapshot.connections = rows;
            *prev = Some(sample);
        }
        Err(_) => *prev = None,
    }
    snapshot
}

fn connection_rows(
    response: ConnectionsResponse,
    paths: Option<&NodePaths>,
    previous: Option<&TrafficSample>,
    at: Instant,
) -> (Vec<ConnectionRow>, TrafficSample) {
    let mut sample = TrafficSample {
        at,
        total: Bytes {
            up: response.upload_total,
            down: response.download_total,
        },
        rows: HashMap::with_capacity(response.connections.len()),
    };
    let mut rows = Vec::with_capacity(response.connections.len());
    for conn in response.connections {
        if paths.is_some() && activity::is_transport(&conn) {
            continue;
        }
        let bytes = Bytes {
            up: conn.upload,
            down: conn.download,
        };
        let rate = previous.and_then(|prev| {
            let (start, counters) = prev.rows.get(&conn.id)?;
            if *start != conn.start {
                return None;
            }
            counters.rate(bytes, at - prev.at)
        });
        if !conn.id.is_empty() {
            sample.rows.insert(conn.id.clone(), (conn.start, bytes));
        }
        let node_path = match paths {
            Some(paths) if paths.is_empty() => "—",
            Some(paths) if conn.metadata.network == "tcp" => conn
                .chains
                .iter()
                .find_map(|node| paths.get(node))
                .map_or("Server", |paths| paths.label()),
            Some(_) => "Server",
            None => "—",
        };
        rows.push(ConnectionRow {
            id: conn.id,
            host: connection_host(&conn.metadata),
            network: conn.metadata.network,
            chains: conn.chains,
            rule: combined_rule(&conn.rule, &conn.rule_payload),
            node_path,
            rate,
        });
    }
    (rows, sample)
}

fn connection_host(metadata: &ConnectionMetadata) -> String {
    if !metadata.host.is_empty() {
        metadata.host.clone()
    } else if metadata.destination_ip.is_empty() {
        String::new()
    } else if metadata.destination_port.is_empty() {
        metadata.destination_ip.clone()
    } else {
        format!("{}:{}", metadata.destination_ip, metadata.destination_port)
    }
}

fn combined_rule(rule: &str, payload: &str) -> String {
    match (rule.is_empty(), payload.is_empty()) {
        (true, true) => String::new(),
        (true, false) => payload.to_owned(),
        (false, true) => rule.to_owned(),
        (false, false) => format!("{rule} {payload}"),
    }
}

/// Bytes per second represented by a monotonic counter moving from `prev_total`
/// to `now_total` over `elapsed`. Saturates to zero on counter resets and uses a
/// millisecond denominator so sub-second intervals are not silently dropped.
pub(super) fn rate_per_sec(prev_total: u64, now_total: u64, elapsed: Duration) -> u64 {
    let delta = u128::from(now_total.saturating_sub(prev_total));
    let millis = elapsed.as_millis().max(1);
    u64::try_from(delta * 1000 / millis).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::mihomo::{Connection, ConnectionMetadata, ConnectionsResponse};

    use super::{combined_rule, connection_host, connection_rows, rate_per_sec};

    #[test]
    fn old_failed_probe_cannot_masquerade_as_current_outage() {
        let now = time::OffsetDateTime::from_unix_timestamp(1_790_000_000).unwrap();
        let mut row = super::ProxyRow {
            name: "Research + AI".into(),
            kind: "Selector".into(),
            alive: Some(false),
            delay_ms: Some(0),
            measured_at: Some(now - time::Duration::days(2)),
        };
        assert!(row.probe_label(now).contains("stale"));
        assert!(!row.probe_label(now).contains("0 ms"));
        row.measured_at = Some(now - time::Duration::seconds(2));
        assert!(row.probe_label(now).contains("failed"));
        row.measured_at = None;
        assert!(row.probe_label(now).contains("unknown"));
        row.measured_at = Some(now + time::Duration::seconds(1));
        assert!(row.probe_label(now).contains("unknown"));
    }

    #[test]
    fn rate_uses_elapsed_time_and_saturates_on_reset() {
        // 1500 bytes over 1.5 s = 1000 B/s.
        assert_eq!(rate_per_sec(0, 1500, Duration::from_millis(1500)), 1000);
        // A counter reset (now < prev) reads as zero, never negative.
        assert_eq!(rate_per_sec(5000, 1000, Duration::from_secs(1)), 0);
        // Sub-second intervals are not rounded away to zero.
        assert_eq!(rate_per_sec(0, 500, Duration::from_millis(500)), 1000);
    }

    #[test]
    fn connection_rows_prefer_host_then_destination() {
        let response = ConnectionsResponse {
            upload_total: 0,
            download_total: 0,
            connections: vec![
                Connection {
                    id: "with-host".into(),
                    upload: 10,
                    download: 20,
                    start: String::new(),
                    chains: vec!["Proxy A".into(), "DIRECT".into()],
                    rule: "DOMAIN-SUFFIX".into(),
                    rule_payload: ".com".into(),
                    metadata: ConnectionMetadata {
                        network: "tcp".into(),
                        host: "example.com".into(),
                        ..ConnectionMetadata::default()
                    },
                },
                Connection {
                    id: "ip-only".into(),
                    upload: 0,
                    download: 0,
                    start: String::new(),
                    chains: Vec::new(),
                    rule: String::new(),
                    rule_payload: String::new(),
                    metadata: ConnectionMetadata {
                        network: "udp".into(),
                        destination_ip: "192.0.2.1".into(),
                        destination_port: "443".into(),
                        ..ConnectionMetadata::default()
                    },
                },
            ],
        };

        let (rows, _) = connection_rows(response, None, None, std::time::Instant::now());

        assert_eq!(rows[0].host, "example.com");
        assert_eq!(rows[0].rule, "DOMAIN-SUFFIX .com");
        assert_eq!(
            rows[0].chains,
            vec!["Proxy A".to_owned(), "DIRECT".to_owned()]
        );
        assert_eq!(rows[0].rate, None);
        assert_eq!(rows[1].host, "192.0.2.1:443");
        assert!(rows[1].rule.is_empty());
    }

    #[test]
    fn rates_follow_ids_and_require_a_continuous_sample() {
        use std::time::Instant;
        let start = Instant::now();
        let response = |items: &[(&str, &str, u64, u64)]| ConnectionsResponse {
            upload_total: 0,
            download_total: 0,
            connections: items
                .iter()
                .map(|&(id, start, upload, download)| Connection {
                    id: id.into(),
                    start: start.into(),
                    upload,
                    download,
                    ..Default::default()
                })
                .collect(),
        };
        let (rows, first) = connection_rows(
            response(&[("a", "1", 1000, 2100), ("b", "1", 900, 200)]),
            None,
            None,
            start,
        );
        assert!(rows.iter().all(|r| r.rate.is_none()));
        let (rows, second) = connection_rows(
            response(&[
                ("b", "1", 900, 200),
                ("a", "1", 1010, 2115),
                ("c", "1", 4, 7),
            ]),
            None,
            Some(&first),
            start + Duration::from_millis(500),
        );
        assert_eq!(rows[0].rate.unwrap().up_bytes_per_sec, 0);
        assert_eq!(rows[1].rate.unwrap().up_bytes_per_sec, 20);
        assert_eq!(rows[1].rate.unwrap().down_bytes_per_sec, 30);
        assert_eq!(rows[2].rate, None);
        let (rows, third) = connection_rows(
            response(&[("a", "2", 1050, 2140), ("c", "1", 0, 10)]),
            None,
            Some(&second),
            start + Duration::from_secs(1),
        );
        assert!(rows.iter().all(|r| r.rate.is_none()));
        assert!(!third.rows.contains_key("b"));
    }

    #[test]
    fn only_hide_the_generated_inner_transport_in_managed_sessions() {
        use std::time::Instant;
        let mut inner = Connection {
            chains: vec!["MihoTerm.Adapter".into(), "MihoTerm.Transport".into()],
            ..Default::default()
        };
        inner.metadata.kind = "Inner".into();
        let mut app = inner.clone();
        app.metadata.kind = "HTTPS".into();
        let response = ConnectionsResponse {
            upload_total: 0,
            download_total: 0,
            connections: vec![inner, app],
        };
        let now = Instant::now();
        assert_eq!(
            connection_rows(response.clone(), None, None, now).0.len(),
            2
        );
        assert_eq!(
            connection_rows(response, Some(&Default::default()), None, now)
                .0
                .len(),
            1
        );
    }

    #[test]
    fn host_falls_back_to_empty_without_destination() {
        let metadata = ConnectionMetadata {
            network: "tcp".into(),
            ..ConnectionMetadata::default()
        };

        assert_eq!(connection_host(&metadata), "");
    }

    #[test]
    fn combined_rule_joins_rule_and_payload() {
        assert_eq!(combined_rule("DOMAIN-SUFFIX", ".com"), "DOMAIN-SUFFIX .com");
        assert_eq!(combined_rule("DIRECT", ""), "DIRECT");
        assert_eq!(combined_rule("", ""), "");
    }
}
