//! Local IPC authentication.
//!
//! The engine's loopback port is reachable by every process on the machine,
//! including other OS users' processes. Every connection therefore proves it
//! holds a secret before any RPC is served:
//!
//! - **The IPC secret.** 32 random bytes, hex encoded in `{data_dir}/ipc-token`
//!   (mode 0600 on Unix; the data dir itself is 0700). Whoever can read it is
//!   the install's owner: the desktop app, the `godspeed` CLI subcommands and
//!   a `godspeed mcp` a person runs by hand.
//! - **Chat capabilities.** An agent run's injected `godspeed mcp` gets a key
//!   derived from the secret for that one chat (`HMAC(secret, chat id)`), not
//!   the secret itself. The engine resolves the calling chat from it and
//!   enforces that chat's limits itself (see [`Caller`]).
//!
//! The handshake is a challenge/response inside the WebSocket, so the secret
//! never crosses the socket and a captured exchange can't be replayed:
//!
//! 1. server → `{"godspeedIpc":"challenge","v":1,"nonce":S}`
//! 2. client → `{"godspeedIpc":"response","v":1,"nonce":C,"chat":?,"mac":M}`,
//!    `M = HMAC(key, "godspeed-ipc/v1/client\n" S "\n" C "\n" chat)`
//! 3. server → `{"godspeedIpc":"ok","mac":HMAC(key, "…/server\n" S "\n" C "\n" chat)}`
//!
//! The server's MAC proves to the client that it reached the real engine
//! (another user squatting the port has no key), so a client refuses to talk
//! to anything that can't produce it. MACs are compared in constant time.
//!
//! A client from before this handshake sends RPC frames straight away; it
//! gets an error reply naming the fix instead of a silent hang.

use std::io;
use std::path::{Path, PathBuf};

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// File name of the IPC secret inside the data dir.
pub const TOKEN_FILE: &str = "ipc-token";

/// Environment variable naming the file that holds an agent run's chat
/// capability (see [`ChatCapability`]). A file rather than the value itself:
/// some harnesses put their MCP config on the command line, where other
/// users can read it.
pub const CAPABILITY_FILE_ENV: &str = "GODSPEED_MCP_CAPABILITY_FILE";

/// Error text a pre-authentication client sees in reply to its first call.
pub const UPGRADE_REQUIRED: &str = "this Godspeed engine requires an authenticated client; \
     update Godspeed (and restart any running `godspeed` daemon) so both sides match";

const SECRET_BYTES: usize = 32;
const NONCE_BYTES: usize = 32;
const PROTOCOL_VERSION: u32 = 1;
const CHAT_KEY_LABEL: &[u8] = b"godspeed-chat-capability/v1\n";
const CLIENT_LABEL: &str = "godspeed-ipc/v1/client";
const SERVER_LABEL: &str = "godspeed-ipc/v1/server";
/// Prefix of an encoded chat capability.
const CAPABILITY_PREFIX: &str = "gsc1";

type HmacSha256 = Hmac<Sha256>;

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).expect("the OS random source is unavailable");
    bytes
}

fn mac(key: &[u8], parts: &[&str]) -> HmacSha256 {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            mac.update(b"\n");
        }
        mac.update(part.as_bytes());
    }
    mac
}

fn mac_hex(key: &[u8], parts: &[&str]) -> String {
    hex::encode(mac(key, parts).finalize().into_bytes())
}

/// Constant-time check of a hex MAC against `parts` under `key`.
fn verify_mac(key: &[u8], parts: &[&str], presented: &str) -> bool {
    let Ok(presented) = hex::decode(presented.trim()) else {
        return false;
    };
    mac(key, parts).verify_slice(&presented).is_ok()
}

/// The per-install IPC secret.
#[derive(Clone)]
pub struct IpcSecret([u8; SECRET_BYTES]);

impl std::fmt::Debug for IpcSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IpcSecret(<redacted>)")
    }
}

impl IpcSecret {
    /// A fresh random secret (tests, and the first engine start).
    pub fn generate() -> Self {
        Self(random_bytes())
    }

