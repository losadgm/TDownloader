//! Extrae serie, número, tomo, año, idioma y formato de un nombre de archivo.
//!
//! No hay un estándar: cada grupo nombra a su manera. Las reglas son
//! conservadoras; ante la duda, el texto se queda en el título, donde la
//! búsqueda por palabras lo sigue encontrando.

use crate::text::{fold, is_stopword, key, split_trailing_digits};

/// Número suelto (`start == end`) o intervalo, ambos extremos incluidos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Range {
    pub start: u32,
    pub end: u32,
}

impl Range {
    pub fn one(n: u32) -> Self {
        Self { start: n, end: n }
    }
    pub fn contains(&self, o: &Range) -> bool {
        self.start <= o.start && o.end <= self.end
    }
}

impl std::fmt::Display for Range {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.start == self.end {
            write!(f, "{}", self.start)
        } else {
            write!(f, "{}-{}", self.start, self.end)
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedName {
    /// Texto anterior al número: normalmente, la serie.
    pub title: String,
    /// Texto posterior al número: normalmente, el título del ejemplar.
    pub subtitle: String,
    pub issue: Option<Range>,
    pub volume: Option<Range>,
    pub year: Option<u32>,
    /// Código ISO 639-1.
    pub lang: Option<&'static str>,
    /// Extensión en minúsculas, sin punto. Vacía si no se reconoce.
    pub ext: String,
    /// Posición dentro de un archivo partido (`.part2.rar`, `.7z.002`, `.r00`).
    pub part: Option<u32>,
    /// El nombre dice que es la colección completa.
    pub complete: bool,
    /// Dónde está, si el nombre no basta para saber de qué serie es: «0.cbr».
    pub place: Option<(i64, i64)>,
}

impl ParsedName {
    /// El número por el que se pide el cómic: el ejemplar o, si no hay, el tomo.
    pub fn number(&self) -> Option<Range> {
        self.issue.or(self.volume)
    }

    pub fn title_key(&self) -> String {
        let mut key = key(&self.title);
        if let Some((chat, msg)) = self.place {
            key += &format!("@{chat}_{msg}");
        }
        key
    }

    /// Un nombre que solo dice el número. «1984» y «52» sí son títulos.
    fn is_bare(&self) -> bool {
        let t = self.title.trim();
        let mut words = t.split(|c: char| !c.is_alphabetic());
        self.part.is_none()
            && t.contains(|c: char| c.is_ascii_digit())
            && words.all(|w| matches!(w, "" | "y" | "e" | "a"))
            && !self.subtitle.contains(char::is_alphabetic)
            && !NUMERIC.contains(&t)
            // «1984», y «303 #003».
            && !((t.len() == 4 || self.number().is_some())
                && t.bytes().all(|b| b.is_ascii_digit()))
    }
}

const COMIC: &[&str] = &[
    "cbr", "cbz", "cb7", "cbt", "cba", "pdf", "epub", "mobi", "azw3", "djvu",
];
const ARCHIVE: &[&str] = &["rar", "zip", "7z", "tar", "gz"];
const IMAGE: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp", "heic", "avif"];
const OTHER: &[&str] = &[
    "mp4", "mkv", "avi", "mp3", "flac", "m4a", "ogg", "txt", "doc", "docx", "apk", "exe", "iso",
    "nfo", "srt", "url",
];

/// Formatos de lectura.
pub fn is_comic_ext(ext: &str) -> bool {
    COMIC.contains(&ext)
}

pub fn is_known_ext(ext: &str) -> bool {
    COMIC.contains(&ext) || ARCHIVE.contains(&ext) || is_foreign_ext(ext)
}

/// Lo que se sabe que no es un cómic: una portada suelta, un vídeo, un texto…
pub fn is_foreign_ext(ext: &str) -> bool {
    is_image_ext(ext) || OTHER.contains(&ext)
}

pub fn is_image_ext(ext: &str) -> bool {
    IMAGE.contains(&ext)
}

/// Idioma que nombra una palabra. `strict` admite solo las que no se confunden
/// con palabras corrientes; dentro de corchetes se aceptan también las siglas.
pub fn language(word: &str, strict: bool) -> Option<&'static str> {
    let w = fold(word);
    let lang = match w.as_str() {
        "espanol" | "castellano" | "spanish" | "esp" | "latino" => "es",
        "ingles" | "english" | "eng" => "en",
        "catalan" | "catala" => "ca",
        "frances" | "french" => "fr",
        "italiano" | "italian" => "it",
        "portugues" | "portuguese" => "pt",
        "japones" | "japanese" => "ja",
        "es" | "spa" | "cast" if !strict => "es",
        "en" if !strict => "en",
        "cat" if !strict => "ca",
        "fr" | "fra" if !strict => "fr",
        "it" | "ita" if !strict => "it",
        "pt" | "por" | "br" if !strict => "pt",
        "jp" | "jpn" | "ja" if !strict => "ja",
        _ => return None,
    };
    Some(lang)
}

fn digits(s: &str) -> Option<u32> {
    (!s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// Separa extensión y parte: («Batman», «rar», Some(2)) para «Batman.part2.rar».
pub fn split_extension(name: &str) -> (&str, String, Option<u32>) {
    let Some((stem, last)) = name.rsplit_once('.') else {
        return (name, String::new(), None);
    };
    let ext = fold(last);

    // «x.7z.001», «x.cbr.002»
    if ext.len() == 3
        && let Some(n) = digits(&ext)
        && let Some((inner, e)) = stem.rsplit_once('.')
        && is_known_ext(&fold(e))
    {
        return (inner, fold(e), Some(n));
    }
    // «x.r00», «x.z01»: el volumen principal es «x.rar» o «x.zip».
    if ext.len() == 3
        && let Some(n) = digits(&ext[1..].chars().filter(char::is_ascii).collect::<String>())
    {
        match ext.as_bytes()[0] {
            b'r' => return (stem, "rar".into(), Some(n + 2)),
            b'z' => return (stem, "zip".into(), Some(n)),
            _ => {}
        }
    }
    if !is_known_ext(&ext) {
        return (name, String::new(), None);
    }
    // «x.part02.rar»
    if let Some((inner, p)) = stem.rsplit_once('.')
        && let Some(n) = fold(p).strip_prefix("part").and_then(digits)
    {
        return (inner, ext, Some(n));
    }
    (stem, ext, None)
}

#[derive(Debug, Clone)]
enum Tok {
    Dash,
    /// `padded`: con ceros a la izquierda o parte de un intervalo.
    /// `marked`: precedido de «#», «nº», «capítulo»…
    Num {
        range: Range,
        text: String,
        padded: bool,
        marked: bool,
    },
    Volume(Range),
    Word(String),
}

/// Un año escrito como tal. El límite superior deja fuera «Spider-Man 2099».
fn as_year(text: &str) -> Option<u32> {
    if text.len() != 4 {
        return None;
    }
    digits(text).filter(|y| (1930..=2035).contains(y))
}

fn number_token(s: &str, marked: bool) -> Option<Tok> {
    let padded = s.len() > 1 && s.starts_with('0');
    if let Some((a, b)) = s.split_once(['-', '–']) {
        let (x, y) = (digits(a)?, digits(b)?);
        return (x < y).then(|| Tok::Num {
            range: Range { start: x, end: y },
            text: s.to_owned(),
            padded: true,
            marked,
        });
    }
    let n = digits(s)?;
    // «2099» suelto es más título que número.
    if !marked && !padded && n > 2035 {
        return None;
    }
    Some(Tok::Num {
        range: Range::one(n),
        text: s.to_owned(),
        padded,
        marked,
    })
}

/// «v03», «t1-3», «vol.2», «tomo4».
fn glued_volume(word: &str) -> Option<Range> {
    let w = fold(word);
    let at = w.find(|c: char| c.is_ascii_digit())?;
    let (head, tail) = w.split_at(at);
    if !matches!(head.trim_end_matches('.'), "v" | "t" | "vol" | "tomo") {
        return None;
    }
    match number_token(tail, true)? {
        Tok::Num { range, .. } => Some(range),
        _ => None,
    }
}

fn lex(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    for raw in text.split_whitespace() {
        if raw
            .chars()
            .all(|c| matches!(c, '-' | '–' | '—' | '|' | '~' | ':'))
        {
            out.push(Tok::Dash);
            continue;
        }
        let word = raw.trim_matches(|c: char| {
            matches!(
                c,
                ',' | ';'
                    | ':'
                    | '¡'
                    | '!'
                    | '¿'
                    | '?'
                    | '"'
                    | '«'
                    | '»'
                    | '“'
                    | '”'
                    | '-'
                    | '–'
                    | '—'
            )
        });
        // «5.» al principio de una lista, pero no «B.P.R.D.».
        let word = if word.matches('.').count() == 1 {
            word.trim_end_matches('.')
        } else {
            word
        };
        if word.is_empty() {
            continue;
        }
        let lower = word.to_lowercase();
        if let Some(rest) = ["#", "nº", "n°", "nro.", "nro"]
            .iter()
            .find_map(|p| lower.strip_prefix(p))
        {
            let rest = rest.trim_start_matches(['.', '#']);
            if rest.is_empty() {
                out.push(Tok::Word("nº".into()));
                continue;
            }
            // «#1.5», «#1.MU»: número 1; el resto distingue el ejemplar.
            let (head, tail) = rest.split_once('.').unwrap_or((rest, ""));
            if let Some(t) = number_token(head, true) {
                out.push(t);
                if !tail.is_empty() {
                    out.push(Tok::Word(tail.to_owned()));
                }
                continue;
            }
        }
        if let Some(range) = glued_volume(word) {
            out.push(Tok::Volume(range));
        } else if let Some(t) = number_token(word, false) {
            out.push(t);
        } else if let Some((a, b)) = word.split_once('.')
            && let Some(t @ Tok::Num { .. }) = number_token(a, false)
            && digits(b).is_some()
        {
            out.push(t);
            out.push(Tok::Word(b.to_owned()));
        } else if let Some((a, b)) = split_trailing_digits(word)
            && let Some(t) = number_token(b, false)
        {
            out.push(Tok::Word(a.to_owned()));
            out.push(t);
        } else if let Some((a, b)) = word.rsplit_once('-')
            && a.chars().filter(|c| c.is_alphabetic()).count() >= 3
            && let Some(t) = number_token(b, false)
        {
            out.push(Tok::Word(a.to_owned()));
            out.push(t);
        } else {
            out.push(Tok::Word(word.to_owned()));
        }
    }
    out
}

/// Une «tomo» + 3, «número» + 5, «1 al 12», «01 de 12».
fn combine(toks: Vec<Tok>) -> Vec<Tok> {
    let word = |t: Option<&Tok>| match t {
        Some(Tok::Word(w)) => fold(w.trim_end_matches('.')),
        _ => String::new(),
    };
    let mut out: Vec<Tok> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if let Tok::Num {
            range,
            padded,
            marked,
            text,
        } = &toks[i]
        {
            let next = word(toks.get(i + 1));
            if let Some(Tok::Num {
                range: r2,
                padded: p2,
                text: t2,
                ..
            }) = toks.get(i + 2)
            {
                let dash = matches!(toks.get(i + 1), Some(Tok::Dash));
                let last = i + 3 == toks.len();
                let single = range.start == range.end && r2.start == r2.end;
                let connector = matches!(next.as_str(), "a" | "al" | "to")
                        // «1 y 2»
                        || (matches!(next.as_str(), "y" | "e") && r2.start == range.start + 1)
                        || (dash && last && *padded && *p2)
                        // «001 - 025 Batman»
                        || (dash && i == 0 && !last);
                if single && connector && range.start < r2.start && as_year(t2).is_none() {
                    out.push(Tok::Num {
                        range: Range {
                            start: range.start,
                            end: r2.start,
                        },
                        text: format!("{text}-{t2}"),
                        padded: true,
                        marked: *marked,
                    });
                    i += 3;
                    continue;
                }
                // «01 de 12»: el total no es parte del título.
                if matches!(next.as_str(), "de" | "of") && single && range.start <= r2.start {
                    out.push(Tok::Num {
                        range: *range,
                        text: text.clone(),
                        padded: true,
                        marked: *marked,
                    });
                    i += 3;
                    continue;
                }
            }
        }
        out.push(toks[i].clone());
        i += 1;
    }

    // Segunda pasada: la palabra anterior dice si el número es tomo o ejemplar.
    let mut merged: Vec<Tok> = Vec::new();
    for t in out {
        if let Tok::Num { range, text, .. } = &t {
            match word(merged.last()).as_str() {
                "vol" | "volumen" | "volume" | "tomo" | "tomos" | "tome" | "libro" | "book" => {
                    merged.pop();
                    merged.push(Tok::Volume(*range));
                    continue;
                }
                "no" if matches!(merged.last(), Some(Tok::Word(w)) if w == "nº") => {
                    merged.pop();
                    merged.push(Tok::Num {
                        range: *range,
                        text: text.clone(),
                        padded: true,
                        marked: true,
                    });
                    continue;
                }
                "num" | "nums" | "numero" | "numeros" | "issue" | "issues" | "cap" | "capitulo"
                | "capitulos" | "chapter" | "episodio" => {
                    merged.pop();
                    merged.push(Tok::Num {
                        range: *range,
                        text: text.clone(),
                        padded: true,
                        marked: true,
                    });
                    continue;
                }
                _ => {}
            }
        }
        merged.push(t);
    }
    merged
}

/// Elige qué número es el del ejemplar, si alguno lo es.
fn pick_issue(toks: &[Tok]) -> Option<usize> {
    let mut best: Option<(u8, usize)> = None;
    for (i, t) in toks.iter().enumerate() {
        let Tok::Num {
            padded,
            marked,
            text,
            ..
        } = t
        else {
            continue;
        };
        let last = i + 1 == toks.len();
        let before_dash = matches!(toks.get(i + 1), Some(Tok::Dash));
        // «Thorgal 29 El sacrificio», pero no «Los 4 Fantásticos».
        let after_name = i > 0 && matches!(&toks[i - 1], Tok::Word(w) if !is_stopword(&fold(w)));
        let before_volume = matches!(toks.get(i + 1), Some(Tok::Volume(_)));
        // Un número en cabeza suele ser título («300», «100 Balas»), salvo «01 - Título».
        let rank = if *marked {
            4
        } else if i == 0 && !(toks.len() > 1 && *padded) {
            u8::from(before_dash && text.len() <= 2)
        } else if as_year(text).is_some() {
            0
        } else if *padded {
            3
        } else if before_dash || before_volume {
            2
        } else {
            u8::from(last || after_name)
        };
        if rank > 0 && best.is_none_or(|(r, _)| rank >= r) {
            best = Some((rank, i));
        }
    }
    best.map(|(_, i)| i)
}

/// Reúne palabras en un texto legible, sin guiones sobrantes en los extremos.
fn render(toks: &[Tok]) -> String {
    let start = toks
        .iter()
        .position(|t| !matches!(t, Tok::Dash))
        .unwrap_or(toks.len());
    let end = toks
        .iter()
        .rposition(|t| !matches!(t, Tok::Dash))
        .map_or(start, |i| i + 1);
    let mut out = String::new();
    for t in &toks[start..end] {
        let piece = match t {
            Tok::Dash => "-",
            Tok::Num { text, .. } => text,
            Tok::Word(w) => w,
            Tok::Volume(_) => continue,
        };
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(piece);
    }
    out
}

/// Separa los grupos entre paréntesis, corchetes o llaves del resto.
fn split_brackets(s: &str) -> (String, Vec<String>) {
    let mut body = String::new();
    let mut groups = Vec::new();
    let mut rest = s;
    while let Some(open) = rest.find(['(', '[', '{']) {
        let close = match rest.as_bytes()[open] {
            b'(' => ')',
            b'[' => ']',
            _ => '}',
        };
        let Some(len) = rest[open..].find(close) else {
            break;
        };
        body.push_str(&rest[..open]);
        body.push(' ');
        groups.push(rest[open + 1..open + len].to_owned());
        rest = &rest[open + len + 1..];
    }
    body.push_str(&rest.replace(['(', '[', '{', ')', ']', '}'], " "));
    (body, groups)
}

/// Interpreta un nombre de archivo o el título de un enlace.
pub fn parse(name: &str) -> ParsedName {
    let (stem, ext, part) = split_extension(name.trim());
    let mut p = parse_text(stem);
    p.ext = ext;
    p.part = part;
    p
}

/// Interpreta el nombre de un archivo que está en un mensaje. Dos «0.cbr» no son el
/// mismo cómic.
pub fn parse_at(name: &str, chat: i64, msg: i64) -> ParsedName {
    let mut p = parse(name);
    if p.is_bare() {
        p.place = Some((chat, msg));
        if p.number().is_none() {
            p.issue = digits(p.title.trim()).map(Range::one);
        }
    }
    p
}

/// Quita la firma del canal, «@canal», del principio o del final.
fn unsigned(stem: &str) -> &str {
    let name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let Some((before, after)) = stem.split_once('@') else {
        return stem;
    };
    let rest = after.trim_start_matches(name);
    let bare = if before.trim().is_empty() && rest.starts_with(char::is_whitespace) {
        rest.trim_start_matches([' ', '-'])
    } else if rest.trim().is_empty() {
        before.trim_end_matches([' ', '.', '-', '_'])
    } else {
        stem
    };
    if bare.is_empty() { stem } else { bare }
}

/// La fecha con la que empieza un nombre: «1995_08 Título», «1987 01 - Título».
fn dated(stem: &str) -> Option<(u32, &str)> {
    let year = as_year(stem.get(..4)?)?;
    let month: u32 = digits(stem.get(5..7)?)?;
    let after = stem.get(7..)?;
    let joined = matches!(stem.as_bytes()[4], b'_' | b'-') && after.starts_with([' ', '_', '-']);
    let apart = stem.as_bytes()[4] == b' ' && after.starts_with(" - ");
    let rest = after.trim_start_matches([' ', '_', '-']);
    let named = rest.contains(char::is_alphabetic);
    ((1..=12).contains(&month) && (joined || apart) && named).then_some((year, rest))
}

/// Series cuyo nombre es un número.
const NUMERIC: [&str; 2] = ["300", "52"];

/// Igual que [`parse`], para texto sin extensión.
pub fn parse_text(stem: &str) -> ParsedName {
    let mut p = ParsedName::default();
    let mut stem = unsigned(stem);
    if let Some((year, rest)) = dated(stem) {
        p.year = Some(year);
        stem = rest;
    }
    let mut text = stem.replace(['_', '+'], " ");
    // Corchetes japoneses: «｢00-10｣ Título».
    text = text.replace(['｢', '「', '『', '【', '〔', '［'], "[");
    text = text.replace(['｣', '」', '』', '】', '〕', '］'], "]");
    if !text.trim().contains(' ') && text.contains('.') {
        // «Superman.Red.Son.01»; las siglas («B.P.R.D.») se dejan como están.
        if text.split('.').any(|s| s.chars().count() > 1) {
            text = text.replace('.', " ");
        }
    }
    let (body, groups) = split_brackets(&text);

    let mut bracket_number = None;
    let mut bracket_text = None;
    for g in &groups {
        let words: Vec<&str> = g
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let mut known = false;
        if let Some(y) = words.iter().find_map(|w| as_year(w)) {
            p.year = p.year.or(Some(y));
            known = true;
        }
        // «[ES]» es un idioma; «[por Fulano]» no es portugués.
        let only_codes = words.iter().all(|w| language(w, false).is_some());
        if let Some(l) = words.iter().find_map(|w| language(w, !only_codes)) {
            p.lang = p.lang.or(Some(l));
            known = true;
        }
        if words.iter().any(|w| is_complete(w)) {
            p.complete = true;
            known = true;
        }
        if !known {
            match combine(lex(g)).first() {
                Some(t @ (Tok::Num { .. } | Tok::Volume(_))) => {
                    bracket_number = bracket_number.or(Some(t.clone()));
                }
                _ if bracket_text.is_none() && !g.trim().is_empty() => bracket_text = Some(g),
                _ => {}
            }
        }
    }

    let mut toks = combine(lex(&body));
    let mut position = 0;
    toks.retain(|t| {
        position += 1;
        let Tok::Word(w) = t else { return true };
        if is_complete(w) {
            p.complete = true;
            return false;
        }
        if position > 1
            && let Some(l) = language(w, true)
        {
            p.lang = p.lang.or(Some(l));
            return false;
        }
        true
    });

    let mut issue_at = pick_issue(&toks);
    // «[Batman] 01», pero no «300 [Grupo]».
    if let ([Tok::Num { .. }], Some(_)) = (toks.as_slice(), bracket_text)
        && text.trim_start().starts_with(['(', '[', '{'])
    {
        issue_at = Some(0);
    }
    // «01 Batman 05»: el primero es el puesto en una lista.
    if let Some(at) = issue_at.filter(|at| *at > 1)
        && matches!(&toks[0], Tok::Num { text, .. } if text.starts_with('0') && text != "007")
        && toks[1..at].iter().any(|t| matches!(t, Tok::Word(_)))
    {
        toks.remove(0);
        issue_at = Some(at - 1);
    }
    let volume_at = toks.iter().position(|t| matches!(t, Tok::Volume(_)));
    let marked = matches!(
        issue_at.map(|i| &toks[i]),
        Some(Tok::Num { marked: true, .. })
    );
    if let Some(Tok::Num { range, .. }) = issue_at.map(|i| &toks[i]) {
        p.issue = Some(*range);
    }
    if let Some(Tok::Volume(range)) = volume_at.map(|i| &toks[i]) {
        p.volume = Some(*range);
    }
    let split = issue_at.into_iter().chain(volume_at).min();

    // El año fuera de paréntesis solo se separa si cierra el título.
    let mut year_at = None;
    if p.year.is_none() {
        let end = split.unwrap_or(toks.len());
        year_at = (1..toks.len()).rev().find(|&i| {
            Some(i) != issue_at
                && (i + 1 == end || i > end)
                && matches!(&toks[i], Tok::Num { text, marked: false, .. } if as_year(text).is_some())
        });
        if let Some(Tok::Num { range, .. }) = year_at.map(|i| &toks[i]) {
            p.year = Some(range.start);
        }
    }

    let mut before = Vec::new();
    let mut after = Vec::new();
    for (i, t) in toks.into_iter().enumerate() {
        if Some(i) == issue_at || Some(i) == volume_at || Some(i) == year_at {
            continue;
        }
        if split.is_some_and(|s| i > s) {
            after.push(t)
        } else {
            before.push(t)
        }
    }
    // «Spawn 023 by Fulano»: la firma del escaneador no es título.
    if let Some(i) = after
        .iter()
        .position(|t| matches!(t, Tok::Word(w) if fold(w) == "by"))
    {
        after.truncate(i);
    }

    p.title = render(&before);
    p.subtitle = render(&after);
    // «100 - 125 Batman»: un número no es el título si detrás hay uno.
    let letters = |s: &str| s.contains(char::is_alphabetic);
    if !marked && !letters(&p.title) && letters(&p.subtitle) && !NUMERIC.contains(&&*p.title) {
        p.title.clear();
    }
    if p.title.is_empty() {
        p.title = std::mem::take(&mut p.subtitle);
    }
    if p.title.is_empty() {
        p.title = bracket_text.map_or_else(|| stem.trim().to_owned(), |g| g.trim().to_owned());
    }
    if p.issue.is_none() && p.volume.is_none() {
        match bracket_number {
            Some(Tok::Num { range, .. }) => p.issue = Some(range),
            Some(Tok::Volume(range)) => p.volume = Some(range),
            _ => {}
        }
    }
    p
}

fn is_complete(w: &str) -> bool {
    matches!(
        fold(w).as_str(),
        "completo" | "completa" | "complete" | "completos" | "completas"
    )
}
