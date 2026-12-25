//! Qué chats parecen dedicados a compartir algo. Solo cuenta: no hay modelos.

use tdl_core::parser::{parse, split_extension};
use tdl_core::text::words;
use tdl_core::{Kind, Message};

use crate::api::{Counts, Shelf};

/// A partir de esta puntuación, un chat se recomienda.
pub const RECOMMENDED: f32 = 0.5;

/// Lo que se busca en los chats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Taste {
    #[default]
    Comics,
    Books,
    Videos,
    Music,
    Any,
}

impl Taste {
    pub const ALL: [Self; 5] = [
        Self::Comics,
        Self::Books,
        Self::Videos,
        Self::Music,
        Self::Any,
    ];

    /// Palabras de un nombre que lo dicen casi todo, y otras que solo lo sugieren.
    fn hints(self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            Self::Comics => (
                &[
                    "bd",
                    "cbr",
                    "cbz",
                    "comic",
                    "comics",
                    "comiquero",
                    "comiqueros",
                    "historieta",
                    "historietas",
                    "manga",
                    "mangas",
                    "tebeo",
                    "tebeos",
                    "vineta",
                    "vinetas",
                ],
                &[
                    "anime",
                    "dc",
                    "ebooks",
                    "libros",
                    "marvel",
                    "scans",
                    "superheroes",
                    "vertigo",
                ],
            ),
            Self::Books => (
                &[
                    "biblioteca",
                    "book",
                    "books",
                    "ebook",
                    "ebooks",
                    "epub",
                    "epubs",
                    "libro",
                    "libros",
                    "novela",
                    "novelas",
                ],
                &["lectura", "lecturas", "lectores", "literatura", "pdf"],
            ),
            Self::Videos => (
                &[
                    "cine",
                    "documentales",
                    "movies",
                    "peliculas",
                    "pelis",
                    "series",
                    "video",
                    "videos",
                ],
                &["anime", "film", "films", "movie", "pelicula", "serie", "tv"],
            ),
            Self::Music => (
                &[
                    "albumes",
                    "audiolibros",
                    "canciones",
                    "discografia",
                    "discografias",
                    "flac",
                    "mp3",
                    "music",
                    "musica",
                    "podcast",
                    "podcasts",
                ],
                &["audio", "disco", "discos", "jazz", "radio", "rock"],
            ),
            Self::Any => (&[], &[]),
        }
    }

    /// Entre qué archivos de Telegram hay que buscarlo.
    pub fn shelves(self) -> &'static [Shelf] {
        match self {
            Self::Comics | Self::Books => &[Shelf::Documents],
            Self::Videos => &[Shelf::Videos, Shelf::Documents],
            Self::Music => &[Shelf::Music, Shelf::Documents],
            Self::Any => &[Shelf::Documents, Shelf::Videos, Shelf::Music],
        }
    }

    /// Si un archivo es de lo que se busca. Lo que Telegram guarda como vídeo o como
    /// música lo es, se llame como se llame.
    pub fn takes(self, shelf: Shelf, name: &str) -> bool {
        let (kind, ext) = Kind::and_ext(name);
        match self {
            Self::Comics => kind.is_comic() && !is_book(&ext),
            Self::Books => is_book(&ext) || ext == "pdf",
            Self::Videos => shelf == Shelf::Videos || kind == Kind::Video,
            Self::Music => shelf == Shelf::Music || kind == Kind::Audio,
            Self::Any => true,
        }
    }

    /// El tipo de archivo que hay que ver para encontrarlo después.
    pub fn kind(self) -> Option<Kind> {
        match self {
            Self::Comics | Self::Books => Some(Kind::Comic),
            Self::Videos => Some(Kind::Video),
            Self::Music => Some(Kind::Audio),
            Self::Any => None,
        }
    }

    /// Lo que sugiere el nombre del chat, de 0 a 1.
    fn by_title(self, title: &[String]) -> f32 {
        let (strong, weak) = self.hints();
        let any = |of: &[&str]| title.iter().any(|w| of.contains(&w.as_str()));
        match () {
            () if any(strong) => 0.6,
            () if any(weak) => 0.3,
            () => 0.0,
        }
    }
}

fn is_book(ext: &str) -> bool {
    matches!(ext, "epub" | "mobi" | "azw" | "azw3" | "fb2" | "djvu")
}

/// Lo que vale un chat para cada gusto, de 0 a 1 y en el orden de [`Taste::ALL`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Scores(pub [f32; Taste::ALL.len()]);

impl Scores {
    pub fn of(self, t: Taste) -> f32 {
        self.0[t as usize]
    }

