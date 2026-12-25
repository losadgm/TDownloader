//! Mira dentro de un cómic sin tenerlo entero: sus primeras páginas y lo que dice de sí
//! mismo. Lo que pone en un nombre lo escribió cualquiera; lo que hay dentro, no.

mod cipher;
mod pdf;
mod rar;
mod seven;
mod zip;

use std::collections::HashMap;
use std::io;

/// Páginas que se sacan: la portada y las siguientes, donde suelen ir los créditos.
pub const PAGES: usize = 3;
/// Lo que se pide cada vez. Es lo que Telegram da de una.
pub const CHUNK: u64 = 512 * 1024;
/// Lo que se llega a leer de un cómic como mucho.
const MOST: u64 = 12 << 20;
/// Lo que puede ocupar una página, ya descomprimida.
const PAGE: usize = 40 << 20;

/// Un archivo del que se puede leer cualquier trozo.
pub trait Bytes {
    fn size(&self) -> u64;
    /// El trozo `n`, de [`CHUNK`] octetos salvo el último.
    fn chunk(&mut self, n: u64) -> io::Result<Vec<u8>>;
}

/// Uno que ya está en el equipo.
impl Bytes for std::fs::File {
    fn size(&self) -> u64 {
        self.metadata().map_or(0, |m| m.len())
    }

    fn chunk(&mut self, n: u64) -> io::Result<Vec<u8>> {
        use io::{Read, Seek};
        self.seek(io::SeekFrom::Start(n * CHUNK))?;
        let mut out = Vec::new();
        self.take(CHUNK).read_to_end(&mut out)?;
        Ok(out)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Inside {
    /// Las primeras páginas, tal como están guardadas. Puede no haber ninguna.
    pub pages: Vec<Vec<u8>>,
    pub label: Option<Label>,
    /// La contraseña que ha hecho falta.
    pub password: Option<String>,
}

/// Lo que un cómic dice de sí mismo en su `ComicInfo.xml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Label {
    pub series: String,
    pub number: Option<u32>,
    pub year: Option<u32>,
    pub publisher: String,
}

#[derive(Debug)]
pub enum Trouble {
    /// De ese archivo no se puede sacar nada: ni ahora ni después.
    Closed,
    /// Tiene contraseña, y no es ninguna de estas.
    Locked(Vec<String>),
    /// Ahora no se ha podido leer.
    Later(io::Error),
}

impl From<io::Error> for Trouble {
    fn from(e: io::Error) -> Self {
        Self::Later(e)
    }
}

type Result<T> = std::result::Result<T, Trouble>;

/// Las contraseñas que se pueden probar. Solo se piden si hacen falta.
pub type Keys<'a> = &'a dyn Fn() -> Vec<String>;

/// Lo leído de un archivo, para no pedir nada dos veces.
struct Window<'a> {
    from: &'a mut dyn Bytes,
    size: u64,
    known: HashMap<u64, Vec<u8>>,
    keys: Keys<'a>,
    tried: Option<Vec<String>>,
    /// La buena, en cuanto se sabe.
    password: Option<String>,
}

impl Window<'_> {
    /// Las contraseñas con las que probar.
    fn candidates(&mut self) -> Vec<String> {
        match &self.password {
            Some(p) => vec![p.clone()],
            None => self.tried.get_or_insert_with(self.keys).clone(),
        }
    }

    /// Ninguna ha valido.
    fn locked(&mut self) -> Trouble {
        Trouble::Locked(self.candidates())
    }

    /// `len` octetos desde `at`, o los que queden.
    fn get(&mut self, at: u64, len: u64) -> Result<Vec<u8>> {
        let end = at.saturating_add(len).min(self.size);
        if at >= end {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity((end - at).min(MOST) as usize);
        for n in at / CHUNK..=(end - 1) / CHUNK {
            if !self.known.contains_key(&n) {
                if (self.known.len() as u64 + 1) * CHUNK > MOST {
                    return Err(Trouble::Closed);
                }
                let got = self.from.chunk(n)?;
                self.known.insert(n, got);
            }
            let (chunk, start) = (&self.known[&n], n * CHUNK);
            let from = at.saturating_sub(start) as usize;
            let to = ((end - start) as usize).min(chunk.len());
            out.extend_from_slice(chunk.get(from..to).ok_or(Trouble::Closed)?);
        }
        Ok(out)
    }
}

