//! Búsqueda instantánea. SQLite propone candidatos y aquí se ordenan por
//! niveles: primero el título literal, al final lo aproximado.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, params_from_iter};

use crate::parser::{self, ParsedName, Range};
use crate::store::{chat_token, context, items_near, open_connection, set_key};
use crate::text::{fold, index_tokens, is_stopword, key, key_of, words};
use crate::vocab::Vocab;
use crate::{Result, links};

/// Candidatos que se puntúan por consulta.
const CANDIDATES: usize = 400;
/// Mensajes cuyo texto encaja que se tienen en cuenta.
const MESSAGES: usize = 60;
/// A partir de aquí una palabra no distingue nada («cbr») y ordenar todo lo que
/// la contiene solo cuesta tiempo.
const TOO_COMMON: u32 = 50_000;

#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// Chats donde buscar; vacío significa todos.
    pub chats: Vec<i64>,
    /// Resultados como máximo; 0 significa 50.
    pub limit: usize,
}

/// Cuánto se ajusta un resultado a lo pedido, de mejor a peor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// El título, y el número si se pidió, son exactamente esos.
    Literal,
    /// Es esa serie: otro número, o un pack que contiene el pedido.
    Series,
    /// Están todas las palabras.
    AllWords,
    /// Coincidencia parcial, corregida o solo en el texto que lo acompaña.
    Approx,
}

/// Un archivo de Telegram o un enlace externo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub item: i64,
    pub msg_id: i64,
    pub name: String,
    pub size: u64,
    pub url: Option<String>,
}

/// Un lugar de donde bajar el cómic; varias partes si está troceado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub chat_id: i64,
    pub date: i64,
    pub ext: String,
    pub parts: Vec<Part>,
    /// Falta alguna de las partes.
    pub incomplete: bool,
}

/// Un cómic, con todas sus fuentes.
#[derive(Debug, Clone)]
pub struct ResultGroup {
    pub info: ParsedName,
    pub tier: Tier,
    pub score: f32,
    pub sources: Vec<Source>,
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub results: Vec<ResultGroup>,
    /// El primero destaca con claridad: basta con mostrar ese.
    pub confident: bool,
    /// Consulta corregida, si había erratas.
    pub corrected: Option<String>,
}

pub struct Searcher {
    conn: Connection,
    vocab: Vocab,
}

struct Term {
    text: String,
    /// Otras formas de escribirlo: correcciones.
    similar: Vec<String>,
    prefix: bool,
    /// Existe tal cual en algún nombre.
    known: bool,
    /// Se puede partir en dos palabras del índice: «spiderman» → «spider man».
    split: Option<(String, String)>,
    weight: f32,
}

struct Query {
    info: ParsedName,
    ext: Option<String>,
    terms: Vec<Term>,
    /// Pares contiguos que existen unidos: (posición del primero, forma unida).
    joins: Vec<(usize, String)>,
    title_key: String,
    corrected: Option<String>,
}

struct Row {
    id: i64,
    chat: i64,
    msg: i64,
    date: i64,
    name: String,
    url: Option<String>,
    size: u64,
}

struct Scored {
    row: Row,
    info: ParsedName,
    tier: Tier,
    score: f32,
}

#[derive(PartialEq, Clone, Copy)]
enum NumberMatch {
    /// Ninguno lleva número, o es el mismo.
    Same,
    /// Un pack que incluye el pedido, o un número dentro del intervalo pedido.
    Contains,
    /// No se pidió número y el archivo lo lleva.
    Extra,
    /// Se pidió y no coincide o no consta.
    Wrong,
}

impl Searcher {
    /// Abre la base de datos para buscar. La crea [`crate::Store::open`].
    pub fn open(path: &Path) -> Result<Self> {
        let conn = open_connection(path)?;
        conn.pragma_update(None, "query_only", true)?;
        let vocab = Vocab::load(&conn)?;
        Ok(Self { conn, vocab })
    }

    /// Recarga las palabras que corrigen erratas. Lo recién indexado ya se
    /// encuentra sin esto; basta llamarlo de vez en cuando, fuera de la interfaz.
    pub fn refresh(&mut self) -> Result<()> {
        self.vocab = Vocab::load(&self.conn)?;
        Ok(())
    }

