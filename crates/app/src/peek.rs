//! Abre por dentro el cómic que se está viendo, sin bajarlo: sus primeras páginas y lo
//! que lleve escrito. Se hace una vez por archivo, y se deja si se abre otro.

use std::io::{Error, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use tdl_core::Secrets;
use tdl_metadata::alike::Look;
use tdl_metadata::inside::{self, Bytes, Inside, Keys, Trouble};
use tdl_metadata::leaf::{self, Lock};
use tdl_telegram::{ApiError, NewDownload, Reader, Telegram};

/// El chat y el mensaje de un archivo.
pub type Place = (i64, i64);

/// Veces que se pide un trozo.
const TRIES: u32 = 3;
/// Si Telegram pide esperar más, se deja para otra vez.
const PATIENCE: Duration = Duration::from_secs(5);

/// Un archivo que abrir.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub place: Place,
    pub size: u64,
    /// Otro que debería ser el mismo cómic, ya abierto.
    pub like: Option<Place>,
    /// La contraseña que se acaba de escribir.
    pub key: Option<String>,
}

impl Task {
    pub fn of(f: &NewDownload) -> Self {
        Self {
            place: (f.chat, f.msg),
            size: f.size,
            like: None,
            key: None,
        }
    }
}

/// Lo que se ha visto al abrir uno.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seen {
    Same,
    /// No es el mismo cómic que el otro.
    Other,
    /// Tiene contraseña, y no se sabe cuál.
    Shut,
    /// Antes no se había podido abrir, y ahora sí.
    Unlocked,
    /// No se ha podido leer: de la contraseña escrita no se sabe nada.
    Failed,
}

pub struct Peeker {
    tx: Sender<(u64, Task)>,
    /// Lo último que se ha pedido: lo demás ya no interesa.
    turn: Arc<AtomicU64>,
}

impl Peeker {
    /// `open` da con qué leer un archivo; `tell` avisa de los que ya se han mirado.
    pub fn start<T: Telegram>(
        folder: PathBuf,
        secrets: Secrets,
        open: impl Fn(Place) -> Reader<T> + Send + 'static,
        tell: impl Fn(Place, Seen) + Send + 'static,
    ) -> Self {
        let (tx, rx) = channel();
        let turn = Arc::new(AtomicU64::new(0));
        let now = turn.clone();
        std::thread::Builder::new()
            .name("hojear".into())
            .spawn(move || {
                while let Ok((turn, task)) = rx.recv() {
                    let Task { place, size, .. } = task;
                    let mut file = Remote {
                        file: open(place),
                        size,
                        turn,
                        now: &now,
                    };
                    let was = lock(&folder, place);
                    let keys = || match &task.key {
                        Some(k) => vec![k.clone()],
                        None => secrets.candidates(place.0, place.1).unwrap_or_default(),
                    };
                    let again = match &was {
                        None => true,
                        // Puede haberse sabido alguna desde entonces.
                        Some(Lock::Shut(tried)) => keys().iter().any(|k| !tried.contains(k)),
                        Some(_) => false,
                    };
                    let read = !again || look(&folder, place, &mut file, &keys);
                    if !file.is_current() {
                        continue;
                    }
                    let seen = match (was, lock(&folder, place)) {
                        _ if !read && task.key.is_some() => Seen::Failed,
                        (_, Some(Lock::Shut(_))) => Seen::Shut,
                        (was, Some(Lock::Open(key))) => {
                            if again && let Err(e) = secrets.keep(place.0, &key) {
                                eprintln!("TDownloader: no se pudo guardar una contraseña: {e}");
                            }
                            match was {
                                Some(Lock::Shut(_)) => Seen::Unlocked,
                                _ => compare(&folder, &task),
                            }
                        }
                        _ => compare(&folder, &task),
                    };
                    tell(place, seen);
                }
            })
            .expect("no se pudo crear el hilo que hojea los cómics");
        Self { tx, turn }
    }

    pub fn look(&self, task: Task) {
        let turn = self.turn.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.tx.send((turn, task));
    }

    pub fn stop(&self) {
        self.turn.fetch_add(1, Ordering::Relaxed);
    }
}

/// Si se han visto las portadas de los dos, y son distintas. Delante puede haber un aviso
/// de quien lo escaneó, así que se comparan todas las páginas con todas.
fn differ(folder: &Path, a: Place, b: Place) -> bool {
    let looks = |p: Place| -> Vec<Look> {
        let leaf = leaf::load(folder, p.0, p.1).unwrap_or_default();
        let read = |p: &PathBuf| Look::of(&std::fs::read(p).ok()?);
        leaf.pages.iter().filter_map(read).collect()
    };
    let (a, b) = (looks(a), looks(b));
    !a.is_empty() && !b.is_empty() && !a.iter().any(|a| b.iter().any(|b| a.is_same(b)))
}

fn compare(folder: &Path, task: &Task) -> Seen {
    match task.like {
        Some(l) if differ(folder, task.place, l) => Seen::Other,
        _ => Seen::Same,
    }
}

/// `None` si no se ha mirado nunca.
fn lock(folder: &Path, (chat, msg): Place) -> Option<Lock> {
    leaf::load(folder, chat, msg).map(|l| l.lock)
}

