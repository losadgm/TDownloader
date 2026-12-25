//! Búsqueda instantánea. SQLite propone candidatos y aquí se ordenan por
//! niveles: primero el título literal, al final lo aproximado.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::cards::{self, Card};
use crate::finds::{self, Find};
use crate::issues::{self, Edition, Issue, Wanted};
use crate::kinds::{Kind, Kinds};
use crate::parser::{self, ParsedName, Range};
use crate::store::{
    Shot, chat_token, context, items_near, kind_token, open_connection, picture, set_key,
    text_tokens,
};
use crate::text::{fold, index_tokens, is_stopword, is_vague, key, key_of, stem, words};
use crate::trust::{self, Check};
use crate::vocab::Vocab;
use crate::{Result, links};

/// Con tantas palabras se está contando el argumento: lo que no está en el índice
/// no es una errata.
const DESCRIPTION: usize = 5;
/// Letras del fragmento de sinopsis que se enseña.
const SNIPPET: usize = 150;
/// Resultados si no se piden más.
const DEFAULT: usize = 50;
/// Candidatos que se puntúan por consulta.
const CANDIDATES: usize = 400;
/// Mensajes cuyo texto encaja que se tienen en cuenta.
const MESSAGES: usize = 60;
/// Fichas que se tienen en cuenta, y archivos de la serie de cada una.
const CARDS: usize = 20;
const PER_CARD: usize = 20;
/// A partir de aquí una palabra no distingue nada («cbr») y ordenar todo lo que
/// la contiene solo cuesta tiempo.
const TOO_COMMON: u32 = 50_000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter {
    /// Chats donde buscar; vacío significa todos.
    pub chats: Vec<i64>,
    /// Tipos de archivo que interesan.
    pub kinds: Kinds,
    /// Extensiones que no, aunque su tipo interese.
    pub without: Vec<String>,
    /// Resultados como máximo; 0 significa 50.
    pub limit: usize,
}

impl Filter {
    fn most(&self) -> usize {
        if self.limit == 0 { DEFAULT } else { self.limit }
    }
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
    /// Si salió por el texto que lo acompaña, la parte que encaja.
    pub snippet: Option<String>,
}

/// Lo que un modelo de lenguaje cree que se está describiendo.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ideas {
    /// Títulos posibles, del más al menos probable.
    pub titles: Vec<String>,
    /// Palabras que tendría su sinopsis.
    pub words: Vec<String>,
}

/// Un sitio del catálogo: un título y un número.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Place {
    title_key: String,
    /// -1 si no tiene.
    num: i64,
}

/// Un tramo del catálogo, por orden alfabético y de lectura. Nunca parte un cómic.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stretch {
    first: Place,
    last: Place,
    /// Cuántos cómics tiene, más o menos: puede haber varias ediciones del mismo.
    pub comics: usize,
    pub files: u64,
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
    /// Raíces con las que se busca en los textos.
    stems: Vec<String>,
}

struct Query {
    info: ParsedName,
    ext: Option<String>,
    terms: Vec<Term>,
    /// Pares contiguos que existen unidos: (posición del primero, forma unida).
    joins: Vec<(usize, String)>,
    title_key: String,
    /// Series que también se llaman así, según sus fichas.
    aliases: Vec<String>,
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
    snippet: Option<String>,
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

    /// La imagen con la que se publicaron estos archivos en Telegram, mejor si es
    /// solo suya.
    pub fn picture(&self, items: &[i64]) -> Result<Option<Shot>> {
        let mut shared = None;
        for &i in items {
            match picture(&self.conn, i)? {
                Some(s) if s.exact => return Ok(Some(s)),
                other => shared = shared.or(other),
            }
        }
        Ok(shared)
    }

    /// Texto que acompaña a un archivo en su chat: título, sinopsis…
    pub fn context(&self, item: i64) -> Result<String> {
        context(&self.conn, item)
    }

