//! Lo que se ha encontrado en internet de un cómic que el catálogo no conoce, o del que
//! le falta algo.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;
use crate::issues::Wanted;
use crate::trust::Trust;

/// Sin título, se buscó y no había nada; sin dirección, el título lo ha deducido el
/// modelo del nombre del archivo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Find {
    pub title: String,
    pub publisher: String,
    pub year: Option<u32>,
    pub authors: Vec<String>,
    pub summary: String,
    /// La página de donde sale.
    pub url: String,
    /// La portada guardada es la de esa página.
    pub cover: bool,
    pub trust: Trust,
}

impl Find {
    pub fn is_empty(&self) -> bool {
        self.title.is_empty()
    }
}

pub(crate) const TABLES: &str = "
    -- 0 si el nombre del archivo no dice el año, y -1 si no dice el número.
    CREATE TABLE finds(
      title_key TEXT NOT NULL, num INTEGER NOT NULL, year INTEGER NOT NULL,
      title TEXT NOT NULL, publisher TEXT NOT NULL, began INTEGER,
      authors TEXT NOT NULL, summary TEXT NOT NULL, url TEXT NOT NULL,
      cover INTEGER NOT NULL,
      PRIMARY KEY(title_key, num, year)) WITHOUT ROWID;";

pub(crate) fn find(conn: &Connection, w: &Wanted) -> Result<Option<Find>> {
    Ok(conn
        .prepare_cached(
            "SELECT title, publisher, began, authors, summary, url, cover, trust FROM finds
             WHERE title_key = ?1 AND num = ?2 AND year = ?3",
        )?
        .query_row(params![w.series, w.num_key(), w.year_key()], |r| {
            let authors: String = r.get(3)?;
            Ok(Find {
                title: r.get(0)?,
                publisher: r.get(1)?,
                year: r.get(2)?,
                authors: authors.lines().map(str::to_owned).collect(),
                summary: r.get(4)?,
                url: r.get(5)?,
                cover: r.get(6)?,
                trust: Trust::read(r.get(7)?),
            })
        })
        .optional()?)
}

pub(crate) fn save(conn: &Connection, w: &Wanted, f: &Find) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO finds VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            w.series,
            w.num_key(),
            w.year_key(),
            f.title,
            f.publisher,
            f.year,
            f.authors.join("\n"),
            f.summary,
            f.url,
            f.cover,
            f.trust as i64
        ],
    )?;
    Ok(())
}

pub(crate) fn forget(conn: &Connection, w: &Wanted) -> Result<()> {
    conn.execute(
        "DELETE FROM finds WHERE title_key = ?1 AND num = ?2 AND year = ?3",
        params![w.series, w.num_key(), w.year_key()],
    )?;
    Ok(())
}
