//! Base de datos local: chats, mensajes con texto, archivos y enlaces, y el
//! índice de texto completo.

use std::borrow::Cow;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::kinds::{Kind, Kinds};
use crate::parser::{self, ParsedName, Range};
use crate::text::{index_tokens, stem};
use crate::{Error, Result, links};

const SCHEMA: i64 = 12;

/// Hasta dónde llega el texto que encabeza una tanda de archivos.
const HEADER_WINDOW: i64 = 120;
const HEADER_SECONDS: i64 = 3 * 3600;
/// Separación máxima entre mensajes de un mismo álbum (Telegram admite 10).
const ALBUM_SPAN: i64 = 10;
/// Un «ok» entre medias no cuenta como encabezado.
const MIN_HEADER: usize = 5;
const MAX_CONTEXT: usize = 1500;
/// Los archivos que pueden ser un cómic: los demás no cambian lo que se sabe de ellos.
pub(crate) const COMIC: &str = "kind <= 1";
/// Un «1-900» no debe llenar el índice de números.
const MAX_RANGE: u32 = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub label: String,
    pub url: String,
}

/// La imagen que lleva un mensaje.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// Una foto: puede ser la portada de los archivos que la siguen.
    Photo,
    /// La vista previa de un enlace o la miniatura de un archivo: solo suya.
    Preview,
}

/// La imagen de Telegram que corresponde a un archivo o enlace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shot {
    pub chat: i64,
    pub msg: i64,
    /// Es de ese cómic y de ningún otro. Si no, encabeza varios números.
    pub exact: bool,
}

/// Mensaje tal como lo entrega la ingesta.
#[derive(Debug, Clone, Default)]
pub struct Message {
    pub id: i64,
    /// Segundos desde 1970.
    pub date: i64,
    pub album: Option<i64>,
    /// Texto o pie de foto.
    pub text: String,
    pub file: Option<FileInfo>,
    /// Enlaces con etiqueta; los escritos en `text` se detectan solos.
    pub links: Vec<Link>,
    pub picture: Option<Picture>,
}

pub struct Store {
    conn: Connection,
    /// Tipos de archivo que se guardan.
    kinds: Kinds,
    /// El número del siguiente archivo. SQLite repetiría los últimos al borrarlos, y la
    /// interfaz tomaría el nuevo por el que ya no está.
    next: i64,
}

pub(crate) fn open_connection(path: &Path) -> Result<Connection> {
    let mut conn = Connection::open(path)?;
    // Escriben la ingesta y las fichas. Reservando el turno al empezar, quien llega
    // segundo espera; si se leyera antes de escribir, fallaría.
    conn.set_transaction_behavior(TransactionBehavior::Immediate);
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "journal_mode", "wal")?;
    conn.pragma_update(None, "synchronous", "normal")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "cache_size", -8192)?;
    Ok(conn)
}

/// Número por el que se ordena una serie.
fn sort_number(p: &ParsedName) -> Option<u32> {
    p.number().map(|r| r.start)
}

/// Une los trozos de un mismo archivo partido.
pub(crate) fn set_key(name: &str) -> Option<String> {
    let (stem, ext, part) = parser::split_extension(name);
    // «x.rar» es la primera parte de «x.r00», «x.r01»…
    (part.is_some() || matches!(ext.as_str(), "rar" | "zip"))
        .then(|| format!("{}.{ext}", crate::text::fold(stem)))
}

/// Token que limita la búsqueda a un chat sin salir del índice.
pub(crate) fn chat_token(chat: i64) -> String {
    if chat < 0 {
        format!("cn{}", chat.unsigned_abs())
    } else {
        format!("cp{chat}")
    }
}

