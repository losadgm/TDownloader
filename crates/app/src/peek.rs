//! Abre por dentro el cómic que se está viendo, sin bajarlo: sus primeras páginas y lo
//! que lleve escrito. Se hace una vez por archivo, y se deja si se abre otro.

use std::io::{Error, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use tdl_metadata::alike::Look;
use tdl_metadata::inside::{self, Bytes, Inside, Trouble};
use tdl_metadata::leaf;
use tdl_telegram::{ApiError, Reader, Telegram};

/// El chat y el mensaje de un archivo.
pub type Place = (i64, i64);

/// Veces que se pide un trozo.
const TRIES: u32 = 3;
/// Si Telegram pide esperar más, se deja para otra vez.
const PATIENCE: Duration = Duration::from_secs(5);

/// Un archivo que abrir.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Task {
    pub place: Place,
    pub size: u64,
    /// Otro que debería ser el mismo cómic, ya abierto.
    pub like: Option<Place>,
}

pub struct Peeker {
    tx: Sender<(u64, Task)>,
    /// Lo último que se ha pedido: lo demás ya no interesa.
    turn: Arc<AtomicU64>,
}

impl Peeker {
    /// `open` da con qué leer un archivo; `tell` avisa de los que ya se han mirado, y de
    /// si se ha visto que no es el mismo cómic que el otro.
    pub fn start<T: Telegram>(
        folder: PathBuf,
        open: impl Fn(Place) -> Reader<T> + Send + 'static,
        tell: impl Fn(Place, bool) + Send + 'static,
    ) -> Self {
        let (tx, rx) = channel();
        let turn = Arc::new(AtomicU64::new(0));
        let now = turn.clone();
        std::thread::Builder::new()
            .name("hojear".into())
            .spawn(move || {
                while let Ok((turn, Task { place, size, like })) = rx.recv() {
                    let mut file = Remote {
                        file: open(place),
                        size,
                        turn,
                        now: &now,
                    };
                    if file.is_current() && leaf::load(&folder, place.0, place.1).is_none() {
                        look(&folder, place, &mut file);
                    }
                    if file.is_current() {
                        let other = like.is_some_and(|l| differ(&folder, place, l));
                        tell(place, other);
                    }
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

fn look(folder: &Path, (chat, msg): Place, file: &mut dyn Bytes) {
    let inside = match inside::look(file) {
        Ok(i) => i,
        // Que conste, para no volver a intentarlo.
        Err(Trouble::Closed) => Inside::default(),
        Err(Trouble::Later(_)) => return,
    };
    if let Err(e) = leaf::save(folder, chat, msg, &inside) {
        eprintln!("TDownloader: no se pudieron guardar las páginas de un cómic: {e}");
    }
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
        let peeker = Peeker::start(folder.clone(), open, move |p, other| {
            let _ = tx.send((p, other));
        });
        let task = |msg, size, like: Option<i64>| Task {
            place: (-5, msg),
            size,
            like: like.map(|m| (-5, m)),
        };
        let done = || rx.recv_timeout(Duration::from_secs(20)).unwrap();
        peeker.look(task(7, size, None));
        assert_eq!(done(), ((-5, 7), false));
        assert_eq!(leaf::load(&folder, -5, 7).unwrap().pages.len(), 3);
        // Demasiado pequeño para ser un cómic: se apunta que no se puede abrir.
        peeker.look(task(8, 900, Some(7)));
        assert_eq!(done(), ((-5, 8), false), "no se sabe");
        assert!(leaf::load(&folder, -5, 8).unwrap().pages.is_empty());
        // El que ya no existe no deja nada apuntado.
        peeker.look(task(9, size, None));
        assert_eq!(done(), ((-5, 9), false));
        assert_eq!(leaf::load(&folder, -5, 9), None);
        // Otro con el mismo nombre y otra portada.
        peeker.look(task(10, size, Some(7)));
        assert_eq!(done(), ((-5, 10), true));
        peeker.look(task(7, size, Some(7)));
        assert_eq!(done(), ((-5, 7), false));
    }
}
