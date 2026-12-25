//! Hasta qué punto se puede creer que un archivo es el cómic que dice su ficha.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;
use crate::issues::Wanted;
use crate::text::key;

/// Por qué se cree, de menos a más.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trust {
    /// Se ha visto su portada, y es otra.
    Other,
    /// Se llaman igual, y nada más.
    #[default]
    Name,
    /// En su portada se lee ese título.
    Title,
    /// Su portada es la misma.
    Cover,
    /// Lo lleva escrito dentro quien lo hizo.
    Label,
}

impl Trust {
    const ALL: [Self; 5] = [
        Self::Other,
        Self::Name,
        Self::Title,
        Self::Cover,
        Self::Label,
    ];

    /// De como se guarda, que es su sitio en la lista.
    pub(crate) fn read(n: i64) -> Self {
        let known = usize::try_from(n).ok().and_then(|n| Self::ALL.get(n));
        known.copied().unwrap_or_default()
    }
}

/// Lo que ha salido de comprobar un archivo contra el catálogo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Check {
    /// Su edición; ninguna si no está en el catálogo.
    pub edition: Option<i64>,
    /// Su número, si no es el que dice el nombre.
    pub issue: Option<i64>,
    pub trust: Trust,
}

pub(crate) const TABLES: &str = "
    CREATE TABLE checks(
      title_key TEXT NOT NULL, num INTEGER NOT NULL, year INTEGER NOT NULL,
      edition INTEGER, issue INTEGER, trust INTEGER NOT NULL,
      PRIMARY KEY(title_key, num, year)) WITHOUT ROWID;
    -- La que se propone para los demás archivos de la serie.
    ALTER TABLE editions ADD COLUMN main INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE finds ADD COLUMN trust INTEGER NOT NULL DEFAULT 1;";

/// Dos archivos con la misma serie y número pueden ser cómics distintos: los separa lo que
/// sigue al número. Lo comprobado antes de distinguirlos, `*`, vale para todos.
pub(crate) const BY_SUBTITLE: &str = "
    ALTER TABLE checks RENAME TO old_checks;
    CREATE TABLE checks(
      title_key TEXT NOT NULL, num INTEGER NOT NULL, year INTEGER NOT NULL,
      subtitle TEXT NOT NULL,
      edition INTEGER, issue INTEGER, trust INTEGER NOT NULL,
      PRIMARY KEY(title_key, num, year, subtitle)) WITHOUT ROWID;
    INSERT INTO checks SELECT title_key, num, year, '*', edition, issue, trust FROM old_checks;
    DROP TABLE old_checks;";

pub(crate) fn check(conn: &Connection, w: &Wanted) -> Result<Option<Check>> {
    Ok(conn
        .prepare_cached(
            "SELECT edition, issue, trust FROM checks
             WHERE title_key = ?1 AND num = ?2 AND year = ?3 AND subtitle IN (?4, '*')
             ORDER BY subtitle = '*' LIMIT 1",
        )?
        .query_row(
            params![w.series, w.num_key(), w.year_key(), key(&w.subtitle)],
            |r| {
                Ok(Check {
                    edition: r.get(0)?,
                    issue: r.get(1)?,
                    trust: Trust::read(r.get(2)?),
                })
            },
        )
        .optional()?)
}

pub(crate) fn save(conn: &Connection, w: &Wanted, c: &Check) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO checks VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            w.series,
            w.num_key(),
            w.year_key(),
            key(&w.subtitle),
            c.edition,
            c.issue,
            c.trust as i64
        ],
    )?;
    Ok(())
}

pub(crate) fn forget(conn: &Connection, w: &Wanted) -> Result<()> {
    conn.execute(
        "DELETE FROM checks
         WHERE title_key = ?1 AND num = ?2 AND year = ?3 AND subtitle IN (?4, '*')",
        params![w.series, w.num_key(), w.year_key(), key(&w.subtitle)],
    )?;
    Ok(())
}