/// Lo mismo, con el tipo de archivo. De los cómics, que son casi todo, no se apunta.
pub(crate) fn kind_token(kind: Kind) -> &'static str {
    match kind {
        Kind::Comic => "",
        Kind::Archive => "qkarchive",
        Kind::Image => "qkimage",
        Kind::Video => "qkvideo",
        Kind::Audio => "qkaudio",
        Kind::Document => "qkdocument",
        Kind::Other => "qkother",
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = open_connection(path)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > SCHEMA {
            return Err(Error::NewerSchema(version));
        }
        if version == 0 {
            let tx = conn.transaction()?;
            tx.execute_batch(
                "CREATE TABLE chats(id INTEGER PRIMARY KEY, title TEXT NOT NULL);
                 CREATE TABLE messages(
                   id INTEGER PRIMARY KEY,
                   chat_id INTEGER NOT NULL REFERENCES chats(id),
                   msg_id INTEGER NOT NULL, date INTEGER NOT NULL, album INTEGER,
                   has_file INTEGER NOT NULL, text TEXT NOT NULL,
                   UNIQUE(chat_id, msg_id));
                 CREATE TABLE items(
                   id INTEGER PRIMARY KEY,
                   chat_id INTEGER NOT NULL REFERENCES chats(id),
                   msg_id INTEGER NOT NULL, pos INTEGER NOT NULL,
                   date INTEGER NOT NULL, album INTEGER,
                   name TEXT NOT NULL, url TEXT, size INTEGER NOT NULL,
                   title_key TEXT NOT NULL, num INTEGER, set_key TEXT,
                   UNIQUE(chat_id, msg_id, pos));
                 CREATE INDEX items_title ON items(title_key, num);
                 CREATE INDEX items_set ON items(set_key, chat_id) WHERE set_key IS NOT NULL;
                 -- Nombres y textos van aparte: una sinopsis se indexa una vez,
                 -- no por cada archivo de su tanda, y no frena la búsqueda por nombre.
                 CREATE VIRTUAL TABLE names USING fts5(
                   title, name, nums, chat,
                   content='', contentless_delete=1, prefix='2 3',
                   tokenize='unicode61 remove_diacritics 0');
                 INSERT INTO names(names, rank) VALUES('rank', 'bm25(10.0, 4.0, 1.0, 0.0)');
                 CREATE VIRTUAL TABLE texts USING fts5(
                   text, chat, content='', contentless_delete=1,
                   tokenize='unicode61 remove_diacritics 0');
                 INSERT INTO texts(texts, rank) VALUES('rank', 'bm25(1.0, 0.0)');
                 CREATE VIRTUAL TABLE vocab USING fts5vocab('names', 'row');",
            )?;
            tx.pragma_update(None, "user_version", 1)?;
            tx.commit()?;
        }
        if version < 2 {
            // Los textos pasan a indexarse por raíces, y el catálogo se recorre
            // por título sin salir del índice.
            let tx = conn.transaction()?;
            tx.execute_batch(
                "DROP INDEX items_title;
                 CREATE INDEX items_title ON items(title_key, num, chat_id);
                 CREATE VIRTUAL TABLE text_vocab USING fts5vocab('texts', 'row');
                 INSERT INTO texts(texts) VALUES('delete-all');",
            )?;
            {
                let mut all = tx.prepare("SELECT id, chat_id, text FROM messages")?;
                let mut rows = all.query([])?;
                while let Some(r) = rows.next()? {
                    index_text(&tx, r.get(0)?, r.get(1)?, &r.get::<_, String>(2)?)?;
                }
            }
            tx.pragma_update(None, "user_version", 2)?;
            tx.commit()?;
        }
        if version < 4 {
            let tx = conn.transaction()?;
            if version == 3 {
                // Las fichas se vuelven a pedir: no hay nada que conservar.
                tx.execute_batch(
                    "DROP TABLE card_vocab; DROP TABLE card_texts;
                     DROP TABLE cards; DROP TABLE aliases; DROP TABLE lookups;",
                )?;
            }
            tx.execute_batch(crate::cards::TABLES)?;
            tx.execute_batch(crate::issues::TABLES)?;
            tx.pragma_update(None, "user_version", 4)?;
            tx.commit()?;
        }
        if version < 5 {
            let tx = conn.transaction()?;
            tx.execute_batch(
                "CREATE TABLE pictures(
                   chat_id INTEGER NOT NULL REFERENCES chats(id), msg_id INTEGER NOT NULL,
                   date INTEGER NOT NULL, album INTEGER, photo INTEGER NOT NULL,
                   PRIMARY KEY(chat_id, msg_id)) WITHOUT ROWID;",
            )?;
            tx.pragma_update(None, "user_version", 5)?;
            tx.commit()?;
        }
        if version < 6 {
            let tx = conn.transaction()?;
            tx.execute_batch(crate::finds::TABLES)?;
            tx.pragma_update(None, "user_version", 6)?;
            tx.commit()?;
        }
        if version < 8 {
            // Las imágenes, los vídeos y demás dejan de contar como cómics.
            let tx = conn.transaction()?;
            drop_foreign(&tx)?;
            tx.pragma_update(None, "user_version", 8)?;
            tx.commit()?;
        }
        if version < 10 {
            // Los nombres se entienden mejor, y se apunta de qué tipo es cada archivo.
            let tx = conn.transaction()?;
            tx.execute_batch(
                "ALTER TABLE items ADD COLUMN kind INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE items ADD COLUMN ext TEXT NOT NULL DEFAULT '';
                 DROP INDEX items_title;
                 CREATE INDEX items_title ON items(title_key, num, chat_id, kind);",
            )?;
            reread(&tx)?;
            if version < 9 {
                // Lo que no se encontraba se busca de otra manera.
                tx.execute(
                    "DELETE FROM finds WHERE url = ''
                     OR title_key NOT IN (SELECT title_key FROM items)",
                    [],
                )?;
            }
            tx.pragma_update(None, "user_version", 10)?;
            tx.commit()?;
        }
        if version < 11 {
            // Se apunta hasta qué punto se cree lo que dice cada ficha, y las contraseñas.
            let tx = conn.transaction()?;
            tx.execute_batch(crate::trust::TABLES)?;
            tx.execute_batch(crate::secrets::TABLE)?;
            tx.pragma_update(None, "user_version", 11)?;
            tx.commit()?;
        }
        if version < SCHEMA {
            let tx = conn.transaction()?;
            tx.execute_batch(crate::trust::BY_SUBTITLE)?;
            tx.pragma_update(None, "user_version", SCHEMA)?;
            tx.commit()?;
        }
        let next = conn.query_row("SELECT 1 + ifnull(max(id), 0) FROM items", [], |r| r.get(0))?;
        Ok(Self {
            conn,
            next,
            kinds: Kinds::default(),
        })
    }

    /// Qué tipos de archivo se guardan de lo que llegue desde ahora.
    pub fn keep(&mut self, kinds: Kinds) {
        self.kinds = kinds;
    }

    pub fn add_chat(&mut self, id: i64, title: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO chats VALUES(?1, ?2) ON CONFLICT(id) DO UPDATE SET title = ?2",
            params![id, title],
        )?;
        Ok(())
    }

    /// Quita un chat del corpus con todo lo suyo.
    pub fn remove_chat(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM secrets WHERE chat_id = ?1", [id])?;
        tx.execute(
            "DELETE FROM names WHERE rowid IN (SELECT id FROM items WHERE chat_id = ?1)",
            [id],
        )?;
        tx.execute(
            "DELETE FROM texts WHERE rowid IN (SELECT id FROM messages WHERE chat_id = ?1)",
            [id],
        )?;
        tx.execute("DELETE FROM items WHERE chat_id = ?1", [id])?;
        tx.execute("DELETE FROM messages WHERE chat_id = ?1", [id])?;
        tx.execute("DELETE FROM pictures WHERE chat_id = ?1", [id])?;
        tx.execute("DELETE FROM chats WHERE id = ?1", [id])?;
        Ok(tx.commit()?)
    }

    /// Añade mensajes nuevos o sustituye los editados. Se puede repetir sin
    /// duplicar nada, y los lotes pueden llegar en cualquier orden.
    pub fn upsert(&mut self, chat: i64, messages: &[Message]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for m in messages {
            let m = &tidy(m, self.kinds);
            write_text(&tx, chat, m)?;
            write_items(&tx, chat, m, &mut self.next)?;
            write_picture(&tx, chat, m)?;
        }
        Ok(tx.commit()?)
    }

    pub fn delete(&mut self, chat: i64, msg_ids: &[i64]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for &id in msg_ids {
            drop_items(&tx, chat, id)?;
            drop_text(&tx, chat, id)?;
            drop_picture(&tx, chat, id)?;
        }
        Ok(tx.commit()?)
    }

    /// Archivos y enlaces indexados.
    pub fn item_count(&self) -> Result<u64> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))?)
    }

    /// Mensajes anteriores a `before` de los que no se tiene archivo, de más nuevo a más
    /// antiguo y como mucho `most`. Uno con enlace puede llevar un archivo de un tipo que
    /// antes no se pedía.
    pub fn gaps(&self, chat: i64, before: i64, most: usize) -> Result<Vec<i64>> {
        let mut known = self.conn.prepare_cached(
            "SELECT DISTINCT msg_id FROM items
             WHERE chat_id = ?1 AND msg_id < ?2 AND url IS NULL ORDER BY msg_id DESC",
        )?;
        let mut gaps = Vec::new();
        let mut next = before - 1;
        for id in known.query_map([chat, before], |r| r.get::<_, i64>(0))? {
            let id = id?;
            gaps.extend((id + 1..=next).rev().take(most - gaps.len()));
            if gaps.len() == most {
                return Ok(gaps);
            }
            next = id - 1;
        }
        gaps.extend((1..=next).rev().take(most - gaps.len()));
        Ok(gaps)
    }

    /// Cuántos son en total.
    pub fn gap_count(&self, chat: i64, before: i64) -> Result<u64> {
        let known: i64 = self.conn.query_row(
            "SELECT count(DISTINCT msg_id) FROM items
             WHERE chat_id = ?1 AND msg_id BETWEEN 1 AND ?2 - 1 AND url IS NULL",
            [chat, before],
            |r| r.get(0),
        )?;
        Ok((before - 1 - known).max(0) as u64)
    }

    /// Compacta el índice. Conviene tras la primera ingesta.
    pub fn optimize(&mut self) -> Result<()> {
        self.conn.execute_batch(
            "INSERT INTO names(names) VALUES('optimize'); INSERT INTO texts(texts) VALUES('optimize');
             PRAGMA optimize; PRAGMA wal_checkpoint(TRUNCATE);",
        )?;
        Ok(())
    }
}

