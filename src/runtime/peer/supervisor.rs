//! Own the authenticated loopback adapter for the lifetime of one managed
//! session. The policy monitor and the accept loop progress independently.
use super::{
    ApiClient, Endpoint, Error, KEY_FILE, NetworkPath, PATH_FILE, Preference, Settings, activity,
    check_capture, link, transport,
};
use crate::runtime::{process::random_hex, session::replace_private};
use secrecy::{ExposeSecret, SecretString};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc, watch},
    task::JoinSet,
    time::MissedTickBehavior,
};

pub(super) const CHECK_INTERVAL: Duration = Duration::from_secs(3);
const MAX_CONNECTIONS: usize = 128;

pub(in crate::runtime) struct Bridge {
    listener: TcpListener,
    endpoint: Arc<Endpoint>,
    root: PathBuf,
    socket: PathBuf,
    activity: activity::Activity,
}

impl Bridge {
    pub async fn prepare(state: &Path) -> Result<Option<Self>, Error> {
        if Settings::load(state)?.is_none() {
            return Ok(None);
        }
        Self::bind(state, None).await.map(Some)
    }

    // A restarted upgrade watcher must reuse the exact address and credentials
    // held by the running core. Never silently move it to a different port.
    pub async fn resume(state: &Path, runtime: &Path) -> Result<Option<Self>, Error> {
        if !super::workspace(runtime)?
            .join(KEY_FILE)
            .try_exists()
            .map_err(|_| Error::PeerSettings)?
        {
            return Ok(None);
        }
        Self::bind(state, Some(super::load_endpoint(runtime)?))
            .await
            .map(Some)
    }

    async fn bind(state: &Path, existing: Option<Endpoint>) -> Result<Self, Error> {
        check_capture(state)?;
        let requested = existing.as_ref().map_or(0, |endpoint| endpoint.port);
        let listener = TcpListener::bind(("127.0.0.1", requested))
            .await
            .map_err(|_| Error::PortReservation)?;
        let port = listener
            .local_addr()
            .map_err(|_| Error::PortReservation)?
            .port();
        let endpoint = match existing {
            Some(endpoint) => endpoint,
            None => Endpoint {
                port,
                password: SecretString::from(random_hex::<32>()?),
            },
        };
        Ok(Self {
            listener,
            endpoint: Arc::new(endpoint),
            root: state.to_owned(),
            socket: super::workspace(state)?.join("peer.sock"),
            activity: activity::Activity::default(),
        })
    }

    pub fn persist(&self, dir: &Path) -> Result<(), Error> {
        let body =
            serde_json::to_vec(&(self.endpoint.port, self.endpoint.password.expose_secret()))
                .map_err(|_| Error::ConfigurationSerialization)?;
        replace_private(&super::workspace(dir)?.join(KEY_FILE), &body)
    }

    // The transport owner waits for enrollment before opening a listener.
    pub async fn supervise(
        initial: Option<Self>,
        root: &Path,
        client: ApiClient,
        runtime: PathBuf,
    ) {
        let bridge = if let Some(bridge) = initial {
            bridge
        } else {
            loop {
                tokio::time::sleep(CHECK_INTERVAL).await;
                if let Ok(Some(bridge)) = Self::prepare(root).await
                    && bridge.persist(&runtime).is_ok()
                {
                    break bridge;
                }
            }
        };
        bridge.run(client, &runtime).await;
    }

    async fn run(self, client: ApiClient, runtime: &Path) {
        let Ok(control) = super::workspace(runtime) else {
            return;
        };
        let (state, receiver) = watch::channel(Plan::default());
        let (failed, failures) = mpsc::channel(1);
        // A blocked heartbeat or controller query cannot block new TCP accepts.
        tokio::select! {
            () = self.monitor(runtime, &control, state, failures, &client) => (),
            () = super::guard::monitor(&self.root, runtime, &client, receiver.clone()) => (),
            () = self.serve(&client, receiver, failed, runtime) => (),
        }
    }

