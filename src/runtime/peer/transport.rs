//! A bounded TCP-only SOCKS5 adapter for Mihomo's upstream dialer. Connects
//! only to an enrolled node's endpoint. TLS and proxy credentials stay in core.
use super::{
    ApiClient, Endpoint, Error, NetworkPath, TRANSPORT, activity::Activity, config, link, pool,
    supervisor::Plan,
};
use secrecy::ExposeSecret;
use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpStream, UnixStream},
    sync::mpsc,
    time::timeout,
};

pub(super) type Target = (String, u16);

// DNS feedback is valid only for an unambiguous cold dial. A reused
// session carries no fresh ticket. Concurrent dials invalidate the sample.
#[derive(Default)]
struct Dial {
    active: usize,
    serial: u64,
    ticket: [u8; 6],
}

type Dials = Arc<Mutex<BTreeMap<Target, Dial>>>;
pub(super) struct Observation(Dials, Target, u64);
impl Observation {
    pub fn finish(self) -> Option<[u8; 6]> {
        let dials = self.0.lock().ok()?;
        let dial = dials.get(&self.1)?;
        (dial.serial == self.2.wrapping_add(1)).then_some(dial.ticket)
    }
}

struct OpenDial(Dials, Target);
impl Drop for OpenDial {
    fn drop(&mut self) {
        if let Ok(mut map) = self.0.lock()
            && let Some(d) = map.get_mut(&self.1)
        {
            d.active -= 1;
        }
    }
}

#[derive(Default, Clone)]
pub(super) struct Routes {
    pub(super) allowed: Arc<BTreeMap<Target, String>>,
    pub nodes: Arc<BTreeMap<String, Target>>,
    pub pools: Arc<std::collections::BTreeSet<String>>,
    dials: Dials,
    managed_dns: bool,
    ipv6: bool,
}

impl Routes {
    pub fn load(dir: &Path, peer: &Endpoint) -> Result<Self, Error> {
        let bytes = super::super::process::read_private_profile(&dir.join("runtime.yaml"))?;
        let root: yaml_serde::Value =
            yaml_serde::from_slice(&bytes).map_err(|_| Error::InvalidProfile)?;
        // Profile switches can load unrelated user selectors. Require the
        // supervisor's own private endpoint before activating this transport.
        let adapter = &root["proxy-providers"][config::ADAPTER]["payload"][0];
        if adapter["port"].as_u64() != Some(u64::from(peer.port))
            || adapter["password"].as_str() != Some(peer.password.expose_secret())
        {
            return Ok(Self::default());
        }
        let mut nodes = BTreeMap::new();
        let mut allowed: BTreeMap<_, _> = config::sequence(&root, "proxies")
            .iter()
            .filter(|p| p["dialer-proxy"].as_str() == Some(TRANSPORT))
            .filter_map(|p| {
                let host = p["server"].as_str()?;
                let port = u16::try_from(p["port"].as_u64()?).ok()?;
                let resolved = config::lookup(&root, host)?;
                let target = (normalize(host), port);
                nodes.insert(p["name"].as_str()?.to_owned(), target.clone());
                Some((target, resolved))
            })
            .collect();
        let mut pools = std::collections::BTreeSet::new();
        for g in config::sequence(&root, "proxy-groups") {
            let Some(name) = g["name"].as_str() else {
                continue;
            };
            if !config::sequence(g, "use")
                .first()
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.starts_with(pool::PREFIX))
                || pool::pair(&root, name).is_none()
            {
                continue;
            }
            let leaf = &root["proxy-providers"][pool::provider(name).as_str()]["payload"][0];
            let host = leaf["server"].as_str().ok_or(Error::InvalidProfile)?;
            let port = leaf["port"]
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .ok_or(Error::InvalidProfile)?;
            let target = (normalize(host), port);
            allowed.insert(
                target.clone(),
                config::lookup(&root, host).ok_or(Error::InvalidProfile)?,
            );
            nodes.insert(name.to_owned(), target);
            pools.insert(name.to_owned());
        }
        Ok(Self {
            pools: Arc::new(pools),
            dials: Dials::default(),
            allowed: Arc::new(allowed),
            nodes: Arc::new(nodes),
            managed_dns: root["dns"]["enable"].as_bool() == Some(true),
            ipv6: root["ipv6"].as_bool() != Some(false)
                && root["dns"]["ipv6"].as_bool() != Some(false),
        })
    }
    pub fn observe(&self, name: &str) -> Option<Observation> {
        let target = self.nodes.get(name)?;
        let map = self.dials.lock().ok()?;
        let dial = map.get(target);
        if dial.is_some_and(|d| d.active != 0) {
            return None;
        }
        Some(Observation(
            self.dials.clone(),
            target.clone(),
            dial.map_or(0, |d| d.serial),
        ))
    }

    fn opened(&self, target: &Target, id: [u8; 6]) -> OpenDial {
        let mut map = self.dials.lock().unwrap_or_else(|e| e.into_inner());
        let d = map.entry(target.clone()).or_default();
        d.serial = d.serial.wrapping_add(1);
        d.active += 1;
        d.ticket = id;
        OpenDial(self.dials.clone(), target.clone())
    }

    pub fn is_empty(&self) -> bool {
        self.allowed.is_empty()
    }
}

