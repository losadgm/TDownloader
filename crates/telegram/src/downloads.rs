//! Gestor de descargas: cola persistente, varias a la vez, con pausa,
//! reanudación y reintentos. Un único actor es dueño del estado.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

use crate::api::{ApiError, CHUNK, Chunks, Telegram, backoff};
use crate::lock;
use crate::state::{MAX_PARALLEL, State};

/// Fallos de red seguidos, sin recibir nada, antes de rendirse.
const MAX_ATTEMPTS: u32 = 6;
const TICK: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    Queued,
    Running,
    Paused,
    Done,
    Failed,
}

impl DownloadState {
    pub(crate) fn code(self) -> i64 {
        match self {
            // Lo que estaba en marcha al cerrar vuelve a la cola al abrir.
            Self::Queued | Self::Running => 0,
            Self::Paused => 1,
            Self::Done => 2,
            Self::Failed => 3,
        }
    }
    pub(crate) fn from_code(c: i64) -> Self {
        match c {
            1 => Self::Paused,
            2 => Self::Done,
            3 => Self::Failed,
            _ => Self::Queued,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub id: i64,
    pub chat: i64,
    pub msg: i64,
    pub name: String,
    pub size: u64,
    pub path: PathBuf,
    pub state: DownloadState,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDownload {
    pub chat: i64,
    pub msg: i64,
    pub name: String,
    pub size: u64,
}

/// Una descarga tal como se enseña.
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadView {
    pub id: i64,
    pub chat: i64,
    pub msg: i64,
    pub name: String,
    pub path: PathBuf,
    pub state: DownloadState,
    pub error: String,
    pub done: u64,
    pub size: u64,
    /// Bytes por segundo.
    pub speed: u64,
}

enum Cmd {
    Add(Vec<NewDownload>, PathBuf),
    Pause(Option<i64>),
    Resume(Option<i64>),
    Remove(i64),
    ClearDone,
    Parallel(usize),
    Finished(i64, Outcome),
}

enum Outcome {
    Done(PathBuf, u64),
    Stopped,
    Failed(String),
}

/// Mando a distancia del gestor. Clonarlo es barato.
#[derive(Clone)]
pub struct Downloads {
    tx: mpsc::UnboundedSender<Cmd>,
}

impl Downloads {
    /// Arranca el gestor y retoma la cola guardada. `notify` recibe la lista
    /// completa cada vez que cambia algo.
    pub fn start<T: Telegram>(
        client: Arc<T>,
        state: Arc<Mutex<State>>,
        parallel: usize,
        notify: impl Fn(Vec<DownloadView>) + Send + 'static,
    ) -> rusqlite::Result<Self> {
        let entries = lock(&state).downloads()?;
        let items = entries
            .into_iter()
            .map(|e| {
                let done = match e.state {
                    DownloadState::Done => e.size,
                    _ => std::fs::metadata(part_path(&e.path)).map_or(0, |m| m.len()),
                };
                Item::new(e, done)
            })
            .collect();
        let (tx, rx) = mpsc::unbounded_channel();
        let actor = Actor {
            client,
            state,
            parallel: parallel.clamp(1, MAX_PARALLEL),
            items,
            tx: tx.clone(),
            notify: Box::new(notify),
        };
        tokio::spawn(actor.run(rx));
        Ok(Self { tx })
    }

    fn send(&self, c: Cmd) {
        // Solo falla si el gestor ya terminó, al cerrar la aplicación.
        let _ = self.tx.send(c);
    }
    pub fn add(&self, items: Vec<NewDownload>, folder: PathBuf) {
        self.send(Cmd::Add(items, folder));
    }
    /// `None` actúa sobre todas.
    pub fn pause(&self, id: Option<i64>) {
        self.send(Cmd::Pause(id));
    }
    /// Reanuda una pausada o reintenta una fallida.
    pub fn resume(&self, id: Option<i64>) {
        self.send(Cmd::Resume(id));
    }
    /// La quita de la lista. Si estaba a medias, borra lo descargado; un
    /// archivo terminado no se toca.
    pub fn remove(&self, id: i64) {
        self.send(Cmd::Remove(id));
    }
    pub fn clear_done(&self) {
        self.send(Cmd::ClearDone);
    }
    pub fn set_parallel(&self, n: usize) {
        self.send(Cmd::Parallel(n));
    }
}

struct Item {
    entry: Entry,
    done: Arc<AtomicU64>,
    /// Presente mientras hay una tarea descargando; `true` le pide parar.
    stop: Option<watch::Sender<bool>>,
    removed: bool,
    speed: Speed,
}

impl Item {
    fn new(entry: Entry, done: u64) -> Self {
        Self {
            entry,
            done: Arc::new(AtomicU64::new(done)),
            stop: None,
            removed: false,
            speed: Speed::default(),
        }
    }
    fn halt(&self) {
        if let Some(s) = &self.stop {
            let _ = s.send(true);
        }
    }
}

/// Media de los últimos segundos, para que la cifra no baile.
#[derive(Default)]
struct Speed {
    last: Option<(Instant, u64)>,
    rate: f64,
}

impl Speed {
    fn sample(&mut self, bytes: u64) {
        let now = Instant::now();
        if let Some((at, before)) = self.last {
            let secs = now.duration_since(at).as_secs_f64();
            if secs < 0.1 {
                return;
            }
            let rate = bytes.saturating_sub(before) as f64 / secs;
            self.rate = if self.rate == 0.0 {
                rate
            } else {
                self.rate * 0.8 + rate * 0.2
            };
        }
        self.last = Some((now, bytes));
    }
}

struct Actor<T> {
    client: Arc<T>,
    state: Arc<Mutex<State>>,
    parallel: usize,
    items: Vec<Item>,
    tx: mpsc::UnboundedSender<Cmd>,
    notify: Box<dyn Fn(Vec<DownloadView>) + Send>,
}

impl<T: Telegram> Actor<T> {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Cmd>) {
        self.schedule();
        self.publish();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let active = self.items.iter().any(|i| i.stop.is_some());
            tokio::select! {
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else { return };
                    self.handle(cmd);
                    while let Ok(cmd) = rx.try_recv() {
                        self.handle(cmd);
                    }
                    self.schedule();
                }
                // Sin descargas en marcha no hay reloj: la CPU queda a cero.
                _ = tick.tick(), if active => {
                    for i in self.items.iter_mut().filter(|i| i.stop.is_some()) {
                        let done = i.done.load(Ordering::Relaxed);
                        i.speed.sample(done);
                    }
                }
            }
            self.publish();
        }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Add(new, folder) => {
                // Pueden ser miles: no se repasan todas con cada una.
                let known = self.items.iter().enumerate();
                let known = known.filter(|(_, i)| !i.removed);
                let mut known: HashMap<(i64, i64), usize> = known
                    .map(|(at, i)| ((i.entry.chat, i.entry.msg), at))
                    .collect();
                let paths = self.items.iter().map(|i| i.entry.path.clone());
                let mut taken: HashSet<PathBuf> = paths.collect();
                for n in new {
                    self.add(n, &folder, &mut known, &mut taken);
                }
            }
            Cmd::Pause(id) => {
                for i in self
                    .items
                    .iter_mut()
                    .filter(|i| id.is_none_or(|id| i.entry.id == id))
                {
                    if matches!(
                        i.entry.state,
                        DownloadState::Queued | DownloadState::Running
                    ) {
                        i.halt();
                        set_state(&self.state, i, DownloadState::Paused, "");
                    }
                }
            }
            Cmd::Resume(id) => {
                for i in self
                    .items
                    .iter_mut()
                    .filter(|i| id.is_none_or(|id| i.entry.id == id))
                {
                    if matches!(i.entry.state, DownloadState::Paused | DownloadState::Failed) {
                        set_state(&self.state, i, DownloadState::Queued, "");
                    }
                }
            }
            Cmd::Remove(id) => {
                if let Some(at) = self.items.iter().position(|i| i.entry.id == id) {
                    // Con la tarea en marcha se espera a que suelte el archivo.
                    if self.items[at].stop.is_some() {
                        self.items[at].halt();
                        self.items[at].removed = true;
                    } else {
                        self.discard(at);
                    }
                }
            }
            Cmd::ClearDone => {
                while let Some(at) = self
                    .items
                    .iter()
                    .position(|i| i.entry.state == DownloadState::Done)
                {
                    self.discard(at);
                }
            }
            Cmd::Parallel(n) => self.parallel = n.clamp(1, MAX_PARALLEL),
            Cmd::Finished(id, outcome) => {
                let Some(at) = self.items.iter().position(|i| i.entry.id == id) else {
                    return;
                };
                let i = &mut self.items[at];
                i.stop = None;
                i.speed = Speed::default();
                match outcome {
                    Outcome::Done(path, size) => {
                        i.entry.path = path;
                        i.entry.size = size;
                        i.done.store(size, Ordering::Relaxed);
                        set_state(&self.state, i, DownloadState::Done, "");
                    }
                    Outcome::Failed(e) => set_state(&self.state, i, DownloadState::Failed, &e),
                    // Nadie la paró: no hay sesión. En cola volvería a intentarlo sin parar.
                    Outcome::Stopped if i.entry.state == DownloadState::Running && !i.removed => {
                        set_state(&self.state, i, DownloadState::Paused, "");
                    }
                    // Si entretanto se pidió reanudar, ya está en cola.
                    Outcome::Stopped => {}
                }
                if i.removed {
                    self.discard(at);
                }
            }
        }
    }

    /// `known`: dónde está cada una; `taken`: los sitios ya reservados.
    fn add(
        &mut self,
        n: NewDownload,
        folder: &Path,
        known: &mut HashMap<(i64, i64), usize>,
        taken: &mut HashSet<PathBuf>,
    ) {
        if let Some(&at) = known.get(&(n.chat, n.msg)) {
            let i = &mut self.items[at];
            let lost = i.entry.state == DownloadState::Done && !i.entry.path.exists();
            if lost {
                i.done.store(0, Ordering::Relaxed);
            }
            if lost || matches!(i.entry.state, DownloadState::Paused | DownloadState::Failed) {
                set_state(&self.state, i, DownloadState::Queued, "");
            }
            return;
        }
        let name = safe_name(&n.name);
        let path = free_path(folder, &name, |p| taken.contains(p));
        taken.insert(path.clone());
        known.insert((n.chat, n.msg), self.items.len());
        let mut entry = Entry {
            id: 0,
            chat: n.chat,
            msg: n.msg,
            name,
            size: n.size,
            path,
            state: DownloadState::Queued,
            error: String::new(),
        };
        match lock(&self.state).add_download(&entry) {
            Ok(id) => entry.id = id,
            Err(e) => {
                // Se puede bajar igual; solo se perdería al cerrar.
                entry.id = -1
                    - self
                        .items
                        .iter()
                        .map(|i| -i.entry.id)
                        .max()
                        .unwrap_or(0)
                        .max(0);
                eprintln!("no se pudo guardar la descarga: {e}");
            }
        }
        self.items.push(Item::new(entry, 0));
    }

    fn discard(&mut self, at: usize) {
        let i = self.items.remove(at);
        if i.entry.state != DownloadState::Done {
            let _ = std::fs::remove_file(part_path(&i.entry.path));
        }
        if let Err(e) = lock(&self.state).remove_download(i.entry.id) {
            eprintln!("no se pudo borrar la descarga de la lista: {e}");
        }
    }

    fn schedule(&mut self) {
        let mut free = self
            .parallel
            .saturating_sub(self.items.iter().filter(|i| i.stop.is_some()).count());
        for i in &mut self.items {
            if free == 0 {
                break;
            }
            if i.stop.is_some() || i.removed || i.entry.state != DownloadState::Queued {
                continue;
            }
            free -= 1;
            i.entry.state = DownloadState::Running;
            let (stop, stopped) = watch::channel(false);
            i.stop = Some(stop);
            let (client, entry, done, tx) = (
                self.client.clone(),
                i.entry.clone(),
                i.done.clone(),
                self.tx.clone(),
            );
            tokio::spawn(async move {
                let id = entry.id;
                let outcome = fetch(&*client, &entry, &done, stopped).await;
                let _ = tx.send(Cmd::Finished(id, outcome));
            });
        }
    }

    fn publish(&self) {
        let views = self
            .items
            .iter()
            .filter(|i| !i.removed)
            .map(|i| DownloadView {
                id: i.entry.id,
                chat: i.entry.chat,
                msg: i.entry.msg,
                name: i.entry.name.clone(),
                path: i.entry.path.clone(),
                state: i.entry.state,
                error: i.entry.error.clone(),
                done: i.done.load(Ordering::Relaxed),
                size: i.entry.size,
                speed: i.speed.rate as u64,
            });
        (self.notify)(views.collect());
    }
}