    /// Texto que acompaña a un archivo en su chat: título, sinopsis…
    pub fn context(&self, item: i64) -> Result<String> {
        context(&self.conn, item)
    }

    pub fn search(&self, text: &str, filter: &Filter) -> Result<Outcome> {
        let Some(q) = self.parse_query(text)? else {
            return Ok(Outcome::default());
        };
        let limit = if filter.limit == 0 { 50 } else { filter.limit };

        let mut found: HashMap<i64, Scored> = HashMap::new();
        collect(
            &q,
            self.by_title(&q, filter)?,
            Nearby::default(),
            &mut found,
        );
        let words = strict_expr(&q);
        let expr = match q.info.number() {
            Some(n) => format!("{words} AND {}", number_expr(n)),
            None => words.clone(),
        };
        collect(
            &q,
            self.by_name(&q, &expr, filter)?,
            Nearby::default(),
            &mut found,
        );
        if !found.values().any(|s| s.tier <= Tier::AllWords) {
            // Ningún nombre encaja: se mira el texto que acompaña a los archivos.
            // Va antes que los nombres a medias, para que su contexto cuente.
            let relaxed = relaxed_expr(&q);
            if !self.by_context(&q, &words, filter, &mut found)?
                && let Some(expr) = &relaxed
            {
                self.by_context(&q, expr, filter, &mut found)?;
            }
            if let Some(expr) = &relaxed {
                collect(
                    &q,
                    self.by_name(&q, expr, filter)?,
                    Nearby::default(),
                    &mut found,
                );
            }
        }

        let mut results = self.group(found.into_values().collect())?;
        results.sort_by(compare);
        let confident = is_confident(&q, &results);
        results.truncate(limit);
        Ok(Outcome {
            results,
            confident,
            corrected: q.corrected,
        })
    }

    fn parse_query(&self, text: &str) -> Result<Option<Query>> {
        const FILLER: &[&str] = &[
            "bajar",
            "bajame",
            "busca",
            "buscame",
            "buscar",
            "busco",
            "comic",
            "comics",
            "dame",
            "descarga",
            "descargar",
            "encuentra",
            "necesito",
            "quiero",
            "tebeo",
            "tebeos",
        ];
        let mut ext = None;
        let mut lang = None;
        let all: Vec<&str> = text.split_whitespace().collect();
        let mut kept: Vec<&str> = Vec::new();
        for (i, w) in all.iter().enumerate() {
            let f = fold(w.trim_matches(|c: char| !c.is_alphanumeric()));
            if i > 0 && (parser::is_comic_ext(&f) || matches!(f.as_str(), "rar" | "zip")) {
                ext = Some(f);
            } else if i > 0
                && let Some(l) = parser::language(&f, true)
            {
                lang = Some(l);
            } else {
                kept.push(w);
            }
        }
        // «quiero el cómic de Batman» → «Batman», sin dejar nunca la consulta vacía.
        let is_noise = |w: &&str| {
            let f = fold(w);
            FILLER.contains(&f.as_str()) || is_stopword(&f)
        };
        let start = kept.iter().position(|w| !is_noise(w)).unwrap_or(0);
        if kept[..start]
            .iter()
            .any(|w| FILLER.contains(&fold(w).as_str()))
        {
            kept.drain(..start);
        }

        let mut info = parser::parse(&kept.join(" "));
        if !info.ext.is_empty() {
            ext = Some(std::mem::take(&mut info.ext));
        }
        info.lang = lang.or(info.lang);

        let raw = words(&format!("{} {}", info.title, info.subtitle));
        if raw.is_empty() {
            return Ok(None);
        }
        let only_stop = raw.iter().all(|w| is_stopword(w));
        let ends_open = !text.ends_with(char::is_whitespace) && info.number().is_none();
        let mut corrected_words = raw.clone();
        let mut has_correction = false;
        let mut terms = Vec::new();
        let mut positions = Vec::new();
        for (i, w) in raw.iter().enumerate() {
            if is_stopword(w) && !only_stop {
                continue;
            }
            let count = self.vocab.count(w);
            let last = i + 1 == raw.len();
            let prefix = w.chars().count() >= 2
                && ((last && ends_open) || count == 0)
                && self.vocab.has_prefix(w);
            let split = self.split_word(w);
            let mut similar = Vec::new();
            if count == 0 && !prefix && split.is_none() && !self.in_texts(w)? {
                similar = self.vocab.similar(w);
                if let Some(best) = similar.first() {
                    corrected_words[i] = best.clone();
                    has_correction = true;
                }
            }
            let weight = (1.0 + 1e6 / (1.0 + count as f32)).ln();
            positions.push(i);
            terms.push(Term {
                text: w.clone(),
                similar,
                prefix,
                known: count > 0,
                split,
                weight,
            });
        }
        let joins = (1..terms.len())
            .filter(|&i| positions[i] == positions[i - 1] + 1)
            .map(|i| (i - 1, format!("{}{}", terms[i - 1].text, terms[i].text)))
            .filter(|(_, j)| self.vocab.count(j) > 0)
            .collect();

        let title_key = key_of(&corrected_words);
        let corrected = has_correction.then(|| {
            let mut s = corrected_words.join(" ");
            if let Some(n) = info.number() {
                s.push_str(&format!(" {n}"));
            }
            s
        });
        Ok(Some(Query {
            info,
            ext,
            terms,
            joins,
            title_key,
            corrected,
        }))
    }

