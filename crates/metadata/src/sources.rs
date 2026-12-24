//! Cada fuente, con su forma de preguntar y de entender lo que responde. Solo se
//! acepta una ficha si alguno de sus títulos es exactamente el de la serie.

use serde_json::{Value, json};
use tdl_core::Card;
use tdl_core::text::{fold, key};

use crate::net::{Failure, Net};

/// Con qué nombre se apunta lo que se le ha preguntado al catálogo.
pub const GCD: &str = "gcd";
pub const MANGADEX: &str = "MangaDex";

type Found = Result<Option<Card>, Failure>;

const SUMMARY: usize = 1200;
const ALIASES: usize = 60;
const SOME: usize = 8;

/// Lo que se escribe en una dirección, sin nada que la rompa.
pub fn quoted(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

pub fn str(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

pub fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

pub fn year(v: &Value) -> Option<u32> {
    let n = v.as_u64().or_else(|| str(v).get(..4)?.parse().ok())?;
    u32::try_from(n).ok().filter(|n| (1800..2200).contains(n))
}

/// Recorta por el final de una frase y quita los signos invisibles.
pub fn tidy(text: &str) -> String {
    let visible = |c: &char| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}' | '\u{2060}');
    let text: String = text.chars().filter(visible).collect();
    let text = text.trim();
    let Some((end, _)) = text.char_indices().nth(SUMMARY) else {
        return text.to_owned();
    };
    let cut = &text[..end];
    match cut.rfind(". ").filter(|i| *i > end / 2) {
        Some(i) => cut[..=i].to_owned(),
        None => format!("{}…", cut.trim_end()),
    }
}

pub fn unique(all: impl IntoIterator<Item = String>, most: usize) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let all = all.into_iter().filter(|s| !s.trim().is_empty());
    all.filter(|s| seen.insert(s.clone())).take(most).collect()
}

/// Nadie va a buscar aquí un título escrito en otro alfabeto.
fn is_latin(s: &str) -> bool {
    s.chars()
        .filter(|c| c.is_alphabetic())
        .all(|c| c < '\u{250}')
}

fn says_comic(text: &str) -> bool {
    comic_at(text).is_some()
}

fn comic_at(text: &str) -> Option<usize> {
    const COMIC: [&str; 9] = [
        "historieta",
        "comic",
        "manga",
        "tebeo",
        "novela grafica",
        "novelas graficas",
        "graphic novel",
        "bande dessinee",
        "webtoon",
    ];
    let text = fold(text);
    COMIC.iter().filter_map(|w| text.find(w)).min()
}

/// Adaptaciones: hablan de la misma obra, pero no son el cómic.
fn other_at(text: &str) -> Option<usize> {
    const OTHER: [&str; 12] = [
        "pelicula",
        "film",
        "serie de television",
        "television series",
        "tv series",
        "videojuego",
        "video game",
        "album de",
        "studio album",
        "desambiguacion",
        "disambiguation",
        "topics referred",
    ];
    let text = fold(text);
    OTHER.iter().filter_map(|w| text.find(w)).min()
}

/// Lo que se saca de una ficha para decidir a quién más preguntar.
pub struct Page {
    pub card: Card,
    pub manga: bool,
}

/// Series que se piden de una vez: Wikipedia da veinte resúmenes por petición, y
/// se prueban dos nombres de cada una.
pub const AT_ONCE: usize = 10;

fn plain(title: &str) -> String {
    title.replace(" - ", ": ").replace('|', " ")
}

/// Artículos que se llaman, o se han llamado, como esas series.
pub fn wikipedia(net: &dyn Net, lang: &str, titles: &[&str]) -> Result<Vec<Option<Page>>, Failure> {
    let both = titles.iter().flat_map(|t| {
        let t = plain(t);
        [format!("{t} ({})", comic_word(lang)), t]
    });
    let both: Vec<String> = both.collect();
    let pages = articles(net, lang, &format!("titles={}", quoted(&both.join("|"))))?;
    Ok(titles.iter().map(|t| best(&pages, lang, t)).collect())
}

