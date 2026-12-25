//! Une sesión, ingesta y descargas, y ofrece a la interfaz una puerta de
//! órdenes que nunca bloquea y un flujo de avisos.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tdl_core::{Kinds, Store};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::api::{
    ApiError, ApiResult, CHUNK, ChatInfo, ChatKind, Chunks, History, Shelf, SignIn, Telegram,
    patiently,
};
use crate::downloads::{DownloadView, Downloads, NewDownload};
use crate::lock;
use crate::recommend::{self, Query, Scores, Taste};
use crate::state::{Settings, State};
use crate::sync::{Sync, SyncStatus};

/// Archivos recientes que se miran para recomendar un chat.
const SAMPLE: usize = 50;
/// Imágenes que se piden de una vez.
const SHOTS: usize = 8;
/// Lo que se espera por un trozo suelto.
const CHUNK_WAIT: Duration = Duration::from_secs(20);
/// Descanso entre chat y chat al recomendar: una cuenta puede tener cientos.
const BREATH: Duration = Duration::from_millis(250);
/// Preguntas a Telegram, como mucho, para buscar unas palabras chat por chat.
const HUNTED: usize = 60;

#[derive(Debug, Clone, PartialEq)]
pub enum Login {
    /// Hay que pedir el `api_id` y el `api_hash`.
    Keys,
    /// Hay que pedir el teléfono.
    Phone,
    Code,
    Password {
        hint: String,
    },
    /// Dentro, con el nombre de la cuenta.
    Ready(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRow {
    pub info: ChatInfo,
    pub scores: Scores,
    pub selected: bool,
}

impl ChatRow {
    pub fn recommended(&self, t: Taste) -> bool {
        self.scores.of(t) >= recommend::RECOMMENDED
    }
}

/// Los archivos de un chat que tienen las palabras que se buscan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hit {
    pub files: usize,
    /// Hay más: solo se cuentan los primeros.
    pub more: bool,
}

/// Lo que se lleva encontrado en los chats con [`Engine::hunt`].
#[derive(Debug, Clone, Default)]
pub struct Hunt {
    /// El número que dio [`Engine::hunt`].
    pub turn: u64,
    pub hits: HashMap<i64, Hit>,
    pub busy: bool,
}

#[derive(Debug, Clone)]
pub enum Event {
    Login(Login),
    /// El último paso del acceso falló; el texto se enseña tal cual.
    LoginError(String),
    Chats {
        rows: Vec<ChatRow>,
        analysing: bool,
    },
    Hunt(Hunt),
    Sync(SyncStatus),
    /// Llegaron mensajes nuevos: conviene repetir la búsqueda visible.
    Changed,
    Downloads(Vec<DownloadView>),
    /// Imágenes pedidas con [`Engine::pictures`]: chat, mensaje y contenido, o
    /// `None` si no la tiene.
    Pictures(Vec<(i64, i64, Option<Vec<u8>>)>),
    Error(String),
}

type Sink = Arc<dyn Fn(Event) + Send + std::marker::Sync>;

struct Inner<T: Telegram> {
    client: Arc<T>,
    store: Arc<Mutex<Store>>,
    state: Arc<Mutex<State>>,
    downloads: Downloads,
    settings: Mutex<Settings>,
    wake: Arc<Notify>,
    sync: Arc<Sync<T>>,
    chats: Mutex<Vec<ChatRow>>,
    analysing: AtomicBool,
    /// Imágenes por pedir: chat y mensaje.
    shots: Mutex<Vec<(i64, i64)>>,
    look: Notify,
    /// La búsqueda en marcha, y cuántas van.
    hunt: Mutex<(u64, Option<JoinHandle<()>>)>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    sink: Sink,
}

pub struct Engine<T: Telegram> {
    inner: Arc<Inner<T>>,
    rt: Handle,
}

/// Un archivo de Telegram del que se leen trozos sueltos.
pub struct Reader<T: Telegram> {
    client: Arc<T>,
    rt: Handle,
    /// Su chat y su mensaje.
    place: (i64, i64),
    /// Abierto, y el trozo que daría ahora.
    open: Option<(T::Download, u64)>,
}

impl<T: Telegram> Reader<T> {
    /// El trozo `n`, de [`CHUNK`] octetos. Espera a que llegue: no vale desde el entorno
    /// de tokio.
    pub fn chunk(&mut self, n: u64) -> ApiResult<Vec<u8>> {
        let rt = self.rt.clone();
        rt.block_on(async {
            let late = |_| ApiError::Network("tarda demasiado".into());
            tokio::time::timeout(CHUNK_WAIT, self.get(n))
                .await
                .map_err(late)?
        })
    }

