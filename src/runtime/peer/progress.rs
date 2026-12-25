//! Only a newly opened AnyTLS wire owes an immediate handshake reply.
//! Never impose an idle deadline on established application traffic.
use std::{
    io,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy},
    net::TcpStream,
    sync::mpsc,
    time::timeout,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Signal {
    Dial,
    Silent,
    Guard,
    Pending(String),
}

pub(super) fn tracing() -> bool {
    std::env::var_os("MIHOTERM_PEER_DIAGNOSTICS").as_deref() == Some(std::ffi::OsStr::new("1"))
}

async fn first_reply(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<u8> {
    timeout(Duration::from_secs(4), reader.read_u8()).await?
}

pub(super) async fn relay(
    core: TcpStream,
    wire: impl AsyncRead + AsyncWrite + Unpin,
    started: Instant,
    active_desktop: bool,
    feedback: &mpsc::Sender<Signal>,
) -> io::Result<()> {
    let (mut from_core, mut to_core) = core.into_split();
    let (mut upstream, mut outbound) = tokio::io::split(wire);
    let connected = Instant::now();
    let send = async {
        copy(&mut from_core, &mut outbound).await?;
        outbound.shutdown().await
    };
    let receive = async {
        let byte = match first_reply(&mut upstream).await {
            Ok(b) => b,
            Err(e) => {
                if active_desktop {
                    let _ = feedback.try_send(Signal::Silent);
                }
                if tracing() {
                    eprintln!(
                        "mihoterm: AnyTLS first reply failed after {}ms ({})",
                        connected.elapsed().as_millis(),
                        e.kind()
                    );
                }
                return Err(e);
            }
        };
        if tracing() {
            eprintln!(
                "mihoterm: AnyTLS adapter {}ms first reply {}ms",
                connected.duration_since(started).as_millis(),
                connected.elapsed().as_millis()
            );
        }
        to_core.write_u8(byte).await?;
        copy(&mut upstream, &mut to_core).await?;
        to_core.shutdown().await
    };
    tokio::try_join!(send, receive)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn silent_wire_expires_without_touching_a_sibling() {
        let (_silent, mut reader) = tokio::io::duplex(8);
        let (mut writer, mut sibling) = tokio::io::duplex(8);
        assert_eq!(
            first_reply(&mut reader).await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        writer.write_u8(22).await.unwrap();
        assert_eq!(first_reply(&mut sibling).await.unwrap(), 22);
    }
}