/// Qué es lo dicen sus primeros octetos: muchos «cbr» son zip.
pub fn look(from: &mut dyn Bytes, keys: Keys) -> Result<Inside> {
    let mut w = Window {
        size: from.size(),
        from,
        known: HashMap::new(),
        keys,
        tried: None,
        password: None,
    };
    let head = w.get(0, 1024)?;
    let mut inside = if head.starts_with(b"PK\x03\x04") {
        zip::look(&mut w)
    } else if head.starts_with(b"Rar!\x1a\x07") {
        rar::look(&mut w)
    } else if head.starts_with(seven::MAGIC) {
        seven::look(&mut w)
    } else if find(&head, b"%PDF-", 0).is_some() {
        pdf::look(&mut w)
    } else {
        Err(Trouble::Closed)
    }?;
    if inside == Inside::default() {
        return Err(Trouble::Closed);
    }
    inside.password = w.password;
    Ok(inside)
}

fn find(all: &[u8], what: &[u8], from: usize) -> Option<usize> {
    let rest = all.get(from..)?;
    rest.windows(what.len())
        .position(|w| w == what)
        .map(|i| from + i)
}

/// Lo que hay en un archivo comprimido, separado en páginas y etiqueta.
#[derive(PartialEq)]
enum What {
    Page,
    Label,
    Nothing,
}

fn what(name: &str) -> What {
    let name = name.replace('\\', "/").to_lowercase();
    let file = name.rsplit('/').next().unwrap_or_default();
    if file == "comicinfo.xml" {
        return What::Label;
    }
    let ext = file.rsplit_once('.').map_or("", |(_, e)| e);
    let page = matches!(ext, "jpg" | "jpeg" | "png" | "webp" | "jpe" | "jfif");
    // «._01.jpg» lo deja macOS y no es una imagen.
    if page && !file.starts_with('.') && !name.contains("__macosx") {
        What::Page
    } else {
        What::Nothing
    }
}

/// Orden en el que se leen: el 2 antes que el 10, y la que se llama portada, primero.
fn order(name: &str) -> (bool, Vec<(u64, String)>) {
    let name = tdl_core::text::fold(&name.replace('\\', "/"));
    let file = name.rsplit('/').next().unwrap_or_default();
    let cover = ["cover", "portada", "front"];
    let cover = cover.iter().any(|c| file.starts_with(c));
    let mut parts = vec![(0_u64, String::new())];
    let mut digits = false;
    for c in name.chars() {
        if let Some(d) = c.to_digit(10) {
            if !digits {
                parts.push((0, String::new()));
            }
            let last = &mut parts.last_mut().expect("siempre hay uno").0;
            *last = last.saturating_mul(10).saturating_add(d.into());
        } else {
            parts.last_mut().expect("siempre hay uno").1.push(c);
        }
        digits = c.is_ascii_digit();
    }
    (!cover, parts)
}