    fn split_word(&self, w: &str) -> Option<(String, String)> {
        if w.len() < 6 || !w.is_ascii() || w.bytes().any(|b| b.is_ascii_digit()) {
            return None;
        }
        (3..=w.len() - 3)
            .map(|i| w.split_at(i))
            .map(|(a, b)| (self.vocab.count(a).min(self.vocab.count(b)), a, b))
            .filter(|(n, ..)| *n > 0)
            .max_by_key(|(n, ..)| *n)
            .map(|(_, a, b)| (a.to_owned(), b.to_owned()))
    }

    /// Todos los elementos cuyo título es exactamente el pedido.
    fn by_title(&self, q: &Query, filter: &Filter) -> Result<Vec<Row>> {
        let mut sql =
            "SELECT id, chat_id, msg_id, date, name, url, size FROM items WHERE title_key = ?1"
                .to_owned();
        let mut args: Vec<rusqlite::types::Value> = vec![q.title_key.clone().into()];
        if let Some(n) = q.info.number() {
            // Los packs que contienen el número llegan por el índice de texto.
            sql.push_str(" AND num BETWEEN ?2 AND ?3");
            args.extend([i64::from(n.start).into(), i64::from(n.end).into()]);
        }
        if !filter.chats.is_empty() {
            let ids: Vec<String> = filter.chats.iter().map(i64::to_string).collect();
            sql.push_str(&format!(" AND chat_id IN ({})", ids.join(",")));
        }
        sql.push_str(&format!(" ORDER BY num LIMIT {CANDIDATES}"));
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params_from_iter(args), read_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn by_name(&self, q: &Query, expr: &str, filter: &Filter) -> Result<Vec<Row>> {
        let order = if q
            .terms
            .iter()
            .all(|t| self.vocab.count(&t.text) > TOO_COMMON)
        {
            ""
        } else {
            "ORDER BY rank"
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT i.id, i.chat_id, i.msg_id, i.date, i.name, i.url, i.size
             FROM (SELECT rowid FROM names WHERE names MATCH ?1 {order} LIMIT ?2) f
             JOIN items i ON i.id = f.rowid"
        ))?;
        let rows = stmt.query_map((in_chats(expr, filter), CANDIDATES as i64), read_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Archivos cuyo texto cercano encaja. Devuelve `false` si no hay ninguno.
    fn by_context(
        &self,
        q: &Query,
        expr: &str,
        filter: &Filter,
        found: &mut HashMap<i64, Scored>,
    ) -> Result<bool> {
        let hits: Vec<(i64, String)> = self
            .conn
            .prepare_cached(
                "SELECT m.id, m.text FROM (SELECT rowid FROM texts WHERE texts MATCH ?1 ORDER BY rank LIMIT ?2) f
                 JOIN messages m ON m.id = f.rowid",
            )?
            .query_map((in_chats(expr, filter), MESSAGES as i64), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut load = self.conn.prepare_cached(
            "SELECT id, chat_id, msg_id, date, name, url, size FROM items WHERE id = ?1",
        )?;
        let mut any = false;
        for (message, text) in hits {
            let words = index_tokens(&text);
            for (id, own) in items_near(&self.conn, message)? {
                let weight = if own { 0.6 } else { 0.3 };
                let row = load.query_row([id], read_row)?;
                collect(
                    q,
                    vec![row],
                    Nearby {
                        words: &words,
                        weight,
                    },
                    found,
                );
                any = true;
            }
        }
        Ok(any)
    }

    fn in_texts(&self, w: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached("SELECT 1 FROM texts WHERE texts MATCH ?1 LIMIT 1")?
            .exists([format!("text : \"{w}\"")])?)
    }

    /// Junta copias del mismo cómic y las partes de un mismo archivo.
    fn group(&self, mut items: Vec<Scored>) -> Result<Vec<ResultGroup>> {
        items.sort_by(|a, b| {
            a.tier
                .cmp(&b.tier)
                .then(b.score.total_cmp(&a.score))
                .then(a.row.id.cmp(&b.row.id))
        });
        let mut groups: Vec<(Identity, ResultGroup)> = Vec::new();
        let mut at: HashMap<Identity, usize> = HashMap::new();
        let mut seen_sets = HashMap::new();
        for s in items {
            let id = Identity::of(&s.info);
            let source = match (&s.row.url, set_key(&s.row.name)) {
                (None, Some(set)) => {
                    if seen_sets.insert((s.row.chat, set.clone()), ()).is_some() {
                        continue;
                    }
                    self.load_set(&s, &set)?
                }
                _ => single(&s),
            };
            match at.get(&id) {
                Some(&i) => groups[i].1.sources.push(source),
                None => {
                    at.insert(id.clone(), groups.len());
                    let g = ResultGroup {
                        info: s.info,
                        tier: s.tier,
                        score: s.score,
                        sources: vec![source],
                    };
                    groups.push((id, g));
                }
            }
        }
        Ok(merge_vague(groups))
    }

    fn load_set(&self, s: &Scored, set: &str) -> Result<Source> {
        let rows: Vec<Row> = self
            .conn
            .prepare_cached(
                "SELECT id, chat_id, msg_id, date, name, url, size FROM items
                 WHERE set_key = ?1 AND chat_id = ?2 ORDER BY msg_id DESC",
            )?
            .query_map((set, s.row.chat), read_row)?
            .collect::<rusqlite::Result<_>>()?;
        // Si se subió dos veces, vale la copia más reciente de cada parte.
        let mut parts: Vec<(u32, Part)> = Vec::new();
        for r in rows {
            let (_, ext, n) = parser::split_extension(&r.name);
            // «x.rar» va antes de «x.r00», pero «x.zip» cierra la serie «x.z01»…
            let n = n.unwrap_or(if ext == "zip" { u32::MAX } else { 1 });
            if !parts.iter().any(|(m, _)| *m == n) {
                parts.push((n, part(&r)));
            }
        }
        parts.sort_by_key(|(n, _)| *n);
        let closing = parts.last().is_some_and(|(n, _)| *n == u32::MAX);
        if closing {
            let previous = parts.len().checked_sub(2).map_or(0, |i| parts[i].0);
            parts.last_mut().unwrap().0 = previous + 1;
        }
        // «.7z.000» o «.part0» son raros, pero válidos como inicio.
        let first = parts.first().map_or(1, |(n, _)| *n);
        let last = parts.last().map_or(1, |(n, _)| *n);
        let incomplete = first > 1 || (last - first + 1) as usize != parts.len();
        Ok(Source {
            chat_id: s.row.chat,
            date: s.row.date,
            ext: s.info.ext.clone(),
            parts: parts.into_iter().map(|(_, p)| p).collect(),
            incomplete,
        })
    }
}

fn read_row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        chat: r.get(1)?,
        msg: r.get(2)?,
        date: r.get(3)?,
        name: r.get(4)?,
        url: r.get(5)?,
        size: r.get(6)?,
    })
}

