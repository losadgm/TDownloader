//! Ediciones y números concretos, tal como los describe un catálogo de cómics.

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::Result;
use crate::text::key;
use crate::trust;

/// Una publicación: «Blacksad», de Norma, desde el 2000.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edition {
    /// Como la identifica el catálogo.
    pub id: i64,
    pub name: String,
    pub publisher: String,
    pub year: Option<u32>,
    pub language: String,
    /// Números que tiene.
    pub issues: u32,
}

/// Un número de una edición.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Issue {
    pub id: i64,
    /// Como lo escribe el catálogo; a veces no es un número.
    pub number: String,
    pub title: String,
    pub date: String,
    pub pages: Option<u32>,
    pub isbn: String,
    /// Se ha pedido ya lo que sigue, que va aparte.
    pub detailed: bool,
    pub summary: String,
    pub writers: Vec<String>,
    pub artists: Vec<String>,
    pub characters: Vec<String>,
}

/// Qué cómic es un archivo, según su nombre.
#[derive(Debug, Clone, Default)]
pub struct Wanted {
    /// Clave del título.
    pub series: String,
    pub title: String,
    /// Lo que sigue al número, que suele ser el título del ejemplar.
    pub subtitle: String,
    pub num: Option<u32>,
    pub year: Option<u32>,
}

/// El título puede venir escrito de varias formas: lo que cuenta es su clave.
impl PartialEq for Wanted {
    fn eq(&self, o: &Self) -> bool {
        (&self.series, self.num, self.year) == (&o.series, o.num, o.year)
    }
}

impl Eq for Wanted {}

impl std::hash::Hash for Wanted {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        (&self.series, self.num, self.year).hash(h);
    }
}

impl Wanted {
    pub fn of(p: &crate::ParsedName) -> Self {
        Self {
            series: p.title_key(),
            title: p.title.clone(),
            subtitle: p.subtitle.clone(),
            num: p.number().map(|r| r.start),
            year: p.year,
        }
    }

    /// Como se guardan el número y el año: también cuando no se saben.
    pub(crate) fn num_key(&self) -> i64 {
        self.num.map_or(-1, i64::from)
    }

    pub(crate) fn year_key(&self) -> u32 {
        self.year.unwrap_or(0)
    }

    /// Su nombre es solo un número: por él no se puede saber de qué serie es.
    pub fn is_bare(&self) -> bool {
        self.series.contains('@')
    }
}

pub(crate) const TABLES: &str = "
    -- Con año y sin él pueden ser ediciones distintas; 0 si el nombre no lo dice.
    CREATE TABLE editions(
      title_key TEXT NOT NULL, year INTEGER NOT NULL, id INTEGER NOT NULL,
      name TEXT NOT NULL, publisher TEXT NOT NULL, began INTEGER,
      language TEXT NOT NULL, issues INTEGER NOT NULL,
      rejected INTEGER NOT NULL DEFAULT 0,
      PRIMARY KEY(title_key, year, id)) WITHOUT ROWID;
    CREATE TABLE issues(
      id INTEGER PRIMARY KEY, edition INTEGER NOT NULL, num INTEGER,
      number TEXT NOT NULL, title TEXT NOT NULL, date TEXT NOT NULL,
      pages INTEGER, isbn TEXT NOT NULL, detailed INTEGER NOT NULL DEFAULT 0,
      summary TEXT NOT NULL DEFAULT '', writers TEXT NOT NULL DEFAULT '',
      artists TEXT NOT NULL DEFAULT '', characters TEXT NOT NULL DEFAULT '');
    CREATE INDEX issues_edition ON issues(edition, num);";

/// El número con el que se ordena: «12», «012», «12a».
fn leading(number: &str) -> Option<u32> {
    let digits = number.trim_start_matches(|c: char| !c.is_ascii_digit());
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    digits[..end].parse().ok()
}

/// La comprobada para ese archivo y, si no se ha comprobado, la de su serie.
pub(crate) fn edition(conn: &Connection, w: &Wanted) -> Result<Option<Edition>> {
    let check = trust::check(conn, w)?;
    if check.is_some_and(|c| c.edition.is_none()) {
        return Ok(None);
    }
    let id = check.and_then(|c| c.edition);
    Ok(conn
        .prepare_cached(
            "SELECT id, name, publisher, began, language, issues FROM editions
             WHERE title_key = ?1 AND year = ?2
               AND (id = ?3 OR ?3 IS NULL AND rejected = 0)
             ORDER BY main DESC LIMIT 1",
        )?
        .query_row(params![w.series, w.year_key(), id], |r| {
            Ok(Edition {
                id: r.get(0)?,
                name: r.get(1)?,
                publisher: r.get(2)?,
                year: r.get(3)?,
                language: r.get(4)?,
                issues: r.get(5)?,
            })
        })
        .optional()?)
}

