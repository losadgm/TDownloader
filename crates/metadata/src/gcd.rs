//! Grand Comics Database: todas las ediciones de todo el mundo, número a número.

use std::cmp::Reverse;

use serde_json::{Value, json};
use tdl_core::text::{fold, key};
use tdl_core::{Edition, Issue, Wanted};

use crate::net::{Failure, Net};
use crate::sources::{list, quoted, str, unique, year};

pub const HOST: &str = "www.comics.org";
const API: &str = "https://www.comics.org/api/v2";
/// Los que caben en una respuesta.
pub const PAGE: u32 = 200;

/// Cambia el usuario y la contraseña por una clave, que es lo que se guarda.
pub fn login(net: &dyn Net, user: &str, password: &str) -> Result<String, Failure> {
    let body = json!({"username": user, "password": password});
    let reply = net.fetch(&format!("{API}/auth/token/"), Some(&body))?;
    let token = str(&reply["token"]);
    if token.is_empty() {
        return Err(Failure::Later);
    }
    Ok(token.to_owned())
}

/// Lo que distingue un título al preguntar: el catálogo busca trozos literales, y
/// «Superman - Hijo Rojo» está escrito allí con dos puntos.
fn distinctive(title: &str) -> &str {
    let parts = title.split(" - ").map(str::trim);
    parts.max_by_key(|p| p.len()).unwrap_or(title)
}

/// Una edición que podría ser la buscada.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub edition: Edition,
    ended: Option<u32>,
    country: String,
}

/// `filter`: «&language=es», «&year_began=2011»…
pub fn editions(net: &dyn Net, title: &str, filter: &str) -> Result<Vec<Candidate>, Failure> {
    let url = format!(
        "{API}/series/?page_size={PAGE}&name={}{filter}",
        quoted(distinctive(title))
    );
    let reply = net.fetch(&url, None)?;
    let wanted = key(title);
    let all = list(&reply["results"]).filter(|s| key(str(&s["name"])) == wanted);
    let read = all.filter_map(|s| {
        let edition = Edition {
            id: s["id"].as_i64()?,
            name: str(&s["name"]).to_owned(),
            publisher: str(&s["publisher"]["name"]).to_owned(),
            year: year(&s["year_began"]),
            language: str(&s["language"]).to_owned(),
            issues: s["issue_count"].as_u64()?.try_into().ok()?,
        };
        Some(Candidate {
            edition,
            ended: year(&s["year_ended"]),
            country: str(&s["country"]).to_owned(),
        })
    });
    Ok(read.filter(|c| c.edition.issues > 0).collect())
}

impl Candidate {
    /// Si se publicaba el año que dice el archivo.
    pub fn plausible(&self, w: &Wanted) -> bool {
        let Some(year) = w.year else { return true };
        self.edition.year.is_none_or(|began| began <= year + 1)
            && self.ended.is_none_or(|ended| year <= ended + 1)
    }

    /// Meses entre el número que tocaría por la fecha y el que es: el 5 de 2012 va
    /// mejor con la colección que empezó en 2011 que con la de 1987.
    fn drift(&self, w: &Wanted) -> Option<u32> {
        let months = 12 * w.year?.abs_diff(self.edition.year?);
        Some(w.num.map_or(months, |n| months.abs_diff(n)))
    }
}

pub fn best<'a>(all: &'a [Candidate], w: &Wanted, rejected: &[i64]) -> Option<&'a Candidate> {
    ranked(all, w, rejected).into_iter().next()
}

/// De la que mejor encaja a la que peor, y cada una una vez.
pub fn ranked<'a>(all: &'a [Candidate], w: &Wanted, rejected: &[i64]) -> Vec<&'a Candidate> {
    let mut found: Vec<&Candidate> = Vec::new();
    for c in all {
        let id = c.edition.id;
        if !rejected.contains(&id) && found.iter().all(|o| o.edition.id != id) {
            found.push(c);
        }
    }
    found.sort_by_cached_key(|c| {
        (
            w.num.is_some_and(|n| n > c.edition.issues),
            !c.plausible(w),
            c.edition.language != "es",
            c.edition.language == "es" && c.country != "es",
            c.drift(w),
            Reverse(c.edition.issues),
        )
    });
    found
}

/// Si dos nombres son de la misma editorial: «Norma» es «Norma Editorial».
pub fn same_publisher(a: &str, b: &str) -> bool {
    const COMMON: [&str; 7] = [
        "comics",
        "comic",
        "editorial",
        "ediciones",
        "editions",
        "the",
        "grupo",
    ];
    let main = |s: &str| {
        let s = fold(s);
        let mut words = s.split(|c: char| !c.is_alphanumeric());
        let known = words.find(|w| w.len() > 1 && !COMMON.contains(w));
        known.map(str::to_owned)
    };
    main(a).is_some_and(|a| main(b) == Some(a))
}