fn normalize(host: &str) -> String {
    host.parse::<IpAddr>().map_or_else(
        |_| host.trim_end_matches('.').to_ascii_lowercase(),
        |a| a.to_string(),
    )
}

pub(super) struct Route {
    pub peer: Arc<Endpoint>,
    pub plan: Plan,
    pub socket: PathBuf,
    pub runtime: PathBuf,
    pub client: ApiClient,
    pub activity: Activity,
    pub failed: mpsc::Sender<super::progress::Signal>,
}

// Probe the physical leg, not the loopback SOCKS connection. An idle but
// reachable TCP peer answers in the kernel without seeing application data.
fn keepalive(stream: &TcpStream) -> io::Result<()> {
    use socket2::{SockRef, TcpKeepalive};
    let socket = SockRef::from(stream);
    socket.set_tcp_keepalive(
        &TcpKeepalive::new()
            .with_time(Duration::from_secs(60))
            .with_interval(Duration::from_secs(10))
            .with_retries(3),
    )
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

// RFC 1928 CONNECT + RFC 1929 user/password. No BIND or UDP association.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Leg {
    Automatic,
    Server,
    Desktop,
}

pub(super) async fn authorize(s: &mut TcpStream, key: &str) -> io::Result<(Target, Leg)> {
    let mut greeting = [0; 3];
    s.read_exact(&mut greeting).await?;
    if greeting != [5, 1, 2] {
        return Err(denied());
    }
    s.write_all(&[5, 2]).await?;
    let mut auth = [0; 7];
    s.read_exact(&mut auth).await?;
    let leg = match &auth[2..6] {
        b"peer" => Leg::Automatic,
        b"home" => Leg::Server,
        b"desk" => Leg::Desktop,
        _ => return Err(denied()),
    };
    if &auth[..2] != b"\x01\x04" || usize::from(auth[6]) != key.len() {
        s.write_all(&[1, 1]).await?;
        return Err(denied());
    }
    let mut password = vec![0; key.len()];
    s.read_exact(&mut password).await?;
    if password
        .iter()
        .zip(key.as_bytes())
        .fold(0u8, |diff, (a, b)| diff | (a ^ b))
        != 0
    {
        s.write_all(&[1, 1]).await?;
        return Err(denied());
    }
    s.write_all(&[1, 0]).await?;
    s.read_exact(&mut greeting).await?;
    if greeting != [5, 1, 0] {
        return Err(denied());
    }
    let host = match s.read_u8().await? {
        1 => IpAddr::from(s.read_u32().await?.to_be_bytes()).to_string(),
        4 => IpAddr::from(s.read_u128().await?.to_be_bytes()).to_string(),
        3 => {
            let mut name = vec![0; s.read_u8().await? as usize];
            s.read_exact(&mut name).await?;
            normalize(std::str::from_utf8(&name).map_err(|_| denied())?)
        }
        _ => return Err(denied()),
    };
    Ok(((host, s.read_u16().await?), leg))
}

