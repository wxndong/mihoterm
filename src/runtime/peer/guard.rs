//! A byte-progress deadline is an application contract, not a TCP probe.
//! Encrypted streams may legitimately be quiet. Only arm exact opt-in scopes,
//! and let the application decide whether and how to retry a failed request.
use super::{
    ApiClient, Error, Settings,
    supervisor::{CHECK_INTERVAL, Plan},
};
use crate::mihomo::Connection;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, SystemTime},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct IdleGuard {
    pub process: String,
    pub host: String,
    pub idle_seconds: u64,
    enabled_at: SystemTime,
}

impl IdleGuard {
    pub fn new(process: String, host: String, idle_seconds: u64) -> Self {
        // Anchor at the user's command, not at the watcher's next poll.
        Self {
            process,
            host,
            idle_seconds,
            enabled_at: SystemTime::now(),
        }
    }

    pub(super) fn validate(&self) -> Result<(), Error> {
        if self.process.is_empty()
            || self.process.len() > 255
            || self
                .process
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '*'))
            || self.host.is_empty()
            || self.host.len() > 253
            || self.host.split('.').any(|part| {
                part.is_empty()
                    || part.len() > 63
                    || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            || Duration::from_secs(self.idle_seconds) < CHECK_INTERVAL * 2
        {
            return Err(Error::PeerGuard);
        }
        Ok(())
    }

    fn is_current(&self, root: &Path) -> bool {
        Settings::load(root)
            .ok()
            .flatten()
            .is_some_and(|s| s.guard.as_ref() == Some(self))
    }

    fn matches(&self, c: &Connection, plan: &Plan) -> bool {
        let m = &c.metadata;
        m.network == "tcp"
            && !m.kind.eq_ignore_ascii_case("inner")
            && m.process == self.process
            && m.host.eq_ignore_ascii_case(&self.host)
            && c.upload > 0
            && c.id.len() == 36
            && c.id.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            })
            && c.chains
                .first()
                .is_some_and(|node| plan.routes.nodes.contains_key(node))
    }
}

struct Sample {
    start: String,
    up: u64,
    down: u64,
    since: Instant,
    suspect: bool,
}

impl Sample {
    fn new(c: &Connection, now: Instant) -> Self {
        Self {
            start: c.start.clone(),
            up: c.upload,
            down: c.download,
            since: now,
            suspect: false,
        }
    }

    fn unchanged(&self, c: &Connection) -> bool {
        self.start == c.start && self.up == c.upload && self.down == c.download
    }
}

struct Observer {
    guard: IdleGuard,
    last: Instant,
    samples: BTreeMap<String, Sample>,
}

impl Observer {
    fn new(guard: IdleGuard) -> Self {
        Self {
            guard,
            last: Instant::now(),
            samples: BTreeMap::new(),
        }
    }

    fn observe(&mut self, plan: &Plan, connections: &[Connection], now: Instant) -> Option<String> {
        // Do not count controller outages or scheduler suspension as idle time.
        if now.duration_since(self.last) > CHECK_INTERVAL * 2 {
            self.samples.clear();
        }
        self.last = now;
        let mut previous = std::mem::take(&mut self.samples);
        let mut candidate = None;
        for c in connections {
            if !self.guard.matches(c, plan)
                || !OffsetDateTime::parse(&c.start, &Rfc3339)
                    .is_ok_and(|t| t >= self.guard.enabled_at)
            {
                continue;
            }
            let mut sample = previous
                .remove(&c.id)
                .filter(|s| s.unchanged(c))
                .unwrap_or_else(|| Sample::new(c, now));
            // At most one action per poll. Require an additional consecutive
            // observation after the full deadline, with both counters frozen.
            if now.duration_since(sample.since) >= Duration::from_secs(self.guard.idle_seconds) {
                if sample.suspect && candidate.is_none() {
                    candidate = Some(c.id.clone());
                }
                sample.suspect = true;
            }
            self.samples.insert(c.id.clone(), sample);
        }
        candidate
    }

    // A stream can resume while a controller request is in flight. Check the
    // same incarnation and counters again immediately before a targeted close.
    async fn confirm(&mut self, id: &str, plan: &Plan, client: &ApiClient) -> bool {
        let Some(sample) = self.samples.remove(id) else {
            return false;
        };
        let Ok(current) = client.connections().await else {
            self.samples.clear();
            return false;
        };
        let mut found = current.connections.iter().filter(|c| c.id == id);
        found
            .next()
            .is_some_and(|c| self.guard.matches(c, plan) && sample.unchanged(c))
            && found.next().is_none()
    }
}