fn part(r: &Row) -> Part {
    Part {
        item: r.id,
        msg_id: r.msg,
        name: r.name.clone(),
        size: r.size,
        url: r.url.clone(),
    }
}

fn single(s: &Scored) -> Source {
    let ext = match &s.row.url {
        Some(u) if s.info.ext.is_empty() => links::host(u),
        _ => s.info.ext.clone(),
    };
    Source {
        chat_id: s.row.chat,
        date: s.row.date,
        ext,
        parts: vec![part(&s.row)],
        incomplete: false,
    }
}

// ---- Expresiones FTS5. Las palabras solo llevan letras y números, así que
// ---- entrecomillarlas basta para que nada se interprete como sintaxis.

fn term_expr(t: &Term) -> String {
    let mut any = vec![format!("\"{}\"{}", t.text, if t.prefix { "*" } else { "" })];
    any.extend(t.similar.iter().map(|s| format!("\"{s}\"")));
    if let Some((a, b)) = &t.split {
        any.push(format!("\"{a} {b}\""));
    }
    format!("({})", any.join(" OR "))
}

fn number_expr(n: Range) -> String {
    let all: Vec<String> = (n.start..=n.end.min(n.start.saturating_add(50)))
        .map(|n| format!("\"{n}\""))
        .collect();
    format!("({{title name nums}} : ({}))", all.join(" OR "))
}

