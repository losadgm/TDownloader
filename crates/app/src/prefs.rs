//! Disposición de la ventana entre sesiones. Va en un archivo suelto porque
//! hace falta antes de dibujar nada, y la base de datos se abre después.

use std::path::Path;

use tdl_core::Kinds;
use tdl_telegram::Taste;

use crate::hints::Hints;
use crate::theme::Look;

pub const MIN_WIDTH: f32 = 640.0;
pub const MIN_HEIGHT: f32 = 400.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    pub width: f32,
    pub height: f32,
    pub zoom: f32,
    pub sidebar_open: bool,
    pub side_width: f32,
    pub panel_open: bool,
    pub panel_width: f32,
    pub hints: Hints,
    /// Completar las fichas preguntando a internet.
    pub cards: bool,
    /// Tipos de archivo que se enseñan.
    pub kinds: Kinds,
    /// Extensiones que no se enseñan, aunque su tipo sí.
    pub without: Vec<String>,
    pub look: Look,
    /// De qué se recomiendan chats.
    pub taste: Taste,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            width: 1180.0,
            height: 720.0,
            zoom: 1.0,
            sidebar_open: true,
            side_width: 236.0,
            panel_open: true,
            panel_width: 390.0,
            hints: Hints::default(),
            cards: true,
            kinds: Kinds::default(),
            without: Vec::new(),
            look: Look::default(),
            taste: Taste::default(),
        }
    }
}

const TASTES: [&str; Taste::ALL.len()] = ["comics", "libros", "videos", "musica", "todo"];

impl Prefs {
    /// Lo que falte o no se entienda se queda con su valor inicial.
    pub fn load(path: &Path) -> Self {
        Self::parse(&std::fs::read_to_string(path).unwrap_or_default())
    }

    fn parse(text: &str) -> Self {
        let mut p = Self::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let value = value.trim();
            let number = |to: &mut f32, min: f32, max: f32| {
                if let Some(v) = value.parse().ok().filter(|v: &f32| v.is_finite()) {
                    *to = v.clamp(min, max);
                }
            };
            match key.trim() {
                "ancho" => number(&mut p.width, MIN_WIDTH, 16_000.0),
                "alto" => number(&mut p.height, MIN_HEIGHT, 16_000.0),
                "zoom" => number(&mut p.zoom, 0.7, 2.4),
                "barra_ancho" => number(&mut p.side_width, 190.0, 400.0),
                "panel_ancho" => number(&mut p.panel_width, 300.0, 16_000.0),
                "barra_abierta" => p.sidebar_open = value != "no",
                "panel_abierto" => p.panel_open = value != "no",
                "fichas" => p.cards = value != "no",
                "tipos" => {
                    let kinds = value.parse().map(Kinds::from_bits).unwrap_or_default();
                    p.kinds = if kinds.is_empty() { p.kinds } else { kinds };
                }
                "sin_extensiones" => {
                    let all = value.split(',').map(str::trim).filter(|e| !e.is_empty());
                    p.without = all.map(|e| e.trim_matches('-').to_owned()).collect();
                }
                "apariencia" => {
                    p.look = match value {
                        "clara" => Look::Light,
                        "oscura" => Look::Dark,
                        _ => Look::System,
                    }
                }
                "recomendar" => {
                    let i = TASTES.iter().position(|t| *t == value);
                    p.taste = i.map_or(p.taste, |i| Taste::ALL[i]);
                }
                "pistas" => p.hints.on = value != "no",
                "pistas_vistas" => p.hints.set_learned(value),
                _ => {}
            }
        }
        p
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let part = path.with_extension("part");
        std::fs::write(&part, self.text())?;
        std::fs::rename(part, path)
    }

    fn text(&self) -> String {
        let yes = |b| if b { "sí" } else { "no" };
        format!(
            "ancho = {}\nalto = {}\nzoom = {}\nbarra_abierta = {}\nbarra_ancho = {}\npanel_abierto = {}\npanel_ancho = {}\nfichas = {}\ntipos = {}\nsin_extensiones = {}\napariencia = {}\nrecomendar = {}\npistas = {}\npistas_vistas = {}\n",
            self.width.round(),
            self.height.round(),
            self.zoom,
            yes(self.sidebar_open),
            self.side_width.round(),
            yes(self.panel_open),
            self.panel_width.round(),
            yes(self.cards),
            self.kinds.bits(),
            // La que no es ninguna se apunta como «-».
            self.without
                .iter()
                .map(|e| if e.is_empty() { "-" } else { e })
                .collect::<Vec<_>>()
                .join(","),
            match self.look {
                Look::System => "sistema",
                Look::Light => "clara",
                Look::Dark => "oscura",
            },
            TASTES[self.taste as usize],
            yes(self.hints.on),
            self.hints.learned(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ida_y_vuelta() {
        let mut hints = Hints::default();
        hints.learn(crate::hints::Hint::Copies);
        hints.on = false;
        let p = Prefs {
            hints,
            cards: false,
            kinds: Kinds::all(),
            without: vec![String::new(), "pdf".into()],
            look: Look::Light,
            taste: Taste::Music,
            width: 900.0,
            zoom: 1.25,
            sidebar_open: false,
            panel_width: 512.0,
            ..Prefs::default()
        };
        assert_eq!(Prefs::parse(&p.text()), p);
    }

    #[test]
    fn un_archivo_roto_no_estorba() {
        let p = Prefs::parse("ancho = NaN\nalto=3\nzoom = mucho\nsin igual\npanel_ancho = 9e99\n");
        assert_eq!(p.width, 1180.0);
        assert_eq!(p.height, MIN_HEIGHT);
        assert_eq!(p.zoom, 1.0);
        assert!(p.panel_width <= 16_000.0);
    }
}
