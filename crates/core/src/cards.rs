//! Fichas: lo que se sabe de cada serie por fuentes de fuera. Aquí solo se guardan
//! y se consultan; quien las busca es otro.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};

use crate::finds::{self, Find};
use crate::issues::{self, Edition, Issue, Wanted};
use crate::store::{COMIC, open_connection, text_tokens};
use crate::text::key;
use crate::trust::{self, Check, Trust};
use crate::{Result, parser};

/// Lo que una fuente dice de una serie.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Card {
    /// Nombre de la fuente, tal como se enseña.
    pub source: String,
    pub title: String,
    /// Los demás nombres por los que se conoce.
    pub aliases: Vec<String>,
    pub summary: String,
    pub authors: Vec<String>,
    pub genres: Vec<String>,
    pub publisher: String,
    pub year: Option<u32>,
    pub url: String,
    /// Solo ayuda a buscar; no se enseña.
    pub hidden: bool,
}

/// Una serie de la que aún no se ha preguntado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Series {
    pub key: String,
    pub title: String,
}

/// Quien completa las fichas, con su propia conexión.
pub struct Cards {
    conn: Connection,
}

pub(crate) const TABLES: &str = "
    CREATE TABLE cards(
      id INTEGER PRIMARY KEY, title_key TEXT NOT NULL, source TEXT NOT NULL,
      title TEXT NOT NULL, aliases TEXT NOT NULL, summary TEXT NOT NULL,
      authors TEXT NOT NULL, genres TEXT NOT NULL, publisher TEXT NOT NULL,
      year INTEGER, url TEXT NOT NULL, hidden INTEGER NOT NULL,
      rejected INTEGER NOT NULL DEFAULT 0,
      UNIQUE(title_key, source));
    CREATE TABLE aliases(
      alias_key TEXT NOT NULL, title_key TEXT NOT NULL, card INTEGER NOT NULL,
      PRIMARY KEY(alias_key, title_key, card)) WITHOUT ROWID;
    CREATE INDEX aliases_card ON aliases(card);
    -- A quién se ha preguntado ya por cada serie, haya respondido algo o no.
    CREATE TABLE lookups(
      title_key TEXT NOT NULL, source TEXT NOT NULL,
      PRIMARY KEY(title_key, source)) WITHOUT ROWID;
    CREATE VIRTUAL TABLE card_texts USING fts5(
      text, content='', contentless_delete=1, tokenize='unicode61 remove_diacritics 0');
    CREATE VIRTUAL TABLE card_vocab USING fts5vocab('card_texts', 'row');";

const COLUMNS: &str =
    "source, title, aliases, summary, authors, genres, publisher, year, url, hidden";

fn read(r: &Row) -> rusqlite::Result<Card> {
    let list = |i: usize| -> rusqlite::Result<Vec<String>> {
        let all: String = r.get(i)?;
        Ok(all.lines().map(str::to_owned).collect())
    };
    Ok(Card {
        source: r.get(0)?,
        title: r.get(1)?,
        aliases: list(2)?,
        summary: r.get(3)?,
        authors: list(4)?,
        genres: list(5)?,
        publisher: r.get(6)?,
        year: r.get(7)?,
        url: r.get(8)?,
        hidden: r.get(9)?,
    })
}

/// Las listas se guardan con un elemento por línea.
fn join(list: &[String]) -> String {
    let one = |s: &String| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let all: Vec<String> = list.iter().map(one).filter(|s| !s.is_empty()).collect();
    all.join("\n")
}

/// La primera ficha guardada de una serie que no se haya descartado.
pub(crate) fn card(conn: &Connection, title_key: &str) -> Result<Option<Card>> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT {COLUMNS} FROM cards WHERE title_key = ?1 AND rejected = 0 AND hidden = 0
             ORDER BY summary = '', id LIMIT 1"
        ))?
        .query_row([title_key], read)
        .optional()?)
}

