//! Ingesta de los chats elegidos. Primero lo nuevo, luego todos los archivos y
//! al final el texto que los acompaña, para poder buscar cuanto antes.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tdl_core::{Message, Store};
use tokio::sync::Notify;

use crate::api::{ApiError, History, Telegram, Update, is_channel, patiently};
use crate::lock;
use crate::state::{Progress, State};

const PAGE: usize = 100;
/// Lo que se tarda en volver a probar con un chat que ha fallado: se dobla cada vez.
const RETRY: Duration = Duration::from_secs(30);
const LONGEST_RETRY: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncStatus {
    /// Título del chat en curso; vacío si está todo al día.
    pub chat: String,
    pub seen: u64,
    pub total: u64,
    /// Aún se recogen archivos (si no, ya solo queda el texto).
    pub files: bool,
    pub indexed: u64,
    /// Por qué está parada: límite de Telegram o fallo de red.
    pub waiting: String,
    /// Chats que no se han podido leer enteros. Se reintenta más tarde.
    pub failed: Vec<String>,
}

pub struct Sync<T> {
    pub client: Arc<T>,
    pub store: Arc<Mutex<Store>>,
    pub state: Arc<Mutex<State>>,
    /// Se avisa al cambiar la selección de chats.
    pub wake: Arc<Notify>,
    pub notify: Box<dyn Fn(SyncStatus) + Send + std::marker::Sync>,
    /// Chats al día en esta sesión: sus novedades llegan solas.
    pub live: Mutex<HashSet<i64>>,
}

#[derive(Debug)]
enum Stop {
    /// El chat se quitó de la selección.
    Unselected,
    Api(ApiError),
    Local(String),
}

impl From<ApiError> for Stop {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}
impl From<rusqlite::Error> for Stop {
    fn from(e: rusqlite::Error) -> Self {
        Self::Local(e.to_string())
    }
}
impl From<tdl_core::Error> for Stop {
    fn from(e: tdl_core::Error) -> Self {
        Self::Local(e.to_string())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    New,
    Files,
    All,
}

impl<T: Telegram> Sync<T> {
    /// Recoge lo pendiente y espera a que cambie la selección, o a que toque
    /// reintentar lo que haya fallado. No termina.
    pub async fn run(self: Arc<Self>) {
        let mut retry = RETRY;
        loop {
            // Se registra antes de mirar, para no perder un aviso intermedio.
            let woken = self.wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            if self.pass().await {
                retry = RETRY;
                woken.await;
            } else {
                let _ = tokio::time::timeout(retry, woken).await;
                retry = (retry * 2).min(LONGEST_RETRY);
            }
        }
    }

    /// Una vuelta completa por todos los chats. Dice si ha ido todo bien.
    pub async fn pass(&self) -> bool {
        let mut failed = HashMap::new();
        for stage in [Stage::New, Stage::Files, Stage::All] {
            // La lista se relee: puede haber cambiado durante la etapa anterior.
            let chats = lock(&self.state).selected().unwrap_or_default();
            for (chat, title) in chats {
                if failed.contains_key(&chat) {
                    continue;
                }
                match self.stage(stage, chat, &title).await {
                    Ok(()) | Err(Stop::Unselected) => {}
                    Err(Stop::Api(e)) => {
                        eprintln!("no se pudo sincronizar «{title}»: {e}");
                        failed.insert(chat, title);
                    }
                    Err(Stop::Local(e)) => {
                        eprintln!("no se pudo guardar «{title}»: {e}");
                        failed.insert(chat, title);
                    }
                }
            }
        }
        let whole = failed.is_empty();
        self.report(SyncStatus {
            failed: failed.into_values().collect(),
            ..Default::default()
        });
        whole
    }

    fn report(&self, mut s: SyncStatus) {
        s.indexed = lock(&self.store).item_count().unwrap_or(0);
        (self.notify)(s);
    }

    async fn page(
        &self,
        chat: i64,
        kind: History,
        before: Option<i64>,
        limit: usize,
        status: &SyncStatus,
    ) -> Result<crate::api::Page, Stop> {
        let ask = || self.client.history(chat, kind, before, limit);
        Ok(patiently(ask, |e| self.wait(status, e)).await?)
    }

