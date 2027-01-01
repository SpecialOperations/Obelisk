//! What a Game session of an Xbox game holds of its player's account, for as
//! long as the game runs: the licence that opens its sealed programs, and the
//! tickets its runtime signs the player in to Xbox Live with.
//!
//! A package keeps its programs encrypted on disk, as Windows does, and
//! Obelisk never writes them decrypted into the installation: each launch
//! asks the Store a licence, which it grants only while the account is
//! entitled to the game, and opens the programs into a private folder that
//! lives as long as the Game session.
use std::{
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

use obelisk_core::install::{checked_file_path, ensure_directory};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
};

use crate::{
    XboxError,
    client::Application,
    content::{HEADER_FILE, installed_path},
    http,
    upstream::{
        Account, CLIENT_ID, FRAME_MAGIC, Package, RuntimeRequest, SignInTickets, runtime_request,
        tickets_payload,
    },
};

/// The market a licence is asked for: any.
const LICENCE_MARKET: &str = "neutral";
/// The largest payload a frame of the runtime's protocol carries.
const MAX_PAYLOAD: usize = 0xffff;
/// Connections of a game's processes served at once.
const CONNECTIONS: usize = 16;
/// A frame's type answers as the type that follows it.
const ANSWER: u16 = 1;
/// The frame that answers a request for tickets.
const TICKETS_ANSWER: u16 = 4;

/// One account, as the Game sessions of its games use it.
pub struct Player {
    account: Account,
}

impl Player {
    /// The player `record` holds: the record of the account's credentials.
    pub fn of(record: &str) -> Result<Self, XboxError> {
        Ok(Self {
            account: Account::restore(record, http::client()?)?,
        })
    }

    /// The record of the account now: its tokens may have rotated.
    pub fn record(&self) -> String {
        self.account.record()
    }

    /// Opens the sealed programs of the installation in `install` into
    /// `folder`, each at the path it has in the installation, and returns
    /// those paths. `NotEntitled` when the Store grants the account no
    /// licence of the game any more. `folder` must be private, and is the
    /// caller's to remove once the game exits.
    pub async fn unseal(&self, install: &Path, folder: &Path) -> Result<Vec<PathBuf>, XboxError> {
        let header = checked_file_path(install, Path::new(HEADER_FILE))?;
        let header = tokio::fs::File::open(header)
            .await
            .map_err(|_| XboxError::Service {
                message: "backend.xbox.launch.incompleteInstallation".into(),
            })?;
        let package = Package::read(header).await?;
        let key = self
            .account
            .content_key(&package.content_id(), LICENCE_MARKET)
            .await?;
        let mut opened = Vec::new();
        for file in package.files().iter().filter(|file| file.sealed) {
            let relative = installed_path(file)?;
            let sealed = checked_file_path(install, &relative)?;
            if let Some(parent) = relative.parent() {
                let parent = ensure_directory(folder, parent)?;
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
            }
            let plain = checked_file_path(folder, &relative)?;
            let mut reader = tokio::fs::File::open(sealed).await?;
            let mut writer = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(plain)
                .await?;
            package.unseal(&mut reader, &mut writer, file, &key).await?;
            writer.flush().await?;
            opened.push(relative);
        }
        Ok(opened)
    }

    /// Answers the game's runtime at `socket`, a path in a private folder,
    /// until the returned host is dropped: the runtime asks the tickets it
    /// signs the player in with there, as it asks Xodus's own service. Only
    /// the tickets of `application`, the game's own, are given out.
    pub fn host(&self, socket: &Path, application: Option<Application>) -> Result<Host, XboxError> {
        Host::of(self.account.clone(), socket, application)
    }
}

/// Who holds the tickets a game's runtime asks for: the player's account.
/// Tests replace it.
trait Tickets: Clone + Send + Sync + 'static {
    /// The tickets that sign the player in as the Microsoft account
    /// application `client_id` names.
    fn tickets(
        &self,
        client_id: &str,
        full_trust: bool,
    ) -> impl Future<Output = Result<SignInTickets, XboxError>> + Send;
}