/// Series que también se llaman así.
pub(crate) fn named(conn: &Connection, alias_key: &str) -> Result<Vec<String>> {
    Ok(conn
        .prepare_cached(
            "SELECT DISTINCT title_key FROM aliases WHERE alias_key = ?1 AND title_key <> ?1 LIMIT 8",
        )?
        .query_map([alias_key], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Todo lo que se busca de una ficha.
pub(crate) fn text(c: &Card) -> String {
    let parts = [
        c.title.as_str(),
        &c.aliases.join("\n"),
        &c.summary,
        &c.authors.join("\n"),
        &c.genres.join("\n"),
        &c.publisher,
    ];
    parts.join("\n")
}

/// Fichas cuyo texto encaja, con su serie.
pub(crate) fn matching(conn: &Connection, expr: &str, limit: usize) -> Result<Vec<(String, Card)>> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT {COLUMNS}, title_key FROM
               (SELECT rowid AS found FROM card_texts WHERE card_texts MATCH ?1 ORDER BY rank LIMIT ?2)
             JOIN cards ON id = found"
        ))?
        .query_map(params![expr, limit as i64], |r| Ok((r.get(10)?, read(r)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

/// En cuántas fichas aparece una raíz.
pub(crate) fn text_count(conn: &Connection, stem: &str) -> Result<u32> {
    Ok(conn
        .prepare_cached("SELECT doc FROM card_vocab WHERE term = ?1")?
        .query_row([stem], |r| r.get(0))
        .optional()?
        .unwrap_or(0))
}

fn unindex(tx: &Transaction, id: i64) -> Result<()> {
    tx.execute("DELETE FROM card_texts WHERE rowid = ?1", [id])?;
    tx.execute("DELETE FROM aliases WHERE card = ?1", [id])?;
    Ok(())
}

impl Cards {
    /// La base de datos la crea [`crate::Store::open`].
    pub fn open(path: &Path) -> Result<Self> {
        let conn = open_connection(path)?;
        conn.pragma_update(None, "cache_size", -1024)?;
        Ok(Self { conn })
    }

    /// Series por las que no se ha preguntado a `source`, primero las que más
    /// archivos tienen.
    ///
    /// Solo salen las de chats donde se comparten cómics: el nombre de un PDF
    /// suelto en otra conversación puede ser algo privado, y no debe ir a internet.
    pub fn pending(&self, source: &str, limit: usize) -> Result<Vec<Series>> {
        let mut all = self.conn.prepare_cached(&format!(
            "WITH comics AS (
               SELECT chat_id FROM items WHERE {COMIC} GROUP BY chat_id
               HAVING sum(url IS NULL AND name LIKE '%.cb_') * 5 >= count(*))
             SELECT title_key, min(name) FROM items
             WHERE title_key <> '' AND title_key NOT LIKE '%@%' AND chat_id IN comics
               AND title_key NOT IN (SELECT title_key FROM lookups WHERE source = ?1)
             GROUP BY title_key ORDER BY count(*) DESC, title_key LIMIT ?2"
        ))?;
        let series = all.query_map(params![source, limit as i64], |r| {
            Ok(Series {
                key: r.get(0)?,
                title: parser::parse(&r.get::<_, String>(1)?).title,
            })
        })?;
        Ok(series.collect::<rusqlite::Result<_>>()?)
    }

    /// Los cómics de una serie que hay en los chats.
    pub fn owned(&self, series: &str) -> Result<Vec<Wanted>> {
        let mut all = self.conn.prepare_cached(
            "SELECT name, chat_id, msg_id FROM items WHERE title_key = ?1 GROUP BY name ORDER BY num LIMIT 2000",
        )?;
        let names = all.query_map([series], |r| {
            Ok(parser::parse_at(
                &r.get::<_, String>(0)?,
                r.get(1)?,
                r.get(2)?,
            ))
        })?;
        let mut seen = std::collections::HashSet::new();
        let mut found = Vec::new();
        for name in names {
            let w = Wanted::of(&name?);
            if seen.insert(w.clone()) {
                found.push(w);
            }
        }
        Ok(found)
    }

    pub fn asked(&self, series: &str, source: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached("SELECT 1 FROM lookups WHERE title_key = ?1 AND source = ?2")?
            .exists([series, source])?)
    }

    /// Cómo se llama una serie según sus fichas: primero los títulos.
    pub fn names(&self, series: &str) -> Result<Vec<String>> {
        let cards: Vec<Card> = self
            .conn
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM cards WHERE title_key = ?1 AND rejected = 0 ORDER BY id"
            ))?
            .query_map([series], read)?
            .collect::<rusqlite::Result<_>>()?;
        let titles = cards.iter().map(|c| c.title.clone());
        let others = cards.iter().flat_map(|c| c.aliases.iter().take(4).cloned());
        Ok(titles.chain(others).collect())
    }

    /// Dirección de la ficha de esa fuente.
    pub fn url(&self, series: &str, source: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT url FROM cards WHERE title_key = ?1 AND source = ?2 AND rejected = 0",
            )?
            .query_row([series, source], |r| r.get(0))
            .optional()?)
    }

    pub fn find(&self, w: &Wanted) -> Result<Option<Find>> {
        finds::find(&self.conn, w)
    }

    pub fn save_find(&self, w: &Wanted, f: &Find) -> Result<()> {
        finds::save(&self.conn, w, f)
    }

    /// Para que se pueda volver a buscar.
    pub fn forget_find(&self, w: &Wanted) -> Result<()> {
        finds::forget(&self.conn, w)
    }

    pub fn edition(&self, w: &Wanted) -> Result<Option<Edition>> {
        issues::edition(&self.conn, w)
    }

    pub fn issue(&self, e: &Edition, w: &Wanted) -> Result<Option<Issue>> {
        issues::issue(&self.conn, e, w)
    }

    pub fn save_edition(&self, w: &Wanted, e: &Edition) -> Result<()> {
        issues::save_edition(&self.conn, w, e)
    }

    /// Lo que salió de comprobar un archivo, si ya se hizo.
    pub fn check(&self, w: &Wanted) -> Result<Option<Check>> {
        trust::check(&self.conn, w)
    }

    /// Guarda lo comprobado. `edition` ha de estar guardada.
    pub fn save_check(&self, w: &Wanted, c: &Check) -> Result<()> {
        trust::save(&self.conn, w, c)?;
        match c.edition {
            Some(id) if c.trust >= Trust::Cover => issues::prefer(&self.conn, w, id),
            _ => Ok(()),
        }
    }

    pub fn forget_check(&self, w: &Wanted) -> Result<()> {
        trust::forget(&self.conn, w)
    }

    pub fn save_issues(&mut self, edition: i64, all: &[Issue]) -> Result<()> {
        issues::save_issues(&mut self.conn, edition, all)
    }

    pub fn rejected_editions(&self, w: &Wanted) -> Result<Vec<i64>> {
        issues::rejected(&self.conn, w)
    }

    /// Esa edición no es la del archivo. Se podrá buscar otra.
    pub fn reject_edition(&self, w: &Wanted, id: i64) -> Result<()> {
        trust::forget(&self.conn, w)?;
        issues::reject(&self.conn, w, id)
    }

    /// Olvida que ya se preguntó a `source`.
    pub fn ask_again(&self, series: &str, source: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM lookups WHERE title_key = ?1 AND source = ?2",
            [series, source],
        )?;
        Ok(())
    }

    /// Apunta que ya se ha preguntado a `source`, y lo que haya respondido.
    pub fn save(&mut self, series: &str, source: &str, cards: &[Card]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for c in cards {
            let old: Option<(i64, bool)> = tx
                .query_row(
                    "SELECT id, rejected FROM cards WHERE title_key = ?1 AND source = ?2",
                    [series, &c.source],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match old {
                // Lo que se descartó a mano no vuelve.
                Some((_, true)) => continue,
                Some((id, false)) => {
                    unindex(&tx, id)?;
                    tx.execute("DELETE FROM cards WHERE id = ?1", [id])?;
                }
                None => {}
            }
            tx.execute(
                "INSERT INTO cards(title_key, source, title, aliases, summary, authors, genres, publisher, year, url, hidden)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    series, c.source, c.title, join(&c.aliases), c.summary.trim(),
                    join(&c.authors), join(&c.genres), c.publisher, c.year, c.url, c.hidden
                ],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO card_texts(rowid, text) VALUES(?1, ?2)",
                params![id, text_tokens(&text(c)).join(" ")],
            )?;
            // «Superman: Red Son» también se busca como «Red Son».
            let names = std::iter::once(&c.title).chain(&c.aliases);
            let ends = names.clone().filter_map(|n| n.split_once(": "));
            let ends = ends.map(|(_, end)| end).filter(|e| e.contains(' '));
            for alias in names.map(String::as_str).chain(ends) {
                let alias = key(alias);
                if alias.chars().count() >= 2 && alias != series {
                    tx.execute(
                        "INSERT OR IGNORE INTO aliases VALUES(?1, ?2, ?3)",
                        params![alias, series, id],
                    )?;
                }
            }
        }
        tx.execute(
            "INSERT OR IGNORE INTO lookups VALUES(?1, ?2)",
            [series, source],
        )?;
        Ok(tx.commit()?)
    }

    /// Esa ficha no es de esa serie: deja de verse y de contar al buscar.
    pub fn reject(&mut self, series: &str, source: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        let id: Option<i64> = tx
            .query_row(
                "UPDATE cards SET rejected = 1 WHERE title_key = ?1 AND source = ?2 RETURNING id",
                [series, source],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = id {
            unindex(&tx, id)?;
        }
        Ok(tx.commit()?)
    }
}
