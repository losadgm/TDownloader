//! Las contraseñas de los archivos comprimidos: se escriben en el propio chat, y suelen
//! valer para todo lo que se publica en él. No salen del equipo.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;
use crate::store::{chat_token, context, open_connection};
use crate::text::{fold, stem};

pub(crate) const TABLE: &str = "
    CREATE TABLE secrets(
      chat_id INTEGER NOT NULL, secret TEXT NOT NULL, used INTEGER NOT NULL,
      PRIMARY KEY(chat_id, secret)) WITHOUT ROWID;";

/// Cómo se anuncia una contraseña. «Contra» no: casi siempre es otra cosa.
const WORDS: [&str; 9] = [
    "contrasena",
    "contrasenya",
    "password",
    "passwd",
    "pass",
    "pwd",
    "psw",
    "clave",
    "senha",
];
/// Lo que puede haber entre esa palabra y los dos puntos: «para descomprimir», «del RAR».
const GAP: usize = 30;
/// Lo que puede medir una contraseña.
const LONG: usize = 64;
/// Las que se prueban: cada una cuesta un rato de cálculo.
const MOST: usize = 8;
/// Y de ellas, las que ya han valido en su chat: si cada archivo tiene la suya, no son la
/// de este.
const USED: usize = 3;
/// Mensajes de un chat en los que se busca.
const MESSAGES: usize = 200;

/// Las contraseñas que se anuncian en un texto, en orden.
pub fn announced(text: &str) -> Vec<String> {
    let mut all = Vec::new();
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut line = lines.next();
    while let Some(now) = line {
        line = lines.next();
        for value in values(now, line) {
            // Puede llevar espacios, o ir seguida de otra cosa.
            let first = value.split_whitespace().next().unwrap_or_default();
            // Lo que la rodea casi siempre es adorno, pero puede ser parte de ella.
            for v in [clean(first), clean(value), first, value] {
                if !clean(v).is_empty() && v.chars().count() <= LONG && !all.iter().any(|a| a == v)
                {
                    all.push(v.to_owned());
                }
            }
        }
    }
    all
}

/// Lo que sigue a cada anuncio de una línea, que puede estar en la siguiente.
fn values<'a>(line: &'a str, next: Option<&'a str>) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut start = None;
    let ends = line.char_indices().chain([(line.len(), ' ')]);
    for (at, c) in ends {
        if c.is_alphanumeric() {
            start.get_or_insert(at);
            continue;
        }
        let Some(word) = start.take().map(|s| fold(&line[s..at])) else {
            continue;
        };
        if !WORDS.contains(&word.as_str()) {
            continue;
        }
        let rest = &line[at..];
        let mark = rest
            .char_indices()
            .take(GAP)
            .find(|(_, c)| matches!(c, ':' | '=' | '→' | '➡'));
        let after = mark.map(|(i, c)| rest[i + c.len_utf8()..].trim());
        match (after, next) {
            (Some(""), Some(next)) => found.push(next),
            (Some(value), _) => found.push(value),
            // Ella sola en su línea.
            (None, Some(next)) if clean(rest).is_empty() && at == word_end(line) => {
                found.push(next);
            }
            _ => {}
        }
    }
    found
}

/// Dónde acaba la primera palabra de una línea.
fn word_end(line: &str) -> usize {
    let from = line.find(char::is_alphanumeric).unwrap_or(0);
    let len = line[from..].find(|c: char| !c.is_alphanumeric());
    len.map_or(line.len(), |l| from + l)
}

/// Sin las comillas ni los adornos que la rodean.
fn clean(s: &str) -> &str {
    let around = |c: char| c.is_whitespace() || "\"'`«»“”‘’*_|️🔑🔐🔒👉".contains(c);
    s.trim_matches(around)
}

/// Las contraseñas que se conocen.
pub struct Secrets {
    conn: Connection,
}

impl Secrets {
    /// La base de datos la crea [`crate::Store::open`].
    pub fn open(path: &Path) -> Result<Self> {
        let conn = open_connection(path)?;
        conn.pragma_update(None, "cache_size", -512)?;
        Ok(Self { conn })
    }