    /// `{data_dir}/ipc-token`.
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(TOKEN_FILE)
    }

    fn parse(text: &str) -> Option<Self> {
        let bytes = hex::decode(text.trim()).ok()?;
        Some(Self(bytes.try_into().ok()?))
    }

    /// Read the install's secret (clients). The error says what to do.
    pub fn load(data_dir: &Path) -> io::Result<Self> {
        let path = Self::path(data_dir);
        let text = std::fs::read_to_string(&path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "can't read the Godspeed IPC token at {} ({error}); start Godspeed or `godspeed headless` once to create it",
                    path.display()
                ),
            )
        })?;
        Self::parse(&text).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "the Godspeed IPC token at {} is malformed; delete it and restart Godspeed",
                    path.display()
                ),
            )
        })
    }

    /// Read the secret, creating it (0600) on first start (the engine).
    /// Concurrent first starts agree on one secret: the file is published
    /// with a link that fails when another process got there first.
    pub fn load_or_create(data_dir: &Path) -> io::Result<Self> {
        let path = Self::path(data_dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                if let Some(secret) = Self::parse(&text) {
                    restrict_to_owner(&path);
                    return Ok(secret);
                }
                tracing::warn!(path = %path.display(), "replacing a malformed IPC token");
                std::fs::remove_file(&path)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        std::fs::create_dir_all(data_dir)?;
        let secret = Self::generate();
        let tmp = data_dir.join(format!(
            ".{TOKEN_FILE}.{}.{}.tmp",
            std::process::id(),
            hex::encode(random_bytes::<6>())
        ));
        write_private(&tmp, format!("{}\n", hex::encode(secret.0)).as_bytes())?;
        let published = std::fs::hard_link(&tmp, &path);
        let _ = std::fs::remove_file(&tmp);
        match published {
            Ok(()) => Ok(secret),
            // Another engine won the race: use its secret.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Self::load(data_dir),
            Err(error) => Err(error),
        }
    }

    /// The capability key for one chat's agent runs.
    pub fn chat_capability(&self, chat_id: &str) -> ChatCapability {
        let mut mac = HmacSha256::new_from_slice(&self.0).expect("HMAC takes any key length");
        mac.update(CHAT_KEY_LABEL);
        mac.update(chat_id.as_bytes());
        ChatCapability {
            chat_id: chat_id.to_owned(),
            key: mac.finalize().into_bytes().into(),
        }
    }

    /// Constant-time check of an HTTP `Authorization: Bearer <hex>` value.
    pub fn matches_bearer(&self, header: Option<&str>) -> bool {
        let Some(token) = header.and_then(|h| h.trim().strip_prefix("Bearer ")) else {
            return false;
        };
        let Ok(presented) = hex::decode(token.trim()) else {
            return false;
        };
        // Compare tags of a fixed message under each key: constant-time
        // without a dedicated crate.
        let tag = |key: &[u8]| {
            let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
            mac.update(b"godspeed-ipc/v1/bearer");
            mac
        };
        let theirs = tag(&presented).finalize().into_bytes();
        presented.len() == SECRET_BYTES && tag(&self.0).verify_slice(&theirs).is_ok()
    }

    /// `Authorization` header value for plain HTTP requests to the IPC port.
    pub fn bearer(&self) -> String {
        format!("Bearer {}", hex::encode(self.0))
    }
}

/// A key that authenticates as one chat's agent (see the module docs).
#[derive(Clone, PartialEq, Eq)]
pub struct ChatCapability {
    chat_id: String,
    key: [u8; 32],
}

impl std::fmt::Debug for ChatCapability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatCapability")
            .field("chat_id", &self.chat_id)
            .field("key", &"<redacted>")
            .finish()
    }
}

impl ChatCapability {
    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    /// `gsc1:<hex key>:<chat id>`, the capability file's contents.
    pub fn encode(&self) -> String {
        format!("{CAPABILITY_PREFIX}:{}:{}", hex::encode(self.key), self.chat_id)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().splitn(3, ':');
        if parts.next()? != CAPABILITY_PREFIX {
            return None;
        }
        let key: [u8; 32] = hex::decode(parts.next()?).ok()?.try_into().ok()?;
        let chat_id = parts.next()?.to_owned();
        (!chat_id.is_empty()).then_some(Self { chat_id, key })
    }