    async fn get(&mut self, n: u64) -> ApiResult<Vec<u8>> {
        let (chat, msg) = self.place;
        let (mut file, next) = match self.open.take() {
            Some(open) => open,
            None => {
                let mut file = self.client.download(chat, msg, 0).await?;
                file.seek(0);
                (file, 0)
            }
        };
        if next != n {
            file.seek(n * CHUNK);
        }
        // Si falla no se vuelve a guardar: la próxima vez se abre de nuevo.
        let got = file.next().await?.ok_or(ApiError::Gone)?;
        self.open = Some((file, n + 1));
        Ok(got)
    }
}

impl<T: Telegram> Clone for Engine<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            rt: self.rt.clone(),
        }
    }
}

impl<T: Telegram> Engine<T> {
    /// Abre los datos de `dir` y comprueba la sesión. Se llama dentro del
    /// entorno de tokio.
    pub fn start(
        client: T,
        dir: &Path,
        default_folder: &Path,
        sink: impl Fn(Event) + Send + std::marker::Sync + 'static,
    ) -> Result<Self, Box<dyn std::error::Error + Send + std::marker::Sync>> {
        std::fs::create_dir_all(dir)?;
        let sink: Sink = Arc::new(sink);
        let client = Arc::new(client);
        let mut store = Store::open(&index_path(dir))?;
        let state = State::open(&dir.join("estado.db"))?;
        store.keep(state.kinds()?);
        let store = Arc::new(Mutex::new(store));
        let settings = state.settings(default_folder)?;
        let state = Arc::new(Mutex::new(state));
        let s = sink.clone();
        let downloads =
            Downloads::start(client.clone(), state.clone(), settings.parallel, move |v| {
                s(Event::Downloads(v))
            })?;
        let wake = Arc::new(Notify::new());
        let s = sink.clone();
        let sync = Arc::new(Sync {
            client: client.clone(),
            store: store.clone(),
            state: state.clone(),
            wake: wake.clone(),
            notify: Box::new(move |st| s(Event::Sync(st))),
            live: Mutex::default(),
        });
        let engine = Self {
            inner: Arc::new(Inner {
                client,
                store,
                state,
                downloads,
                settings: Mutex::new(settings),
                wake,
                sync,
                chats: Mutex::default(),
                analysing: AtomicBool::new(false),
                shots: Mutex::default(),
                look: Notify::new(),
                hunt: Mutex::default(),
                tasks: Mutex::default(),
                sink,
            }),
            rt: Handle::current(),
        };
        let e = engine.clone();
        engine.rt.spawn(async move {
            let waiting = |err: &ApiError| e.emit(Event::LoginError(err.to_string()));
            match patiently(|| e.inner.client.account(), waiting).await {
                Ok(Some(name)) => e.enter(name),
                Ok(None) => e.emit(Event::Login(Login::Phone)),
                Err(ApiError::NoKeys) => e.emit(Event::Login(Login::Keys)),
                Err(err) => {
                    e.emit(Event::Login(Login::Phone));
                    e.emit(Event::LoginError(err.to_string()));
                }
            }
        });
        Ok(engine)
    }

    fn emit(&self, e: Event) {
        (self.inner.sink)(e);
    }

