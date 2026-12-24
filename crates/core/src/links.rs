//! Enlaces a servicios de alojamiento externos dentro de un mensaje.

use crate::parser::{is_known_ext, split_extension};
use crate::store::Link;
use crate::text::{fold, words};

const HOSTS: &[&str] = &[
    "mega.nz",
    "mega.co.nz",
    "mega.io",
    "mediafire.com",
    "drive.google.com",
    "docs.google.com",
    "1drv.ms",
    "onedrive.live.com",
    "dropbox.com",
    "terabox.com",
    "1024terabox.com",
    "4shared.com",
    "zippyshare.com",
    "uptobox.com",
    "1fichier.com",
    "gofile.io",
    "pixeldrain.com",
    "krakenfiles.com",
    "rapidgator.net",
    "turbobit.net",
    "nitroflare.com",
    "katfile.com",
    "uploaded.net",
    "disk.yandex.ru",
    "yadi.sk",
    "pcloud.com",
    "box.com",
    "archive.org",
    "workupload.com",
    "sendspace.com",
    "ddownload.com",
    "fireload.com",
    "anonfiles.com",
    "megaup.net",
    "userscloud.com",
    "bit.ly",
    "tinyurl.com",
    "ouo.io",
    "shrinkme.io",
    "acortar.link",
    "cutt.ly",
    "is.gd",
];

/// Dominio de una URL, sin «www.».
pub fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest
        .split(['/', '?', '#', ':'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    host.strip_prefix("www.").map(str::to_owned).unwrap_or(host)
}

/// `true` si la URL apunta a un alojamiento de archivos o a un acortador.
///
/// Solo se admite http(s): el enlace lo escribe cualquiera y acabará abriéndose.
pub fn is_file_host(url: &str) -> bool {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return false;
    }
    let h = host(url);
    HOSTS
        .iter()
        .any(|k| h == *k || h.strip_suffix(k).is_some_and(|p| p.ends_with('.')))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |j: usize| b.get(j).and_then(|c| (*c as char).to_digit(16));
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (hex(i + 1), hex(i + 2))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Nombre de archivo incluido en la propia URL, como hace MediaFire.
fn name_in_url(url: &str) -> Option<String> {
    let path = url.split_once("://")?.1.split(['?', '#']).next()?;
    path.split('/').skip(1).map(percent_decode).find(|s| {
        let (stem, ext, _) = split_extension(s);
        is_known_ext(&ext) && !stem.is_empty()
    })
}

/// Quita palabras como «descargar» o «enlace»; `None` si no queda nada útil.
fn useful_label(s: &str) -> Option<String> {
    const GENERIC: &[&str] = &[
        "aca",
        "aqui",
        "clic",
        "click",
        "descarga",
        "descargar",
        "download",
        "drive",
        "enlace",
        "enlaces",
        "google",
        "here",
        "link",
        "links",
        "mediafire",
        "mega",
        "onedrive",
        "pulsa",
        "terabox",
    ];
    let clean = s
        .trim()
        .trim_matches(|c: char| !c.is_alphanumeric() && !"()[]¿?¡!#".contains(c));
    let useful = words(clean).iter().any(|w| {
        w.chars().any(char::is_alphabetic) && w.len() > 1 && !GENERIC.contains(&w.as_str())
    });
    if !useful {
        return None;
    }
    // «Descargar: Watchmen» → «Watchmen».
    let mut rest = clean;
    while let Some((head, tail)) = rest.split_once([' ', ':']) {
        let h = fold(head.trim_matches(|c: char| !c.is_alphanumeric()));
        if !h.is_empty() && !GENERIC.contains(&h.as_str()) {
            break;
        }
        rest = tail.trim_start();
    }
    Some(rest.trim().to_owned())
}

fn urls(line: &str) -> impl Iterator<Item = &str> {
    line.match_indices("http").filter_map(|(i, _)| {
        let rest = &line[i..];
        (rest.starts_with("http://") || rest.starts_with("https://")).then(|| {
            let end = rest
                .find(|c: char| c.is_whitespace() || "<>\"«»".contains(c))
                .unwrap_or(rest.len());
            rest[..end].trim_end_matches(['.', ',', ';', ')', ']', '!'])
        })
    })
}

/// Enlaces de descarga de un mensaje, cada uno con el mejor nombre disponible:
/// el de la URL, su etiqueta, el texto de su línea o la línea anterior.
pub fn extract(text: &str, given: &[Link]) -> Vec<Link> {
    let mut out: Vec<Link> = Vec::new();
    let mut heading: Option<String> = None;
    let first = text.lines().find_map(|l| useful_label(&strip_urls(l)));

    for line in text.lines() {
        let own = useful_label(&strip_urls(line));
        for url in urls(line).filter(|u| is_file_host(u)) {
            let label = name_in_url(url)
                .or_else(|| own.clone())
                .or_else(|| heading.clone());
            push(&mut out, url, label.or_else(|| first.clone()));
        }
        if own.is_some() {
            heading = own;
        }
    }
    for l in given.iter().filter(|l| is_file_host(&l.url)) {
        let label = name_in_url(&l.url).or_else(|| useful_label(&strip_urls(&l.label)));
        push(&mut out, &l.url, label.or_else(|| first.clone()));
    }
    out
}

fn push(out: &mut Vec<Link>, url: &str, label: Option<String>) {
    if !out.iter().any(|l| l.url == url) {
        out.push(Link {
            label: label.unwrap_or_else(|| host(url)),
            url: url.to_owned(),
        });
    }
}

fn strip_urls(line: &str) -> String {
    urls(line).fold(line.to_owned(), |acc, u| acc.replacen(u, " ", 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str) -> Vec<String> {
        extract(text, &[]).into_iter().map(|l| l.label).collect()
    }

    #[test]
    fn nombra_los_enlaces() {
        assert_eq!(
            labels("Watchmen completo https://mega.nz/file/abc"),
            ["Watchmen completo"]
        );
        assert_eq!(
            labels("Blacksad 01\nDescargar: https://mega.nz/file/abc"),
            ["Blacksad 01"]
        );
        assert_eq!(
            labels("Toma https://www.mediafire.com/file/x1/Akira%2001.cbz/file"),
            ["Akira 01.cbz"]
        );
        assert_eq!(labels("https://mega.nz/file/abc"), ["mega.nz"]);
        assert_eq!(
            labels("Lote DC\nBatman 1: https://mega.nz/a\nBatman 2: https://mega.nz/b"),
            ["Batman 1", "Batman 2"]
        );
    }

    #[test]
    fn ignora_lo_que_no_es_descarga() {
        assert!(labels("Mirad https://youtube.com/watch?v=1 y https://t.me/canal").is_empty());
        assert!(!is_file_host("https://notmega.nz/x"));
        assert!(!is_file_host("file://mega.nz/x"));
        assert!(!is_file_host("javascript:mega.nz"));
    }

    #[test]
    fn enlaces_con_etiqueta() {
        let given = [Link {
            label: "Maus (Completo)".into(),
            url: "https://mega.nz/m".into(),
        }];
        assert_eq!(extract("", &given)[0].label, "Maus (Completo)");
        let given = [Link {
            label: "AQUÍ".into(),
            url: "https://mega.nz/m".into(),
        }];
        assert_eq!(
            extract("Persépolis\nsinopsis", &given)[0].label,
            "Persépolis"
        );
    }
}