/// Exige todas las palabras.
fn strict_expr(q: &Query) -> String {
    let mut and = Vec::new();
    let mut i = 0;
    while i < q.terms.len() {
        if let Some((_, joined)) = q.joins.iter().find(|(at, _)| *at == i) {
            let (a, b) = (term_expr(&q.terms[i]), term_expr(&q.terms[i + 1]));
            and.push(format!("(({a} AND {b}) OR \"{joined}\")"));
            i += 2;
        } else {
            and.push(term_expr(&q.terms[i]));
            i += 1;
        }
    }
    and.join(" AND ")
}

/// Expresión para cuando nada encaja del todo: basta con parte de las palabras.
fn relaxed_expr(q: &Query) -> Option<String> {
    let mut terms: Vec<&Term> = q.terms.iter().collect();
    // Las más raras son las que identifican; las comunes cuestan y no aportan.
    terms.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    terms.truncate(6);
    let exprs: Vec<String> = terms.iter().map(|t| term_expr(t)).collect();
    match exprs.len() {
        0 => None,
        1 | 2 => Some(exprs.join(" OR ")),
        _ => {
            let mut pairs = Vec::new();
            for i in 0..exprs.len() {
                for j in i + 1..exprs.len() {
                    pairs.push(format!("({} AND {})", exprs[i], exprs[j]));
                }
            }
            Some(pairs.join(" OR "))
        }
    }
}

/// Limita la expresión a los chats elegidos, sin salir del índice.
fn in_chats(expr: &str, filter: &Filter) -> String {
    if filter.chats.is_empty() {
        return expr.to_owned();
    }
    let chats: Vec<String> = filter
        .chats
        .iter()
        .map(|c| format!("\"{}\"", chat_token(*c)))
        .collect();
    format!("({expr}) AND chat : ({})", chats.join(" OR "))
}

// ---- Puntuación.

/// Texto que acompaña a un archivo y cuánto se fía uno de que hable de él.
#[derive(Clone, Copy, Default)]
struct Nearby<'a> {
    words: &'a [String],
    weight: f32,
}

/// Puntúa los candidatos nuevos y mejora los ya vistos si su contexto ayuda.
fn collect(q: &Query, rows: Vec<Row>, near: Nearby, found: &mut HashMap<i64, Scored>) {
    for row in rows {
        let info = parser::parse(&row.name);
        let (tier, score) = score(q, &row, &info, near);
        let better = found
            .get(&row.id)
            .is_none_or(|s| (tier, -score) < (s.tier, -s.score));
        if better {
            found.insert(
                row.id,
                Scored {
                    row,
                    info,
                    tier,
                    score,
                },
            );
        }
    }
}

fn match_number(q: &ParsedName, item: &ParsedName, name: &[String]) -> NumberMatch {
    let Some(want) = q.number() else {
        return if item.number().is_none() {
            NumberMatch::Same
        } else {
            NumberMatch::Extra
        };
    };
    // «tomo 3» no debe coincidir con el ejemplar 3 de otro tomo.
    let have = if q.issue.is_none() {
        item.volume.or(item.issue)
    } else {
        item.number()
    };
    match have {
        Some(h) if h == want => NumberMatch::Same,
        Some(h) if h.contains(&want) || want.contains(&h) => NumberMatch::Contains,
        Some(_) => NumberMatch::Wrong,
        None if name.contains(&want.start.to_string()) => NumberMatch::Contains,
        None => NumberMatch::Wrong,
    }
}

