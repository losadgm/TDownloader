//! Catálogos abiertos a los que se puede preguntar por palabras, sin cuenta. Sirven con
//! cualquier modelo de IA: ellos dan candidatos y él dice cuál es.

use serde_json::{Value, json};

use crate::net::{Failure, Net};
use crate::pages::plain;
use crate::sources::{list, quoted, str, tidy, year};

/// Algo que podría ser el cómic buscado.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    /// Lo que se dice de él.
    pub about: String,
    /// Dirección de su imagen.
    pub image: Option<String>,
}

const EACH: usize = 4;

/// Los demás signos son parte de su forma de preguntar: «Batman: Año uno» sería buscar en
/// el campo «Batman».
fn words(text: &str) -> String {
    let bare = |c: char| match c {
        '-' | '\'' => c,
        c if c.is_alphanumeric() => c,
        _ => ' ',
    };
    let text: String = text.chars().map(bare).collect();
    let words = text.split_whitespace().map(|w| w.trim_matches('-'));
    let words: Vec<&str> = words.filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

/// Libros y tomos, casi siempre con portada.
pub fn open_library(net: &dyn Net, text: &str) -> Result<Vec<Hit>, Failure> {
    let reply = net.fetch(
        &format!(
            "https://openlibrary.org/search.json?limit={EACH}&q={}\
             &fields=key,title,author_name,first_publish_year,publisher,cover_i",
            quoted(&words(text))
        ),
        None,
    )?;
    let hits = list(&reply["docs"]).map(|d| {
        let some = |v: &Value| list(v).take(3).map(str).collect::<Vec<_>>().join(", ");
        let began = year(&d["first_publish_year"]).map_or(String::new(), |y| y.to_string());
        let facts = [some(&d["author_name"]), some(&d["publisher"]), began];
        let facts: Vec<String> = facts.into_iter().filter(|f| !f.is_empty()).collect();
        let cover = d["cover_i"].as_i64().filter(|id| *id > 0);
        Hit {
            title: str(&d["title"]).to_owned(),
            url: format!("https://openlibrary.org{}", str(&d["key"])),
            about: facts.join(". "),
            image: cover.map(|id| format!("https://covers.openlibrary.org/b/id/{id}-L.jpg")),
        }
    });
    Ok(hits.collect())
}

/// Revistas y tebeos antiguos que no están en ningún otro sitio.
pub fn archive(net: &dyn Net, text: &str) -> Result<Vec<Hit>, Failure> {
    let ask = format!("title:({}) AND mediatype:texts", words(text));
    let url = format!(
        "https://archive.org/advancedsearch.php?output=json&rows={EACH}&q={}\
         &fl%5B%5D=identifier&fl%5B%5D=title&fl%5B%5D=description",
        quoted(&ask)
    );
    let reply = net.fetch(&url, None)?;
    let hits = list(&reply["response"]["docs"]).map(|d| {
        let id = str(&d["identifier"]);
        // Puede ser un texto o varios.
        let about = d["description"].as_str().map(str::to_owned);
        let about = about.unwrap_or_else(|| {
            let all: Vec<&str> = list(&d["description"]).map(str).collect();
            all.join(" ")
        });
        Hit {
            title: str(&d["title"]).to_owned(),
            url: format!("https://archive.org/details/{id}"),
            about: tidy(&plain(&about)),
            image: Some(format!("https://archive.org/services/img/{id}")),
        }
    });
    Ok(hits.collect())
}

/// Manga, manhwa y manhua, con portada y con los títulos en cada idioma.
pub fn mangaupdates(net: &dyn Net, text: &str) -> Result<Vec<Hit>, Failure> {
    let reply = net.fetch(
        "https://api.mangaupdates.com/v1/series/search",
        Some(&json!({"search": text, "perpage": EACH + 2})),
    )?;
    let hits = list(&reply["results"]).map(|r| {
        let (of, named) = (&r["record"], str(&r["hit_title"]));
        let facts = [str(&of["type"]), str(&of["year"]), named];
        let facts: Vec<&str> = facts.into_iter().filter(|f| !f.is_empty()).collect();
        let about = tidy(&plain(str(&of["description"])));
        Hit {
            title: str(&of["title"]).to_owned(),
            url: str(&of["url"]).to_owned(),
            about: format!("{}. {about}", facts.join(". ")),
            image: of["image"]["url"]["original"].as_str().map(str::to_owned),
        }
    });
    Ok(hits.collect())
}

/// Solo para saber de qué va: su imagen no suele ser la portada.
pub fn wikipedia(net: &dyn Net, text: &str) -> Result<Vec<Hit>, Failure> {
    let url = format!(
        "https://es.wikipedia.org/w/api.php?action=query&format=json&formatversion=2\
         &generator=search&gsrlimit={EACH}&gsrsearch={}\
         &prop=extracts&exintro=1&explaintext=1&exlimit=max",
        quoted(&format!("{text} cómic"))
    );
    let reply = net.fetch(&url, None)?;
    if reply["error"].is_object() {
        return Err(Failure::Later);
    }
    let hits = list(&reply["query"]["pages"]).map(|p| {
        let title = str(&p["title"]);
        Hit {
            title: title.to_owned(),
            url: format!(
                "https://es.wikipedia.org/wiki/{}",
                quoted(&title.replace(' ', "_"))
            ),
            about: tidy(str(&p["extract"])),
            image: None,
        }
    });
    Ok(hits.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sin_signos() {
        assert_eq!(
            words("Spider-Man: Kraven's - Hunt (2)"),
            "Spider-Man Kraven's Hunt 2"
        );
    }

    #[test]
    #[ignore = "sale a la red"]
    fn responde_el_manga() {
        let net = crate::Web::default();
        let all = mangaupdates(&net, "Retornando del infierno").unwrap();
        let h = all.iter().find(|h| h.title.contains("Daesung")).unwrap();
        let cover = crate::pages::cover(&net, h.image.as_ref().unwrap());
        println!("{h:?}\n   {:?}", cover.map(|b| b.len()));
    }

    #[test]
    #[ignore = "sale a la red"]
    fn responden() {
        let net = crate::Web::default();
        let books = open_library(&net, "Zombies vs Robots").unwrap();
        assert!(books.iter().any(|h| h.image.is_some()), "{books:?}");
        let old = archive(&net, "El Víbora").unwrap();
        assert!(old.iter().any(|h| h.title.contains("bora")), "{old:?}");
        let text = wikipedia(&net, "Trazo de tiza").unwrap();
        assert!(text.iter().any(|h| h.title == "Trazo de tiza"), "{text:?}");
        for h in [&books[0], &old[0], &text[0]] {
            let cover = h.image.as_ref().map(|i| crate::pages::cover(&net, i));
            println!("{h:?}\n   {:?}", cover.map(|c| c.map(|b| b.len())));
        }
        println!("{:?}", crate::pages::read(&net, &books[0].url));
        assert_eq!(open_library(&net, "zqxwvk plomtrisk ggqwe"), Ok(vec![]));
    }
}