fn set_state(state: &Mutex<State>, i: &mut Item, s: DownloadState, error: &str) {
    i.entry.state = s;
    i.entry.error = error.to_owned();
    if let Err(e) = lock(state).save_download(&i.entry) {
        eprintln!("no se pudo guardar el estado de la descarga: {e}");
    }
}

/// Descarga hasta terminar, fallar sin remedio o que se pida parar.
async fn fetch<T: Telegram>(
    client: &T,
    e: &Entry,
    done: &AtomicU64,
    mut stop: watch::Receiver<bool>,
) -> Outcome {
    let mut attempt = 0;
    loop {
        let before = done.load(Ordering::Relaxed);
        let result = tokio::select! {
            biased;
            _ = stop.wait_for(|s| *s) => return Outcome::Stopped,
            r = transfer(client, e, done) => r,
        };
        let wait = match result {
            Ok((path, size)) => return Outcome::Done(path, size),
            Err(Trouble::Disk(e)) => return Outcome::Failed(disk_error(&e)),
            Err(Trouble::Api(ApiError::Flood(d))) => d,
            Err(Trouble::Api(ApiError::Network(why))) => {
                attempt = if done.load(Ordering::Relaxed) > before {
                    0
                } else {
                    attempt + 1
                };
                if attempt >= MAX_ATTEMPTS {
                    return Outcome::Failed(format!("Fallo de red: {why}"));
                }
                backoff(attempt)
            }
            Err(Trouble::Api(ApiError::Gone)) => {
                return Outcome::Failed("El archivo ya no está en el chat.".into());
            }
            Err(Trouble::Api(ApiError::Rejected(e))) => return Outcome::Failed(e),
            // Se podrá seguir al volver a entrar.
            Err(Trouble::Api(ApiError::Expired | ApiError::NoKeys)) => return Outcome::Stopped,
        };
        tokio::select! {
            biased;
            _ = stop.wait_for(|s| *s) => return Outcome::Stopped,
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

enum Trouble {
    Api(ApiError),
    Disk(std::io::Error),
}

impl From<ApiError> for Trouble {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

impl From<std::io::Error> for Trouble {
    fn from(e: std::io::Error) -> Self {
        Self::Disk(e)
    }
}

fn disk_error(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::StorageFull => "No queda espacio en el disco.".into(),
        ErrorKind::PermissionDenied => "No hay permiso para escribir en la carpeta.".into(),
        _ => format!("No se pudo escribir el archivo: {e}"),
    }
}

async fn transfer<T: Telegram>(
    client: &T,
    e: &Entry,
    done: &AtomicU64,
) -> Result<(PathBuf, u64), Trouble> {
    let part = part_path(&e.path);
    if let Some(dir) = part.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&part)
        .await?;
    // Un corte deja el último trozo a medias: se retoma en el anterior completo.
    let mut at = file.metadata().await?.len() / CHUNK * CHUNK;
    if e.size > 0 && at > e.size {
        at = 0;
    }
    file.set_len(at).await?;
    file.seek(std::io::SeekFrom::Start(at)).await?;
    done.store(at, Ordering::Relaxed);

    if e.size == 0 || at < e.size {
        let mut chunks = client.download(e.chat, e.msg, at).await?;
        while let Some(bytes) = chunks.next().await? {
            file.write_all(&bytes).await?;
            at += bytes.len() as u64;
            done.store(at, Ordering::Relaxed);
        }
    }
    file.flush().await?;
    if e.size > 0 && at != e.size {
        if at > e.size {
            // Lo guardado no corresponde a este archivo: se empieza de nuevo.
            file.set_len(0).await?;
        }
        return Err(ApiError::Network(format!("se recibieron {at} de {} bytes", e.size)).into());
    }
    file.sync_all().await?;
    drop(file);

    // Entretanto pudo aparecer otro archivo con ese nombre: no se pisa.
    let folder = e.path.parent().unwrap_or(Path::new("."));
    let path = if e.path.exists() {
        free_path(folder, &e.name, |_| false)
    } else {
        e.path.clone()
    };
    tokio::fs::rename(&part, &path).await?;
    Ok((path, at))
}

fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// Primer nombre libre: «Batman.cbr», «Batman (2).cbr»…
fn free_path(folder: &Path, name: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    (1..)
        .map(|n| {
            if n == 1 {
                folder.join(name)
            } else {
                folder.join(format!("{stem} ({n}){ext}"))
            }
        })
        .find(|p| !p.exists() && !part_path(p).exists() && !taken(p))
        .expect("la secuencia es infinita")
}

/// Convierte el nombre que da Telegram, que lo elige quien sube el archivo, en
/// uno válido en Windows, macOS y Linux que no pueda salirse de la carpeta.
pub fn safe_name(name: &str) -> String {
    const RESERVED: &[&str] = &["con", "prn", "aux", "nul"];
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            // Los de dirección de texto disfrazan la extensión: «gpj.exe».
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let mut clean = clean.trim().trim_matches('.').trim().to_owned();
    let stem = clean
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let device = stem.len() == 4
        && (stem.starts_with("com") || stem.starts_with("lpt"))
        && stem.ends_with(|c: char| c.is_ascii_digit());
    if RESERVED.contains(&stem.as_str()) || device {
        clean.insert(0, '_');
    }
    // 255 bytes es el límite habitual; se deja sitio para « (99)» y «.part».
    if clean.len() > 230 {
        let ext = clean
            .rsplit_once('.')
            .map(|(_, e)| format!(".{e}"))
            .filter(|e| e.len() <= 10)
            .unwrap_or_default();
        let mut cut = 230 - ext.len();
        while !clean.is_char_boundary(cut) {
            cut -= 1;
        }
        clean.truncate(cut);
        clean.push_str(&ext);
    }
    if clean.is_empty() {
        "archivo".into()
    } else {
        clean
    }
}

/// Descargas agrupadas por mensaje, para saber qué resultados ya se pidieron.
pub fn by_message(views: &[DownloadView]) -> HashMap<(i64, i64), DownloadState> {
    views.iter().map(|v| ((v.chat, v.msg), v.state)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nombres_seguros() {
        assert_eq!(safe_name("Batman 01.cbr"), "Batman 01.cbr");
        assert_eq!(safe_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_name("..\\..\\x.exe"), "_.._x.exe");
        assert_eq!(safe_name("¿Quién?: 1/2.cbr"), "¿Quién__ 1_2.cbr");
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("com1.cbr"), "_com1.cbr");
        assert_eq!(safe_name(".."), "archivo");
        assert_eq!(safe_name(""), "archivo");
        assert_eq!(safe_name("a\u{202E}rbc.exe"), "a_rbc.exe");
        let long = safe_name(&format!("{}.cbr", "ñ".repeat(300)));
        assert!(long.len() <= 230 && long.ends_with(".cbr"));
    }
}