/// Cuánto se parece un término a alguna palabra del nombre, de 0 a 1.
fn term_match(t: &Term, name: &[String]) -> f32 {
    let has = |w: &str| name.iter().any(|n| n == w);
    if has(&t.text) || t.split.as_ref().is_some_and(|(a, b)| has(a) && has(b)) {
        1.0
    } else if t.prefix && name.iter().any(|n| n.starts_with(&t.text)) {
        0.9
    } else if t.similar.iter().any(|s| has(s)) {
        0.8
    } else {
        0.0
    }
}

fn score(q: &Query, row: &Row, info: &ParsedName, near: Nearby) -> (Tier, f32) {
    let name = index_tokens(&row.name);
    let number = match_number(&q.info, info, &name);

    let mut hits: Vec<f32> = q.terms.iter().map(|t| term_match(t, &name)).collect();
    for (i, joined) in &q.joins {
        if name.contains(joined) {
            hits[*i] = 1.0;
            hits[i + 1] = 1.0;
        }
    }
    let all_words = hits.iter().all(|h| *h > 0.0);
    // Lo que solo dice el texto cercano cuenta menos que lo que dice el nombre.
    if !near.words.is_empty() {
        for (t, h) in q.terms.iter().zip(&mut hits) {
            *h = h.max(near.weight * term_match(t, near.words));
        }
    }
    let total: f32 = q.terms.iter().map(|t| t.weight).sum();
    let coverage = q
        .terms
        .iter()
        .zip(&hits)
        .map(|(t, h)| t.weight * h)
        .sum::<f32>()
        / total.max(1e-6);

    let title = info.title_key();
    let full = format!("{title}{}", key(&info.subtitle));
    let wanted = q.title_key.as_str();
    let is_title = wanted == title || wanted == full;
    let mut sections = info.title.split(" - ").map(key);
    let is_first = sections.next().is_some_and(|s| s == wanted);
    let is_other = sections.any(|s| s == wanted)
        || (!info.subtitle.is_empty() && key(&info.subtitle) == wanted);
    // El título propio de un ejemplar lo identifica aunque no se diga el número.
    let names_issue = (wanted == full && !info.subtitle.is_empty()) || is_other;

    let mut tier = if number == NumberMatch::Wrong {
        Tier::Approx
    } else if (is_title && number == NumberMatch::Same)
        || (names_issue && number != NumberMatch::Contains)
    {
        Tier::Literal
    } else if is_title || is_first {
        Tier::Series
    } else if all_words {
        Tier::AllWords
    } else {
        Tier::Approx
    };

    // Año, idioma y formato son preferencias: descolocan, pero no descartan.
    let mut facets = 0.0;
    let mut check = |matches: Option<bool>| match matches {
        Some(true) => facets += 0.3,
        Some(false) => {
            facets -= 0.3;
            tier = tier.max(Tier::AllWords);
        }
        None => {}
    };
    check(q.info.year.and_then(|y| info.year.map(|i| i == y)));
    check(q.info.lang.and_then(|l| info.lang.map(|i| i == l)));
    check(
        q.ext
            .as_ref()
            .and_then(|e| (!info.ext.is_empty()).then(|| *e == info.ext)),
    );

    // Entre iguales, mejor el nombre que no trae palabras de más.
    let precision = if is_title || is_first {
        1.0
    } else {
        let len = words(&format!("{} {}", info.title, info.subtitle))
            .len()
            .max(1);
        (hits.iter().filter(|h| **h > 0.0).count() as f32 / len as f32).min(1.0)
    };
    let mut score = coverage + 0.5 * precision + facets;
    if parser::is_comic_ext(&info.ext) {
        score += 0.1;
    }
    if number == NumberMatch::Wrong {
        score -= 0.3;
    }
    (tier, score)
}