    fn login_step<F>(&self, step: impl FnOnce(Arc<T>) -> F + Send + 'static)
    where
        F: Future<Output = ApiResult<Login>> + Send,
    {
        let e = self.clone();
        self.rt.spawn(async move {
            match step(e.inner.client.clone()).await {
                Ok(Login::Ready(name)) => e.enter(name),
                Ok(l) => e.emit(Event::Login(l)),
                Err(err) => e.emit(Event::LoginError(err.to_string())),
            }
        });
    }

    /// Con ellos puede que ya valga la sesión que hubiera.
    pub fn set_keys(&self, id: String, hash: String) {
        self.login_step(async move |c: Arc<T>| {
            c.set_keys(&id, &hash).await?;
            Ok(match c.account().await? {
                Some(name) => Login::Ready(name),
                None => Login::Phone,
            })
        });
    }

    pub fn request_code(&self, phone: String) {
        self.login_step(async move |c: Arc<T>| c.request_code(&phone).await.map(|()| Login::Code));
    }

    pub fn sign_in(&self, code: String) {
        self.login_step(async move |c: Arc<T>| {
            Ok(match c.sign_in(&code).await? {
                SignIn::Done(name) => Login::Ready(name),
                SignIn::PasswordNeeded { hint } => Login::Password { hint },
            })
        });
    }

    pub fn check_password(&self, password: String) {
        self.login_step(async move |c: Arc<T>| c.check_password(&password).await.map(Login::Ready));
    }

    /// Cierra la sesión. El índice y las descargas se conservan.
    pub fn sign_out(&self) {
        self.halt();
        let e = self.clone();
        self.rt.spawn(async move {
            if let Err(err) = e.inner.client.sign_out().await {
                e.emit(Event::Error(format!(
                    "No se pudo cerrar la sesión en Telegram: {err}"
                )));
            }
            e.emit(Event::Login(Login::Phone));
        });
    }

    /// Detiene todo lo que necesita la sesión.
    fn halt(&self) {
        for t in lock(&self.inner.tasks).drain(..) {
            t.abort();
        }
        self.stop_hunt();
        self.inner.downloads.pause(None);
        lock(&self.inner.sync.live).clear();
        lock(&self.inner.chats).clear();
    }

    /// Ya no llegarán novedades.
    fn lost(&self, why: &ApiError) {
        if *why == ApiError::Expired {
            self.halt();
            self.emit(Event::Login(Login::Phone));
            self.emit(Event::LoginError(format!("{why}.")));
        } else {
            self.emit(Event::Error(format!(
                "Se dejaron de recibir novedades: {why}"
            )));
        }
    }

    /// Ya hay sesión: empieza todo lo que la necesita.
    fn enter(&self, name: String) {
        self.emit(Event::Login(Login::Ready(name)));
        let (e, sync, follow) = (
            self.clone(),
            self.inner.sync.clone(),
            self.inner.sync.clone(),
        );
        let (sink, me) = (self.inner.sink.clone(), self.clone());
        let looker = self.clone();
        let tasks = vec![
            self.rt.spawn(async move { e.load_chats().await }),
            self.rt.spawn(sync.run()),
            self.rt.spawn(async move { looker.look().await }),
            self.rt.spawn(async move {
                let why = follow.follow(|| sink(Event::Changed)).await;
                me.lost(&why);
            }),
        ];
        for old in std::mem::replace(&mut *lock(&self.inner.tasks), tasks) {
            old.abort();
        }
    }

    /// Lista los chats y los puntúa: primero por el nombre, al instante, y
    /// después según sus archivos, uno a uno para no agobiar a Telegram.
    async fn load_chats(&self) {
        let infos = match patiently(|| self.inner.client.chats(), |_| {}).await {
            Ok(i) => i,
            Err(err) => {
                return self.emit(Event::Error(format!(
                    "No se pudo leer la lista de chats: {err}"
                )));
            }
        };
        let selected: Vec<i64> = lock(&self.inner.state)
            .selected()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let known: HashMap<i64, Scores> = {
            let state = lock(&self.inner.state);
            let scores = |i: &ChatInfo| Some((i.id, state.scores(i.id).ok()??));
            infos.iter().filter_map(scores).collect()
        };
        let rows = infos.into_iter().map(|info| ChatRow {
            scores: match known.get(&info.id) {
                Some(s) => *s,
                None => Scores::new(&info.title, None),
            },
            selected: selected.contains(&info.id),
            info,
        });
        *lock(&self.inner.chats) = rows.collect();
        self.publish_chats(true);

        let mut order: Vec<(i64, String, ChatKind, f32)> = lock(&self.inner.chats)
            .iter()
            .filter(|r| !known.contains_key(&r.info.id))
            .map(|r| {
                (
                    r.info.id,
                    r.info.title.clone(),
                    r.info.kind,
                    r.scores.of(Taste::Any),
                )
            })
            .collect();
        // Los prometedores primero; en los privados rara vez hay un archivo de cómics.
        order.sort_by(|a, b| {
            b.3.total_cmp(&a.3)
                .then((a.2 == ChatKind::Private).cmp(&(b.2 == ChatKind::Private)))
        });
        for (id, title, ..) in order {
            let client = &self.inner.client;
            let Ok(counts) = patiently(|| client.counts(id), |_| {}).await else {
                continue;
            };
            let mut sample = Vec::new();
            if counts.documents > 0 {
                let ask = || client.history(id, History::Files, None, SAMPLE);
                let Ok(page) = patiently(ask, |_| {}).await else {
                    continue;
                };
                sample = page.messages;
            }
            let scores = Scores::new(&title, Some((&counts, &sample)));
            let _ = lock(&self.inner.state).save_scores(id, scores);
            if let Some(r) = lock(&self.inner.chats).iter_mut().find(|r| r.info.id == id) {
                r.scores = scores;
            }
            self.publish_chats(true);
            tokio::time::sleep(BREATH).await;
        }
        self.publish_chats(false);
    }

    fn publish_chats(&self, analysing: bool) {
        self.inner.analysing.store(analysing, Relaxed);
        self.announce(&lock(&self.inner.chats));
    }

    /// Se llama con la lista bloqueada, para que los avisos salgan en orden: uno
    /// antiguo que llegase después dejaría en pantalla lo que ya no es.
    fn announce(&self, chats: &[ChatRow]) {
        self.emit(Event::Chats {
            rows: chats.to_vec(),
            analysing: self.inner.analysing.load(Relaxed),
        });
    }

    /// Busca en qué chats hay archivos con esas palabras. Lo va contando con
    /// [`Event::Hunt`], y sustituye a la búsqueda anterior.
    pub fn hunt(&self, query: Query, taste: Taste) -> u64 {
        let mut hunt = lock(&self.inner.hunt);
        if let Some(old) = hunt.1.take() {
            old.abort();
        }
        hunt.0 += 1;
        let (e, turn) = (self.clone(), hunt.0);
        hunt.1 = Some(
            self.rt
                .spawn(async move { e.track(turn, query, taste).await }),
        );
        turn
    }

    pub fn stop_hunt(&self) {
        if let Some(old) = lock(&self.inner.hunt).1.take() {
            old.abort();
        }
    }

    async fn track(&self, turn: u64, query: Query, taste: Taste) {
        let mut found = Hunt {
            turn,
            busy: true,
            ..Default::default()
        };
        // De una vez en toda la cuenta: enseguida se ve algo, pero solo lo último.
        let mut answers = 0;
        let mut trouble = None;
        for shelf in taste.shelves() {
            match self.look_for(None, &query, taste, *shelf).await {
                Ok(some) => {
                    answers += 1;
                    for (chat, hit) in some {
                        let all = found.hits.entry(chat).or_default();
                        all.files += hit.files;
                        all.more |= hit.more;
                    }
                }
                Err(err) => trouble = Some(err),
            }
        }
        self.emit(Event::Hunt(found.clone()));

        // Y luego en cada chat, que es como se sabe cuántos hay.
        let mut order: Vec<(i64, usize, f32)> = lock(&self.inner.chats)
            .iter()
            .filter(|r| !query.rejects(&r.info.title))
            .map(|r| {
                let files = found.hits.get(&r.info.id).map_or(0, |h| h.files);
                (r.info.id, files, r.scores.of(taste))
            })
            .filter(|(_, files, score)| *files > 0 || *score >= recommend::RECOMMENDED)
            .collect();
        order.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.total_cmp(&a.2)));
        for (chat, ..) in order.into_iter().take(HUNTED / taste.shelves().len()) {
            let mut all = Hit::default();
            let mut whole = true;
            for shelf in taste.shelves() {
                tokio::time::sleep(BREATH).await;
                match self.look_for(Some(chat), &query, taste, *shelf).await {
                    Ok(some) => {
                        answers += 1;
                        if let Some(hit) = some.get(&chat) {
                            all.files += hit.files;
                            all.more |= hit.more;
                        }
                    }
                    Err(err) => {
                        whole = false;
                        trouble = Some(err);
                    }
                }
            }
            if all.files > 0 {
                found.hits.insert(chat, all);
            } else if whole {
                found.hits.remove(&chat);
            }
            self.emit(Event::Hunt(found.clone()));
        }
        if let (0, Some(err)) = (answers, trouble) {
            self.emit(Event::Error(format!(
                "No se pudo buscar en tus chats: {err}"
            )));
        }
        found.busy = false;
        self.emit(Event::Hunt(found));
    }

    /// Lo que hay en cada chat, sin contar lo que no se quiere.
    async fn look_for(
        &self,
        chat: Option<i64>,
        query: &Query,
        taste: Taste,
        shelf: Shelf,
    ) -> ApiResult<HashMap<i64, Hit>> {
        let ask = || self.inner.client.find(chat, &query.text, shelf);
        let found = patiently(ask, |_| {}).await?;
        let mut hits: HashMap<i64, Hit> = HashMap::new();
        for (chat, m) in &found.files {
            let name = m.file.as_ref().map_or("", |f| f.name.as_str());
            if taste.takes(shelf, name) && !query.rejects(name) && !query.rejects(&m.text) {
                let hit = hits.entry(*chat).or_default();
                hit.files += 1;
                hit.more = found.more;
            }
        }
        Ok(hits)
    }

    /// Añade un chat al corpus o lo quita con todo lo indexado.
    pub fn select_chat(&self, id: i64, on: bool) {
        self.select_chats(vec![id], on);
    }

    /// Lo mismo con varios de una vez.
    pub fn select_chats(&self, ids: Vec<i64>, on: bool) {
        self.mark(&ids, on);
        let e = self.clone();
        // Quitar un chat grande tarda; fuera del hilo de la interfaz.
        self.rt.spawn_blocking(move || {
            for id in ids {
                e.apply_choice(id);
            }
            e.inner.wake.notify_one();
            e.emit(Event::Changed);
        });
    }

    fn mark(&self, ids: &[i64], on: bool) {
        let mut chats = lock(&self.inner.chats);
        for r in chats.iter_mut().filter(|r| ids.contains(&r.info.id)) {
            r.selected = on;
        }
        self.announce(&chats);
    }

    /// Deja un chat como esté marcado ahora. Al pulsar deprisa, estas tareas pueden
    /// acabar en otro orden: vale lo último que se ve, no lo que se pidió en cada una.
    fn apply_choice(&self, id: i64) {
        let mut store = lock(&self.inner.store);
        let row = lock(&self.inner.chats)
            .iter()
            .find(|r| r.info.id == id)
            .map(|r| (r.info.clone(), r.selected));
        let Some((info, on)) = row else { return };
        let result = (|| -> tdl_core::Result<()> {
            let state = lock(&self.inner.state);
            if state.is_selected(id)? == on {
                return Ok(());
            }
            if on {
                store.add_chat(id, &info.title)?;
                state.select(&info)?;
            } else {
                state.unselect(id)?;
                drop(state);
                lock(&self.inner.sync.live).remove(&id);
                store.remove_chat(id)?;
            }
            Ok(())
        })();
        drop(store);
        if let Err(err) = result {
            self.mark(&[id], !on);
            self.emit(Event::Error(format!(
                "No se pudo cambiar el chat «{}»: {err}",
                info.title
            )));
        }
    }

    /// Qué tipos de archivo hacen falta. Los que no se habían pedido nunca se buscan en
    /// los chats elegidos; los que ya no hagan falta se conservan, por si vuelven.
    pub fn need_kinds(&self, kinds: Kinds) {
        let e = self.clone();
        self.rt.spawn_blocking(move || {
            let result = (|| -> tdl_core::Result<()> {
                let mut store = lock(&e.inner.store);
                let state = lock(&e.inner.state);
                let old = state.kinds()?;
                let all = old.and(kinds);
                if all != old {
                    store.keep(all);
                    state.save_kinds(all)?;
                    e.inner.wake.notify_one();
                }
                Ok(())
            })();
            if let Err(err) = result {
                e.emit(Event::Error(format!(
                    "No se pudieron cambiar los tipos de archivo: {err}"
                )));
            }
        });
    }

    /// Pide las imágenes de estos mensajes. Sustituye a lo que se hubiera pedido
    /// antes y aún esperase: lo que ya no se ve no hace falta.
    pub fn pictures(&self, all: Vec<(i64, i64)>) {
        *lock(&self.inner.shots) = all;
        self.inner.look.notify_one();
    }

    async fn look(&self) {
        loop {
            let batch: Vec<(i64, i64)> = {
                let shots = lock(&self.inner.shots);
                let chat = shots.first().map(|s| s.0);
                let same = shots.iter().filter(|s| Some(s.0) == chat);
                same.take(SHOTS).copied().collect()
            };
            let Some(&(chat, _)) = batch.first() else {
                self.inner.look.notified().await;
                continue;
            };
            let msgs: Vec<i64> = batch.iter().map(|s| s.1).collect();
            let got = patiently(|| self.inner.client.pictures(chat, &msgs), |_| {}).await;
            if got == Err(ApiError::Expired) {
                return;
            }
            let mut got: HashMap<i64, Vec<u8>> = got.unwrap_or_default().into_iter().collect();
            lock(&self.inner.shots).retain(|s| !batch.contains(s));
            let answer = msgs.into_iter().map(|m| (chat, m, got.remove(&m)));
            self.emit(Event::Pictures(answer.collect()));
        }
    }

    /// Para leer trozos de un archivo sin bajarlo.
    pub fn reader(&self, chat: i64, msg: i64) -> Reader<T> {
        Reader {
            client: self.inner.client.clone(),
            rt: self.rt.clone(),
            place: (chat, msg),
            open: None,
        }
    }

    pub fn client(&self) -> &T {
        &self.inner.client
    }

    pub fn settings(&self) -> Settings {
        lock(&self.inner.settings).clone()
    }

    pub fn set_settings(&self, s: Settings) {
        self.inner.downloads.set_parallel(s.parallel);
        if let Err(err) = lock(&self.inner.state).save_settings(&s) {
            self.emit(Event::Error(format!(
                "No se pudieron guardar los ajustes: {err}"
            )));
        }
        *lock(&self.inner.settings) = s;
    }

    pub fn download(&self, items: Vec<NewDownload>) {
        self.inner.downloads.add(items, self.settings().folder);
    }

    pub fn downloads(&self) -> &Downloads {
        &self.inner.downloads
    }
}

/// Dónde está el índice, para abrirlo también con `tdl_core::Searcher`.
pub fn index_path(dir: &Path) -> PathBuf {
    dir.join("indice.db")
}