    /// Write the capability to `path`, readable by the owner only.
    pub fn write_file(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("{}.tmp", hex::encode(random_bytes::<6>())));
        write_private(&tmp, self.encode().as_bytes())?;
        std::fs::rename(&tmp, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    pub fn read_file(path: &Path) -> io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("malformed Godspeed capability file {}", path.display()),
            )
        })
    }
}

/// What a client authenticates with.
#[derive(Debug, Clone)]
pub enum IpcCredential {
    /// The install's secret: full access.
    Owner(IpcSecret),
    /// One chat's agent: the engine enforces that chat's limits.
    Chat(ChatCapability),
}

impl IpcCredential {
    fn key(&self) -> &[u8] {
        match self {
            Self::Owner(secret) => &secret.0,
            Self::Chat(capability) => &capability.key,
        }
    }

    fn chat(&self) -> Option<&str> {
        match self {
            Self::Owner(_) => None,
            Self::Chat(capability) => Some(&capability.chat_id),
        }
    }
}

/// Who sent the RPC being served. Transports other than the authenticated
/// IPC socket (the in-process window, the device relay) are the owner.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Caller {
    #[default]
    Owner,
    /// An agent run of this chat, through its injected `godspeed mcp`.
    Chat(String),
}

impl Caller {
    pub fn chat_id(&self) -> Option<&str> {
        match self {
            Self::Owner => None,
            Self::Chat(id) => Some(id),
        }
    }
}

tokio::task_local! {
    static CALLER: Caller;
}

/// The caller of the request being handled (`Owner` outside any IPC scope).
pub fn current_caller() -> Caller {
    CALLER.try_with(Clone::clone).unwrap_or_default()
}

/// Run `future` as `caller` (what [`current_caller`] reports inside it).
pub async fn with_caller<F: std::future::Future>(caller: Caller, future: F) -> F::Output {
    CALLER.scope(caller, future).await
}

/// Handshake frames. `godspeedIpc` is the tag so none of them parses as an
/// RPC frame on an older peer.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "godspeedIpc", rename_all = "camelCase")]
pub(crate) enum Handshake {
    Challenge {
        v: u32,
        nonce: String,
    },
    Response {
        v: u32,
        nonce: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<String>,
        mac: String,
    },
    Ok {
        mac: String,
    },
    Denied {
        error: String,
    },
}

/// Server state for one connection's handshake.
pub(crate) struct ServerChallenge {
    nonce: String,
}

impl ServerChallenge {
    pub(crate) fn new() -> Self {
        Self {
            nonce: hex::encode(random_bytes::<NONCE_BYTES>()),
        }
    }

    pub(crate) fn frame(&self) -> String {
        serde_json::to_string(&Handshake::Challenge {
            v: PROTOCOL_VERSION,
            nonce: self.nonce.clone(),
        })
        .expect("handshake frames serialize")
    }

    /// Check the client's response. `Ok` carries who it is and the frame
    /// proving the server's own identity.
    pub(crate) fn verify(&self, secret: &IpcSecret, text: &str) -> Result<(Caller, String), String> {
        let Ok(Handshake::Response {
            v,
            nonce,
            chat,
            mac,
        }) = serde_json::from_str::<Handshake>(text)
        else {
            return Err(UPGRADE_REQUIRED.into());
        };
        if v != PROTOCOL_VERSION {
            return Err(format!(
                "unsupported IPC authentication version {v}; update Godspeed"
            ));
        }
        let chat = chat.filter(|c| !c.is_empty());
        let credential = match &chat {
            None => IpcCredential::Owner(secret.clone()),
            Some(chat_id) => IpcCredential::Chat(secret.chat_capability(chat_id)),
        };
        let chat_part = chat.as_deref().unwrap_or("");
        if !verify_mac(
            credential.key(),
            &[CLIENT_LABEL, &self.nonce, &nonce, chat_part],
            &mac,
        ) {
            return Err("IPC authentication failed: wrong token".into());
        }
        let proof = serde_json::to_string(&Handshake::Ok {
            mac: mac_hex(
                credential.key(),
                &[SERVER_LABEL, &self.nonce, &nonce, chat_part],
            ),
        })
        .expect("handshake frames serialize");
        let caller = match chat {
            None => Caller::Owner,
            Some(chat_id) => Caller::Chat(chat_id),
        };
        Ok((caller, proof))
    }
}

