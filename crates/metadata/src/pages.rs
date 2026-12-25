//! Lo que cuenta una página de internet de un cómic, y la portada que enseña: la que
//! ella misma da para cuando se comparte su enlace.

use crate::covers;
use crate::net::{Net, host};

/// Dirección a la que se puede ir: de internet, con cifrado y sin nada raro.
pub fn is_public(url: &str) -> bool {
    let host = host(url);
    let private = [
        ".local",
        ".lan",
        ".home",
        ".internal",
        ".home.arpa",
        ".ts.net",
        ".localhost",
    ];
    url.starts_with("https://")
        && host.contains('.')
        && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        // Una dirección numérica no es la de una página.
        && host.rsplit('.').next().is_some_and(|end| end.chars().all(|c| c.is_ascii_alphabetic()))
        && !private.iter().any(|p| host.ends_with(p))
}

/// Lo que interesa de una página.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    /// Dirección de su imagen.
    pub image: Option<String>,
    /// Cómo se describe, y sus primeros párrafos.
    pub about: String,
}

/// Letras que se leen de cada una: con eso se sabe de qué habla.
const ABOUT: usize = 900;
/// Los párrafos más cortos son menús y botones.
const SENTENCE: usize = 90;

pub fn read(net: &dyn Net, url: &str) -> Option<Page> {
    if !is_public(url) {
        return None;
    }
    let html = net.page(url).ok()?;
    Some(Page {
        image: image(&html, url).filter(|u| is_public(u)),
        about: about(&html),
    })
}

/// Baja la imagen de una página, si tiene forma de portada.
pub fn cover(net: &dyn Net, image: &str) -> Option<Vec<u8>> {
    let bytes = net.image(image).ok()?;
    covers::is_cover(&bytes).then_some(bytes)
}

fn about(html: &str) -> String {
    let tags = metas(html);
    let said = [("property", "og:description"), ("name", "description")];
    let said = said.map(|(k, v)| find(&tags, k, v, "content").map(|t| plain(&t)));
    let mut all: Vec<String> = Vec::new();
    all.extend(said.into_iter().flatten().max_by_key(String::len));
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    let mut size = all.iter().map(String::len).sum::<usize>();
    while size < ABOUT
        && let Some(at) = lower[from..].find("<p").map(|i| i + from)
    {
        from = at + 2;
        // Ni «<path» ni «<picture».
        if !lower[from..].starts_with(['>', ' ', '\n', '\t']) {
            continue;
        }
        let Some(open) = lower[from..].find('>').map(|i| i + from + 1) else {
            break;
        };
        let end = lower[open..].find("</p").map_or(lower.len(), |i| i + open);
        let text = plain(&html[open..end]);
        from = end;
        if text.chars().count() >= SENTENCE && !all.iter().any(|a| a.contains(&text)) {
            size += text.len();
            all.push(text);
        }
    }
    all.join("\n").chars().take(ABOUT).collect()
}