    fn wait(&self, status: &SyncStatus, e: &ApiError) {
        self.report(SyncStatus {
            waiting: e.to_string(),
            ..status.clone()
        });
    }

    /// Si compensa pedir uno a uno los mensajes que faltan en vez de volver a leer
    /// el chat entero, archivos incluidos.
    fn only_gaps(&self, chat: i64, before: i64, p: &Progress) -> Result<bool, Stop> {
        let gaps = lock(&self.store).gap_count(chat, before)?;
        Ok(is_channel(chat) && gaps < p.total.saturating_sub(p.seen))
    }

    fn progress(&self, chat: i64) -> Result<Progress, Stop> {
        lock(&self.state).progress(chat)?.ok_or(Stop::Unselected)
    }

    /// Guarda en el índice si el chat sigue elegido.
    fn write(&self, chat: i64, messages: &[Message]) -> Result<(), Stop> {
        // El orden de los cerrojos es siempre índice y luego estado.
        let mut store = lock(&self.store);
        if !lock(&self.state).is_selected(chat)? {
            return Err(Stop::Unselected);
        }
        // SQLite escribe unos milisegundos; no compensa cambiar de hilo.
        Ok(store.upsert(chat, messages)?)
    }

    /// Guarda una página y hasta dónde se ha llegado, si nada ha cambiado mientras
    /// venía. Un chat quitado y vuelto a poner empieza de cero: con lo de antes se
    /// daría por leído lo que se acaba de borrar.
    fn keep(
        &self,
        chat: i64,
        messages: &[Message],
        from: &Progress,
        to: Progress,
    ) -> Result<bool, Stop> {
        let mut store = lock(&self.store);
        let state = lock(&self.state);
        let now = state.progress(chat)?.ok_or(Stop::Unselected)?;
        // Lo nuevo puede ir llegando a la vez.
        let newest = now.newest;
        if (Progress {
            newest,
            ..from.clone()
        }) != now
        {
            return Ok(false);
        }
        store.upsert(chat, messages)?;
        state.save_progress(chat, &Progress { newest, ..to })?;
        Ok(true)
    }

    async fn stage(&self, stage: Stage, chat: i64, title: &str) -> Result<(), Stop> {
        // También aquí: un chat elegido a media vuelta aún no sabe dónde empieza,
        // y sin eso parecería vacío.
        self.catch_up(chat, title).await?;
        if stage == Stage::New {
            return Ok(());
        }
        let kind = if stage == Stage::Files {
            History::Files
        } else {
            History::All
        };
        let mut gaps = None;
        loop {
            let old = self.progress(chat)?;
            let mut p = old.clone();
            let (before, done) = match kind {
                History::Files => (p.files_before, p.files_done),
                History::All => (p.all_before, p.all_done),
            };
            if done {
                return Ok(());
            }
            if before.is_none() {
                (p.seen, p.total) = (0, 0);
            }
            // Lo posterior a `newest` ya lo recoge la puesta al día.
            let from = before.unwrap_or(p.newest + 1);
            let status = SyncStatus {
                chat: title.to_owned(),
                seen: p.seen,
                total: p.total,
                files: kind == History::Files,
                ..Default::default()
            };
            if kind == History::All && before.is_some() {
                let only = match gaps {
                    Some(yes) => yes,
                    None => *gaps.insert(self.only_gaps(chat, from, &p)?),
                };
                if only {
                    let ids = lock(&self.store).gaps(chat, from, PAGE)?;
                    let mut found = Vec::new();
                    if !ids.is_empty() {
                        let ask = || self.client.messages(chat, &ids);
                        found = patiently(ask, |e| self.wait(&status, e)).await?;
                    }
                    let reached = ids.last().copied().unwrap_or(1);
                    p.all_done = ids.len() < PAGE;
                    p.all_before = Some(reached);
                    p.seen = p.total.min(p.seen + (from - reached) as u64);
                    let (seen, total) = (p.seen, p.total);
                    if self.keep(chat, &found, &old, p)? {
                        self.report(SyncStatus {
                            seen,
                            total,
                            ..status
                        });
                    } else {
                        gaps = None;
                    }
                    continue;
                }
            }
            let page = self.page(chat, kind, Some(from), PAGE, &status).await?;
            p.seen += page.messages.len() as u64;
            p.total = page.total.max(p.seen);
            match kind {
                History::Files => {
                    (p.files_before, p.files_done) = (page.next.or(Some(from)), page.next.is_none())
                }
                History::All => {
                    (p.all_before, p.all_done) = (page.next.or(Some(from)), page.next.is_none())
                }
            }
            let (seen, total) = (p.seen, p.total);
            if self.keep(chat, &page.messages, &old, p)? {
                self.report(SyncStatus {
                    seen,
                    total,
                    ..status
                });
            }
        }
    }