    /// Los archivos mandan; el nombre ayuda. `seen` son sus cuentas y sus últimos archivos.
    pub fn new(title: &str, seen: Option<(&Counts, &[Message])>) -> Self {
        let title = words(title);
        let mut all = Taste::ALL.map(|t| {
            let named = t.by_title(&title);
            match seen {
                None => named,
                Some((c, _)) if c.all() == 0 => named * 0.5,
                Some((c, sample)) => (by_files(t, c, sample) + named * 0.5).min(1.0),
            }
        });
        // El que vale para algo vale para todo.
        all[Taste::Any as usize] = all.iter().copied().fold(0.0, f32::max);
        Self(all)
    }
}

/// Con pocos archivos no se puede asegurar nada.
fn certainty(n: f32, enough: f32) -> f32 {
    (n / enough).min(1.0)
}

/// Lo que dicen sus archivos, de 0 a 1.
fn by_files(t: Taste, c: &Counts, sample: &[Message]) -> f32 {
    let names = || {
        sample
            .iter()
            .filter_map(|m| m.file.as_ref())
            .map(|f| f.name.as_str())
    };
    let total = names().count() as f32;
    // Qué parte de los documentos lo es, según los últimos.
    let part = |weight: &dyn Fn(&str) -> f32| match total {
        0.0 => 0.0,
        _ => names().map(weight).sum::<f32>() / total,
    };
    // Los que Telegram ya cuenta aparte, y los que van como un documento más.
    let counted = |apart: u64, kind: Kind| {
        let is = |n: &str| f32::from(u8::from(Kind::of(n) == kind));
        let of = apart as f32 + c.documents as f32 * part(&is);
        // En un canal de películas cada una suele llevar su cartel; en un grupo de
        // amigos hay muchas más fotos que vídeos.
        let all = c.all() as f32 + c.photos as f32 / 2.0;
        of / all * certainty(of, 10.0)
    };
    match t {
        Taste::Comics => part(&comic) * certainty(total, 5.0),
        Taste::Books => part(&book) * certainty(total, 5.0),
        Taste::Videos => counted(c.videos, Kind::Video),
        Taste::Music => counted(c.music, Kind::Audio),
        Taste::Any => certainty(c.all() as f32, 10.0),
    }
}

fn comic(name: &str) -> f32 {
    match split_extension(name).1.as_str() {
        "cbr" | "cbz" | "cb7" | "cbt" | "cba" => 1.0,
        // Un PDF o un RAR puede ser cualquier cosa; con número de ejemplar, menos.
        "pdf" | "rar" | "zip" | "7z" | "epub" if parse(name).number().is_some() => 0.5,
        _ => 0.0,
    }
}

fn book(name: &str) -> f32 {
    match split_extension(name).1.as_str() {
        ext if is_book(ext) => 1.0,
        // Facturas y apuntes también son PDF: por sí solos no bastan.
        "pdf" if parse(name).number().is_none() => 0.4,
        _ => 0.0,
    }
}

/// Las palabras que se piden: «batman -anime» quiere una y no quiere la otra.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    /// Lo que se le pregunta a Telegram, tal como se ha escrito.
    pub text: String,
    want: Vec<String>,
    /// Cada cosa que no se quiere: sobra lo que tenga todas sus palabras.
    not: Vec<Vec<String>>,
}

impl Query {
    pub fn parse(s: &str) -> Self {
        let mut q = Self::default();
        let mut minus = false;
        for part in s.split_whitespace() {
            let bare = part.trim_start_matches(['-', '−', '–']);
            minus |= bare.len() < part.len();
            let found = words(bare);
            if found.is_empty() {
                // Un guion suelto quita lo que venga detrás.
                continue;
            }
            if minus {
                q.not.push(found);
            } else {
                q.want.extend(found);
                q.text = format!("{} {bare}", q.text).trim_start().to_owned();
            }
            minus = false;
        }
        q
    }

    /// No pide nada, aunque puede que quite algo.
    pub fn is_open(&self) -> bool {
        self.want.is_empty()
    }

    /// Tiene algo de lo que no se quiere.
    pub fn rejects(&self, text: &str) -> bool {
        if self.not.is_empty() {
            return false;
        }
        let there = words(text);
        self.not.iter().any(|n| has_all(&there, n))
    }

    /// Lo tiene todo.
    pub fn matches(&self, text: &str) -> bool {
        has_all(&words(text), &self.want)
    }
}