fn read(r: &Row) -> rusqlite::Result<Issue> {
    let list = |i: usize| -> rusqlite::Result<Vec<String>> {
        let all: String = r.get(i)?;
        Ok(all.lines().map(str::to_owned).collect())
    };
    Ok(Issue {
        id: r.get(0)?,
        number: r.get(1)?,
        title: r.get(2)?,
        date: r.get(3)?,
        pages: r.get(4)?,
        isbn: r.get(5)?,
        detailed: r.get(6)?,
        summary: r.get(7)?,
        writers: list(8)?,
        artists: list(9)?,
        characters: list(10)?,
    })
}

/// El número pedido dentro de su edición. Los álbumes suelen llamarse por su título
/// y sin número: «Astérix el Galo» es el 1 de «Astérix».
pub(crate) fn issue(conn: &Connection, e: &Edition, w: &Wanted) -> Result<Option<Issue>> {
    let columns =
        "id, number, title, date, pages, isbn, detailed, summary, writers, artists, characters";
    if let Some(id) = trust::check(conn, w)?.and_then(|c| c.issue) {
        let sql = format!("SELECT {columns} FROM issues WHERE id = ?1 AND edition = ?2");
        let one = conn
            .prepare_cached(&sql)?
            .query_row([id, e.id], read)
            .optional()?;
        if one.is_some() {
            return Ok(one);
        }
    }
    if w.num.is_none() && e.issues > 1 {
        let sql =
            format!("SELECT {columns} FROM issues WHERE edition = ?1 AND title <> '' ORDER BY id");
        let mut all = conn.prepare_cached(&sql)?;
        for i in all.query_map([e.id], read)? {
            let i = i?;
            if key(&i.title) == w.series {
                return Ok(Some(i));
            }
        }
        return Ok(None);
    }
    // Un tomo único no lleva número en el catálogo, aunque el archivo diga «01».
    let single = e.issues == 1 && w.num.is_none_or(|n| n == 1);
    let sql = format!(
        "SELECT {columns} FROM issues WHERE edition = ?1 AND (num = ?2 OR ?3) ORDER BY id LIMIT 1"
    );
    Ok(conn
        .prepare_cached(&sql)?
        .query_row(params![e.id, w.num, single], read)
        .optional()?)
}

pub(crate) fn save_edition(conn: &Connection, w: &Wanted, e: &Edition) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO editions(title_key, year, id, name, publisher, began, language, issues)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            w.series, w.year_key(), e.id, e.name, e.publisher, e.year, e.language, e.issues
        ],
    )?;
    Ok(())
}

/// Pasa a ser la de su serie: se ha comprobado con un archivo, y las otras no.
pub(crate) fn prefer(conn: &Connection, w: &Wanted, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE editions SET main = (id = ?3) WHERE title_key = ?1 AND year = ?2",
        params![w.series, w.year_key(), id],
    )?;
    Ok(())
}

/// Ediciones que se han descartado a mano para ese título.
pub(crate) fn rejected(conn: &Connection, w: &Wanted) -> Result<Vec<i64>> {
    Ok(conn
        .prepare_cached(
            "SELECT id FROM editions WHERE title_key = ?1 AND year = ?2 AND rejected = 1",
        )?
        .query_map(params![w.series, w.year_key()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn reject(conn: &Connection, w: &Wanted, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE editions SET rejected = 1 WHERE title_key = ?1 AND year = ?2 AND id = ?3",
        params![w.series, w.year_key(), id],
    )?;
    Ok(())
}

/// Guarda números; lo que ya se supiera de más se conserva.
pub(crate) fn save_issues(conn: &mut Connection, edition: i64, issues: &[Issue]) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO issues(id, edition, num, number, title, date, pages, isbn)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT(id) DO NOTHING",
        )?;
        let mut detail = tx.prepare_cached(
            "UPDATE issues SET detailed = 1, summary = ?2, writers = ?3, artists = ?4, characters = ?5,
               title = ?6, pages = ?7
             WHERE id = ?1",
        )?;
        for i in issues {
            insert.execute(params![
                i.id,
                edition,
                leading(&i.number),
                i.number,
                i.title,
                i.date,
                i.pages,
                i.isbn
            ])?;
            if i.detailed {
                detail.execute(params![
                    i.id,
                    i.summary,
                    i.writers.join("\n"),
                    i.artists.join("\n"),
                    i.characters.join("\n"),
                    i.title,
                    i.pages
                ])?;
            }
        }
    }
    Ok(tx.commit()?)
}

#[cfg(test)]
mod tests {
    use super::leading;

    #[test]
    fn numeros() {
        assert_eq!(leading("012"), Some(12));
        assert_eq!(leading("v2#3"), Some(2));
        assert_eq!(leading("12a"), Some(12));
        assert_eq!(leading("[nn]"), None);
    }
}