impl Route {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<SocketAddr> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(SocketAddr::new(ip, port));
        }
        if self.plan.routes.managed_dns {
            for family in ["A", "AAAA"] {
                if family == "AAAA" && !self.plan.routes.ipv6 {
                    break;
                }
                if let Ok(ips) = self.client.peer_addresses(host, family).await
                    && !ips.is_empty()
                {
                    use std::sync::atomic::{AtomicUsize, Ordering};
                    static NEXT: AtomicUsize = AtomicUsize::new(0);
                    let index = NEXT.fetch_add(1, Ordering::Relaxed) % ips.len();
                    return Ok(SocketAddr::new(ips[index], port));
                }
            }
            return Err(io::ErrorKind::NotFound.into());
        }
        tokio::net::lookup_host((host, port))
            .await?
            .find(|addr| self.plan.routes.ipv6 || addr.is_ipv4())
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    pub async fn forward(mut self, mut stream: TcpStream) -> io::Result<()> {
        stream.set_nodelay(true)?;
        let (target, leg) = timeout(
            Duration::from_secs(3),
            authorize(&mut stream, self.peer.password.expose_secret()),
        )
        .await??;
        self.plan.refresh(&self.runtime, &self.peer);
        let host = self.plan.routes.allowed.get(&target).ok_or_else(denied)?;

        let started = std::time::Instant::now();
        let accepted = [5, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        if leg == Leg::Desktop && self.plan.path == NetworkPath::Server {
            return Err(denied());
        }
        // Never insert a server socket into the desktop pool, even on failure.
        if leg == Leg::Desktop || (leg == Leg::Automatic && self.plan.path == NetworkPath::Desktop)
        {
            if let Ok(Ok((mut wire, ticket))) = timeout(
                Duration::from_secs(2),
                connect(&self.socket, host, target.1),
            )
            .await
            {
                stream.write_all(&accepted).await?;
                let _dial = (leg == Leg::Desktop).then(|| self.plan.routes.opened(&target, ticket));
                let _transfer = self.activity.open(target, true);
                if leg == Leg::Desktop {
                    return super::progress::relay(
                        stream,
                        wire,
                        started,
                        self.plan.path == NetworkPath::Desktop,
                        &self.failed,
                    )
                    .await;
                }
                copy_bidirectional(&mut stream, &mut wire).await?;
                return Ok(());
            }
            if self.plan.path == NetworkPath::Desktop {
                let _ = self.failed.try_send(super::progress::Signal::Dial);
            }
            if leg == Leg::Desktop {
                return Err(io::ErrorKind::ConnectionRefused.into());
            }
        }
        // Only resolve locally when actually dialing from the server.
        let addr = timeout(Duration::from_secs(3), self.resolve(host, target.1)).await??;
        // No application bytes have been sent. Never replay an open stream.
        let resolved = std::time::Instant::now();
        let mut direct = timeout(Duration::from_secs(3), TcpStream::connect(addr)).await??;
        direct.set_nodelay(true)?;
        // Failure to tune optional socket settings must not break a healthy route.
        let _ = keepalive(&direct);
        stream.write_all(&accepted).await?;
        let _transfer = self.activity.open(target, false);
        if leg == Leg::Server {
            if super::progress::tracing() {
                eprintln!(
                    "mihoterm: server DNS {}ms TCP {}ms",
                    resolved.duration_since(started).as_millis(),
                    resolved.elapsed().as_millis()
                );
            }
            return super::progress::relay(stream, direct, started, false, &self.failed).await;
        }
        copy_bidirectional(&mut stream, &mut direct).await?;
        Ok(())
    }
}
pub(super) async fn connect(
    socket: &Path,
    host: &str,
    port: u16,
) -> io::Result<(UnixStream, [u8; 6])> {
    let mut wire = link::connect(socket).await?;
    let mut req = vec![5, 1, 0];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            req.push(1);
            req.extend(ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            req.push(4);
            req.extend(ip.octets());
        }
        Err(_) => {
            let domain = normalize(host);
            let n = u8::try_from(domain.len()).map_err(|_| denied())?;
            if n == 0 || !domain.is_ascii() {
                return Err(denied());
            }
            req.extend([3, n]);
            req.extend(domain.as_bytes());
        }
    }
    req.extend(port.to_be_bytes());
    wire.write_all(&req).await?;
    let mut result = [0; 10];
    wire.read_exact(&mut result).await?;
    if result[..4] != [5, 0, 0, 1] {
        return Err(io::ErrorKind::ConnectionRefused.into());
    }
    Ok((wire, result[4..].try_into().map_err(|_| denied())?))
}