/// Buscando, por si el artículo se llama de otra manera.
pub fn wikipedia_search(net: &dyn Net, lang: &str, title: &str) -> Result<Option<Page>, Failure> {
    let text = format!("{} {}", plain(title), comic_word(lang));
    let ask = format!("generator=search&gsrlimit=6&gsrsearch={}", quoted(&text));
    Ok(best(&articles(net, lang, &ask)?, lang, title))
}

fn comic_word(lang: &str) -> &str {
    if lang == "es" { "cómic" } else { "comics" }
}

fn best(pages: &[Value], lang: &str, title: &str) -> Option<Page> {
    let wanted = key(title);
    let all = pages.iter().filter_map(|p| read_page(p, lang, &wanted));
    all.min_by_key(|(rank, _)| *rank).map(|(_, page)| page)
}

fn articles(net: &dyn Net, lang: &str, ask: &str) -> Result<Vec<Value>, Failure> {
    let first = format!(
        "https://{lang}.wikipedia.org/w/api.php?action=query&format=json&formatversion=2&redirects=1\
         &prop=extracts%7Cdescription%7Ccategories%7Clanglinks%7Credirects\
         &exintro=1&explaintext=1&exlimit=max&cllimit=max&clshow=!hidden&lllimit=max&rdlimit=max&{ask}"
    );
    let mut pages: Vec<Value> = Vec::new();
    let mut url = first.clone();
    // Con muchos artículos a la vez, lo que no cabe llega en otras respuestas.
    for _ in 0..3 {
        let mut reply = net.fetch(&url, None)?;
        if reply["error"].is_object() {
            return Err(Failure::Later);
        }
        if let Value::Array(more) = reply["query"]["pages"].take() {
            for p in more {
                merge(&mut pages, p);
            }
        }
        // Al buscar, seguir sería pedir más resultados.
        let Some(next) = reply["continue"].as_object() else {
            break;
        };
        if next.keys().any(|k| k.starts_with("gsr")) {
            break;
        }
        url.clone_from(&first);
        for (k, v) in next {
            url.push_str(&format!("&{k}={}", quoted(str(v))));
        }
    }
    Ok(pages)
}

/// Junta los trozos de un mismo artículo.
fn merge(pages: &mut Vec<Value>, more: Value) {
    let same = pages.iter_mut().find(|p| p["title"] == more["title"]);
    let (Some(old), Value::Object(more)) = (same, &more) else {
        return pages.push(more);
    };
    for (k, v) in more {
        match (&mut old[k], v) {
            (Value::Array(all), Value::Array(new)) => all.extend(new.iter().cloned()),
            (old @ Value::Null, new) => *old = new.clone(),
            _ => {}
        }
    }
}

/// La ficha de un artículo y lo lejos que está su título de lo pedido.
fn read_page(p: &Value, lang: &str, wanted: &str) -> Option<(u8, Page)> {
    let full = str(&p["title"]);
    let summary = tidy(str(&p["extract"]));
    // Las páginas que solo reparten a otras: «Pluto, in comics, may refer to:».
    let start = fold(summary.split('\n').next().unwrap_or(""));
    if start.is_empty() || start.contains("refer to") || start.contains("referirse a") {
        return None;
    }
    // «Saga (cómic)».
    let bare = |t: &str| t.split(" (").next().unwrap_or(t).to_owned();
    let about = full.split_once(" (").map_or("", |(_, rest)| rest);
    let description = str(&p["description"]);
    let names: Vec<String> = list(&p["redirects"])
        .map(|r| bare(str(&r["title"])))
        .collect();
    let rank = if key(&bare(full)) == wanted {
        if says_comic(about) { 0 } else { 1 }
    } else if names.iter().any(|n| key(n) == wanted) {
        2
    } else {
        return None;
    };
    let title_says = format!("{about} {description}");
    // Vale «cómic adaptado al cine», pero no «película basada en un cómic».
    if let Some(other) = other_at(&title_says)
        && comic_at(&title_says).is_none_or(|comic| other < comic)
    {
        return None;
    }
    let categories: Vec<&str> = list(&p["categories"]).map(|c| str(&c["title"])).collect();
    let is_comic = says_comic(&title_says) || categories.iter().any(|c| says_comic(c));
    if !is_comic {
        return None;
    }
    let has =
        |w: &str| fold(description).contains(w) || categories.iter().any(|c| fold(c).contains(w));
    const LANGS: [&str; 7] = ["es", "en", "fr", "it", "pt", "ca", "de"];
    let others = list(&p["langlinks"]).filter(|l| LANGS.contains(&str(&l["lang"])));
    let others = others.map(|l| bare(str(&l["title"])));
    let aliases = others.chain(names).filter(|n| is_latin(n));
    let title = bare(full);
    let card = Card {
        source: if lang == "es" {
            "Wikipedia".into()
        } else {
            format!("Wikipedia ({lang})")
        },
        aliases: unique(aliases.filter(|a| *a != title), ALIASES),
        url: format!(
            "https://{lang}.wikipedia.org/wiki/{}",
            quoted(&full.replace(' ', "_"))
        ),
        title,
        summary,
        // Habla de la obra, no del cómic que se tiene delante.
        hidden: true,
        ..Card::default()
    };
    let manga = has("manga") || has("anime");
    Some((rank, Page { card, manga }))
}