    async fn monitor(
        &self,
        runtime: &Path,
        control: &Path,
        state: watch::Sender<Plan>,
        mut failures: mpsc::Receiver<()>,
        client: &ApiClient,
    ) {
        let mut poll = tokio::time::interval(CHECK_INTERVAL);
        poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut health = Health::default();
        let mut plan = Plan::default();
        let mut reported = None;
        let mut reconciled = Instant::now();
        let mut paths = None;
        let mut checks = JoinSet::new();
        let mut standby = JoinSet::new();
        let mut focus: Option<String> = None;
        let mut index = 0usize;
        let mut enabled = false;
        loop {
            let previous = plan.path;
            let mut changed = false;
            tokio::select! {
                _ = poll.tick() => {
                    changed = plan.refresh(runtime, &self.endpoint);
                    let settings = Settings::load(&self.root).ok().flatten();
                    let requested = settings.as_ref()
                        .is_some_and(|s| s.preference == Preference::Peer);
                    let guard = settings.and_then(|s| s.guard);
                    if changed || enabled != requested {
                        health = Health::default();
                        focus = None;
                        standby.abort_all();
                        checks.abort_all();
                        enabled = requested;
                        let _ = fs::remove_file(control.join("peer-health.json"));
                    }
                    changed |= plan.guard != guard;
                    plan.guard = guard;
                    let current = self.activity.snapshot(&plan.routes.nodes);
                    let alive = enabled && !plan.routes.is_empty() && link::alive(&self.socket).await;
                    if !alive {
                        checks.abort_all();
                    }
                    let ready = health.observe(alive);
                    let candidate = plan.candidate(&current, index);
                    plan.path = if !enabled {
                        NetworkPath::Server
                    } else if ready && (candidate.is_none() || health.admitted) {
                        NetworkPath::Desktop
                    } else {
                        NetworkPath::Fallback
                    };
                    if ready && checks.is_empty() && health.due()
                        && let Some(node) = focus.clone().or(candidate)
                    {
                        // Prime fallback independently. A slow server must not
                        // block desktop admission or the SSH heartbeat.
                        if standby.is_empty() && plan.routes.pools.contains(&node) {
                            let api = client.clone();
                            let name = node.clone();
                            standby.spawn(async move {
                                let [home,_] = super::pool::members(&name);
                                super::recovery::probe_pool(&api,&name,&home,None).await
                            });
                        }
                        let socket = self.socket.clone();
                        let dir = runtime.to_owned();
                        let snapshot = plan.clone();
                        let api=client.clone();
                        checks.spawn(async move {
                            let ok = super::recovery::check(&dir, &socket, &snapshot, &node,&api).await;
                            (node, ok, snapshot.is_current(&dir))
                        });
                    }
                    if paths.as_ref() != Some(&current)
                        && let Ok(bytes) = serde_json::to_vec(&current)
                        && replace_private(&control.join(activity::FILE), &bytes).is_ok()
                    {
                        paths = Some(current);
                    }
                }
                _ = standby.join_next(), if !standby.is_empty() => continue,
                Some(()) = failures.recv() => {
                    if plan.path == NetworkPath::Desktop {
                        health.backoff();
                        checks.abort_all();
                        plan.path = NetworkPath::Fallback;
                    }
                }
                Some(Ok((node, ok, true))) = checks.join_next(), if !checks.is_empty() => {
                    if !enabled || !health.link_ready() || !plan.is_current(runtime) {
                        continue;
                    }
                    health.result(ok);
                    let report = serde_json::json!({
                        "node": node, "ok": ok,
                        "unix": std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
                    });
                    let _ = replace_private(&control.join("peer-health.json"), report.to_string().as_bytes());
                    if health.admitted && ok {
                        focus = None;
                        index = index.wrapping_add(1);
                    } else {
                        focus = Some(node);
                    }
                    if !health.admitted {
                        plan.path = NetworkPath::Fallback;
                    }
                }
            }
            if changed || previous != plan.path {
                state.send_replace(plan.clone());
            }
            // Reconcile after a change or controller restart, without
            // downloading the entire proxy list on every heartbeat.
            if changed
                || reported != Some(plan.path)
                || reconciled.elapsed() >= Duration::from_secs(30)
            {
                if super::pool::select(client, &plan, runtime).await {
                    reconciled = Instant::now();
                } else {
                    reported = None;
                    let _ = fs::remove_file(control.join(PATH_FILE));
                    continue;
                }
            }
            // Retrying a failed status write must not interrupt the data plane.
            if reported != Some(plan.path)
                && let Ok(bytes) = serde_json::to_vec(&plan.path)
                && replace_private(&control.join(PATH_FILE), &bytes).is_ok()
            {
                reported = Some(plan.path);
            }
        }
    }