/// `false` si ahora no se ha podido leer.
fn look(folder: &Path, (chat, msg): Place, file: &mut dyn Bytes, keys: Keys) -> bool {
    let inside = match inside::look(file, keys) {
        Ok(i) => i,
        Err(Trouble::Locked(tried)) => {
            if let Err(e) = leaf::shut(folder, chat, msg, &tried) {
                eprintln!("TDownloader: no se pudo apuntar que un cómic tiene contraseña: {e}");
            }
            return true;
        }
        // Que conste, para no volver a intentarlo.
        Err(Trouble::Closed) => Inside::default(),
        Err(Trouble::Later(_)) => return false,
    };
    if let Err(e) = leaf::save(folder, chat, msg, &inside) {
        eprintln!("TDownloader: no se pudieron guardar las páginas de un cómic: {e}");
    }
    true
}

/// Un archivo que está en Telegram.
struct Remote<'a, T: Telegram> {
    file: Reader<T>,
    size: u64,
    turn: u64,
    now: &'a AtomicU64,
}

impl<T: Telegram> Remote<'_, T> {
    fn is_current(&self) -> bool {
        self.now.load(Ordering::Relaxed) == self.turn
    }
}

impl<T: Telegram> Bytes for Remote<'_, T> {
    fn size(&self) -> u64 {
        self.size
    }

    fn chunk(&mut self, n: u64) -> Result<Vec<u8>> {
        let mut tries = 1;
        loop {
            if !self.is_current() {
                return Err(Error::other("ya no se está viendo"));
            }
            let wait = match self.file.chunk(n) {
                Err(ApiError::Network(_)) if tries < TRIES => Duration::from_millis(500),
                Err(ApiError::Flood(d)) if tries < TRIES && d <= PATIENCE => d,
                done => return done.map_err(Error::other),
            };
            std::thread::sleep(wait);
            tries += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use tdl_telegram::sim::{self, SimOptions};
    use tdl_telegram::{ChatInfo, ChatKind, Engine, Sim};

    use super::*;

    #[test]
    fn hojea_un_comic_sin_bajarlo() {
        let dir = tempfile::tempdir().unwrap();
        let info = ChatInfo {
            id: -5,
            title: "Cómics".into(),
            kind: ChatKind::Channel,
        };
        let size = 60 << 20;
        let messages = vec![
            sim::file(7, 7, "Saga 1.cbr", size),
            sim::file(8, 8, "Saga 2.cbr", 900),
            sim::file(10, 10, "Saga 1.cbz", size),
            sim::file(11, 11, "Lucky Luke 1 [Protegido].cbz", size),
            sim::file(12, 12, "Lucky Luke 2 [Protegido].cbz", size),
        ];
        let options = SimOptions {
            comics: true,
            fail_every: 3,
            ..SimOptions::instant()
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _inside = runtime.enter();
        let sim = Sim::new(options, vec![(info, messages)]);
        let engine = Engine::start(sim, dir.path(), dir.path(), |_| {}).unwrap();
        let folder = dir.path().join("portadas");
        let (tx, rx) = channel();
        let open = move |(chat, msg)| engine.reader(chat, msg);
        let index = dir.path().join("indice.db");
        let secrets = Secrets::open(&index).unwrap();
        let peeker = Peeker::start(folder.clone(), secrets, open, move |p, seen| {
            let _ = tx.send((p, seen));
        });
        let task = |msg, size, like: Option<i64>| Task {
            place: (-5, msg),
            size,
            like: like.map(|m| (-5, m)),
            key: None,
        };
        let done = || rx.recv_timeout(Duration::from_secs(20)).unwrap();
        peeker.look(task(7, size, None));
        assert_eq!(done(), ((-5, 7), Seen::Same));
        assert_eq!(leaf::load(&folder, -5, 7).unwrap().pages.len(), 3);
        // Demasiado pequeño para ser un cómic: se apunta que no se puede abrir.
        peeker.look(task(8, 900, Some(7)));
        assert_eq!(done(), ((-5, 8), Seen::Same), "no se sabe");
        assert!(leaf::load(&folder, -5, 8).unwrap().pages.is_empty());
        // El que ya no existe no deja nada apuntado.
        peeker.look(task(9, size, None));
        assert_eq!(done(), ((-5, 9), Seen::Same));
        assert_eq!(leaf::load(&folder, -5, 9), None);
        // Otro con el mismo nombre y otra portada.
        peeker.look(task(10, size, Some(7)));
        assert_eq!(done(), ((-5, 10), Seen::Other));
        peeker.look(task(7, size, Some(7)));
        assert_eq!(done(), ((-5, 7), Seen::Same));
        // Con contraseña: se escribe una vez, y vale para los demás del chat.
        peeker.look(task(11, size, None));
        assert_eq!(done(), ((-5, 11), Seen::Shut));
        let with = |msg, key: &str| Task {
            key: Some(key.into()),
            ..task(msg, size, None)
        };
        peeker.look(with(11, "mala"));
        assert_eq!(done(), ((-5, 11), Seen::Shut));
        peeker.look(with(11, sim::SECRET));
        assert_eq!(done(), ((-5, 11), Seen::Unlocked));
        assert_eq!(leaf::load(&folder, -5, 11).unwrap().pages.len(), 3);
        // Si no se puede leer, no se dice que sea otra.
        peeker.look(with(9, sim::SECRET));
        assert_eq!(done(), ((-5, 9), Seen::Failed));
        peeker.look(task(12, size, None));
        assert_eq!(done(), ((-5, 12), Seen::Same));
        let open = leaf::load(&folder, -5, 12).unwrap();
        assert_eq!(open.lock, Lock::Open(sim::SECRET.into()));
    }
}
