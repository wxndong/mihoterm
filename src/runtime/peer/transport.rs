//! A bounded TCP-only SOCKS5 adapter for Mihomo's upstream dialer. Connects
//! only to an enrolled node's endpoint. TLS and proxy credentials stay in core.
use super::{
    ApiClient, Endpoint, Error, NetworkPath, TRANSPORT, activity::Activity, config, link,
    supervisor::Plan,
};
use secrecy::ExposeSecret;
use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpStream, UnixStream},
    sync::mpsc,
    time::timeout,
};

pub(super) type Target = (String, u16);

#[derive(Default, Clone)]
pub(super) struct Routes {
    pub(super) allowed: Arc<BTreeMap<Target, String>>,
    pub nodes: Arc<BTreeMap<String, Target>>,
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
        let allowed = config::sequence(&root, "proxies")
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
        Ok(Self {
            allowed: Arc::new(allowed),
            nodes: Arc::new(nodes),
            managed_dns: root["dns"]["enable"].as_bool() == Some(true),
            ipv6: root["ipv6"].as_bool() != Some(false)
                && root["dns"]["ipv6"].as_bool() != Some(false),
        })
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
    pub failed: mpsc::Sender<()>,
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
pub(super) async fn authorize(s: &mut TcpStream, key: &str) -> io::Result<Target> {
    let mut greeting = [0; 3];
    s.read_exact(&mut greeting).await?;
    if greeting != [5, 1, 2] {
        return Err(denied());
    }
    s.write_all(&[5, 2]).await?;
    let mut auth = [0; 7];
    s.read_exact(&mut auth).await?;
    if &auth[..6] != b"\x01\x04peer" || usize::from(auth[6]) != key.len() {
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
    Ok((host, s.read_u16().await?))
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
        let target = timeout(
            Duration::from_secs(3),
            authorize(&mut stream, self.peer.password.expose_secret()),
        )
        .await??;
        self.plan.refresh(&self.runtime, &self.peer);
        let host = self.plan.routes.allowed.get(&target).ok_or_else(denied)?;

        let accepted = [5, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        if self.plan.path == NetworkPath::Desktop {
            if let Ok(Ok((mut wire, _))) = timeout(
                Duration::from_secs(2),
                connect(&self.socket, host, target.1),
            )
            .await
            {
                stream.write_all(&accepted).await?;
                let _transfer = self.activity.open(target, true);
                copy_bidirectional(&mut stream, &mut wire).await?;
                return Ok(());
            }
            let _ = self.failed.try_send(());
        }
        // Only resolve locally when actually dialing from the server.
        let addr = timeout(Duration::from_secs(3), self.resolve(host, target.1)).await??;
        // No application bytes have been sent. Never replay an open stream.
        let mut direct = timeout(Duration::from_secs(3), TcpStream::connect(addr)).await??;
        direct.set_nodelay(true)?;
        // Failure to tune optional socket settings must not break a healthy route.
        let _ = keepalive(&direct);
        stream.write_all(&accepted).await?;
        let _transfer = self.activity.open(target, false);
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