/// Lee una etiqueta de [ComicInfo](https://anansi-project.github.io/docs/comicinfo/intro).
fn label(xml: &[u8]) -> Option<Label> {
    let xml = String::from_utf8_lossy(xml);
    let field = |name: &str| {
        let (_, rest) = xml.split_once(&format!("<{name}>"))?;
        let (text, _) = rest.split_once("</")?;
        let text = crate::pages::plain(text);
        (!text.is_empty()).then_some(text)
    };
    let series = field("Series")?;
    let number = |name| field(name)?.trim().parse().ok();
    Some(Label {
        series,
        number: number("Number"),
        year: number("Year").filter(|y| (1800..2200).contains(y)),
        publisher: field("Publisher").unwrap_or_default(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Sin contraseñas.
    pub fn look(from: &mut dyn Bytes) -> Result<Inside> {
        super::look(from, &Vec::new)
    }

    /// Con dos, y la segunda es la buena.
    pub fn with_key(from: &mut dyn Bytes, key: &str) -> Result<Inside> {
        super::look(from, &|| vec!["otra".into(), key.into()])
    }

    /// Un archivo que apunta lo que se le pide.
    pub struct Spy {
        pub bytes: Vec<u8>,
        pub asked: Vec<u64>,
        pub down: bool,
    }

    impl Bytes for Spy {
        fn size(&self) -> u64 {
            self.bytes.len() as u64
        }
        fn chunk(&mut self, n: u64) -> io::Result<Vec<u8>> {
            if self.down {
                return Err(io::Error::other("sin red"));
            }
            self.asked.push(n);
            let from = (n * CHUNK) as usize;
            let to = (from + CHUNK as usize).min(self.bytes.len());
            Ok(self.bytes[from..to].to_vec())
        }
    }

    pub fn spy(bytes: Vec<u8>) -> Spy {
        Spy {
            bytes,
            asked: Vec::new(),
            down: false,
        }
    }

    /// Una página de mentira de `side` puntos de lado, con ruido detrás para que ocupe
    /// `size`, como una de verdad.
    pub fn page(seed: u32, side: u32, size: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new(&mut out);
        let image = image::RgbImage::from_pixel(side, side, image::Rgb([seed as u8; 3]));
        image.write_with_encoder(encoder).unwrap();
        let mut n = seed.wrapping_mul(2_654_435_761) | 1;
        while out.len() < size {
            n ^= n << 13;
            n ^= n >> 17;
            n ^= n << 5;
            out.extend(n.to_le_bytes());
        }
        out
    }

    #[test]
    fn el_orden_de_las_paginas() {
        let mut all = [
            "b/10.jpg",
            "b/2.jpg",
            "b/portada.jpg",
            "a/1.jpg",
            "b/02b.jpg",
        ];
        all.sort_by_key(|n| order(n));
        assert_eq!(
            all,
            [
                "b/portada.jpg",
                "a/1.jpg",
                "b/2.jpg",
                "b/02b.jpg",
                "b/10.jpg"
            ]
        );
        assert!(what("__MACOSX/._1.jpg") == What::Nothing);
        assert!(what("x\\ComicInfo.xml") == What::Label);
        assert!(what("créditos.txt") == What::Nothing);
    }

    #[test]
    fn la_etiqueta() {
        let xml = "<?xml version=\"1.0\"?><ComicInfo><Title>El nombre</Title>\
                   <Series>Tom &amp; Jerry</Series><Number>12</Number><Year>1974</Year>\
                   <Publisher>Novaro</Publisher></ComicInfo>";
        let l = label(xml.as_bytes()).unwrap();
        assert_eq!(
            (l.series.as_str(), l.number, l.year),
            ("Tom & Jerry", Some(12), Some(1974))
        );
        assert_eq!(l.publisher, "Novaro");
        assert_eq!(label(b"<ComicInfo><Series></Series></ComicInfo>"), None);
    }

    /// Hechos con 7-Zip e Info-ZIP: `tests/candado`.
    #[test]
    fn con_contrasena() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/candado");
        let mut seen = 0;
        for f in std::fs::read_dir(folder).unwrap() {
            let path = f.unwrap().path();
            let bytes = std::fs::read(&path).unwrap();
            let inside = with_key(&mut spy(bytes.clone()), "clave").unwrap();
            assert_eq!(inside.pages.len(), 3, "{path:?}");
            let second = String::from_utf8(inside.pages[1].clone()).unwrap();
            assert!(second.starts_with("página 2 página 2"), "{path:?}");
            assert_eq!(inside.label.unwrap().number, Some(3), "{path:?}");
            assert_eq!(inside.password.as_deref(), Some("clave"));
            match with_key(&mut spy(bytes.clone()), "mala") {
                Err(Trouble::Locked(tried)) => assert_eq!(tried, ["otra", "mala"]),
                other => panic!("{path:?}: {other:?}"),
            }
            assert!(matches!(look(&mut spy(bytes)), Err(Trouble::Locked(_))));
            seen += 1;
        }
        assert_eq!(seen, 6);
    }

    #[test]
    fn lo_que_no_se_puede_abrir() {
        assert!(matches!(
            look(&mut spy(b"7z\xbc\xaf\x27\x1c".to_vec())),
            Err(Trouble::Closed)
        ));
        assert!(matches!(look(&mut spy(Vec::new())), Err(Trouble::Closed)));
        let mut down = spy(b"PK\x03\x04".to_vec());
        down.down = true;
        assert!(matches!(look(&mut down), Err(Trouble::Later(_))));
    }
}
