//! La portada que enseña una página de internet: la que ella misma da para cuando se
//! comparte su enlace.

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

/// Busca la imagen de una página y la baja, si tiene forma de portada.
pub fn cover(net: &dyn Net, page: &str) -> Option<Vec<u8>> {
    if !is_public(page) {
        return None;
    }
    let html = net.page(page).ok()?;
    let url = image(&html, page).filter(|u| is_public(u))?;
    let bytes = net.image(&url).ok()?;
    covers::is_cover(&bytes).then_some(bytes)
}

/// La imagen que declara la página, con la dirección completa.
fn image(html: &str, page: &str) -> Option<String> {
    let tags = html.split('<').filter(|t| {
        let name = t.get(..5).unwrap_or_default();
        name.eq_ignore_ascii_case("meta ") || name.eq_ignore_ascii_case("link ")
    });
    let tags: Vec<&str> = tags.map(|t| t.split('>').next().unwrap_or(t)).collect();
    let find = |key: &str, name: &str, value: &str| {
        let all = tags
            .iter()
            .filter(|t| attribute(t, key).as_deref() == Some(name));
        all.filter_map(|t| attribute(t, value))
            .find(|v| !v.is_empty())
    };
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
fn attribute(tag: &str, name: &str) -> Option<String> {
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