pub fn mangadex(net: &dyn Net, title: &str) -> Found {
    let url = format!(
        "https://api.mangadex.org/manga?limit=8&includes%5B%5D=author&includes%5B%5D=artist&title={}",
        quoted(title)
    );
    let reply = net.fetch(&url, None)?;
    let wanted = key(title);
    for m in list(&reply["data"]) {
        let a = &m["attributes"];
        let main = a["title"].as_object();
        let main: Vec<&str> = main.into_iter().flat_map(|t| t.values().map(str)).collect();
        let others = list(&a["altTitles"]).filter_map(Value::as_object);
        let others: Vec<&str> = others.flat_map(|t| t.values().map(str)).collect();
        let mut all = main.iter().chain(&others);
        if !all.any(|t| key(t) == wanted) {
            continue;
        }
        let description = ["es", "es-la", "en"].map(|l| str(&a["description"][l]));
        let summary = description
            .into_iter()
            .find(|d| !d.is_empty())
            .unwrap_or("");
        let people = list(&m["relationships"])
            .filter(|r| matches!(str(&r["type"]), "author" | "artist"))
            .map(|r| str(&r["attributes"]["name"]).to_owned());
        let tags = list(&a["tags"]).map(|t| str(&t["attributes"]["name"]["en"]).to_owned());
        let names = main.iter().skip(1).chain(&others);
        return Ok(Some(Card {
            source: MANGADEX.into(),
            title: main.first().copied().unwrap_or(title).to_owned(),
            aliases: unique(
                names.filter(|n| is_latin(n)).map(|n| (*n).to_owned()),
                ALIASES,
            ),
            // Tras la raya van enlaces y premios.
            summary: tidy(summary.split("\n---").next().unwrap_or("")),
            authors: unique(people, SOME),
            genres: unique(tags, SOME),
            year: year(&a["year"]),
            url: format!("https://mangadex.org/title/{}", str(&m["id"])),
            ..Card::default()
        }));
    }
    Ok(None)
}

pub fn mangaupdates(net: &dyn Net, title: &str) -> Found {
    let reply = net.fetch(
        "https://api.mangaupdates.com/v1/series/search",
        Some(&json!({"search": title, "perpage": 8})),
    )?;
    let wanted = key(title);
    for r in list(&reply["results"]) {
        let m = &r["record"];
        // Distingue las que se llaman igual con «Título (AUTOR)».
        let name = str(&m["title"]);
        let hit = str(&r["hit_title"]);
        if key(name) != wanted && key(hit) != wanted {
            continue;
        }
        let about = str(&m["description"]);
        // Después de la sinopsis van los sitios oficiales donde leerlo.
        let about = about.split("Official").next().unwrap_or("");
        let about = about.trim_end_matches(['*', '\n', ' ']).replace("**", "");
        return Ok(Some(Card {
            source: "MangaUpdates".into(),
            title: name.to_owned(),
            aliases: unique((hit != name).then(|| hit.to_owned()), ALIASES),
            summary: tidy(&about),
            genres: unique(
                list(&m["genres"]).map(|g| str(&g["genre"]).to_owned()),
                SOME,
            ),
            year: year(&m["year"]),
            url: str(&m["url"]).to_owned(),
            ..Card::default()
        }));
    }
    Ok(None)
}