/// Un trozo de página como texto corriente.
pub fn plain(html: &str) -> String {
    let mut text = String::new();
    let mut rest = html;
    while let Some((before, tag)) = rest.split_once('<') {
        text += before;
        rest = tag.split_once('>').map_or("", |(_, after)| after);
    }
    text += rest;
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some((before, after)) = rest.split_once('&') {
        out += before;
        let end = after.find(';').filter(|i| *i <= 8);
        match end.and_then(|i| Some((symbol(&after[..i])?, &after[i + 1..]))) {
            Some((c, next)) => {
                out.push(c);
                rest = next;
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out += rest;
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// «amp», «#241», «#xF1», «ntilde».
fn symbol(name: &str) -> Option<char> {
    if let Some(n) = name.strip_prefix('#') {
        let n = match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => n.parse(),
        };
        return n.ok().and_then(char::from_u32);
    }
    let named = [
        ("amp", '&'),
        ("quot", '"'),
        ("apos", '\''),
        ("lt", '<'),
        ("gt", '>'),
        ("nbsp", ' '),
        ("ntilde", 'ñ'),
        ("Ntilde", 'Ñ'),
        ("uuml", 'ü'),
        ("iquest", '¿'),
        ("iexcl", '¡'),
        ("laquo", '«'),
        ("raquo", '»'),
        ("ldquo", '“'),
        ("rdquo", '”'),
        ("lsquo", '‘'),
        ("rsquo", '’'),
        ("ndash", '–'),
        ("mdash", '—'),
        ("hellip", '…'),
        ("ordm", 'º'),
        ("ordf", 'ª'),
        ("middot", '·'),
        ("ccedil", 'ç'),
    ];
    if let Some((_, c)) = named.iter().find(|(n, _)| *n == name) {
        return Some(*c);
    }
    let vowel = name.chars().next()?;
    let marks = [("acute", "áéíóúÁÉÍÓÚ"), ("grave", "àèìòùÀÈÌÒÙ")];
    let mark = name.strip_prefix(vowel)?;
    let (_, marked) = marks.iter().find(|(m, _)| mark == *m)?;
    marked.chars().nth("aeiouAEIOU".find(vowel)?)
}

/// Lo que una página dice de sí misma.
fn metas(html: &str) -> Vec<&str> {
    let tags = html.split('<').filter(|t| {
        let name = t.get(..5).unwrap_or_default();
        name.eq_ignore_ascii_case("meta ") || name.eq_ignore_ascii_case("link ")
    });
    tags.map(|t| t.split('>').next().unwrap_or(t)).collect()
}

fn find(tags: &[&str], key: &str, name: &str, value: &str) -> Option<String> {
    let all = tags
        .iter()
        .filter(|t| attribute(t, key).as_deref() == Some(name));
    all.filter_map(|t| attribute(t, value))
        .find(|v| !v.is_empty())
}

/// La imagen que declara la página, con la dirección completa.
fn image(html: &str, page: &str) -> Option<String> {
    let tags = metas(html);
    let find = |key: &str, name: &str, value: &str| find(&tags, key, name, value);
    let url = find("property", "og:image:secure_url", "content")
        .or_else(|| find("property", "og:image", "content"))
        .or_else(|| find("name", "og:image", "content"))
        .or_else(|| find("name", "twitter:image", "content"))
        .or_else(|| find("rel", "image_src", "href"))?;
    let url = url.replace("&amp;", "&");
    if let Some(rest) = url.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    if url.starts_with('/') {
        return Some(format!("https://{}{url}", host(page)));
    }
    // Muchas webs la declaran todavía sin cifrado, pero la sirven también con él.
    Some(match url.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => url,
    })
}

/// El valor de un atributo, con comillas de cualquier clase.
pub(crate) fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(name).map(|i| i + from) {
        from = at + name.len();
        let alone = lower[..at].ends_with(|c: char| c.is_ascii_whitespace());
        let Some(rest) = tag[from..].trim_start().strip_prefix('=') else {
            continue;
        };
        if !alone {
            continue;
        }
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
        let value = match quote {
            Some(q) => rest[1..].split(q).next(),
            None => rest.split_ascii_whitespace().next(),
        };
        return value.map(|v| v.trim().to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encuentra_la_imagen() {
        let page = "https://tienda.es/comic/1";
        for (html, expected) in [
            (
                r#"<head><META content="https://x.es/a.jpg?w=1&amp;h=2" property="og:image"></head>"#,
                Some("https://x.es/a.jpg?w=1&h=2"),
            ),
            (
                "<meta property='og:image' content='/b.jpg'/>",
                Some("https://tienda.es/b.jpg"),
            ),
            (
                "<meta name=twitter:image content=//cdn.es/c.png >",
                Some("https://cdn.es/c.png"),
            ),
            (
                "<link rel=\"image_src\" href=\"http://x.es/d.jpg\">",
                Some("https://x.es/d.jpg"),
            ),
            (
                r#"<meta property="og:image" data-content="no" content="">ñ<"#,
                None,
            ),
            ("<p>nada</p>", None),
        ] {
            assert_eq!(image(html, page).as_deref(), expected, "{html}");
        }
    }

    #[test]
    fn lee_de_que_habla() {
        let long = "Raúl llega en su velero a un islote perdido en mitad del Atlántico, donde \
                    solo hay un faro abandonado y una fonda con dos mujeres.";
        let html = format!(
            r#"<meta name="description" content="Tebeo de Prado"><path d=""><p class="menu">Inicio</p>
               <P>{}</P><p>{long}</p>"#,
            long.replace('ú', "&uacute;").replace("Raúl", "<b>Raúl</b>")
        );
        assert_eq!(about(&html), format!("Tebeo de Prado\n{long}"));
        assert_eq!(
            plain("A&ntilde;o&nbsp;1 &#x2013; R&B; T&amp;C"),
            "Año 1 – R&B; T&C"
        );
        assert_eq!(plain("&錬金; &éacute;"), "&錬金; &éacute;");
    }

    #[test]
    fn solo_va_a_internet() {
        assert!(is_public("https://www.tebeosfera.com/obras/x.html"));
        for bad in [
            "http://www.tebeosfera.com/",
            "https://localhost/x",
            "https://127.0.0.1/x",
            "https://192.168.1.1:8080/x",
            "https://nas.local/x",
            "https://[::1]/x",
            "https://a@b.com/x",
            "file:///etc/passwd",
        ] {
            assert!(!is_public(bad), "{bad}");
        }
    }
}
