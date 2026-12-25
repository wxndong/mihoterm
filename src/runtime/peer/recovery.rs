//! Test the fixed desktop pool directly. For other protocols a temporary
//! core tests one enrolled leaf through a desktop-only listener.
//! It has no application listeners, selectors, providers or server fallback.
use super::{
    ApiClient, TRANSPORT, config, link, read_private_profile, supervisor::Plan, transport,
};
use crate::runtime::{
    process::{child_wrapper_command, random_hex},
    session::{probe_executable, replace_private},
};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncWriteExt, copy_bidirectional},
    net::TcpListener,
    time::{sleep, timeout},
};

const TARGETS: [(&str, &str); 2] = [
    ("https://www.gstatic.com/generate_204", "204"),
    ("https://github.com/robots.txt", "200"),
];
struct Canary(PathBuf, Option<Child>);
impl Drop for Canary {
    fn drop(&mut self) {
        if let Some(mut child) = self.1.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn start(runtime: &Path, node: &str, port: u16, key: &str) -> Option<(Canary, ApiClient)> {
    let executable = probe_executable(runtime)?;
    let root: yaml_serde::Value =
        yaml_serde::from_slice(&read_private_profile(&runtime.join("runtime.yaml")).ok()?).ok()?;
    let leaf = config::sequence(&root, "proxies").iter().find(|v| {
        v["name"].as_str() == Some(node) && v["dialer-proxy"].as_str() == Some(TRANSPORT)
    })?;
    let secret = random_hex::<32>().ok()?;
    let reservation = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let addr = reservation.local_addr().ok()?;
    let mut doc = serde_json::json!({
        "external-controller": addr.to_string(), "secret": secret, "log-level": "silent",
        "proxies": [leaf, {
            "type": "socks5", "name": TRANSPORT, "server": "127.0.0.1",
            "port": port, "username": "peer", "password": key
        }],
        "rules": ["MATCH,REJECT"]
    });
    if let Some(tls) = root.get("tls") {
        doc["tls"] = serde_json::to_value(tls).ok()?;
    }
    let dir = runtime.join(format!("check-{}", random_hex::<12>().ok()?));
    fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    let mut guard = Canary(dir.clone(), None);
    let file = dir.join("config.yaml");
    replace_private(&file, &serde_json::to_vec(&doc).ok()?).ok()?;
    let client = ApiClient::new(&format!("http://{addr}"), Some(secret)).ok()?;
    drop(reservation);
    guard.1 = Some(
        child_wrapper_command(
            &std::env::current_exe().ok()?,
            &executable,
            &dir,
            &dir,
            &file,
            false,
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?,
    );
    Some((guard, client))
}

// Never change the active selector to test an inactive path. A successful
// native probe also leaves a reusable AnyTLS session in that path's pool.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Scores {
    pub desktop: u8,
    pub server: Option<u8>,
    pub elapsed_ms: u64,
}

pub(super) async fn probe_pool(
    client: &ApiClient,
    node: &str,
    member: &str,
    desktop: Option<(&Path, &Plan)>,
) -> u8 {
    let provider = super::pool::provider(node);
    let probe = async |(url, expected)| {
        let Ok(target) = crate::probe::ProbeTarget::new("Peer HTTPS", url, expected, 1800) else {
            return false;
        };
        let observation = desktop.and_then(|(_, plan)| plan.routes.observe(node));
        let ok = client.pool_delay(&provider, member, &target).await.is_ok();
        if let (Some((socket, _)), Some(observation)) = (desktop, observation)
            && let Some(id) = observation.finish()
        {
            feedback(socket, id, ok).await;
        }
        ok
    };
    // Different URLs give independent controller histories. Concurrent checks
    // can warm two physical sessions without pinning idle sockets forever.
    let (a, b) = tokio::join!(probe(TARGETS[0]), probe(TARGETS[1]));
    u8::from(a) + u8::from(b)
}

async fn feedback(socket: &Path, id: [u8; 6], ok: bool) {
    if id == [0; 6] {
        return;
    }
    let _ = timeout(Duration::from_secs(1), async {
        let mut s = link::connect(socket).await?;
        s.write_all(&[5, 0xf0, 0, u8::from(ok)]).await?;
        s.write_all(&id).await
    })
    .await;
}

pub(super) async fn check(
    runtime: &Path,
    socket: &Path,
    plan: &Plan,
    node: &str,
    client: &ApiClient,
) -> Scores {
    let start = std::time::Instant::now();
    let (desktop, server) = if plan.routes.pools.contains(node) {
        let [home, desk] = super::pool::members(node);
        let (desktop, server) = tokio::join!(
            timeout(
                Duration::from_secs(5),
                probe_pool(client, node, &desk, Some((socket, plan)))
            ),
            timeout(
                Duration::from_secs(4),
                probe_pool(client, node, &home, None)
            )
        );
        (desktop.unwrap_or(0), Some(server.unwrap_or(0)))
    } else {
        let ok = timeout(Duration::from_secs(12), run(runtime, socket, plan, node))
            .await
            .ok()
            .flatten()
            == Some(true);
        (u8::from(ok), None)
    };
    Scores {
        desktop,
        server,
        elapsed_ms: start.elapsed().as_millis() as u64,
    }
}

async fn run(runtime: &Path, socket: &Path, plan: &Plan, node: &str) -> Option<bool> {
    let target = plan.routes.nodes.get(node)?;
    let host = plan.routes.allowed.get(target)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.ok()?;
    let key = random_hex::<32>().ok()?;
    let (_guard, client) = start(runtime, node, listener.local_addr().ok()?.port(), &key)?;
    for _ in 0..30 {
        if client.version().await.is_ok() {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    for (url, expected) in TARGETS {
        let probe = crate::probe::ProbeTarget::new("Peer HTTPS", url, expected, 3200).ok()?;
        let mut ticket = None;
        let mut tasks = tokio::task::JoinSet::new();
        let request = client.probe_delay(node, &probe);
        tokio::pin!(request);
        let ok = loop {
            tokio::select! {
                result = &mut request => break result.is_ok() && ticket.is_some(),
                result = listener.accept(), if tasks.len() < 4 => {
                    let (mut stream, _) = result.ok()?;
                    let auth = transport::authorize(&mut stream, &key);
                    let Ok(Ok((requested,transport::Leg::Automatic))) = timeout(Duration::from_secs(1), auth).await else {
                        continue;
                    };
                    if &requested != target { continue; }
                    let dial = transport::connect(socket, host, target.1);
                    let Ok(Ok((mut wire, id))) = timeout(Duration::from_secs(2), dial).await else {
                        continue;
                    };
                    ticket = Some(id);
                    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.ok()?;
                    tasks.spawn(async move {
                        let _ = copy_bidirectional(&mut stream, &mut wire).await;
                    });
                }
            }
        };
        if let Some(id) = ticket {
            feedback(socket, id, ok).await;
        }
        if ok {
            return Some(true);
        }
    }
    Some(false)
}