/// «comic» vale para «cómics».
fn has_all(there: &[String], asked: &[String]) -> bool {
    let has = |a: &String| there.iter().any(|w| w.starts_with(a.as_str()));
    asked.iter().all(has)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tdl_core::FileInfo;

    fn files(names: &[&str]) -> Vec<Message> {
        let file = |n: &&str| {
            Some(FileInfo {
                name: n.to_string(),
                size: 1,
            })
        };
        names
            .iter()
            .map(|n| Message {
                file: file(n),
                ..Default::default()
            })
            .collect()
    }

    /// Para qué se recomienda un chat con estos documentos.
    fn good(title: &str, counts: Counts, names: &[&str]) -> Vec<Taste> {
        let documents = counts.documents.max(names.len() as u64);
        let counts = Counts {
            documents,
            ..counts
        };
        let s = Scores::new(title, Some((&counts, &files(names))));
        let good = |t: &Taste| s.of(*t) >= RECOMMENDED;
        Taste::ALL.into_iter().filter(good).collect()
    }

    #[test]
    fn separa_comics_de_lo_demas() {
        let none = Counts::default();
        let comics = [
            "Batman 01.cbr",
            "Batman 02.cbr",
            "Saga 03.cbz",
            "Akira 1.pdf",
            "Hulk 5.cbr",
        ];
        assert_eq!(
            good("La cueva", none, &comics),
            [Taste::Comics, Taste::Any],
            "por sus archivos"
        );
        let work = [
            "Factura enero.pdf",
            "Acta.docx",
            "Presupuesto.pdf",
            "foto.jpg",
            "Contrato.pdf",
        ];
        assert_eq!(good("Trabajo", none, &work), [Taste::Any]);
        assert!(Scores::new("Cómics en español", None).of(Taste::Comics) >= RECOMMENDED);
        // Un grupo de charla sobre cómics, sin archivos, no sirve para descargar.
        assert_eq!(good("Charla de cómics", none, &[]), []);
        assert_eq!(good("Familia", none, &["Batman 01.cbr"]), []);
    }

    #[test]
    fn cada_gusto_lo_suyo() {
        let of = |videos, music, photos| Counts {
            videos,
            music,
            photos,
            documents: 0,
        };
        let books = ["Dune.epub", "Emma.epub", "Ficciones.mobi", "Rayuela.pdf"];
        assert_eq!(
            good("Letras", of(0, 0, 0), &books),
            [Taste::Books, Taste::Any]
        );
        let v = [Taste::Videos, Taste::Any];
        assert_eq!(good("Sesión doble", of(300, 0, 300), &[]), v);
        assert_eq!(good("Mis pelis", of(9, 0, 9), &[]), v);
        // Películas subidas como archivos sueltos.
        let films = ["Alien.mkv", "Tron.avi"];
        let many = Counts {
            documents: 80,
            ..of(0, 0, 0)
        };
        assert_eq!(good("Sesión doble", many, &films), v);
        assert_eq!(
            good("Vinilos", of(0, 40, 3), &[]),
            [Taste::Music, Taste::Any]
        );
        // Un grupo de amigos: vídeos hay, pero entre muchas más fotos.
        assert_eq!(good("La pandilla", of(60, 0, 400), &[]), [Taste::Any]);
    }

    #[test]
    fn palabras_que_se_quieren_y_que_no() {
        let q = Query::parse("  Batman  -anime -one-piece ");
        assert_eq!(q.text, "Batman");
        assert!(!q.is_open() && q.matches("Los cómics de BATMAN"));
        assert!(q.rejects("Animes y más") && q.rejects("One Piece 03.cbz"));
        assert!(!q.rejects("Una pieza") && !q.rejects("One Punch"));
        let only = Query::parse("- manga");
        assert!(only.is_open() && only.rejects("Mangas") && only.text.is_empty());
        let two = Query::parse("spider-man azul");
        assert_eq!(two.text, "spider-man azul");
        assert!(two.matches("Spider-Man: Azul") && !two.matches("Spider-Man"));
        assert_eq!(Query::parse(" - "), Query::default());
    }

    #[test]
    fn que_archivos_cuentan() {
        let d = Shelf::Documents;
        assert!(Taste::Comics.takes(d, "Batman 1.cbr") && Taste::Comics.takes(d, "Batman.rar"));
        assert!(!Taste::Comics.takes(d, "Dune.epub") && Taste::Books.takes(d, "Dune.epub"));
        assert!(Taste::Videos.takes(d, "Alien.mkv") && !Taste::Videos.takes(d, "Alien.pdf"));
        assert!(Taste::Videos.takes(Shelf::Videos, "sin nombre"));
        assert!(Taste::Any.takes(d, "Acta.docx"));
    }
}