    /// Recoge lo publicado desde la última vez.
    async fn catch_up(&self, chat: i64, title: &str) -> Result<(), Stop> {
        if lock(&self.live).contains(&chat) {
            return Ok(());
        }
        let known = self.progress(chat)?.newest;
        let status = SyncStatus {
            chat: title.to_owned(),
            files: true,
            ..Default::default()
        };
        let mut newest = known;
        let mut before = None;
        loop {
            let limit = if known == 0 { 1 } else { PAGE };
            let page = self
                .page(chat, History::All, before, limit, &status)
                .await?;
            let fresh: Vec<Message> = page
                .messages
                .iter()
                .filter(|m| m.id > known)
                .cloned()
                .collect();
            newest = newest.max(fresh.iter().map(|m| m.id).max().unwrap_or(0));
            let reached = fresh.len() < page.messages.len();
            self.write(chat, &fresh)?;
            // La primera vez basta con saber dónde empieza: el resto es la pasada normal.
            if known == 0 || reached || page.next.is_none() {
                break;
            }
            before = page.next;
        }
        let mut p = self.progress(chat)?;
        p.newest = newest;
        lock(&self.state).save_progress(chat, &p)?;
        lock(&self.live).insert(chat);
        Ok(())
    }

    /// Aplica las novedades según llegan. `changed` avisa de que hay algo nuevo
    /// que buscar. Termina si se pierde la sesión.
    pub async fn follow(&self, changed: impl Fn()) -> ApiError {
        loop {
            let update = match patiently(|| self.client.next_update(), |_| {}).await {
                Ok(u) => u,
                Err(e) => return e,
            };
            let chat = match &update {
                Update::Message { chat, .. } => Some(*chat),
                Update::Deleted { chat, .. } => *chat,
            };
            match self.apply(update) {
                Ok(()) => changed(),
                // Llegan novedades de todos los chats de la cuenta.
                Err(Stop::Unselected) => {}
                Err(Stop::Api(e)) => eprintln!("no se pudo aplicar una novedad: {e}"),
                Err(Stop::Local(e)) => {
                    eprintln!("no se pudo guardar una novedad: {e}");
                    // Ya no está al día: se recoge en otra vuelta.
                    match chat {
                        Some(c) => drop(lock(&self.live).remove(&c)),
                        None => lock(&self.live).clear(),
                    }
                    self.wake.notify_one();
                }
            }
        }
    }

    fn apply(&self, update: Update) -> Result<(), Stop> {
        match update {
            Update::Message { chat, message } => {
                let id = message.id;
                self.write(chat, &[message])?;
                // Si el chat no está al día, `newest` no se mueve: habría un hueco.
                if lock(&self.live).contains(&chat) {
                    let state = lock(&self.state);
                    if let Some(mut p) = state.progress(chat)?
                        && id > p.newest
                    {
                        p.newest = id;
                        state.save_progress(chat, &p)?;
                    }
                }
            }
            Update::Deleted { chat, ids } => {
                let chosen = lock(&self.state).selected()?;
                let hit: Vec<i64> = chosen
                    .into_iter()
                    .map(|(id, _)| id)
                    .filter(|&id| chat.map_or(!is_channel(id), |c| c == id))
                    .collect();
                if hit.is_empty() {
                    return Err(Stop::Unselected);
                }
                let mut store = lock(&self.store);
                for id in hit {
                    store.delete(id, &ids)?;
                }
            }
        }
        Ok(())
    }
}
