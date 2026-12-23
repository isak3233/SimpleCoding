use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use russh::{
    client,
    keys::{PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate},
};
use sc_core::{
    pairing::Pairing,
    protocol::{ClientMsg, ServerMsg},
};
use std::{sync::mpsc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{Message, client::IntoClientRequest},
};

struct Pin(PublicKey);
impl client::Handler for Pin {
    type Error = anyhow::Error;
    async fn check_server_key(&mut self, server: &PublicKeyOrCertificate) -> Result<bool> {
        ensure!(
            matches!(server,PublicKeyOrCertificate::PublicKey{key,..} if key.key_data()==self.0.key_data()),
            "SSH host key mismatch. Verify the VM before pairing again."
        );
        Ok(true)
    }
}

pub enum Update {
    Synced(crate::sync::Cache),
    SyncIssue(String),
    Online,
    Offline(String),
    Data(ServerMsg),
}
pub struct Link {
    pub refresh: tokio::sync::mpsc::Sender<()>,
    pub send: UnboundedSender<ClientMsg>,
    pub updates: mpsc::Receiver<Update>,
    job: tokio::task::JoinHandle<()>,
}
impl Drop for Link {
    fn drop(&mut self) {
        self.job.abort()
    }
}
impl Link {
    /// En länk utan server: testet läser det som skickas.
    #[cfg(test)]
    pub fn test(
        runtime: &tokio::runtime::Runtime,
    ) -> (Self, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
        let (send, messages) = unbounded_channel();
        let (_, updates) = mpsc::channel();
        let (refresh, _) = tokio::sync::mpsc::channel(1);
        let link = Link {
            refresh,
            send,
            updates,
            job: runtime.spawn(async {}),
        };
        (link, messages)
    }
    pub fn connect(
        runtime: &tokio::runtime::Runtime,
        p: Pairing,
        path: std::path::PathBuf,
    ) -> Self {
        let (send, mut messages) = unbounded_channel();
        let (tx, updates) = mpsc::channel();
        let (refresh, mut pulls) = tokio::sync::mpsc::channel(1);
        let job = runtime.spawn(async move {
            loop {
                let result = async {
                    let (ssh, stream) = timeout(Duration::from_secs(20), tunnel(&p))
                        .await
                        .context("SSH connection timed out")??;
                    let sync = async {
                        while pulls.recv().await.is_some() {
                            let result = timeout(Duration::from_secs(90), pull(&ssh, &p, &path)).await;
                            let update = match result {
                                Ok(Ok(cache)) => Update::Synced(cache),
                                Ok(Err(e)) => Update::SyncIssue(e.to_string()),
                                Err(_) => Update::SyncIssue("Sync timed out".into()),
                            };
                            if tx.send(update).is_err() {
                                break;
                            }
                        }
                    };
                    tokio::select! {
                        result = websocket(stream, p.daemon_port, &p.token, &mut messages, &tx) => result,
                        _ = sync => Ok(()),
                    }
                }
                .await;
                let reason = result
                    .err()
                    .map(|e| format!("{e:#}"))
                    .unwrap_or_else(|| "Disconnected".into());
                if tx.send(Update::Offline(reason)).is_err() {
                    break;
                }
                sleep(Duration::from_secs(4)).await;
            }
        });
        Self {
            refresh,
            send,
            updates,
            job,
        }
    }
}
async fn pull(
    ssh: &client::Handle<Pin>,
    p: &Pairing,
    path: &std::path::Path,
) -> Result<crate::sync::Cache> {
    let mut cache: crate::sync::Cache = std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let start = cache.rev;
    loop {
        let channel = ssh
            .channel_open_direct_tcpip("127.0.0.1", p.sync_port.into(), "127.0.0.1", 0)
            .await
            .context("Pair again to see chats from your computers")?;
        if !cache
            .pull_page(channel.into_stream(), p.sync_port, &p.token)
            .await?
        {
            break;
        }
    }
    if cache.rev != start {
        let tmp = path.with_extension("partial");
        std::fs::write(&tmp, serde_json::to_vec(&cache)?)?;
        std::fs::rename(tmp, path)?;
    }
    Ok(cache)
}
async fn tunnel(p: &Pairing) -> Result<(client::Handle<Pin>, impl AsyncRead + AsyncWrite + Unpin)> {
    let config = client::Config {
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        ..Default::default()
    };
    let pin = Pin(PublicKey::from_openssh(&p.host_key)?);
    let mut ssh = client::connect(config.into(), (p.host.as_str(), p.ssh_port), pin)
        .await
        .context("SSH connection failed")?;
    let key = PrivateKey::from_openssh(&p.key)?;
    ensure!(
        ssh.authenticate_publickey(&p.user, PrivateKeyWithHashAlg::new(key.into(), None))
            .await?
            .success(),
        "SSH key rejected"
    );
    let ch = ssh
        .channel_open_direct_tcpip("127.0.0.1", p.daemon_port.into(), "127.0.0.1", 0)
        .await
        .context("Cannot reach the VM daemon")?;
    Ok((ssh, ch.into_stream()))
}

