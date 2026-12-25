//! Estado propio de la aplicación: ajustes, avance de la ingesta y cola de
//! descargas. Va aparte del índice, que siempre se puede reconstruir.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Result, params};
use tdl_core::Kinds;

use crate::api::ChatInfo;
use crate::downloads::{DownloadState, Entry};
use crate::recommend::Scores;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub folder: PathBuf,
    /// Descargas simultáneas.
    pub parallel: usize,
}

pub const MAX_PARALLEL: usize = 8;

/// Por dónde va la ingesta de un chat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// Todo lo posterior a la primera pasada está recogido hasta aquí.
    pub newest: i64,
    /// Frontera inferior de cada pasada; `None` si aún no ha empezado.
    pub files_before: Option<i64>,
    pub files_done: bool,
    pub all_before: Option<i64>,
    pub all_done: bool,
    /// Mensajes recogidos y totales de la pasada en curso, para la interfaz.
    pub seen: u64,
    pub total: u64,
}

pub struct State {
    conn: Connection,
}

impl State {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "wal")?;
        conn.pragma_update(None, "synchronous", "normal")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS sync(
               chat INTEGER PRIMARY KEY, title TEXT NOT NULL,
               newest INTEGER NOT NULL DEFAULT 0,
               files_before INTEGER, files_done INTEGER NOT NULL DEFAULT 0,
               all_before INTEGER, all_done INTEGER NOT NULL DEFAULT 0,
               seen INTEGER NOT NULL DEFAULT 0, total INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS downloads(
               id INTEGER PRIMARY KEY, chat INTEGER NOT NULL, msg INTEGER NOT NULL,
               name TEXT NOT NULL, size INTEGER NOT NULL, path TEXT NOT NULL,
               state INTEGER NOT NULL, error TEXT NOT NULL DEFAULT '');
             -- Solo decía si había cómics.
             DROP TABLE IF EXISTS scores;
             CREATE TABLE IF NOT EXISTS tastes(
               chat INTEGER PRIMARY KEY, comics REAL NOT NULL, books REAL NOT NULL,
               videos REAL NOT NULL, music REAL NOT NULL, whole REAL NOT NULL,
               at INTEGER NOT NULL);",
        )?;
        Ok(Self { conn })
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO settings VALUES(?1, ?2)",
            [key, value],
        )?;
        Ok(())
    }

    pub fn settings(&self, default_folder: &Path) -> Result<Settings> {
        let parallel = self
            .get("parallel")?
            .and_then(|p| p.parse().ok())
            .unwrap_or(3);
        Ok(Settings {
            folder: self
                .get("folder")?
                .map_or_else(|| default_folder.to_owned(), PathBuf::from),
            parallel: usize::clamp(parallel, 1, MAX_PARALLEL),
        })
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        self.set("folder", &s.folder.to_string_lossy())?;
        self.set("parallel", &s.parallel.to_string())
    }

    // ---- Tipos de archivo que se recogen.

    pub fn kinds(&self) -> Result<Kinds> {
        let bits = self.get("kinds")?.and_then(|k| k.parse().ok());
        Ok(bits.map_or_else(Kinds::default, Kinds::from_bits))
    }

    /// Para encontrar los nuevos hay que volver a mirar lo que se dejó de lado.
    pub fn save_kinds(&self, kinds: Kinds) -> Result<()> {
        self.set("kinds", &kinds.bits().to_string())?;
        self.conn
            .execute("UPDATE sync SET all_before = NULL, all_done = 0", [])?;
        Ok(())
    }

    // ---- Recomendaciones ya calculadas: mirar cada chat cuesta una petición.

    pub fn scores(&self, chat: i64) -> Result<Option<Scores>> {
        self.conn
            .prepare_cached(
                "SELECT comics, books, videos, music, whole FROM tastes
                 WHERE chat = ?1 AND at > unixepoch() - 7 * 86400",
            )?
            .query_row([chat], |r| {
                let all = [r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?];
                Ok(Scores(all))
            })
            .optional()
    }

    pub fn save_scores(&self, chat: i64, scores: Scores) -> Result<()> {
        let [comics, books, videos, music, whole] = scores.0;
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO tastes VALUES(?1, ?2, ?3, ?4, ?5, ?6, unixepoch())",
            )?
            .execute(params![chat, comics, books, videos, music, whole])?;
        Ok(())
    }

    // ---- Chats elegidos.

    pub fn selected(&self) -> Result<Vec<(i64, String)>> {
        self.conn
            .prepare_cached("SELECT chat, title FROM sync ORDER BY title")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    pub fn is_selected(&self, chat: i64) -> Result<bool> {
        self.conn
            .prepare_cached("SELECT 1 FROM sync WHERE chat = ?1")?
            .exists([chat])
    }

    pub fn select(&self, chat: &ChatInfo) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sync(chat, title) VALUES(?1, ?2) ON CONFLICT(chat) DO UPDATE SET title = ?2",
            params![chat.id, chat.title],
        )?;
        Ok(())
    }

    pub fn unselect(&self, chat: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM sync WHERE chat = ?1", [chat])?;
        Ok(())
    }

    /// `None` si el chat ya no está elegido.
    pub fn progress(&self, chat: i64) -> Result<Option<Progress>> {
        self.conn
            .prepare_cached(
                "SELECT newest, files_before, files_done, all_before, all_done, seen, total FROM sync WHERE chat = ?1",
            )?
            .query_row([chat], |r| {
                Ok(Progress {
                    newest: r.get(0)?,
                    files_before: r.get(1)?,
                    files_done: r.get(2)?,
                    all_before: r.get(3)?,
                    all_done: r.get(4)?,
                    seen: r.get(5)?,
                    total: r.get(6)?,
                })
            })
            .optional()
    }

    /// No recrea un chat que se haya quitado entretanto.
    pub fn save_progress(&self, chat: i64, p: &Progress) -> Result<()> {
        self.conn
            .prepare_cached(
                "UPDATE sync SET newest = ?2, files_before = ?3, files_done = ?4, all_before = ?5,
                 all_done = ?6, seen = ?7, total = ?8 WHERE chat = ?1",
            )?
            .execute(params![
                chat,
                p.newest,
                p.files_before,
                p.files_done,
                p.all_before,
                p.all_done,
                p.seen,
                p.total
            ])?;
        Ok(())
    }

    // ---- Descargas.

    pub(crate) fn downloads(&self) -> Result<Vec<Entry>> {
        self.conn
            .prepare(
                "SELECT id, chat, msg, name, size, path, state, error FROM downloads ORDER BY id",
            )?
            .query_map([], |r| {
                Ok(Entry {
                    id: r.get(0)?,
                    chat: r.get(1)?,
                    msg: r.get(2)?,
                    name: r.get(3)?,
                    size: r.get(4)?,
                    path: PathBuf::from(r.get::<_, String>(5)?),
                    state: DownloadState::from_code(r.get(6)?),
                    error: r.get(7)?,
                })
            })?
            .collect()
    }

    pub(crate) fn add_download(&self, e: &Entry) -> Result<i64> {
        self.conn
            .prepare_cached(
                "INSERT INTO downloads(chat, msg, name, size, path, state) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .insert(params![e.chat, e.msg, e.name, e.size, e.path.to_string_lossy(), e.state.code()])
    }

    pub(crate) fn save_download(&self, e: &Entry) -> Result<()> {
        self.conn
            .prepare_cached(
                "UPDATE downloads SET path = ?2, state = ?3, error = ?4, size = ?5 WHERE id = ?1",
            )?
            .execute(params![
                e.id,
                e.path.to_string_lossy(),
                e.state.code(),
                e.error,
                e.size
            ])?;
        Ok(())
    }

    pub(crate) fn remove_download(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM downloads WHERE id = ?1", [id])?;
        Ok(())
    }
}
