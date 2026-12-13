//! A bounded TCP-only SOCKS5 adapter for Mihomo's upstream dialer. Connects
//! only to an enrolled node's endpoint. TLS and proxy credentials stay in core.
use super::{ApiClient, Endpoint, Error, NetworkPath, TRANSPORT, config, link, supervisor::Plan};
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
    sync::{mpsc, watch},
    time::timeout,
};

#[derive(Default, Clone)]
pub(super) struct Routes {
    allowed: Arc<BTreeMap<(String, u16), String>>,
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
        let allowed = config::sequence(&root, "proxies")
            .iter()
            .filter(|p| p["dialer-proxy"].as_str() == Some(TRANSPORT))
            .filter_map(|p| {
                let host = p["server"].as_str()?;
                let port = u16::try_from(p["port"].as_u64()?).ok()?;
                Some(((normalize(host), port), config::lookup(&root, host)?))
            })
            .collect();
        Ok(Self {
            allowed: Arc::new(allowed),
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
    pub state: watch::Receiver<Plan>,
    pub failed: mpsc::Sender<()>,
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

// RFC 1928 CONNECT + RFC 1929 user/password. No BIND or UDP association.
async fn authorize(s: &mut TcpStream, key: &str) -> io::Result<(String, u16)> {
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

    async fn connect(&self, addr: SocketAddr) -> io::Result<UnixStream> {
        let mut wire = link::connect(&self.socket).await?;
        let mut req = vec![5, 1, 0];
        match addr.ip() {
            IpAddr::V4(ip) => {
                req.push(1);
                req.extend(ip.octets());
            }
            IpAddr::V6(ip) => {
                req.push(4);
                req.extend(ip.octets());
            }
        }
        req.extend(addr.port().to_be_bytes());
        wire.write_all(&req).await?;
        let mut result = [0; 10];
        wire.read_exact(&mut result).await?;
        if result[..4] != [5, 0, 0, 1] {
            return Err(io::ErrorKind::ConnectionRefused.into());
        }
        Ok(wire)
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
        let addr = timeout(Duration::from_secs(3), self.resolve(host, target.1)).await??;
        let accepted = [5, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        if self.plan.path == NetworkPath::Desktop {
            if let Ok(Ok(mut wire)) = timeout(Duration::from_secs(2), self.connect(addr)).await {
                stream.write_all(&accepted).await?;
                tokio::select! {
                    result = copy_bidirectional(&mut stream, &mut wire) => { result?; }
                    _ = self.state.wait_for(|p| p.generation != self.plan.generation) => {}
                }
                return Ok(());
            }
            let _ = self.failed.try_send(());
        }
        // Both paths share the same server-side resolution and protocol.
        // No application bytes have been sent. Never replay an open stream.
        let mut direct = timeout(Duration::from_secs(3), TcpStream::connect(addr)).await??;
        direct.set_nodelay(true)?;
        stream.write_all(&accepted).await?;
        copy_bidirectional(&mut stream, &mut direct).await?;
        Ok(())
    }
}