    async fn serve(
        &self,
        client: &ApiClient,
        state: watch::Receiver<Plan>,
        failed: mpsc::Sender<()>,
        runtime: &Path,
    ) {
        let mut tasks = JoinSet::new();
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        loop {
            tokio::select! {
                accepted = self.listener.accept() => {
                    let Ok((stream, _)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let Ok(permit) = slots.clone().try_acquire_owned() else { continue; };
                    let route = transport::Route {
                        peer: self.endpoint.clone(),
                        runtime: runtime.to_owned(),
                        socket: self.socket.clone(),
                        plan: state.borrow().clone(),
                        client: client.clone(),
                        activity: self.activity.clone(),
                        failed: failed.clone(),
                    };
                    tasks.spawn(async move {
                        let _permit = permit;
                        let _ = route.forward(stream).await;
                    });
                }
                Some(_) = tasks.join_next() => {}
            }
        }
    }
}

#[derive(Default, Clone)]
pub(super) struct Plan {
    pub(super) routes: transport::Routes,
    pub(super) guard: Option<super::IdleGuard>,
    revision: Option<(u64, i64, i64)>,
    pub(super) path: NetworkPath,
}

impl Plan {
    fn candidate(&self, paths: &activity::NodePaths, index: usize) -> Option<String> {
        // Loopback-only test fixtures have no public desktop egress.
        let nodes: Vec<_> = self
            .routes
            .nodes
            .iter()
            .filter(|(_, t)| {
                !t.0.parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
            })
            .map(|(name, _)| name)
            .collect();
        if nodes.is_empty() {
            return None;
        }
        let active: Vec<_> = nodes
            .iter()
            .copied()
            .filter(|name| {
                paths
                    .get(*name)
                    .is_some_and(|p| *p != activity::Paths::default())
            })
            .collect();
        let pool = if active.is_empty() { nodes } else { active };
        Some(pool[index % pool.len()].clone())
    }

    // A successful profile reload atomically replaces the runtime file.
    // Recheck its identity after authentication too: a saved selector can
    // be restored by Mihomo before the next background heartbeat.
    fn revision(runtime: &Path) -> Option<(u64, i64, i64)> {
        fs::symlink_metadata(runtime.join("runtime.yaml"))
            .ok()
            .map(|m| (m.ino(), m.mtime(), m.mtime_nsec()))
    }

    pub(super) fn is_current(&self, runtime: &Path) -> bool {
        self.revision.is_some() && self.revision == Self::revision(runtime)
    }

    pub(super) fn refresh(&mut self, runtime: &Path, peer: &Endpoint) -> bool {
        let revision = Self::revision(runtime);
        if revision == self.revision {
            return false;
        }
        // Do not cache transient I/O errors or authorize a stale endpoint.
        match transport::Routes::load(runtime, peer) {
            Ok(routes) => {
                self.routes = routes;
                self.revision = revision;
            }
            Err(_) => {
                self.routes = transport::Routes::default();
                self.revision = None;
            }
        }
        true
    }
}

#[derive(Default)]
struct Health {
    good: u8,
    successes: u8,
    failures: u8,
    admitted: bool,
    level: u8,
    retry: Option<Instant>,
}
impl Health {
    fn link_ready(&self) -> bool {
        self.good >= 2
    }
    fn observe(&mut self, ok: bool) -> bool {
        if !ok {
            self.good = 0;
            self.successes = 0;
            self.failures = 0;
            if self.admitted {
                self.retry = None;
            }
            self.admitted = false;
        } else {
            self.good = self.good.saturating_add(1);
        }
        self.link_ready()
    }
    fn due(&self) -> bool {
        self.retry.is_none_or(|t| Instant::now() >= t)
    }
    fn backoff(&mut self) {
        self.admitted = false;
        self.successes = 0;
        self.failures = 0;
        self.retry = Some(Instant::now() + Duration::from_secs(15 << self.level));
        self.level = (self.level + 1).min(3);
    }
    fn result(&mut self, ok: bool) {
        if ok {
            self.failures = 0;
            self.successes = self.successes.saturating_add(1);
            if self.successes >= 2 {
                self.admitted = true;
                self.level = 0;
            }
            self.retry =
                Some(Instant::now() + Duration::from_secs(if self.admitted { 30 } else { 3 }));
        } else {
            self.successes = 0;
            self.failures += 1;
            if !self.admitted || self.failures >= 2 {
                self.backoff();
            } else {
                self.retry = None;
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn heartbeat_never_overrides_https() {
        let mut h = Health::default();
        assert!(!h.observe(true));
        assert!(h.observe(true));
        assert!(!h.admitted);
        h.result(true);
        assert!(!h.admitted);
        h.result(true);
        assert!(h.admitted);
        h.result(false);
        assert!(h.admitted);
        h.result(false);
        assert!(!h.admitted);
        for seconds in [15, 30, 60, 120, 120] {
            let remaining = h
                .retry
                .unwrap()
                .saturating_duration_since(Instant::now())
                .as_secs();
            assert!((seconds - 1..=seconds).contains(&remaining));
            assert!(h.observe(true));
            assert!(!h.admitted);
            assert!(!h.due());
            h.result(false);
        }
        h.result(true);
        h.observe(false);
        h.observe(true);
        h.observe(true);
        h.result(true);
        assert!(!h.admitted);
        h.result(true);
        assert!(h.admitted);
        assert_eq!(h.level, 0);
    }
}
