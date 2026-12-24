//! La sesión de Telegram, cifrada en disco. La clave está en el llavero del
//! sistema; si no lo hay, en un archivo que solo puede leer su dueño.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chacha20poly1305::aead::{Aead, Generate, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use grammers_session::types::{DcOption, PeerId, PeerInfo, PeerKind, UpdateState, UpdatesState};
use grammers_session::{BoxFuture, SessionData};
use keyring_core::{CredentialStore, Entry};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tdl_core::write_private;

use crate::lock;
use crate::real::Credentials;

type Fallible<T> = Result<T, String>;

const NONCE: usize = 24;
type Key = [u8; 32];

/// Lo que hay que recordar entre una vez y otra.
#[derive(Serialize, Deserialize)]
struct Saved {
    /// Nombre de la cuenta: con él se entra sin esperar a la red.
    name: String,
    home: i32,
    dcs: Vec<DcOption>,
    peers: Vec<PeerInfo>,
}

/// Dónde se guarda la clave. Va delante del texto cifrado.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Keyring = b'L' as isize,
    File = b'A' as isize,
}

pub struct Vault {
    path: PathBuf,
    /// Las pruebas no tocan el llavero.
    keyring: bool,
    key: Mutex<Option<(Place, Key)>>,
}

fn system_store() -> keyring_core::Result<Arc<CredentialStore>> {
    #[cfg(target_os = "linux")]
    return Ok(zbus_secret_service_keyring_store::Store::new()?);
    #[cfg(windows)]
    return Ok(windows_native_keyring_store::Store::new()?);
    #[cfg(target_os = "macos")]
    return Ok(apple_native_keyring_store::keychain::Store::new()?);
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    return Err(keyring_core::Error::NoDefaultStore);
}

fn entry() -> keyring_core::Result<Entry> {
    system_store()?.build("TDownloader", "sesión de Telegram", None)
}

fn whole(bytes: Vec<u8>) -> Fallible<Key> {
    bytes
        .try_into()
        .map_err(|_| "la clave guardada no es válida".to_owned())
}

impl Vault {
    pub fn new(dir: &Path, keyring: bool) -> Self {
        Self {
            path: dir.join("telegram.sesion"),
            keyring,
            key: Mutex::default(),
        }
    }

    fn key_path(&self) -> PathBuf {
        self.path.with_extension("clave")
    }

    fn read_key(&self, place: Place) -> Fallible<Key> {
        match place {
            Place::Keyring => whole(
                entry()
                    .and_then(|e| e.get_secret())
                    .map_err(|e| format!("no se pudo leer el llavero del sistema: {e}"))?,
            ),
            Place::File => whole(std::fs::read(self.key_path()).map_err(|e| e.to_string())?),
        }
    }

    /// La clave que ya hubiera, o una nueva.
    fn make_key(&self) -> Fallible<(Place, Key)> {
        if self.keyring {
            let stored = entry().and_then(|e| match e.get_secret() {
                Err(keyring_core::Error::NoEntry) => {
                    let new = Key::generate();
                    e.set_secret(&new)?;
                    Ok(new.to_vec())
                }
                other => other,
            });
            match stored.map_err(|e| e.to_string()).and_then(whole) {
                Ok(key) => return Ok((Place::Keyring, key)),
                Err(e) => eprintln!("sin llavero del sistema ({e}); la clave va en un archivo"),
            }
        }
        if let Ok(key) = self.read_key(Place::File) {
            return Ok((Place::File, key));
        }
        let key = Key::generate();
        write_private(&self.key_path(), &key).map_err(|e| e.to_string())?;
        Ok((Place::File, key))
    }