    pub fn search(&self, text: &str, filter: &Filter) -> Result<Outcome> {
        let Some(q) = self.parse_query(text)? else {
            return Ok(Outcome::default());
        };
        let limit = filter.most();

        let mut found: HashMap<i64, Scored> = HashMap::new();
        collect(
            &q,
            self.by_title(&q, filter)?,
            Nearby::default(),
            &mut found,
        );
        for series in &q.aliases {
            let rows = self.titled(series, q.info.number(), CANDIDATES, filter)?;
            collect(&q, rows, Nearby::default(), &mut found);
        }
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
            self.by_context(&q, filter, &mut found)?;
            if let Some(expr) = relaxed(q.terms.iter().map(|t| (term_expr(t), t.weight))) {
                collect(
                    &q,
                    self.by_name(&q, &expr, filter)?,
                    Nearby::default(),
                    &mut found,
                );
            }
        }

        let mut results = self.group(found.into_values().collect())?;
        results.sort_by(compare);
        if q.info.number().is_none() {
            let start = results.partition_point(|r| r.tier != Tier::Approx);
            lead_with_each_series(&mut results[start..]);
        }
        let confident = is_confident(&q, &results);
        // De lo que solo se parece basta con lo primero.
        let sure = results.partition_point(|r| r.tier != Tier::Approx);
        results.truncate(limit.min(sure.max(DEFAULT)));
        Ok(Outcome {
            results,
            confident,
            corrected: q.corrected,
        })
    }

    /// Como [`Searcher::search`], con las ideas de un modelo por delante. Solo
    /// salen archivos que existen: un título inventado no encuentra nada.
    pub fn search_with(&self, text: &str, ideas: &Ideas, filter: &Filter) -> Result<Outcome> {
        let mut sure = Vec::new();
        for title in &ideas.titles {
            let found = self.search(title, filter)?;
            if found.corrected.is_none() {
                let strict = |g: &ResultGroup| g.tier != Tier::Approx;
                sure.extend(found.results.into_iter().filter(strict));
            }
        }
        let mut maybe = self.search(text, filter)?.results;
        if !ideas.words.is_empty() {
            let by_words = self.search(&ideas.words.join(" "), filter)?.results;
            // Alternando: ninguna de las dos listas es claramente mejor.
            let mut a = maybe.into_iter();
            let mut b = by_words.into_iter();
            maybe = Vec::new();
            loop {
                let pair = [a.next(), b.next()];
                if pair.iter().all(Option::is_none) {
                    break;
                }
                maybe.extend(pair.into_iter().flatten());
            }
        }
        lead_with_each_series(&mut sure);
        lead_with_each_series(&mut maybe);
        let mut seen = std::collections::HashSet::new();
        let mut results: Vec<ResultGroup> = sure.into_iter().chain(maybe).collect();
        results.retain(|g| {
            let number = g.info.number().map(|n| (n.start, n.end));
            seen.insert((g.info.title_key(), number, g.info.subtitle.clone()))
        });
        results.truncate(filter.most());
        Ok(Outcome {
            results,
            ..Outcome::default()
        })
    }

    /// Reparte todo lo que hay en los chats elegidos en tramos de `comics` cada uno.
    pub fn stretches(&self, filter: &Filter, comics: usize) -> Result<Vec<Stretch>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT title_key, ifnull(num, -1), count(*) FROM items WHERE 1{}
             GROUP BY title_key, num ORDER BY title_key, num",
            condition(filter)
        ))?;
        let mut rows = stmt.query([])?;
        let mut all: Vec<Stretch> = Vec::new();
        while let Some(r) = rows.next()? {
            let title = r.get_ref(0)?.as_str().unwrap_or_default();
            let num = r.get(1)?;
            if all.last().is_none_or(|s| s.comics >= comics) {
                let first = Place {
                    title_key: title.to_owned(),
                    num,
                };
                all.push(Stretch {
                    first,
                    ..Stretch::default()
                });
            }
            let s = all.last_mut().expect("se acaba de poner");
            // Son decenas de miles: se aprovecha el mismo texto.
            s.last.title_key.clear();
            s.last.title_key.push_str(title);
            s.last.num = num;
            s.comics += 1;
            s.files += r.get::<_, i64>(2)? as u64;
        }
        Ok(all)
    }

    /// Lo que hay en un tramo.
    pub fn stretch(&self, filter: &Filter, of: &Stretch) -> Result<Vec<ResultGroup>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT id, chat_id, msg_id, date, name, url, size FROM items
             WHERE title_key BETWEEN ?1 AND ?3
               AND (title_key > ?1 OR ifnull(num, -1) >= ?2)
               AND (title_key < ?3 OR ifnull(num, -1) <= ?4){}",
            condition(filter)
        ))?;
        let (from, to) = (&of.first, &of.last);
        let range = params![from.title_key, from.num, to.title_key, to.num];
        let found = stmt.query_map(range, read_row)?.map(|row| {
            let row = row?;
            Ok(Scored {
                info: parser::parse_at(&row.name, row.chat, row.msg),
                row,
                tier: Tier::Series,
                score: 0.0,
                snippet: None,
            })
        });
        let mut results = self.group(found.collect::<rusqlite::Result<_>>()?)?;
        results.sort_by_cached_key(|g| {
            let number = g.info.number().map(|r| (r.start, r.end));
            (g.info.title_key(), number, g.info.title.clone())
        });
        Ok(results)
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
        let aliases = cards::named(&self.conn, &key_of(&raw))?;
        let described = raw.iter().filter(|w| !is_vague(w)).count() >= DESCRIPTION;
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
            let mut stems = vec![stem(w)];
            if count == 0
                && !prefix
                && split.is_none()
                && !described
                && aliases.is_empty()
                && self.text_count(&stems[0])? == 0
            {
                similar = self.vocab.similar(w);
                if let Some(best) = similar.first() {
                    corrected_words[i] = best.clone();
                    has_correction = true;
                }
            }
            let weight = (1.0 + 1e6 / (1.0 + count as f32)).ln();
            stems.extend(similar.iter().map(|s| stem(s)));
            if last && ends_open {
                // Una palabra a medio escribir aún no ha llegado a su raíz, o ya
                // se ha pasado de ella: «investigad» → «investig».
                stems.extend((5..w.len()).filter_map(|n| w.get(..n)).map(str::to_owned));
            }
            stems.dedup();
            positions.push(i);
            terms.push(Term {
                text: w.clone(),
                similar,
                prefix,
                known: count > 0,
                split,
                weight,
                stems,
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
            aliases,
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
        self.titled(&q.title_key, q.info.number(), CANDIDATES, filter)
    }

    fn titled(
        &self,
        title_key: &str,
        number: Option<Range>,
        limit: usize,
        filter: &Filter,
    ) -> Result<Vec<Row>> {
        let mut sql =
            "SELECT id, chat_id, msg_id, date, name, url, size FROM items WHERE title_key = ?1"
                .to_owned();
        let mut args: Vec<rusqlite::types::Value> = vec![title_key.to_owned().into()];
        if let Some(n) = number {
            // Los packs que contienen el número llegan por el índice de texto.
            sql.push_str(" AND num BETWEEN ?2 AND ?3");
            args.extend([i64::from(n.start).into(), i64::from(n.end).into()]);
        }
        sql.push_str(&condition(filter));
        sql.push_str(&format!(" ORDER BY num LIMIT {limit}"));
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
        // Las extensiones no están en el índice de texto.
        let from = if filter.without.is_empty() {
            format!(
                "(SELECT rowid FROM names WHERE names MATCH ?1 {order} LIMIT ?2) f JOIN items i ON i.id = f.rowid"
            )
        } else {
            let condition = condition(filter);
            format!(
                "names JOIN items i ON i.id = names.rowid WHERE names MATCH ?1{condition} {order} LIMIT ?2"
            )
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT i.id, i.chat_id, i.msg_id, i.date, i.name, i.url, i.size FROM {from}"
        ))?;
        let expr = of_kinds(&in_chats(expr, filter), filter);
        let rows = stmt.query_map((expr, CANDIDATES as i64), read_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Archivos cuyo texto cercano encaja: con todas las palabras de la consulta
    /// o, si ninguno las tiene, con las que más distinguen.
    fn by_context(
        &self,
        q: &Query,
        filter: &Filter,
        found: &mut HashMap<i64, Scored>,
    ) -> Result<()> {
        // Aquí pesa lo rara que es cada palabra en los textos, no en los nombres.
        let mut weights = Vec::new();
        for t in &q.terms {
            let mut count = 0;
            for s in &t.stems {
                count += self.text_count(s)?;
            }
            weights.push(if is_vague(&t.text) || (count == 0 && !t.prefix) {
                0.0
            } else {
                (1.0 + 1e6 / (1.0 + count as f32)).ln()
            });
        }
        let useful = || q.terms.iter().zip(&weights).filter(|(_, w)| **w > 0.0);
        let strict: Vec<String> = useful().map(|(t, _)| stem_expr(t)).collect();
        if strict.is_empty() {
            return Ok(());
        }
        let strict = strict.join(" AND ");
        let mut hits = self.texts(&strict, filter)?;
        let mut known = cards::matching(&self.conn, &strict, CARDS)?;
        if hits.is_empty()
            && known.is_empty()
            && let Some(expr) = relaxed(useful().map(|(t, w)| (stem_expr(t), *w)))
        {
            hits = self.texts(&expr, filter)?;
            known = cards::matching(&self.conn, &expr, CARDS)?;
        }
        // Lo que no está en ningún texto también cuenta: era parte de lo pedido.
        for (t, w) in q.terms.iter().zip(&mut weights) {
            if *w == 0.0 && !is_vague(&t.text) {
                *w = 6.0;
            }
        }
        let mut load = self.conn.prepare_cached(&format!(
            "SELECT id, chat_id, msg_id, date, name, url, size FROM items WHERE id = ?1{}",
            condition(filter)
        ))?;
        for (message, text) in hits {
            let words = text_tokens(&text);
            let snippet = snippet(q, &text);
            for (id, own) in items_near(&self.conn, message)? {
                let near = Nearby {
                    words: &words,
                    weight: if own { 0.6 } else { 0.3 },
                    term_weights: &weights,
                    snippet: own.then_some(snippet.as_str()),
                };
                let row = load.query_row([id], read_row).optional()?;
                collect(q, row.into_iter().collect(), near, found);
            }
        }
        for (series, card) in known {
            // Al revés, porque aquí a igualdad interesa la primera línea.
            let lines: Vec<&str> = card.summary.lines().rev().collect();
            let snippet = snippet(q, &lines.join("\n"));
            let near = Nearby {
                words: &text_tokens(&cards::text(&card)),
                // Algo menos que el texto que puso quien compartió el archivo.
                weight: 0.5,
                term_weights: &weights,
                snippet: (!snippet.is_empty()).then_some(snippet.as_str()),
            };
            let rows = self.titled(&series, q.info.number(), PER_CARD, filter)?;
            collect(q, rows, near, found);
        }
        Ok(())
    }

    fn texts(&self, expr: &str, filter: &Filter) -> Result<Vec<(i64, String)>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT m.id, m.text FROM (SELECT rowid FROM texts WHERE texts MATCH ?1 ORDER BY rank LIMIT ?2) f
                 JOIN messages m ON m.id = f.rowid",
            )?
            .query_map((in_chats(expr, filter), MESSAGES as i64), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Las extensiones que hay de cada tipo y cuántos archivos, de más a menos.
    pub fn extensions(&self) -> Result<Vec<(Kind, String, u64)>> {
        let mut all = self.conn.prepare_cached(
            "SELECT kind, ext, COUNT(*) n FROM items GROUP BY kind, ext ORDER BY n DESC",
        )?;
        let rows = all.query_map([], |r| Ok((r.get::<_, usize>(0)?, r.get(1)?, r.get(2)?)))?;
        let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter();
        let known = rows.filter_map(|(k, ext, n)| Some((*Kind::ALL.get(k)?, ext, n)));
        Ok(known.collect())
    }

    /// La ficha de una serie, si se ha encontrado.
    pub fn card(&self, series: &str) -> Result<Option<Card>> {
        cards::card(&self.conn, series)
    }

    /// Lo que se encontró de él en internet, si se ha buscado.
    pub fn find(&self, w: &Wanted) -> Result<Option<Find>> {
        finds::find(&self.conn, w)
    }

    /// Lo que salió de comprobar si es ese, si ya se hizo.
    pub fn check(&self, w: &Wanted) -> Result<Option<Check>> {
        trust::check(&self.conn, w)
    }

    /// En qué chat y mensaje está un archivo.
    pub fn place(&self, item: i64) -> Result<Option<(i64, i64)>> {
        Ok(self
            .conn
            .prepare_cached("SELECT chat_id, msg_id FROM items WHERE id = ?1 AND url IS NULL")?
            .query_row([item], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    /// La edición a la que pertenece un archivo y su número en ella, si se saben.
    pub fn issue(&self, w: &Wanted) -> Result<Option<(Edition, Option<Issue>)>> {
        let Some(e) = issues::edition(&self.conn, w)? else {
            return Ok(None);
        };
        let issue = issues::issue(&self.conn, &e, w)?;
        Ok(Some((e, issue)))
    }

    /// En cuántos textos y fichas aparece una raíz.
    fn text_count(&self, stem: &str) -> Result<u32> {
        let in_cards = cards::text_count(&self.conn, stem)?;
        let in_texts: u32 = self
            .conn
            .prepare_cached("SELECT doc FROM text_vocab WHERE term = ?1")?
            .query_row([stem], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        Ok(in_texts + in_cards)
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
                Some(&i) => {
                    let g = &mut groups[i].1;
                    g.sources.push(source);
                    g.snippet = g.snippet.take().or(s.snippet);
                }
                None => {
                    at.insert(id.clone(), groups.len());
                    let g = ResultGroup {
                        info: s.info,
                        tier: s.tier,
                        score: s.score,
                        sources: vec![source],
                        snippet: s.snippet,
                    };
                    groups.push((id, g));
                }
            }
        }
        Ok(merge_vague(groups))
    }

    fn load_set(&self, s: &Scored, set: &str) -> Result<Source> {
        // Con el «+» no recorre el chat entero para ahorrarse ordenar.
        let rows: Vec<Row> = self
            .conn
            .prepare_cached(
                "SELECT id, chat_id, msg_id, date, name, url, size FROM items
                 WHERE set_key = ?1 AND +chat_id = ?2 ORDER BY msg_id DESC",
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

/// La palabra, por su raíz, dentro de un texto.
fn stem_expr(t: &Term) -> String {
    let mut any: Vec<String> = t.stems.iter().map(|s| format!("\"{s}\"")).collect();
    if t.prefix {
        any.push(format!("\"{}\"*", t.stems[0]));
    }
    if let Some((a, b)) = &t.split {
        any.push(format!("\"{} {}\"", stem(a), stem(b)));
    }
    format!("({})", any.join(" OR "))
}

/// Expresión para cuando nada encaja del todo: basta con parte de las palabras.
/// Recibe la expresión de cada una y cuánto distingue.
fn relaxed(terms: impl Iterator<Item = (String, f32)>) -> Option<String> {
    let mut terms: Vec<(String, f32)> = terms.collect();
    // Las más raras son las que identifican; las comunes cuestan y no aportan.
    terms.sort_by(|a, b| b.1.total_cmp(&a.1));
    terms.truncate(6);
    let exprs: Vec<String> = terms.into_iter().map(|(e, _)| e).collect();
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

/// Condición SQL que limita a los chats y a los tipos elegidos.
fn condition(filter: &Filter) -> String {
    let mut sql = String::new();
    let mut among = |column: &str, ids: Vec<String>| {
        sql += &format!(" AND {column} IN ({})", ids.join(","));
    };
    if !filter.chats.is_empty() {
        among("chat_id", filter.chats.iter().map(i64::to_string).collect());
    }
    if filter.kinds != Kinds::all() {
        let kinds = filter.kinds.iter().map(|k| (k as u8).to_string());
        among("kind", kinds.collect());
    }
    if !filter.without.is_empty() {
        let quoted = |e: &String| format!("'{}'", e.replace('\'', "''"));
        let all: Vec<String> = filter.without.iter().map(quoted).collect();
        sql += &format!(" AND ext NOT IN ({})", all.join(","));
    }
    sql
}

/// Limita la expresión a los tipos elegidos, sin salir del índice.
fn of_kinds(expr: &str, filter: &Filter) -> String {
    let tokens = |all: Kinds| {
        let marked = all.iter().filter(|k| *k != Kind::Comic);
        marked.map(kind_token).collect::<Vec<_>>().join(" OR ")
    };
    let (with, without) = if filter.kinds.has(Kind::Comic) {
        // Los cómics no van marcados: se quita lo que no se quiere.
        let rest = Kind::ALL.into_iter().filter(|k| !filter.kinds.has(*k));
        ("NOT", rest.collect())
    } else {
        ("AND", filter.kinds)
    };
    match tokens(without) {
        none if none.is_empty() => expr.to_owned(),
        some => format!("({expr}) {with} chat : ({some})"),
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
    /// Raíces del texto.
    words: &'a [String],
    weight: f32,
    /// Cuánto distingue cada palabra de la consulta entre los textos.
    term_weights: &'a [f32],
    snippet: Option<&'a str>,
}

/// La línea del texto que más se parece a lo pedido, recortada.
fn snippet(q: &Query, text: &str) -> String {
    let hits = |s: &str| {
        let words = text_tokens(s);
        q.terms
            .iter()
            .filter(|t| !is_vague(&t.text) && near_match(t, &words) > 0.0)
            .count()
    };
    let best = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        // A igualdad, `max_by_key` da la última: la sinopsis va tras el título.
        .max_by_key(|l| hits(l))
        .unwrap_or_default();
    if best.chars().count() <= SNIPPET {
        return best.to_owned();
    }
    let words: Vec<&str> = best.split_whitespace().collect();
    // Desde un poco antes de la primera coincidencia.
    let first = words.iter().position(|w| hits(w) > 0).unwrap_or(0);
    let start = first.saturating_sub(4);
    let mut out = String::from(if start > 0 { "… " } else { "" });
    for w in &words[start..] {
        if out.chars().count() + w.chars().count() > SNIPPET {
            out.push('…');
            break;
        }
        out.push_str(w);
        out.push(' ');
    }
    out.trim_end().to_owned()
}

/// Puntúa los candidatos nuevos y mejora los ya vistos si su contexto ayuda.
fn collect(q: &Query, rows: Vec<Row>, near: Nearby, found: &mut HashMap<i64, Scored>) {
    for row in rows {
        let info = parser::parse_at(&row.name, row.chat, row.msg);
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
                    snippet: near.snippet.map(str::to_owned),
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

/// Lo mismo con un texto, del que se tienen las raíces.
fn near_match(t: &Term, stems: &[String]) -> f32 {
    if t.stems.iter().any(|s| stems.contains(s)) {
        1.0
    } else if t.prefix && stems.iter().any(|n| n.starts_with(&t.stems[0])) {
        0.9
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
            *h = h.max(near.weight * near_match(t, near.words));
        }
    }
    let weight = |i: usize| {
        near.term_weights
            .get(i)
            .copied()
            .unwrap_or(q.terms[i].weight)
    };
    let title = key(&info.title);
    let full = format!("{title}{}", key(&info.subtitle));
    let wanted = q.title_key.as_str();
    let is_title = wanted == title || wanted == full;
    let is_alias = !is_title && q.aliases.contains(&title);
    if is_alias {
        hits.fill(1.0);
    }
    let total: f32 = (0..hits.len()).map(weight).sum();
    let covered: f32 = hits.iter().enumerate().map(|(i, h)| weight(i) * h).sum();
    let coverage = covered / total.max(1e-6);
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
    } else if is_title || is_first || is_alias {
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
    let precision = if is_title || is_first || is_alias {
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

/// Primero una entrega de cada serie: la sinopsis de una con cien números no
/// debe tapar a las demás.
fn lead_with_each_series(results: &mut [ResultGroup]) {
    let mut seen = std::collections::HashSet::new();
    let again: Vec<bool> = results
        .iter()
        .map(|r| !seen.insert(r.info.title_key()))
        .collect();
    let mut order = again.iter();
    results.sort_by_cached_key(|_| *order.next().expect("una marca por resultado"));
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
