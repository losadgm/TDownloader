//! Qué chats parecen dedicados a compartir cómics. Solo cuenta: no hay modelos.

use tdl_core::Message;
use tdl_core::parser::{parse, split_extension};
use tdl_core::text::words;

/// A partir de esta puntuación, un chat se recomienda.
pub const RECOMMENDED: f32 = 0.5;

/// Lo que sugiere el nombre del chat, de 0 a 1.
pub fn by_title(title: &str) -> f32 {
    const STRONG: &[&str] = &[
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
    ];
    const WEAK: &[&str] = &[
        "anime",
        "dc",
        "ebooks",
        "libros",
        "marvel",
        "scans",
        "superheroes",
        "vertigo",
    ];
    let w = words(title);
    if w.iter().any(|w| STRONG.contains(&w.as_str())) {
        0.6
    } else if w.iter().any(|w| WEAK.contains(&w.as_str())) {
        0.3
    } else {
        0.0
    }
}

/// Lo que dicen sus últimos archivos, de 0 a 1.
pub fn by_files(messages: &[Message]) -> f32 {
    let mut total = 0;
    let mut comics = 0.0;
    for name in messages
        .iter()
        .filter_map(|m| m.file.as_ref())
        .map(|f| f.name.as_str())
    {
        total += 1;
        comics += match split_extension(name).1.as_str() {
            "cbr" | "cbz" | "cb7" | "cbt" | "cba" => 1.0,
            // Un PDF o un RAR puede ser cualquier cosa; con número de ejemplar, menos.
            "pdf" | "rar" | "zip" | "7z" | "epub" if parse(name).number().is_some() => 0.5,
            _ => 0.0,
        };
    }
    if total == 0 {
        return 0.0;
    }
    // Con dos o tres archivos no se puede asegurar nada.
    let certainty = (total as f32 / 5.0).min(1.0);
    comics / total as f32 * certainty
}

/// Los archivos mandan; el nombre ayuda.
pub fn score(title: &str, sample: Option<&[Message]>) -> f32 {
    let t = by_title(title);
    match sample {
        None => t,
        Some([]) => t * 0.5,
        Some(m) => (by_files(m) + t * 0.5).min(1.0),
    }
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

    #[test]
    fn separa_comics_de_lo_demas() {
        let comics = files(&[
            "Batman 01.cbr",
            "Batman 02.cbr",
            "Saga 03.cbz",
            "Akira 1.pdf",
            "Hulk 5.cbr",
        ]);
        assert!(score("La cueva", Some(&comics)) >= RECOMMENDED);
        let work = files(&[
            "Factura enero.pdf",
            "Acta.docx",
            "Presupuesto.pdf",
            "foto.jpg",
            "Contrato.pdf",
        ]);
        assert!(score("Trabajo", Some(&work)) < RECOMMENDED);
        assert!(score("Cómics en español", None) >= RECOMMENDED);
        // Un grupo de charla sobre cómics, sin archivos, no sirve para descargar.
        assert!(score("Charla de cómics", Some(&[])) < RECOMMENDED);
        assert!(score("Familia", Some(&files(&["Batman 01.cbr"]))) < RECOMMENDED);
    }
}