/// Los números de una edición y dónde está hoy la portada de cada uno. `which` elige
/// un tramo, «&page=2», o un número, «&number=5».
pub fn issues(net: &dyn Net, e: &Edition, which: &str) -> Result<Vec<(Issue, String)>, Failure> {
    let url = format!(
        "{API}/issues/?series={}&page_size={PAGE}&variant_of=false{which}",
        e.id
    );
    let reply = net.fetch(&url, None)?;
    Ok(list(&reply["results"]).filter_map(read_issue).collect())
}

fn read_issue(i: &Value) -> Option<(Issue, String)> {
    let pages: Option<f32> = str(&i["page_count"]).parse().ok();
    let issue = Issue {
        id: i["id"].as_i64()?,
        number: str(&i["number"]).to_owned(),
        title: str(&i["title"]).to_owned(),
        date: str(&i["publication_date"]).to_owned(),
        pages: pages.filter(|p| *p >= 1.0).map(|p| p as u32),
        isbn: str(&i["isbn"]).to_owned(),
        ..Issue::default()
    };
    Some((issue, str(&i["cover_url"]).to_owned()))
}

/// Un número con su contenido: quién lo hizo, quién sale y de qué va.
pub fn issue(net: &dyn Net, id: i64) -> Result<(Issue, String), Failure> {
    let reply = net.fetch(&format!("{API}/issues/{id}/"), None)?;
    let (mut issue, cover) = read_issue(&reply).ok_or(Failure::Missing)?;
    let stories: Vec<&Value> = list(&reply["stories"])
        .filter(|s| str(&s["type"]["name"]).contains("story"))
        .collect();
    let people = |fields: &[&str], most: usize| {
        let all = stories.iter().flat_map(|s| fields.iter().map(|f| &s[*f]));
        let names = all.flat_map(list).map(str);
        // «?» es que no se sabe, y «Ana (traducción)» no es quien lo escribió.
        let known = names.filter(|n| !n.starts_with('?') && !n.contains("(tradu"));
        unique(known.map(str::to_owned), most)
    };
    issue.writers = people(&["script"], 6);
    issue.artists = people(&["pencils", "inks"], 6);
    let characters = stories
        .iter()
        .flat_map(|s| str(&s["characters"]).split(';'));
    let bare = characters.map(|c| c.split(['[', '(']).next().unwrap_or(c).trim().to_owned());
    issue.characters = unique(bare, 14);
    let summaries = stories
        .iter()
        .map(|s| str(&s["synopsis"]).trim().to_owned());
    issue.summary = unique(summaries, 4).join("\n");
    if issue.title.is_empty() {
        let titles = stories.iter().map(|s| str(&s["title"]).to_owned());
        issue.title = unique(titles, 3).join(" / ");
    }
    issue.detailed = true;
    Ok((issue, cover))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elige_la_edicion() {
        let one = |id, (began, ended): (u32, Option<u32>), issues, country: &str| Candidate {
            edition: Edition {
                id,
                year: Some(began),
                issues,
                language: if country == "us" { "en" } else { "es" }.into(),
                ..Edition::default()
            },
            ended,
            country: country.into(),
        };
        let all = [
            one(1, (1940, Some(2011)), 713, "us"),
            one(2, (2011, Some(2016)), 52, "us"),
            one(3, (1954, Some(1982)), 1301, "mx"),
            one(4, (1987, Some(1994)), 70, "es"),
            one(5, (2012, None), 60, "es"),
        ];
        let pick = |num, year, rejected: &[i64]| {
            let w = Wanted {
                num,
                year,
                ..Wanted::default()
            };
            best(&all, &w, rejected).map(|c| (c.edition.id, c.plausible(&w)))
        };
        // Sin año, la de España; con él, la que se publicaba entonces.
        assert_eq!(pick(Some(5), None, &[]), Some((4, true)));
        assert_eq!(pick(Some(5), None, &[4]), Some((5, true)));
        assert_eq!(pick(Some(605), Some(2003), &[]), Some((1, true)));
        assert_eq!(pick(Some(605), Some(1971), &[]), Some((3, true)));
        assert_eq!(pick(Some(5), Some(2012), &[]), Some((5, true)));
        assert_eq!(pick(Some(5), Some(2012), &[5]), Some((2, true)));
        assert_eq!(
            pick(Some(650), Some(2030), &[]),
            Some((3, false)),
            "la menos mala"
        );
        assert_eq!(pick(None, None, &[1, 2, 3, 4, 5]), None);
    }

    #[test]
    fn lo_distintivo() {
        assert_eq!(distinctive("Superman - Hijo Rojo"), "Hijo Rojo");
        assert_eq!(distinctive("Blacksad"), "Blacksad");
    }
}
