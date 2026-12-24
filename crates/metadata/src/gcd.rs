//! Grand Comics Database: todas las ediciones de todo el mundo, número a número.

use std::cmp::Reverse;

use serde_json::{Value, json};
use tdl_core::text::key;
use tdl_core::{Edition, Issue, Wanted};

use crate::net::{Failure, Net};
use crate::sources::{list, quoted, str, unique, year};

pub const HOST: &str = "www.comics.org";
const API: &str = "https://www.comics.org/api/v2";
/// Los que caben en una respuesta.
const PAGE: u32 = 200;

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

/// `filter`: «&language=es», «&year_began=2011»…
pub fn editions(net: &dyn Net, title: &str, filter: &str) -> Result<Vec<Edition>, Failure> {
    let url = format!(
        "{API}/series/?page_size={PAGE}&name={}{filter}",
        quoted(distinctive(title))
    );
    let reply = net.fetch(&url, None)?;
    let wanted = key(title);
    let all = list(&reply["results"]).filter(|s| key(str(&s["name"])) == wanted);
    let read = all.filter_map(|s| {
        Some(Edition {
            id: s["id"].as_i64()?,
            name: str(&s["name"]).to_owned(),
            publisher: str(&s["publisher"]["name"]).to_owned(),
            year: year(&s["year_began"]),
            language: str(&s["language"]).to_owned(),
            issues: s["issue_count"].as_u64()?.try_into().ok()?,
        })
    });
    Ok(read.filter(|e| e.issues > 0).collect())
}

/// Meses entre el número que tocaría por la fecha y el que es: con «Batman 605
/// (2003)», la colección que empezó en 1940 se acerca más que la de 2011.
fn drift(e: &Edition, w: &Wanted) -> Option<u32> {
    let (year, began) = (w.year?, e.year?);
    if began > year + 1 {
        return Some(u32::MAX);
    }
    let months = 12 * year.saturating_sub(began);
    Some(w.num.map_or(months, |n| months.abs_diff(n)))
}

/// Si el año del archivo cuadra con esa edición.
pub fn plausible(e: &Edition, w: &Wanted) -> bool {
    drift(e, w).is_none_or(|d| d <= 36)
}

pub fn best(all: &[Edition], w: &Wanted, rejected: &[i64]) -> Option<Edition> {
    let all = all.iter().filter(|e| !rejected.contains(&e.id));
    all.min_by_key(|e| {
        (
            w.num.is_some_and(|n| n > e.issues),
            !plausible(e, w),
            e.language != "es",
            drift(e, w),
            Reverse(e.issues),
        )
    })
    .cloned()
}

/// Los números de una edición y dónde está hoy la portada de cada uno.
pub fn issues(
    net: &dyn Net,
    e: &Edition,
    num: Option<u32>,
) -> Result<Vec<(Issue, String)>, Failure> {
    let mut url = format!(
        "{API}/issues/?series={}&page_size={PAGE}&variant_of=false",
        e.id
    );
    if let Some(n) = num.filter(|_| e.issues > PAGE) {
        url.push_str(&format!("&number={n}"));
    }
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

    fn edition(id: i64, year: u32, issues: u32, language: &str) -> Edition {
        Edition {
            id,
            year: Some(year),
            issues,
            language: language.into(),
            ..Edition::default()
        }
    }

    #[test]
    fn elige_la_edicion() {
        let all = [
            edition(1, 1940, 713, "en"),
            edition(2, 2011, 52, "en"),
            edition(3, 1987, 70, "es"),
            edition(4, 2012, 60, "es"),
        ];
        let pick = |num, year, rejected: &[i64]| {
            let w = Wanted {
                num,
                year,
                ..Wanted::default()
            };
            best(&all, &w, rejected).map(|e| e.id)
        };
        // Sin año, la española; con él, la que cuadra.
        assert_eq!(pick(Some(5), None, &[]), Some(3));
        assert_eq!(pick(Some(5), None, &[3]), Some(4));
        assert_eq!(pick(Some(605), Some(1990), &[]), Some(1));
        assert_eq!(pick(Some(5), Some(2011), &[4]), Some(2));
        assert_eq!(pick(Some(1), Some(1950), &[1]), Some(3), "la menos mala");
        assert_eq!(pick(None, None, &[1, 2, 3, 4]), None);
    }

    #[test]
    fn lo_distintivo() {
        assert_eq!(distinctive("Superman - Hijo Rojo"), "Hijo Rojo");
        assert_eq!(distinctive("Blacksad"), "Blacksad");
    }
}