fn compare(a: &ResultGroup, b: &ResultGroup) -> Ordering {
    let number = |g: &ResultGroup| g.info.number().map(|r| (r.start, r.end));
    let newest = |g: &ResultGroup| g.sources.iter().map(|s| s.date).max();
    // Dentro de una serie importa el orden de lectura, no décimas de puntuación.
    let by_score = if a.tier == Tier::Series {
        Ordering::Equal
    } else {
        b.score.total_cmp(&a.score)
    };
    a.tier
        .cmp(&b.tier)
        .then(by_score)
        .then(a.info.title.len().cmp(&b.info.title.len()))
        .then(number(a).cmp(&number(b)))
        .then(newest(b).cmp(&newest(a)))
        .then(a.info.title.cmp(&b.info.title))
}

fn is_confident(q: &Query, results: &[ResultGroup]) -> bool {
    let Some(first) = results.first() else {
        return false;
    };
    let count = |t: Tier| results.iter().filter(|r| r.tier == t).count();
    match first.tier {
        // «Batman» a secas puede referirse a cualquiera de sus números.
        Tier::Literal => {
            count(Tier::Literal) == 1 && (q.info.number().is_some() || count(Tier::Series) == 0)
        }
        Tier::Series => count(Tier::Series) == 1,
        Tier::AllWords => {
            count(Tier::AllWords) == 1
                && !q
                    .terms
                    .iter()
                    .any(|t| t.prefix && !t.known && t.text.len() < 4)
        }
        Tier::Approx => false,
    }
}

// ---- Agrupación.

/// Lo que distingue un cómic de otro.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Identity {
    title: String,
    issue: Option<Range>,
    volume: Option<Range>,
    subtitle: String,
    year: Option<u32>,
    lang: Option<&'static str>,
}

impl Identity {
    fn of(p: &ParsedName) -> Self {
        Self {
            title: p.title_key(),
            issue: p.issue,
            volume: p.volume,
            subtitle: key(&p.subtitle),
            year: p.year,
            lang: p.lang,
        }
    }

    /// Los datos que ambos declaran son iguales.
    fn agrees(&self, o: &Self) -> bool {
        fn same<T: PartialEq>(a: Option<T>, b: Option<T>) -> bool {
            a.is_none() || b.is_none() || a == b
        }
        self.title == o.title
            && self.issue == o.issue
            && same(self.volume, o.volume)
            && same(self.year, o.year)
            && same(self.lang, o.lang)
            && (self.subtitle.is_empty() || o.subtitle.is_empty() || self.subtitle == o.subtitle)
    }

    fn detail(&self) -> usize {
        usize::from(self.volume.is_some())
            + usize::from(self.year.is_some())
            + usize::from(self.lang.is_some())
            + usize::from(!self.subtitle.is_empty())
    }
}

/// Une un nombre escueto («Batman 01») con el detallado («Batman 01 (2011)»)
/// solo si no hay duda de cuál es: con dos candidatos, se deja aparte.
fn merge_vague(mut groups: Vec<(Identity, ResultGroup)>) -> Vec<ResultGroup> {
    let mut by_title: HashMap<(String, Option<Range>), Vec<usize>> = HashMap::new();
    for (i, (id, _)) in groups.iter().enumerate() {
        by_title
            .entry((id.title.clone(), id.issue))
            .or_default()
            .push(i);
    }
    let mut into: Vec<Option<usize>> = vec![None; groups.len()];
    for same in by_title.values() {
        for &i in same {
            let mut fits = same.iter().copied().filter(|&j| {
                j != i
                    && groups[j].0.detail() > groups[i].0.detail()
                    && groups[i].0.agrees(&groups[j].0)
            });
            if let (Some(j), None) = (fits.next(), fits.next()) {
                into[i] = Some(j);
            }
        }
    }
    for i in 0..groups.len() {
        let Some(mut j) = into[i] else { continue };
        while let Some(k) = into[j] {
            j = k; // Siempre hacia más detalle, así que termina.
        }
        let sources = std::mem::take(&mut groups[i].1.sources);
        let (tier, score) = (groups[i].1.tier, groups[i].1.score);
        let target = &mut groups[j].1;
        target.sources.extend(sources);
        if (tier, -score) < (target.tier, -target.score) {
            (target.tier, target.score) = (tier, score);
        }
    }
    let mut keep = into.iter().map(Option::is_none);
    groups.retain(|_| keep.next().unwrap());
    groups.into_iter().map(|(_, g)| g).collect()
}
