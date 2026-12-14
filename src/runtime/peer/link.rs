//! The SSH session owns a single private socket lease. Neither credentials nor
//! application traffic appear in the command line or in lease messages.
use super::{Error, Settings};
use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};

pub fn socket_dir(state: &Path) -> Result<PathBuf, Error> {
    if Settings::load(state)?.is_none() {
        return Err(Error::PeerUnavailable);
    }
    private_directory(state)
}

/// OpenSSH needs a stream-local path with room for a slash, nonce and suffix.
pub(super) fn private_directory(state: &Path) -> Result<PathBuf, Error> {
    let path = fs::canonicalize(super::workspace(state)?).map_err(|_| Error::PeerDirectory)?;
    let meta = fs::metadata(&path).map_err(|_| Error::PeerDirectory)?;
    let bytes = path.as_os_str().as_encoded_bytes();
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
        || bytes.len() + "/0000000000000000.sock".len() > 107
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(b))
    {
        return Err(Error::PeerDirectory);
    }
    Ok(path)
}

fn socket(path: &Path) -> io::Result<fs::Metadata> {
    let m = fs::symlink_metadata(path)?;
    if m.file_type().is_socket()
        && m.uid() == rustix::process::geteuid().as_raw()
        && m.mode() & 0o077 == 0
    {
        Ok(m)
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

struct Lease {
    dir: PathBuf,
    pending: PathBuf,
    inode: u64,
}
impl Drop for Lease {
    fn drop(&mut self) {
        for p in [&self.pending, &self.dir.join("peer.sock")] {
            if socket(p).is_ok_and(|m| m.ino() == self.inode) {
                let _ = fs::remove_file(p);
            }
        }
    }
}

pub async fn attach(state: &Path, nonce: &str) -> Result<(), Error> {
    if nonce.len() != 16 || !nonce.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::PeerUnavailable);
    }
    let dir = socket_dir(state)?;
    let pending = dir.join(format!("{nonce}.sock"));
    let path = dir.join("peer.sock");
    let inode = socket(&pending).map_err(|_| Error::PeerUnavailable)?.ino();
    let lease = Lease {
        dir,
        pending,
        inode,
    };
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(lease.dir.join("peer.lock"))
        .map_err(|_| Error::SessionLock)?;
    if !matches!(fs4::FileExt::try_lock(&lock), Ok(())) {
        return Err(Error::SessionBusy);
    }
    if (path.symlink_metadata().is_ok() && socket(&path).is_err()) || !alive(&lease.pending).await {
        return Err(Error::PeerUnavailable);
    }
    fs::rename(&lease.pending, &path).map_err(|_| Error::PeerUnavailable)?;
    println!("READY");
    // Use bounded poll calls so a dead SSH client or a local signal cannot
    // leave the lease behind. Do not schedule an unbounded Tokio stdin read.
    use std::io::{Read, Write};
    let mut deadline = Instant::now() + Duration::from_secs(25);
    let mut buf = [0u8; 1];
    loop {
        // Disabling lending while the proxy is stopped also revokes a live
        // desktop lease. Never keep a lost or replaced socket alive.
        if Settings::load(state)?.is_none() || !socket(&path).is_ok_and(|m| m.ino() == inode) {
            break;
        }
        let input = io::stdin();
        let mut fds = [rustix::event::PollFd::new(
            &input,
            rustix::event::PollFlags::IN,
        )];
        let limit = rustix::event::Timespec {
            tv_sec: 1,
            tv_nsec: 0,
        };
        match rustix::event::poll(&mut fds, Some(&limit)) {
            Ok(0) if Instant::now() < deadline => {
                tokio::task::yield_now().await;
                continue;
            }
            Err(_) | Ok(0) => break,
            _ => {}
        }
        if input.lock().read_exact(&mut buf).is_err() || buf != [1] {
            break;
        }
        deadline = Instant::now() + Duration::from_secs(25);
        if io::stdout()
            .write_all(&[1])
            .and_then(|()| io::stdout().flush())
            .is_err()
        {
            break;
        }
    }
    Ok(())
}

pub(super) async fn connect(path: &Path) -> io::Result<UnixStream> {
    socket(path)?;
    let mut s = UnixStream::connect(path).await?;
    s.write_all(&[5, 1, 0]).await?;
    let mut answer = [0; 2];
    s.read_exact(&mut answer).await?;
    if answer != [5, 0] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(s)
}

pub(super) async fn alive(path: &Path) -> bool {
    matches!(
        timeout(Duration::from_millis(1100), connect(path)).await,
        Ok(Ok(_))
    )
}