pub fn open_library(net: &dyn Net, title: &str) -> Found {
    let url = format!(
        "https://openlibrary.org/search.json?limit=8&title={}\
         &fields=key,title,author_name,first_publish_year,publisher,subject",
        quoted(title)
    );
    let reply = net.fetch(&url, None)?;
    let wanted = key(title);
    let is_comic = |d: &&Value| list(&d["subject"]).any(|s| says_comic(str(s)));
    let mut same = list(&reply["docs"]).filter(|d| key(str(&d["title"])) == wanted);
    let Some(d) = same.find(is_comic) else {
        return Ok(None);
    };
    let path = str(&d["key"]);
    let work = net.fetch(&format!("https://openlibrary.org{path}.json"), None);
    let work = match work {
        Err(Failure::Later) => return Err(Failure::Later),
        w => w.unwrap_or_default(),
    };
    let about = work["description"]["value"].as_str();
    let about = about.unwrap_or(str(&work["description"]));
    let names = |v: &Value| unique(list(v).map(|s| str(s).to_owned()), SOME);
    Ok(Some(Card {
        source: "Open Library".into(),
        title: str(&d["title"]).to_owned(),
        summary: tidy(about.split("\n---").next().unwrap_or("")),
        authors: names(&d["author_name"]),
        publisher: list(&d["publisher"]).next().map_or("", str).to_owned(),
        year: year(&d["first_publish_year"]),
        url: format!("https://openlibrary.org{path}"),
        ..Card::default()
    }))
}

/// Portada de un tomo: cuál es, en qué idioma y dónde está.
pub struct Volume {
    number: String,
    lang: String,
    url: String,
}

/// Portadas de todos los tomos de la ficha de esa dirección.
pub fn mangadex_covers(net: &dyn Net, page: &str) -> Result<Vec<Volume>, Failure> {
    let id = page.rsplit('/').next().unwrap_or("");
    let url =
        format!("https://api.mangadex.org/cover?limit=100&order%5Bvolume%5D=asc&manga%5B%5D={id}");
    let reply = net.fetch(&url, None)?;
    let all = list(&reply["data"]).map(|c| &c["attributes"]);
    let all = all.filter(|a| !str(&a["fileName"]).is_empty());
    Ok(all
        .map(|a| Volume {
            number: str(&a["volume"]).to_owned(),
            lang: str(&a["locale"]).to_owned(),
            url: format!(
                "https://uploads.mangadex.org/covers/{id}/{}.512.jpg",
                quoted(str(&a["fileName"]))
            ),
        })
        .collect())
}

/// La del tomo pedido, mejor la española y si no la original.
pub fn volume(all: &[Volume], num: Option<u32>) -> Option<&str> {
    let wanted = num.unwrap_or(1).to_string();
    let lang = |v: &Volume| match v.lang.as_str() {
        "es" => 0,
        "es-la" => 1,
        "ja" => 2,
        _ => 3,
    };
    let same = all.iter().filter(|v| v.number == wanted);
    same.min_by_key(|v| lang(v)).map(|v| v.url.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portada_del_tomo() {
        let v = |number: &str, lang: &str| Volume {
            number: number.into(),
            lang: lang.into(),
            url: format!("{number}{lang}"),
        };
        let all = [v("1", "ja"), v("1", "en"), v("2", "en"), v("2", "es")];
        assert_eq!(volume(&all, Some(2)), Some("2es"));
        assert_eq!(volume(&all, None), Some("1ja"));
        assert_eq!(volume(&all, Some(9)), None);
    }
}
