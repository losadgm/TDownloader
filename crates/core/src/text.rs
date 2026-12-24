//! Normalización de texto. El índice y las consultas pasan por las mismas
//! funciones, de modo que «Astérix», «ASTERIX» y «asterix» son lo mismo.

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// Minúsculas y sin marcas diacríticas.
pub fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Quita los ceros a la izquierda de un número: «001» → «1».
fn strip_zeros(s: &str) -> &str {
    if s.bytes().all(|b| b.is_ascii_digit()) {
        let t = s.trim_start_matches('0');
        if t.is_empty() { "0" } else { t }
    } else {
        s
    }
}

/// Separa el número pegado al final de una palabra: «batman05» → («batman», «05»).
/// Exige tres letras para no romper «x23», «v03» o «t01».
pub fn split_trailing_digits(s: &str) -> Option<(&str, &str)> {
    let head = s.trim_end_matches(|c: char| c.is_ascii_digit());
    (head.len() < s.len() && head.chars().count() >= 3 && head.chars().all(char::is_alphabetic))
        .then(|| s.split_at(head.len()))
}

fn is_joiner(c: char) -> bool {
    matches!(c, '-' | '\'' | '’' | '‐' | '‑')
}

fn push_part(out: &mut Vec<String>, part: &str) {
    match split_trailing_digits(part) {
        Some((a, b)) => {
            out.push(a.to_owned());
            out.push(strip_zeros(b).to_owned());
        }
        None => out.push(strip_zeros(part).to_owned()),
    }
}

fn scan(s: &str, with_joined: bool) -> Vec<String> {
    let folded = fold(s);
    let mut out = Vec::new();
    for chunk in folded.split(|c: char| !(c.is_alphanumeric() || is_joiner(c) || c == '.')) {
        let segments: Vec<&str> = chunk.split('.').filter(|s| !s.is_empty()).collect();
        let is_letter = |s: &&str| s.chars().count() == 1 && s.chars().all(char::is_alphabetic);
        // Siglas: «B.P.R.D.» → «bprd».
        if segments.len() > 1 && segments.iter().all(is_letter) {
            out.push(segments.concat());
            continue;
        }
        for segment in segments {
            let parts: Vec<&str> = segment.split(is_joiner).filter(|p| !p.is_empty()).collect();
            for part in &parts {
                push_part(&mut out, part);
            }
            // «Spider-Man» también se indexa como «spiderman».
            if with_joined
                && parts.len() > 1
                && parts.iter().all(|p| p.chars().all(char::is_alphabetic))
            {
                out.push(parts.concat());
            }
        }
    }
    out
}

/// Palabras normalizadas, en orden.
pub fn words(s: &str) -> Vec<String> {
    scan(s, false)
}

/// Palabras para el índice: añade la forma unida de las compuestas.
pub fn index_tokens(s: &str) -> Vec<String> {
    scan(s, true)
}

/// Palabras vacías que no aportan nada al exigirlas en una búsqueda.
pub fn is_stopword(w: &str) -> bool {
    const STOP: &[&str] = &[
        "a", "al", "an", "and", "con", "de", "del", "e", "el", "en", "la", "las", "lo", "los",
        "of", "para", "por", "que", "the", "to", "un", "una", "y",
    ];
    STOP.binary_search(&w).is_ok()
}

/// Clave compacta para comparar títulos: sin espacios, signos, artículo inicial
/// ni conjunciones. «The X-Men» y «x men» dan la misma clave.
pub fn key(s: &str) -> String {
    key_of(&words(s))
}

pub fn key_of(words: &[String]) -> String {
    const ARTICLES: &[&str] = &["the", "el", "la", "los", "las", "a", "an", "un", "una"];
    let mut rest = words;
    if rest.len() > 1 && ARTICLES.contains(&rest[0].as_str()) {
        rest = &rest[1..];
    }
    let last = rest.len().saturating_sub(1);
    let mut out = String::new();
    for (i, w) in rest.iter().enumerate() {
        if i > 0 && i < last && matches!(w.as_str(), "y" | "and") {
            continue;
        }
        out.push_str(w);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normaliza() {
        assert_eq!(fold("Astérix y el GRIÑÓN"), "asterix y el grinon");
        assert_eq!(words("Batman_#001 (de 12)"), ["batman", "1", "de", "12"]);
        assert_eq!(words("Batman05"), ["batman", "5"]);
        assert_eq!(words("X23 v03"), ["x23", "v03"]);
    }

    #[test]
    fn compuestas_y_siglas() {
        assert_eq!(index_tokens("Spider-Man"), ["spider", "man", "spiderman"]);
        assert_eq!(index_tokens("B.P.R.D. 01"), ["bprd", "1"]);
        assert_eq!(index_tokens("Red.Son.01-03"), ["red", "son", "1", "3"]);
    }

    #[test]
    fn claves() {
        assert_eq!(key("The Walking Dead"), key("walking dead"));
        assert_eq!(key("Spider-Man"), key("Spiderman"));
        assert_eq!(key("Astérix & Obélix"), key("Asterix y Obelix"));
        assert_ne!(key("300"), "");
    }
}