pub(crate) fn denied_frame(error: &str) -> String {
    serde_json::to_string(&Handshake::Denied {
        error: error.to_owned(),
    })
    .expect("handshake frames serialize")
}

/// Client side: answer the server's challenge. Returns the response frame
/// and a verifier for the server's proof.
pub(crate) fn respond(
    credential: &IpcCredential,
    challenge: &str,
) -> Result<(String, impl FnOnce(&str) -> Result<(), String> + use<>), String> {
    let server_nonce = match serde_json::from_str::<Handshake>(challenge) {
        Ok(Handshake::Challenge { v, nonce }) if v == PROTOCOL_VERSION => nonce,
        Ok(Handshake::Challenge { v, .. }) => {
            return Err(format!(
                "the engine speaks IPC authentication version {v}; update Godspeed"
            ));
        }
        _ => return Err(NOT_AN_ENGINE.into()),
    };
    let client_nonce = hex::encode(random_bytes::<NONCE_BYTES>());
    let chat = credential.chat().unwrap_or("").to_owned();
    let response = serde_json::to_string(&Handshake::Response {
        v: PROTOCOL_VERSION,
        nonce: client_nonce.clone(),
        chat: credential.chat().map(str::to_owned),
        mac: mac_hex(
            credential.key(),
            &[CLIENT_LABEL, &server_nonce, &client_nonce, &chat],
        ),
    })
    .expect("handshake frames serialize");
    let key = credential.key().to_vec();
    let verify = move |reply: &str| match serde_json::from_str::<Handshake>(reply) {
        Ok(Handshake::Ok { mac })
            if verify_mac(&key, &[SERVER_LABEL, &server_nonce, &client_nonce, &chat], &mac) =>
        {
            Ok(())
        }
        Ok(Handshake::Ok { .. }) => Err(NOT_AN_ENGINE.into()),
        Ok(Handshake::Denied { error }) => Err(error),
        _ => Err(NOT_AN_ENGINE.into()),
    };
    Ok((response, verify))
}

/// What a client reports when the listener can't prove it is this install's
/// engine (another program, or another user, holds the port).
pub(crate) const NOT_AN_ENGINE: &str = "the program on the Godspeed IPC port could not prove it is \
     your Godspeed engine (another program or user may hold the port, or the IPC token changed); \
     refusing to talk to it";

/// The error when the listener never sends a challenge.
pub(crate) const NO_CHALLENGE: &str = "the engine on the IPC port didn't start authentication; \
     it may be an older Godspeed: update it and restart the daemon";

fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// Best effort: a secret file someone loosened goes back to 0600.
fn restrict_to_owner(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path)
            && meta.permissions().mode() & 0o077 != 0
        {
            match std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
                Ok(()) => tracing::warn!(path = %path.display(), "tightened IPC token permissions to 0600"),
                Err(error) => tracing::warn!(path = %path.display(), %error, "could not tighten IPC token permissions"),
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_is_created_once_private_and_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let first = IpcSecret::load_or_create(dir.path()).unwrap();
        let again = IpcSecret::load_or_create(dir.path()).unwrap();
        let read = IpcSecret::load(dir.path()).unwrap();
        assert_eq!(first.0, again.0);
        assert_eq!(first.0, read.0);
        let text = std::fs::read_to_string(IpcSecret::path(dir.path())).unwrap();
        assert_eq!(text.trim().len(), 64, "256-bit hex secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(IpcSecret::path(dir.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // No temp files left behind.
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from(TOKEN_FILE)]);
    }

    #[test]
    fn missing_secret_explains_itself() {
        let dir = tempfile::tempdir().unwrap();
        let error = IpcSecret::load(dir.path()).unwrap_err();
        assert!(error.to_string().contains("IPC token"), "{error}");
    }

    #[test]
    fn capability_round_trips_and_is_chat_specific() {
        let secret = IpcSecret::generate();
        let cap = secret.chat_capability("chat-1");
        assert_eq!(ChatCapability::parse(&cap.encode()), Some(cap.clone()));
        assert_ne!(cap.key, secret.chat_capability("chat-2").key);
        assert_ne!(cap.key, IpcSecret::generate().chat_capability("chat-1").key);
        assert!(!format!("{cap:?}").contains(&hex::encode(cap.key)));
        assert!(!format!("{secret:?}").contains(&hex::encode(secret.0)));
        assert_eq!(ChatCapability::parse("gsc1:zz:chat"), None);
        assert_eq!(ChatCapability::parse("nope"), None);
    }

    #[test]
    fn bearer_matches_only_the_secret() {
        let secret = IpcSecret::generate();
        assert!(secret.matches_bearer(Some(&secret.bearer())));
        assert!(!secret.matches_bearer(Some(&IpcSecret::generate().bearer())));
        assert!(!secret.matches_bearer(Some("Bearer ")));
        assert!(!secret.matches_bearer(Some("Basic abc")));
        assert!(!secret.matches_bearer(None));
    }

    fn handshake(
        server_secret: &IpcSecret,
        credential: &IpcCredential,
    ) -> Result<Caller, String> {
        let challenge = ServerChallenge::new();
        let (response, verify) = respond(credential, &challenge.frame())?;
        let (caller, proof) = challenge.verify(server_secret, &response)?;
        verify(&proof)?;
        Ok(caller)
    }

    #[test]
    fn owner_and_chat_handshakes() {
        let secret = IpcSecret::generate();
        assert_eq!(
            handshake(&secret, &IpcCredential::Owner(secret.clone())),
            Ok(Caller::Owner)
        );
        assert_eq!(
            handshake(
                &secret,
                &IpcCredential::Chat(secret.chat_capability("c1"))
            ),
            Ok(Caller::Chat("c1".into()))
        );
    }

    #[test]
    fn wrong_keys_are_refused() {
        let secret = IpcSecret::generate();
        let other = IpcSecret::generate();
        assert!(handshake(&secret, &IpcCredential::Owner(other.clone())).is_err());
        assert!(handshake(&secret, &IpcCredential::Chat(other.chat_capability("c1"))).is_err());
        // A capability can't be replayed under another chat's name.
        let forged = ChatCapability {
            chat_id: "c2".into(),
            key: secret.chat_capability("c1").key,
        };
        assert!(handshake(&secret, &IpcCredential::Chat(forged)).is_err());
    }

    #[test]
    fn a_server_without_the_key_cannot_pass_as_the_engine() {
        let secret = IpcSecret::generate();
        let squatter = IpcSecret::generate();
        let challenge = ServerChallenge::new();
        let (response, verify) =
            respond(&IpcCredential::Owner(secret.clone()), &challenge.frame()).unwrap();
        // The squatter can't verify the response, and a forged "ok" fails.
        assert!(challenge.verify(&squatter, &response).is_err());
        let forged = serde_json::to_string(&Handshake::Ok {
            mac: hex::encode([0u8; 32]),
        })
        .unwrap();
        assert_eq!(verify(&forged), Err(NOT_AN_ENGINE.to_string()));
    }

    #[test]
    fn an_old_client_frame_gets_the_upgrade_message() {
        let secret = IpcSecret::generate();
        let challenge = ServerChallenge::new();
        let error = challenge
            .verify(&secret, r#"{"id":1,"method":"EngineInfo","params":{}}"#)
            .unwrap_err();
        assert_eq!(error, UPGRADE_REQUIRED);
    }

    #[test]
    fn caller_scope() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            assert_eq!(current_caller(), Caller::Owner);
            let inner = with_caller(Caller::Chat("c".into()), async { current_caller() }).await;
            assert_eq!(inner, Caller::Chat("c".into()));
        });
    }
}
