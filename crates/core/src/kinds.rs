//! Tipos de archivo, según su extensión.

use crate::parser::split_extension;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Cómics y libros. También lo que no se sabe qué es: suele ser un enlace.
    Comic,
    Archive,
    Image,
    Video,
    Audio,
    Document,
    Other,
}

const EXTENSIONS: [(Kind, &[&str]); 7] = [
    (
        Kind::Comic,
        &[
            "cbr", "cbz", "cb7", "cbt", "cba", "pdf", "epub", "mobi", "azw", "azw3", "fb2", "djvu",
        ],
    ),
    (Kind::Archive, &["rar", "zip", "7z", "tar", "gz"]),
    (
        Kind::Image,
        &[
            "jpg", "jpeg", "png", "webp", "gif", "bmp", "heic", "avif", "tif", "tiff", "svg",
        ],
    ),
    (
        Kind::Video,
        &[
            "mp4", "mkv", "avi", "mov", "wmv", "webm", "m4v", "mpg", "mpeg", "flv", "3gp", "m2ts",
            "vob",
        ],
    ),
    (
        Kind::Audio,
        &[
            "mp3", "flac", "m4a", "m4b", "ogg", "oga", "opus", "wav", "aac", "wma", "ape", "aiff",
        ],
    ),
    (
        Kind::Document,
        &[
            "txt", "doc", "docx", "odt", "rtf", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp",
            "nfo", "srt", "html",
        ],
    ),
    (
        Kind::Other,
        &["apk", "exe", "msi", "iso", "img", "bin", "url", "torrent"],
    ),
];

impl Kind {
    pub const ALL: [Self; 7] = [
        Self::Comic,
        Self::Archive,
        Self::Image,
        Self::Video,
        Self::Audio,
        Self::Document,
        Self::Other,
    ];

    /// El de una extensión en minúsculas, si se conoce.
    pub fn of_ext(ext: &str) -> Option<Self> {
        let known = EXTENSIONS.iter().find(|(_, all)| all.contains(&ext));
        known.map(|(kind, _)| *kind)
    }

    pub fn of(name: &str) -> Self {
        Self::and_ext(name).0
    }

    /// El tipo y la extensión, que queda vacía si no la tiene.
    pub fn and_ext(name: &str) -> (Self, String) {
        let ext = split_extension(name).1;
        if let Some(known) = Self::of_ext(&ext) {
            return (known, ext);
        }
        // «plano.dwg» tiene una extensión, y «Batman Vol. 2» o «Sr. Miedo», no.
        let end = name.rsplit_once('.').map_or("", |(_, end)| end);
        let looks = (2..=5).contains(&end.len())
            && end.starts_with(|c: char| c.is_ascii_lowercase())
            && end
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if looks {
            (Self::Other, end.to_owned())
        } else {
            (Self::Comic, String::new())
        }
    }

    /// Puede ser un cómic: se busca por serie y número, y se junta con sus copias.
    pub fn is_comic(self) -> bool {
        matches!(self, Self::Comic | Self::Archive)
    }
}

/// Un conjunto de tipos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kinds(u8);

impl Default for Kinds {
    fn default() -> Self {
        [Kind::Comic, Kind::Archive].into_iter().collect()
    }
}

impl FromIterator<Kind> for Kinds {
    fn from_iter<I: IntoIterator<Item = Kind>>(all: I) -> Self {
        Self(all.into_iter().fold(0, |set, k| set | 1 << k as u8))
    }
}

impl Kinds {
    pub fn all() -> Self {
        Kind::ALL.into_iter().collect()
    }

    pub fn has(self, k: Kind) -> bool {
        self.0 & (1 << k as u8) != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = Kind> {
        Kind::ALL.into_iter().filter(move |k| self.has(*k))
    }

    pub fn toggled(self, k: Kind) -> Self {
        Self(self.0 ^ (1 << k as u8))
    }

    pub fn and(self, o: Self) -> Self {
        Self(self.0 | o.0)
    }

    /// Para guardarlo.
    pub fn bits(self) -> u8 {
        self.0
    }

    pub fn from_bits(bits: u8) -> Self {
        Self(bits & Self::all().0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cada_uno_en_lo_suyo() {
        for (name, kind) in [
            ("Batman 01.cbr", Kind::Comic),
            ("Batman 01", Kind::Comic),
            ("Batman Vol. 2", Kind::Comic),
            ("Batman Vol.II", Kind::Comic),
            ("Akira.part2.rar", Kind::Archive),
            ("Portada.JPG", Kind::Image),
            ("Peli.mkv.001", Kind::Video),
            ("Disco 01.mp3", Kind::Audio),
            ("Acta.docx", Kind::Document),
            ("plano.dwg", Kind::Other),
        ] {
            assert_eq!(Kind::of(name), kind, "{name}");
        }
        assert_eq!(Kind::and_ext("Akira.part2.rar").1, "rar");
        assert_eq!(Kind::and_ext("plano.dwg").1, "dwg");
        assert_eq!(Kind::and_ext("Batman Vol. 2").1, "");
    }

    #[test]
    fn conjuntos() {
        let k = Kinds::default().toggled(Kind::Video);
        assert!(k.has(Kind::Comic) && k.has(Kind::Video) && !k.has(Kind::Image));
        assert_eq!(Kinds::from_bits(k.bits()), k);
        assert_eq!(k.toggled(Kind::Video), Kinds::default());
        assert_eq!(k.iter().count(), 3);
    }
}