    /// Las que pueden abrir un archivo, primero las más probables: las que ya han valido en
    /// su chat, las que lo acompañan, las demás de ese chat y las que valieron en otros.
    pub fn candidates(&self, chat: i64, msg: i64) -> Result<Vec<String>> {
        let mut all = self.used("chat_id = ?1", chat, USED)?;
        let item = "SELECT id FROM items WHERE chat_id = ?1 AND msg_id = ?2 LIMIT 1";
        let item: Option<i64> = self
            .conn
            .prepare_cached(item)?
            .query_row([chat, msg], |r| r.get(0))
            .optional()?;
        if let Some(item) = item {
            all.extend(announced(&context(&self.conn, item)?));
        }
        all.extend(self.around(chat, msg)?);
        all.extend(self.used("chat_id <> ?1", chat, MOST)?);
        let mut seen = Vec::new();
        for s in all {
            if !seen.contains(&s) {
                seen.push(s);
            }
        }
        seen.truncate(MOST);
        Ok(seen)
    }

    fn used(&self, which: &str, chat: i64, most: usize) -> Result<Vec<String>> {
        let sql = format!("SELECT secret FROM secrets WHERE {which} ORDER BY used DESC LIMIT ?2");
        let mut all = self.conn.prepare_cached(&sql)?;
        let all = all.query_map(params![chat, most as i64], |r| r.get(0))?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    }

    /// Las que se anuncian en el chat, primero las que más se repiten.
    fn around(&self, chat: i64, msg: i64) -> Result<Vec<String>> {
        let words = WORDS.map(|w| format!("\"{}\"", stem(w))).join(" OR ");
        let asked = format!("text : ({words}) AND chat : {}", chat_token(chat));
        let mut texts = self.conn.prepare_cached(
            "SELECT m.text FROM texts JOIN messages m ON m.id = texts.rowid
             WHERE texts MATCH ?1 ORDER BY abs(m.msg_id - ?2) LIMIT ?3",
        )?;
        let texts = texts.query_map(params![asked, msg, MESSAGES as i64], |r| {
            r.get::<_, String>(0)
        })?;
        let mut count: HashMap<String, usize> = HashMap::new();
        let mut all = Vec::new();
        for text in texts {
            for s in announced(&text?) {
                let n = count.entry(s.clone()).or_default();
                *n += 1;
                if *n == 1 {
                    all.push(s);
                }
            }
        }
        // A igualdad, la más cercana.
        all.sort_by_key(|s| std::cmp::Reverse(count[s]));
        Ok(all)
    }

    /// Ha abierto un archivo de ese chat.
    pub fn keep(&self, chat: i64, secret: &str) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO secrets VALUES(?1, ?2, (SELECT 1 + ifnull(max(used), 0) FROM secrets))
                 ON CONFLICT DO UPDATE SET used = excluded.used",
            )?
            .execute(params![chat, secret])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn se_reconocen_en_un_texto() {
        let one = |text: &str| announced(text).into_iter().next().unwrap_or_default();
        assert_eq!(one("Saga 1\nContraseña: comics2020"), "comics2020");
        assert_eq!(one("🔑 PASSWORD = «Mi_Clave»"), "Mi_Clave");
        assert_eq!(one("Pass para descomprimir: `www.x.es`"), "www.x.es");
        assert_eq!(one("CLAVE DEL RAR:\n\n  abc123 "), "abc123");
        assert_eq!(one("Contraseña\nabc123"), "abc123");
        assert_eq!(announced("password: dos palabras"), ["dos", "dos palabras"]);
        assert_eq!(
            announced("Clave: comics_2020_"),
            ["comics_2020", "comics_2020_"]
        );
        // Mayúsculas y signos cuentan.
        assert_eq!(one("Clave: #H0la!"), "#H0la!");
        for no in [
            "Batman contra Superman: la película",
            "La clave está en el pasado",
            "Un personaje clave\nDe los años 80",
            "password",
            "Contraseña:",
            "",
        ] {
            assert_eq!(announced(no), [""; 0], "{no}");
        }
    }
}