    fn open(&self, path: &Path) -> Fallible<Option<Vec<u8>>> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let place = match bytes.first() {
            Some(b'L') => Place::Keyring,
            Some(b'A') => Place::File,
            _ => return Err("el archivo está dañado".into()),
        };
        let key = self.read_key(place)?;
        let plain = bytes
            .get(1..1 + NONCE)
            .and_then(|n| XNonce::try_from(n).ok())
            .and_then(|nonce| {
                XChaCha20Poly1305::new(&key.into())
                    .decrypt(&nonce, &bytes[1 + NONCE..])
                    .ok()
            })
            .ok_or("lo guardado no se puede descifrar")?;
        *lock(&self.key) = Some((place, key));
        Ok(Some(plain))
    }

    fn seal(&self, path: &Path, plain: &[u8]) -> Fallible<()> {
        let mut slot = lock(&self.key);
        let (place, key) = match *slot {
            Some(k) => k,
            None => *slot.insert(self.make_key()?),
        };
        let nonce = XNonce::generate();
        let secret = XChaCha20Poly1305::new(&key.into())
            .encrypt(&nonce, plain)
            .map_err(|_| "no se pudo cifrar")?;
        let bytes = [&[place as u8], nonce.as_slice(), &secret].concat();
        write_private(path, &bytes).map_err(|e| e.to_string())
    }

    fn load<D: DeserializeOwned>(&self, path: &Path) -> Fallible<Option<D>> {
        let plain = self.open(path)?;
        plain
            .map(|p| serde_json::from_slice(&p))
            .transpose()
            .map_err(|_| "lo guardado no se entiende".into())
    }

    fn save(&self, path: &Path, what: &impl Serialize) -> Fallible<()> {
        let plain = serde_json::to_vec(what).map_err(|e| e.to_string())?;
        self.seal(path, &plain)
    }

    /// El `api_id` y el `api_hash`. Van aparte: cerrar la sesión no los borra.
    fn keys_path(&self) -> PathBuf {
        self.path.with_extension("app")
    }

    pub fn keys(&self) -> Fallible<Option<Credentials>> {
        self.load(&self.keys_path())
    }

    pub fn set_keys(&self, keys: &Credentials) -> Fallible<()> {
        self.save(&self.keys_path(), keys)
    }

    /// Olvida la sesión. La clave se queda: sin el archivo no abre nada.
    pub fn clear(&self) -> std::io::Result<()> {
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

struct Inner {
    data: SessionData,
    /// Vacío mientras no se haya entrado; hasta entonces no se guarda nada.
    name: String,
}

pub struct Session {
    vault: Arc<Vault>,
    inner: Mutex<Inner>,
}

#[derive(Debug)]
pub struct SaveError(String);

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no se pudo guardar la sesión: {}", self.0)
    }
}

impl std::error::Error for SaveError {}

impl Session {
    /// La guardada, o una vacía. Puede esperar a que se desbloquee el llavero.
    pub fn open(vault: Arc<Vault>) -> Fallible<Self> {
        let mut data = SessionData::default();
        let mut name = String::new();
        if let Some(s) = vault.load::<Saved>(&vault.path)? {
            name = s.name;
            data.home_dc = s.home;
            data.dc_options.extend(s.dcs.into_iter().map(|d| (d.id, d)));
            data.peer_infos = s.peers.into_iter().map(|p| (p.id(), p)).collect();
        }
        Ok(Self {
            vault,
            inner: Mutex::new(Inner { data, name }),
        })
    }

    pub fn name(&self) -> Option<String> {
        let name = lock(&self.inner).name.clone();
        (!name.is_empty()).then_some(name)
    }

    pub fn signed_in(&self, name: &str) -> Result<(), SaveError> {
        self.change(|i| {
            i.name = name.to_owned();
            true
        })
    }

    pub fn is_empty(&self) -> bool {
        lock(&self.inner).data.peer_infos.len() < 2
    }

    /// Aplica un cambio y, si lo ha habido, lo guarda.
    fn change(&self, f: impl FnOnce(&mut Inner) -> bool) -> Result<(), SaveError> {
        let mut inner = lock(&self.inner);
        if !f(&mut inner) || inner.name.is_empty() {
            return Ok(());
        }
        let saved = Saved {
            name: inner.name.clone(),
            home: inner.data.home_dc,
            dcs: inner.data.dc_options.values().cloned().collect(),
            peers: inner.data.peer_infos.values().cloned().collect(),
        };
        self.vault.save(&self.vault.path, &saved).map_err(SaveError)
    }
}

fn merge(data: &mut SessionData, peer: &PeerInfo) -> bool {
    match data.peer_infos.get_mut(&peer.id()) {
        Some(old) => {
            let before = old.clone();
            old.extend_info(peer);
            *old != before
        }
        None => {
            data.peer_infos.insert(peer.id(), peer.clone());
            true
        }
    }
}

impl grammers_session::Session for Session {
    type Error = SaveError;

    fn home_dc_id(&self) -> Result<i32, SaveError> {
        Ok(lock(&self.inner).data.home_dc)
    }