// Independent from the listener and SSH heartbeat. Without a policy there
// is no controller polling. Never replay bytes or change any selector.
pub(super) async fn monitor(
    root: &Path,
    runtime: &Path,
    client: &ApiClient,
    state: watch::Receiver<Plan>,
) {
    let mut timer = tokio::time::interval(CHECK_INTERVAL);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut observer: Option<Observer> = None;
    loop {
        timer.tick().await;
        let plan = state.borrow().clone();
        let Some(guard) = plan.guard.as_ref().filter(|_| !plan.routes.is_empty()) else {
            observer = None;
            continue;
        };
        if observer.as_ref().is_some_and(|o| &o.guard != guard) {
            observer = None;
        }
        let active = observer.get_or_insert_with(|| Observer::new(guard.clone()));
        let Ok(response) = client.connections().await else {
            active.samples.clear();
            continue;
        };
        if let Some(id) = active.observe(&plan, &response.connections, Instant::now())
            && active.confirm(&id, &plan, client).await
            && active.guard.is_current(root)
            && plan.is_current(runtime)
        {
            match client.close_connection(&id).await {
                Ok(()) => {
                    eprintln!("mihoterm: idle guard released one connection for application retry")
                }
                Err(_) => {
                    eprintln!("mihoterm: idle guard could not release the expired connection")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mihomo::ConnectionMetadata;

    fn fixture() -> (Observer, Plan, Connection) {
        let mut guard = IdleGuard::new("client".into(), "chat.test".into(), 6);
        guard.enabled_at = SystemTime::UNIX_EPOCH;
        let mut plan = Plan::default();
        plan.routes.nodes = BTreeMap::from([("One".into(), ("entry.test".into(), 443))]).into();
        let c = Connection {
            id: "4388cf59-8940-442d-a876-cb06901c15ba".into(),
            start: "2026-01-01T01:00:00+01:00".into(),
            metadata: ConnectionMetadata {
                process: "client".into(),
                network: "tcp".into(),
                host: "CHAT.test".into(),
                ..Default::default()
            },
            upload: 5,
            download: 20,
            chains: vec!["One".into()],
            ..Default::default()
        };
        (Observer::new(guard), plan, c)
    }

    #[test]
    fn only_new_identifiable_connections_in_scope_are_armed() {
        let (mut observer, plan, c) = fixture();
        assert!(observer.guard.validate().is_ok());
        assert!(observer.guard.matches(&c, &plan));
        let mut invalid = vec![c; 10];
        invalid[0].metadata.process.clear();
        invalid[1].metadata.process.push('2');
        invalid[2].metadata.host = "sub.chat.test".into();
        invalid[3].metadata.network = "udp".into();
        invalid[4].chains[0] = "Other".into();
        invalid[5].start = "1969-12-31T23:59:00Z".into();
        invalid[6].start.clear();
        invalid[7].id = "../".into();
        invalid[8].upload = 0;
        invalid[9].metadata.kind = "Inner".into();
        observer.observe(&plan, &invalid, Instant::now());
        assert!(observer.samples.is_empty());
        observer.guard.host = "*.test".into();
        assert!(observer.guard.validate().is_err());
    }

    #[test]
    fn progress_in_either_direction_cancels_expiry() {
        let (mut observer, plan, mut c) = fixture();
        let start = Instant::now();
        for tick in 0..=12 {
            match tick {
                3 => c.upload += 1,
                6 => c.download += 1,
                9 => c.start = "2026-01-02T00:00:00Z".into(),
                _ => (),
            }
            let expired = observer.observe(
                &plan,
                std::slice::from_ref(&c),
                start + CHECK_INTERVAL * tick,
            );
            assert_eq!(expired.as_ref(), (tick == 12).then_some(&c.id));
        }
    }

    #[test]
    fn missing_observations_reset_the_deadline_and_only_one_id_can_expire_per_poll() {
        let (mut observer, plan, c) = fixture();
        let start = Instant::now();
        let mut other = c.clone();
        other.id.replace_range(..1, "a");
        let all = [c, other];
        for tick in [0, 1, 2, 5, 6, 7, 8, 9, 10, 11, 12] {
            let current = if tick == 8 { &[][..] } else { &all[..] };
            let expired = observer.observe(&plan, current, start + CHECK_INTERVAL * tick);
            assert_eq!(expired.as_ref(), (tick == 12).then_some(&all[0].id));
        }
    }
}