async fn websocket(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    port: u16,
    token: &str,
    messages: &mut UnboundedReceiver<ClientMsg>,
    tx: &mpsc::Sender<Update>,
) -> Result<()> {
    let mut req = format!("ws://127.0.0.1:{port}/ws").into_client_request()?;
    req.headers_mut()
        .insert("x-simplecoding-client", "android".parse()?);
    req.headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse()?);
    let (mut socket, _) = timeout(Duration::from_secs(10), client_async(req, stream)).await??;
    // Never replay stale Start/Cancel requests after a disconnect.
    while messages.try_recv().is_ok() {}
    tx.send(Update::Online).ok();
    loop {
        tokio::select! {
            msg = messages.recv() => {
                let Some(msg) = msg else { return Ok(()) };
                socket.send(Message::Text(serde_json::to_string(&msg)?.into())).await?;
            }
            frame = socket.next() => match frame.transpose()? {
                Some(Message::Text(t)) => {
                    if let Ok(msg)=serde_json::from_str(&t) && tx.send(Update::Data(msg)).is_err() {
                        return Ok(());
                    }
                }
                Some(Message::Close(_)) | None => bail!("Daemon disconnected"),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "Requires a disposable localhost daemon and empty project"]
async fn direct_daemon() -> Result<()> {
    use sc_core::{AgentEvent, RunStatus};
    let port = std::env::var("TEST_PORT")?.parse::<u16>()?;
    ensure!(port != 7879);
    let token = std::env::var("SIMPLECODING_TOKEN")?;
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    let (send, mut messages) = unbounded_channel();
    let (tx, rx) = mpsc::channel();
    let client =
        tokio::spawn(async move { websocket(stream, port, &token, &mut messages, &tx).await });
    let mut chat = crate::chat::Chat::new(
        crate::session(&std::env::var("TEST_PROJECT")?, 0, "haiku", false),
        None,
        None,
    );
    let mut started = false;
    let mut user = false;
    loop {
        match rx.try_recv() {
            Ok(Update::Online) => send.send(ClientMsg::Sessions)?,
            Ok(Update::Data(ServerMsg::Sessions { sessions, .. })) => {
                if started {
                    ensure!(
                        sessions
                            .iter()
                            .any(|s| s.session_id == chat.info.session_id)
                    );
                    break;
                }
                ensure!(sessions.is_empty());
                started = true;
                send.send(chat.start("Reply with OK".into()))?;
            }
            Ok(Update::Data(msg)) => {
                if matches!(
                    msg,
                    ServerMsg::Event {
                        event: AgentEvent::User { .. },
                        ..
                    }
                ) {
                    user = true
                }
                if let ServerMsg::Done { status, .. } = &msg {
                    ensure!(
                        user && *status == RunStatus::Done,
                        "Run ended with {status:?}"
                    );
                    send.send(ClientMsg::Sessions)?
                }
                chat.apply(msg);
            }
            _ => {
                if client.is_finished() {
                    return client.await?;
                }
                sleep(Duration::from_millis(20)).await;
            }
        }
    }
    ensure!(
        chat.items
            .iter()
            .any(|i| i.text.contains("OK") && i.label != "You")
    );
    println!(
        "Sessions, Start, {} sequenced events including Done, Sessions",
        chat.seq
    );
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn host_pin_rejects_key_changes() {
    use russh::{client::Handler, keys::ssh_key::private::Ed25519Keypair};
    let public = |byte| {
        PrivateKey::from(Ed25519Keypair::from_seed(&[byte; 32]))
            .public_key()
            .clone()
    };
    let mut pin = Pin(public(1));
    assert!(pin.check_server_key(&public(1).into()).await.unwrap());
    assert!(
        pin.check_server_key(&public(2).into())
            .await
            .unwrap_err()
            .to_string()
            .contains("host key mismatch")
    );
}

#[cfg(test)]
#[tokio::test]
async fn authenticated_tunnel() -> Result<()> {
    use russh::{keys::ssh_key::private::Ed25519Keypair, server};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct Vm(PublicKey);
    impl server::Handler for Vm {
        type Error = anyhow::Error;
        async fn auth_publickey(
            &mut self,
            user: &str,
            key: server::VerifiedPublicKey<'_>,
        ) -> Result<server::Auth> {
            ensure!(user == "test" && self.0.key_data() == key.public_key.key_data());
            Ok(server::Auth::Accept)
        }
        async fn channel_open_direct_tcpip(
            &mut self,
            channel: russh::Channel<server::Msg>,
            host: &str,
            port: u32,
            _: &str,
            _: u32,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<()> {
            ensure!(host == "127.0.0.1" && port == 12345);
            reply.accept().await;
            tokio::spawn(async move {
                let mut stream = channel.into_stream();
                stream.write_all(b"OK").await.unwrap();
            });
            Ok(())
        }
    }
    let host = PrivateKey::from(Ed25519Keypair::from_seed(&[1; 32]));
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[2; 32]));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let p = Pairing {
        v: 1,
        name: "test".into(),
        host: "127.0.0.1".into(),
        ssh_port: listener.local_addr()?.port(),
        user: "test".into(),
        daemon_port: 12345,
        sync_port: 7878,
        token: "test".into(),
        key: key.to_openssh(Default::default())?.to_string(),
        host_key: host.public_key().to_openssh()?,
    };
    let config = server::Config {
        keys: vec![host],
        ..Default::default()
    };
    let vm = Vm(key.public_key().clone());
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let _ = server::run_stream(config.into(), tcp, vm)
            .await
            .unwrap()
            .await;
    });
    timeout(Duration::from_secs(10), async {
        let (_ssh, mut stream) = tunnel(&p).await?;
        let mut bytes = [0; 2];
        stream.read_exact(&mut bytes).await?;
        ensure!(&bytes == b"OK");
        Ok(())
    })
    .await?
}