impl Tickets for Account {
    fn tickets(
        &self,
        client_id: &str,
        full_trust: bool,
    ) -> impl Future<Output = Result<SignInTickets, XboxError>> + Send {
        self.sign_in_tickets(client_id, full_trust)
    }
}

/// The runtime's host while a game runs. Dropping it ends it.
pub struct Host {
    serving: JoinHandle<()>,
    socket: PathBuf,
}

impl Host {
    /// Answers the runtime at `socket` with the tickets `account` holds for
    /// `application`.
    fn of(
        account: impl Tickets,
        socket: &Path,
        application: Option<Application>,
    ) -> Result<Self, XboxError> {
        // Only the folder's owner reaches the socket, and is answered.
        let owner = socket
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
            .metadata()?
            .uid();
        // No game is the Xbox app, whose tickets open all of Xbox Live.
        let application =
            application.filter(|game| !game.client_id.eq_ignore_ascii_case(CLIENT_ID));
        let listener = UnixListener::bind(socket)?;
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
        let serving = tokio::spawn(async move {
            let connections = Arc::new(Semaphore::new(CONNECTIONS));
            // Dropped with the host, so no connection outlives the game.
            let mut served = JoinSet::new();
            loop {
                let Ok(permit) = connections.clone().acquire_owned().await else {
                    return;
                };
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                if stream.peer_cred().map(|peer| peer.uid()).ok() != Some(owner) {
                    continue;
                }
                while served.try_join_next().is_some() {}
                let account = account.clone();
                let application = application.clone();
                served.spawn(async move {
                    let _permit = permit;
                    let _ = serve(stream, &account, application.as_ref()).await;
                });
            }
        });
        Ok(Self {
            serving,
            socket: socket.to_owned(),
        })
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.serving.abort();
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Answers the frames of one connection until it closes or says what no
/// runtime says.
async fn serve(
    mut stream: UnixStream,
    account: &impl Tickets,
    application: Option<&Application>,
) -> io::Result<()> {
    loop {
        let mut header = [0; 8];
        stream.read_exact(&mut header).await?;
        let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let kind = u16::from_le_bytes([header[4], header[5]]);
        let size = usize::from(u16::from_le_bytes([header[6], header[7]]));
        if magic != FRAME_MAGIC {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut payload = vec![0; size];
        stream.read_exact(&mut payload).await?;
        let (answer, payload) = match runtime_request(kind, &payload) {
            RuntimeRequest::Ping => (kind + ANSWER, payload),
            RuntimeRequest::Tickets {
                client_id,
                full_trust,
            } => {
                let asked = Application {
                    client_id,
                    full_trust,
                };
                // An empty answer tells the runtime no ticket came. Any
                // process of the player's can connect, so the game's own
                // application is the only one answered.
                let payload = match application == Some(&asked) {
                    true => tickets(account, &asked).await.unwrap_or_default(),
                    false => Vec::new(),
                };
                (TICKETS_ANSWER, payload)
            }
            RuntimeRequest::Unknown => return Err(io::ErrorKind::InvalidData.into()),
        };
        stream.write_all(&frame(answer, &payload)?).await?;
    }
}

/// The payload that answers a request for the tickets of `application`.
async fn tickets(account: &impl Tickets, application: &Application) -> Result<Vec<u8>, XboxError> {
    let client_id = &application.client_id;
    // The application names a request to Microsoft.
    let named = !client_id.is_empty()
        && client_id.len() <= 64
        && client_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if !named {
        return Err(XboxError::Protocol);
    }
    tickets_payload(account.tickets(client_id, application.full_trust).await?)
}

/// A frame of the runtime's protocol: its magic, its type and its payload's
/// size, little-endian, then the payload.
fn frame(kind: u16, payload: &[u8]) -> io::Result<Vec<u8>> {
    if payload.len() > MAX_PAYLOAD {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut frame = Vec::with_capacity(8 + payload.len());
    frame.extend(FRAME_MAGIC.to_le_bytes());
    frame.extend(kind.to_le_bytes());
    frame.extend((payload.len() as u16).to_le_bytes());
    frame.extend(payload);
    Ok(frame)
}

#[cfg(test)]
mod tests;
