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
            () = self.monitor(runtime, &control, state, failures) => (),
            () = super::guard::monitor(&self.root, runtime, &client, receiver.clone()) => (),
            () = self.check_https(&client, receiver.clone(), failed.clone(), &control) => (),
            () = self.serve(&client, receiver, failed, runtime) => (),
        }
    }

    // The SSH heartbeat cannot detect an upstream that accepts TCP but
    // stalls during TLS. Keep actual requests outside the accept loop.
    async fn check_https(
        &self,
        client: &ApiClient,
        state: watch::Receiver<Plan>,
        failed: mpsc::Sender<()>,
        control: &Path,
    ) {
        let mut index = 0usize;
        loop {
            tokio::time::sleep(Duration::from_secs(8)).await;
            let plan = state.borrow().clone();
            if plan.path != NetworkPath::Desktop {
                continue;
            }
            let paths = self.activity.snapshot(&plan.routes.nodes);
            let active: Vec<_> = paths
                .iter()
                .filter(|(name, path)| {
                    // A loopback-only proxy cannot be a public desktop egress.
                    let target = &plan.routes.nodes[*name];
                    !target
                        .0
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
                        && (paths.len() == 1 || matches!(path.label(), "Desktop" | "Both"))
                })
                .collect();
            if active.is_empty() {
                continue;
            }
            let (node, _) = active[index % active.len()];
            index = index.wrapping_add(1);
            let mut ok = false;
            for (url, expected) in [
                ("https://www.gstatic.com/generate_204", "204"),
                ("https://github.com/robots.txt", "200"),
            ] {
                let Ok(target) = crate::probe::ProbeTarget::new("Peer HTTPS", url, expected, 1800)
                else {
                    continue;
                };
                if client.probe_delay(node, &target).await.is_ok() {
                    ok = true;
                    break;
                }
            }
            let stale = {
                let current = state.borrow();
                current.path != NetworkPath::Desktop || current.revision != plan.revision
            };
            if stale {
                continue;
            }
            let report = serde_json::json!({"node":node,"ok":ok,"unix":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()});
            let _ = replace_private(
                &control.join("peer-health.json"),
                report.to_string().as_bytes(),
            );
            if !ok {
                let _ = failed.try_send(());
            } else {
                tokio::time::sleep(Duration::from_secs(52)).await;
            }
        }
    }

    async fn monitor(
        &self,
        runtime: &Path,
        control: &Path,
        state: watch::Sender<Plan>,
        mut failures: mpsc::Receiver<()>,
    ) {
        let mut poll = tokio::time::interval(CHECK_INTERVAL);
        poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut health = Health::default();
        let mut plan = Plan::default();
        let mut reported = None;
        let mut paths = None;
        loop {
            let previous = plan.path;
            let mut changed = false;
            tokio::select! {
                _ = poll.tick() => {
                    changed = plan.refresh(runtime, &self.endpoint);
                    let settings = Settings::load(&self.root).ok().flatten();
                    let requested = settings.as_ref().map_or(Preference::Server, |s| s.preference);
                    let guard = settings.and_then(|s| s.guard);
                    changed |= plan.guard != guard;
                    plan.guard = guard;
                    let ready = health.observe(link::alive(&self.socket).await);
                    plan.path = match requested {
                        Preference::Server => NetworkPath::Server,
                        Preference::Peer if ready && !plan.routes.is_empty() => NetworkPath::Desktop,
                        Preference::Peer => NetworkPath::Fallback,
                    };
                    // Heartbeats gate new dials only. A missed check is not
                    // evidence that any particular open stream has failed.
                    let current = self.activity.snapshot(&plan.routes.nodes);
                    if paths.as_ref() != Some(&current)
                        && let Ok(bytes) = serde_json::to_vec(&current)
                        && replace_private(&control.join(activity::FILE), &bytes).is_ok()
                    {
                        paths = Some(current);
                    }
                }
                Some(()) = failures.recv() => {
                    health.backoff();
                    if plan.path == NetworkPath::Desktop {
                        plan.path = NetworkPath::Fallback;
                    }
                }
            }
            if changed || previous != plan.path {
                state.send_replace(plan.clone());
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
    retry: Option<Instant>,
}

impl Health {
    fn observe(&mut self, ok: bool) -> bool {
        if !ok {
            self.good = 0;
            return false;
        }
        if self.retry.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        self.good = self.good.saturating_add(1);
        self.good >= 2
    }
    fn backoff(&mut self) {
        self.good = 0;
        self.retry = Some(Instant::now() + Duration::from_secs(15));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_good_checks_admit_and_one_miss_falls_back_without_evicting() {
        let mut h = Health::default();
        assert!(!h.observe(true));
        assert!(h.observe(true));
        assert!(!h.observe(false));
        assert!(!h.observe(true));
        assert!(h.observe(true));
        assert!(!h.observe(false));
        h.backoff();
        assert!(!h.observe(true));
        assert!(!h.observe(true));
        h.retry = Some(Instant::now());
        assert!(!h.observe(true));
        assert!(h.observe(true));
    }
}