/// Un mensaje con lo que interesa: un archivo de un tipo que no se ha pedido no cuenta.
/// Una imagen vale siempre como una foto, que suele ser la portada de lo que sigue.
fn tidy(m: &Message, kinds: Kinds) -> Cow<'_, Message> {
    let kind = m.file.as_ref().map(|f| Kind::of(&f.name));
    let Some(kind) = kind.filter(|k| *k == Kind::Image || !kinds.has(*k)) else {
        return Cow::Borrowed(m);
    };
    let image = kind == Kind::Image;
    Cow::Owned(Message {
        file: m.file.clone().filter(|_| kinds.has(kind)),
        picture: m.picture.filter(|_| image).map(|_| Picture::Photo),
        ..m.clone()
    })
}

/// Si lleva un cómic. A lo demás, el texto con el que va no lo encabeza.
fn has_comic(m: &Message) -> bool {
    let file = m.file.as_ref();
    file.is_some_and(|f| Kind::of(&f.name).is_comic())
}

/// Lo mismo que [`tidy`], con lo que ya estaba guardado.
fn drop_foreign(tx: &Transaction) -> Result<()> {
    let mut all = tx.prepare("SELECT id, chat_id, msg_id, name FROM items WHERE url IS NULL")?;
    let mut foreign = Vec::new();
    let mut rows = all.query([])?;
    while let Some(r) = rows.next()? {
        let kind = Kind::of(&r.get::<_, String>(3)?);
        if !kind.is_comic() {
            let at: (i64, i64, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
            foreign.push((at, kind == Kind::Image));
        }
    }
    for ((id, chat, msg), image) in foreign {
        tx.execute("DELETE FROM names WHERE rowid = ?1", [id])?;
        tx.execute("DELETE FROM items WHERE id = ?1", [id])?;
        for sql in [
            "UPDATE messages SET has_file = 0 WHERE chat_id = ?1 AND msg_id = ?2",
            if image {
                "UPDATE pictures SET photo = 1 WHERE chat_id = ?1 AND msg_id = ?2"
            } else {
                "DELETE FROM pictures WHERE chat_id = ?1 AND msg_id = ?2"
            },
        ] {
            tx.execute(sql, [chat, msg])?;
        }
    }
    Ok(())
}

fn write_text(tx: &Transaction, chat: i64, m: &Message) -> Result<()> {
    let text = m.text.trim();
    let old: Option<String> = tx
        .prepare_cached("SELECT text FROM messages WHERE chat_id = ?1 AND msg_id = ?2")?
        .query_row([chat, m.id], |r| r.get(0))
        .optional()?;
    if old.as_deref().unwrap_or("") == text {
        return Ok(());
    }
    drop_text(tx, chat, m.id)?;
    if !text.is_empty() {
        let id = tx
            .prepare_cached(
                "INSERT INTO messages(chat_id, msg_id, date, album, has_file, text) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .insert(params![chat, m.id, m.date, m.album, has_comic(m), text])?;
        index_text(tx, id, chat, text)?;
    }
    Ok(())
}

fn index_text(tx: &Transaction, id: i64, chat: i64, text: &str) -> Result<()> {
    tx.prepare_cached("INSERT INTO texts(rowid, text, chat) VALUES(?1, ?2, ?3)")?
        .execute(params![id, text_tokens(text).join(" "), chat_token(chat)])?;
    Ok(())
}

/// Raíces de las palabras de un texto, tal como se indexan.
pub(crate) fn text_tokens(text: &str) -> Vec<String> {
    index_tokens(text).iter().map(|w| stem(w)).collect()
}

fn drop_text(tx: &Transaction, chat: i64, msg: i64) -> Result<()> {
    tx.prepare_cached(
        "DELETE FROM texts WHERE rowid IN (SELECT id FROM messages WHERE chat_id = ?1 AND msg_id = ?2)",
    )?
    .execute([chat, msg])?;
    tx.prepare_cached("DELETE FROM messages WHERE chat_id = ?1 AND msg_id = ?2")?
        .execute([chat, msg])?;
    Ok(())
}

/// Vuelve a interpretar los nombres, y apunta los que cambian.
fn reread(tx: &Transaction) -> Result<()> {
    let mut all = tx.prepare("SELECT id, chat_id, name, title_key, num, msg_id FROM items")?;
    let mut changed = Vec::new();
    let mut exts = Vec::new();
    let mut rows = all.query([])?;
    while let Some(r) = rows.next()? {
        let name: String = r.get(2)?;
        exts.push((r.get::<_, i64>(0)?, Kind::and_ext(&name).1));
        let p = parser::parse_at(&name, r.get(1)?, r.get(5)?);
        let old: (String, Option<u32>) = (r.get(3)?, r.get(4)?);
        if old != (p.title_key(), sort_number(&p)) || Kind::of(&name) != Kind::Comic {
            changed.push((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, name, p));
        }
    }
    let mut update = tx.prepare("UPDATE items SET ext = ?2 WHERE id = ?1")?;
    for (id, ext) in exts.iter().filter(|(_, ext)| !ext.is_empty()) {
        update.execute(params![id, ext])?;
    }
    let mut update =
        tx.prepare("UPDATE items SET title_key = ?2, num = ?3, kind = ?4 WHERE id = ?1")?;
    let mut drop = tx.prepare("DELETE FROM names WHERE rowid = ?1")?;
    for (id, chat, name, p) in &changed {
        let kind = Kind::of(name) as u8;
        update.execute(params![id, p.title_key(), sort_number(p), kind])?;
        drop.execute([id])?;
        index_name(tx, *id, *chat, name, p)?;
    }
    Ok(())
}

fn index_name(tx: &Transaction, id: i64, chat: i64, name: &str, p: &ParsedName) -> Result<()> {
    let title = index_tokens(&format!("{} {}", p.title, p.subtitle)).join(" ");
    tx.prepare_cached(
        "INSERT INTO names(rowid, title, name, nums, chat) VALUES(?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![
        id,
        title,
        index_tokens(name).join(" "),
        numbers(p),
        format!("{} {}", chat_token(chat), kind_token(Kind::of(name)))
    ])?;
    Ok(())
}

fn write_items(tx: &Transaction, chat: i64, m: &Message, next: &mut i64) -> Result<()> {
    let mut new: Vec<(String, Option<String>, u64)> = Vec::new();
    if let Some(f) = &m.file {
        new.push((f.name.clone(), None, f.size));
    }
    for l in links::extract(&m.text, &m.links) {
        new.push((l.label, Some(l.url), 0));
    }

    let old: Vec<(String, Option<String>, u64)> = tx
        .prepare_cached(
            "SELECT name, url, size FROM items WHERE chat_id = ?1 AND msg_id = ?2 ORDER BY pos",
        )?
        .query_map([chat, m.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if old == new {
        return Ok(());
    }
    drop_items(tx, chat, m.id)?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO items(chat_id, msg_id, pos, date, album, name, url, size, title_key, num, set_key, kind, ext, id)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?;
    for (pos, (name, url, size)) in new.iter().enumerate() {
        let p = parser::parse_at(name, chat, m.id);
        let set = if url.is_none() { set_key(name) } else { None };
        let (kind, ext) = Kind::and_ext(name);
        let id = insert.insert(params![
            chat,
            m.id,
            pos as i64,
            m.date,
            m.album,
            name,
            url,
            size,
            p.title_key(),
            sort_number(&p),
            set,
            kind as u8,
            ext,
            *next
        ])?;
        *next += 1;
        index_name(tx, id, chat, name, &p)?;
    }
    Ok(())
}

fn write_picture(tx: &Transaction, chat: i64, m: &Message) -> Result<()> {
    let Some(p) = m.picture else {
        return drop_picture(tx, chat, m.id);
    };
    tx.prepare_cached("INSERT OR REPLACE INTO pictures VALUES(?1, ?2, ?3, ?4, ?5)")?
        .execute(params![chat, m.id, m.date, m.album, p == Picture::Photo])?;
    Ok(())
}

fn drop_picture(tx: &Transaction, chat: i64, msg: i64) -> Result<()> {
    tx.prepare_cached("DELETE FROM pictures WHERE chat_id = ?1 AND msg_id = ?2")?
        .execute([chat, msg])?;
    Ok(())
}

/// La imagen con la que se publicó algo: la de su mensaje, la foto de su álbum o
/// la que encabeza su tanda.
pub(crate) fn picture(conn: &Connection, item: i64) -> Result<Option<Shot>> {
    type At = (i64, i64, i64, Option<i64>, bool);
    let (chat, msg, date, album, comic): At = conn
        .prepare_cached(&format!(
            "SELECT chat_id, msg_id, date, album, {COMIC} FROM items WHERE id = ?1"
        ))?
        .query_row([item], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
    let one = |sql: &str, args: &[&dyn rusqlite::ToSql]| -> Result<Option<i64>> {
        Ok(conn.prepare_cached(sql)?.query_row(args, |r| r.get(0))?)
    };
    // La foto elegida y los mensajes a los que acompaña.
    let first_of = |album: Option<i64>, near: i64| {
        one(
            "SELECT min(msg_id) FROM pictures WHERE chat_id = ?1 AND album = ?2 AND photo
             AND msg_id BETWEEN ?3 - ?4 AND ?3 + ?4",
            &[&chat, &album, &near, &ALBUM_SPAN],
        )
    };
    let own = one(
        "SELECT max(msg_id) FROM pictures WHERE chat_id = ?1 AND msg_id = ?2",
        &[&chat, &msg],
    )?;
    if !comic {
        // Una foto o un vídeo no llevan otra portada que la suya.
        return Ok(own.map(|msg| Shot {
            chat,
            msg,
            exact: true,
        }));
    }
    let (shot, from, to, only) = if let Some(own) = own {
        (own, msg, msg, None)
    } else if let Some(first) = first_of(album, msg)? {
        (first, msg - ALBUM_SPAN, msg + ALBUM_SPAN, album)
    } else {
        let above: Option<(i64, Option<i64>)> = conn
            .prepare_cached(
                "SELECT msg_id, album FROM pictures WHERE chat_id = ?1 AND photo
                 AND msg_id < ?2 AND msg_id >= ?2 - ?3 AND date >= ?4 ORDER BY msg_id DESC LIMIT 1",
            )?
            .query_row([chat, msg, HEADER_WINDOW, date - HEADER_SECONDS], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((last, group)) = above else {
            return Ok(None);
        };
        let first = first_of(group, last)?.unwrap_or(last);
        // Si ya iba con algo en su propio mensaje o álbum, no es de lo siguiente.
        let taken = one(
            &format!(
                "SELECT max(msg_id) FROM items WHERE chat_id = ?1 AND {COMIC}
                 AND (msg_id = ?2 OR (album = ?3 AND msg_id BETWEEN ?2 - ?4 AND ?2 + ?4))"
            ),
            &[&chat, &last, &group, &ALBUM_SPAN],
        )?;
        if taken.is_some() {
            return Ok(None);
        }
        // Puede seguirla su sinopsis, pero un texto tras el primer archivo abre otra tanda.
        let end = one(
            &format!(
                "SELECT min(msg_id) FROM messages WHERE chat_id = ?1 AND has_file = 0
                 AND length(text) >= {MIN_HEADER} AND msg_id >
                 (SELECT min(msg_id) FROM items WHERE chat_id = ?1 AND msg_id > ?2 AND {COMIC})"
            ),
            &[&chat, &last],
        )?;
        let next = one(
            "SELECT min(msg_id) FROM pictures WHERE chat_id = ?1 AND photo AND msg_id > ?2",
            &[&chat, &last],
        )?;
        let most = last + HEADER_WINDOW;
        let to = [end, next]
            .into_iter()
            .flatten()
            .map(|m| m - 1)
            .fold(most, i64::min);
        if msg > to {
            return Ok(None);
        }
        (first, last + 1, to, None)
    };
    let kinds: i64 = conn
        .prepare_cached(&format!(
            "SELECT count(*) FROM (SELECT DISTINCT title_key, num FROM items
             WHERE chat_id = ?1 AND msg_id BETWEEN ?2 AND ?3 AND {COMIC}
               AND (?4 IS NULL OR album = ?4) LIMIT 2)"
        ))?
        .query_row(params![chat, from, to, only], |r| r.get(0))?;
    Ok(Some(Shot {
        chat,
        msg: shot,
        exact: kinds <= 1,
    }))
}

fn drop_items(tx: &Transaction, chat: i64, msg: i64) -> Result<()> {
    tx.prepare_cached(
        "DELETE FROM names WHERE rowid IN (SELECT id FROM items WHERE chat_id = ?1 AND msg_id = ?2)",
    )?
    .execute([chat, msg])?;
    tx.prepare_cached("DELETE FROM items WHERE chat_id = ?1 AND msg_id = ?2")?
        .execute([chat, msg])?;
    Ok(())
}

/// Todos los números que cubre: «1-3» → «1 2 3».
fn numbers(p: &ParsedName) -> String {
    let expand = |r: Range| r.start..=r.end.min(r.start.saturating_add(MAX_RANGE));
    let all: Vec<String> = [p.issue, p.volume]
        .into_iter()
        .flatten()
        .flat_map(expand)
        .map(|n| n.to_string())
        .collect();
    all.join(" ")
}

/// Texto que acompaña a un archivo: su mensaje, su álbum y los dos últimos
/// mensajes de texto anteriores, donde suelen ir el título y la sinopsis.
pub(crate) fn context(conn: &Connection, item: i64) -> Result<String> {
    let (chat, msg, date, album): (i64, i64, i64, Option<i64>) = conn
        .prepare_cached("SELECT chat_id, msg_id, date, album FROM items WHERE id = ?1")?
        .query_row([item], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    let mut texts: Vec<String> = conn
        .prepare_cached(
            "SELECT text FROM messages WHERE chat_id = ?1 AND msg_id BETWEEN ?2 - ?4 AND ?2 + ?4
             AND (msg_id = ?2 OR album = ?3) ORDER BY msg_id <> ?2, msg_id",
        )?
        .query_map(params![chat, msg, album, ALBUM_SPAN], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let headers: Vec<String> = conn
        .prepare_cached(&format!(
            "SELECT text FROM messages WHERE chat_id = ?1 AND msg_id < ?2 AND msg_id >= ?2 - ?4
             AND has_file = 0 AND length(text) >= {MIN_HEADER} AND date >= ?3 - ?5 AND (album IS NULL OR album IS NOT ?6)
             ORDER BY msg_id DESC LIMIT 2"
        ))?
        .query_map(params![chat, msg, date, HEADER_WINDOW, HEADER_SECONDS, album], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    texts.extend(headers);
    let mut out = texts.join("\n");
    if let Some((cut, _)) = out.char_indices().nth(MAX_CONTEXT) {
        out.truncate(cut);
    }
    Ok(out)
}

/// La inversa de [`context`]: archivos a los que acompaña el mensaje `message`.
///
/// Cada uno lleva `true` si el texto le corresponde de lleno, y `false` si hay
/// otro texto entre medias y puede que hable del cómic anterior.
pub(crate) fn items_near(conn: &Connection, message: i64) -> rusqlite::Result<Vec<(i64, bool)>> {
    let (chat, msg, date, album, has_file): (i64, i64, i64, Option<i64>, bool) = conn
        .prepare_cached(
            "SELECT chat_id, msg_id, date, album, has_file FROM messages WHERE id = ?1",
        )?
        .query_row([message], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
    let mut near: Vec<(i64, bool)> = conn
        .prepare_cached(
            "SELECT id FROM items WHERE chat_id = ?1 AND msg_id BETWEEN ?2 - ?4 AND ?2 + ?4
             AND (msg_id = ?2 OR album = ?3)",
        )?
        .query_map(params![chat, msg, album, ALBUM_SPAN], |r| {
            Ok((r.get(0)?, true))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if has_file {
        return Ok(near);
    }
    // Encabeza lo que sigue hasta el segundo texto posterior.
    let next: Vec<i64> = conn
        .prepare_cached(&format!(
            "SELECT msg_id FROM messages WHERE chat_id = ?1 AND msg_id > ?2 AND msg_id <= ?2 + {HEADER_WINDOW}
             AND has_file = 0 AND length(text) >= {MIN_HEADER} ORDER BY msg_id LIMIT 2"
        ))?
        .query_map([chat, msg], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let own_end = next.first().copied().unwrap_or(i64::MAX);
    let end = next.get(1).copied().unwrap_or(msg + HEADER_WINDOW);
    let below = conn
        .prepare_cached(
            "SELECT id, msg_id < ?5 FROM items
             WHERE chat_id = ?1 AND msg_id > ?2 AND msg_id <= ?3 AND date <= ?4",
        )?
        .query_map([chat, msg, end, date + HEADER_SECONDS, own_end], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<Vec<(i64, bool)>>>()?;
    near.extend(below);
    // Primero el valor `true`, que es el que se conserva.
    near.sort_unstable_by_key(|(id, own)| (*id, !own));
    near.dedup_by_key(|(id, _)| *id);
    Ok(near)
}