    fn set_home_dc_id(&self, dc_id: i32) -> BoxFuture<'_, Result<(), SaveError>> {
        Box::pin(
            async move { self.change(|i| std::mem::replace(&mut i.data.home_dc, dc_id) != dc_id) },
        )
    }

    fn dc_option(&self, dc_id: i32) -> Result<Option<DcOption>, SaveError> {
        Ok(lock(&self.inner).data.dc_options.get(&dc_id).cloned())
    }

    fn set_dc_option(&self, dc_option: &DcOption) -> BoxFuture<'_, Result<(), SaveError>> {
        let new = dc_option.clone();
        Box::pin(async move {
            self.change(|i| i.data.dc_options.insert(new.id, new.clone()).as_ref() != Some(&new))
        })
    }

    fn peer(&self, peer: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, SaveError>> {
        Box::pin(async move {
            let inner = lock(&self.inner);
            let peers = &inner.data.peer_infos;
            if peer == PeerId::self_user() {
                let me = |p: &&PeerInfo| {
                    matches!(
                        p,
                        PeerInfo::User {
                            is_self: Some(true),
                            ..
                        }
                    )
                };
                return Ok(peers.values().find(me).cloned());
            }
            Ok(match peers.get(&peer) {
                // Un grupo pequeño no necesita permiso: basta su número.
                None if peer.kind() == PeerKind::Chat => {
                    peer.bare_id().map(|id| PeerInfo::Chat { id })
                }
                found => found.cloned(),
            })
        })
    }

    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Result<(), SaveError>> {
        self.cache_peers(vec![peer])
    }

    fn cache_peers(&self, peers: Vec<PeerInfo>) -> BoxFuture<'_, Result<(), SaveError>> {
        Box::pin(async move {
            self.change(|i| {
                let mut changed = false;
                for p in &peers {
                    changed |= merge(&mut i.data, p);
                }
                changed
            })
        })
    }

    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, SaveError>> {
        Box::pin(async move { Ok(lock(&self.inner).data.updates_state.clone()) })
    }

    /// Solo en memoria: al abrir, cada chat se pone al día por su historial.
    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, Result<(), SaveError>> {
        Box::pin(async move {
            let state = &mut lock(&self.inner).data.updates_state;
            match update {
                UpdateState::All(s) => *state = s,
                UpdateState::Primary { pts, date, seq } => {
                    (state.pts, state.date, state.seq) = (pts, date, seq);
                }
                UpdateState::Secondary { qts } => state.qts = qts,
                UpdateState::Channel { .. } => {}
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use grammers_session::Session as _;
    use grammers_session::types::PeerAuth;

    use super::*;

    fn open(dir: &Path) -> Fallible<Session> {
        Session::open(Arc::new(Vault::new(dir, false)))
    }

    #[tokio::test]
    async fn se_recuerda_cifrada() {
        let dir = tempfile::tempdir().unwrap();
        let s = open(dir.path()).unwrap();
        assert_eq!(s.name(), None);
        let mut dc = s.dc_option(4).unwrap().unwrap();
        dc.auth_key = Some([7; 256]);
        s.set_dc_option(&dc).await.unwrap();
        s.set_home_dc_id(4).await.unwrap();
        assert!(!s.vault.path.exists(), "antes de entrar no se guarda nada");
        s.signed_in("Persona").unwrap();
        s.cache_peers(vec![
            PeerInfo::User {
                id: 5,
                auth: Some(PeerAuth::from_hash(9)),
                bot: Some(false),
                is_self: Some(true),
            },
            PeerInfo::Channel {
                id: 77,
                auth: Some(PeerAuth::from_hash(-3)),
                kind: None,
            },
        ])
        .await
        .unwrap();

        let bytes = std::fs::read(&s.vault.path).unwrap();
        assert!(!bytes.windows(7).any(|w| w == b"Persona"));
        let again = open(dir.path()).unwrap();
        assert_eq!(again.name().as_deref(), Some("Persona"));
        assert_eq!(again.home_dc_id().unwrap(), 4);
        assert_eq!(again.dc_option(4).unwrap(), Some(dc));
        let me = again.peer(PeerId::self_user()).await.unwrap().unwrap();
        assert_eq!(me.id(), PeerId::user(5).unwrap());
        let channel = again.peer_ref(PeerId::channel(77).unwrap()).await.unwrap();
        assert_eq!(channel.unwrap().auth.hash(), -3);
        assert!(
            again
                .peer_ref(PeerId::chat(8).unwrap())
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            again
                .peer_ref(PeerId::channel(8).unwrap())
                .await
                .unwrap()
                .is_none()
        );

        again.vault.clear().unwrap();
        assert_eq!(open(dir.path()).unwrap().name(), None);
    }

    #[test]
    fn con_otra_clave_no_se_abre() {
        let dir = tempfile::tempdir().unwrap();
        let s = open(dir.path()).unwrap();
        s.signed_in("Persona").unwrap();
        std::fs::write(s.vault.key_path(), [1; 32]).unwrap();
        assert!(open(dir.path()).is_err());
    }
}
