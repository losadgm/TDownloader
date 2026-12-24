//! Pistas: consejos de una línea, de uno en uno y solo cuando vienen a cuento.
//! Cada una desaparece para siempre al hacer lo que propone o al cerrarla.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    Describe,
    Filter,
    Copies,
    Keys,
    Chats,
    Model,
    Card,
}

const ALL: [Hint; 7] = [
    Hint::Describe,
    Hint::Filter,
    Hint::Copies,
    Hint::Keys,
    Hint::Chats,
    Hint::Model,
    Hint::Card,
];

impl Hint {
    pub fn text(self) -> &'static str {
        match self {
            Self::Describe => {
                "Puedes escribir «batman 5», pero también de qué va: «detective gato»."
            }
            Self::Filter => {
                "Pulsa un chat en la barra lateral para ver solo lo suyo. Puedes marcar varios."
            }
            Self::Copies => "El botón «+1» enseña las otras copias del mismo cómic.",
            Self::Card => {
                "Pulsa un cómic para ver su ficha: de qué va, quién lo hizo y sus otros títulos."
            }
            Self::Keys => "Ctrl+F vuelve al buscador. Ctrl y + o − cambian el tamaño del texto.",
            Self::Model => {
                "¿No sale? Un modelo de IA puede deducir el título por el argumento. Se elige en el menú."
            }
            Self::Chats => {
                "¿Falta alguno? En «Todos» están los demás chats, y también puedes seleccionarlos de golpe."
            }
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Describe => "describir",
            Self::Filter => "filtrar",
            Self::Copies => "copias",
            Self::Keys => "teclas",
            Self::Chats => "chats",
            Self::Model => "modelo",
            Self::Card => "ficha",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hints {
    pub on: bool,
    learned: Vec<Hint>,
}

impl Default for Hints {
    fn default() -> Self {
        Self {
            on: true,
            learned: Vec::new(),
        }
    }
}

impl Hints {
    /// La primera de estas que aún hace falta.
    pub fn pick(&self, candidates: &[(Hint, bool)]) -> Option<Hint> {
        candidates
            .iter()
            .find(|(h, fits)| self.on && *fits && !self.learned.contains(h))
            .map(|(h, _)| *h)
    }

    pub fn learn(&mut self, h: Hint) {
        if !self.learned.contains(&h) {
            self.learned.push(h);
        }
    }

    /// Volver a encenderlas las enseña todas otra vez.
    pub fn turn(&mut self, on: bool) {
        self.on = on;
        if on {
            self.learned.clear();
        }
    }

    pub fn learned(&self) -> String {
        let ids: Vec<&str> = self.learned.iter().map(|h| h.id()).collect();
        ids.join(",")
    }

    pub fn set_learned(&mut self, text: &str) {
        let known = |t: &str| ALL.into_iter().find(|h| h.id() == t.trim());
        self.learned = text.split(',').filter_map(known).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn de_una_en_una_y_sin_repetir() {
        let mut h = Hints::default();
        let c = [
            (Hint::Describe, false),
            (Hint::Filter, true),
            (Hint::Keys, true),
        ];
        assert_eq!(h.pick(&c), Some(Hint::Filter));
        h.learn(Hint::Filter);
        h.learn(Hint::Filter);
        assert_eq!(h.pick(&c), Some(Hint::Keys));
        let mut again = Hints::default();
        again.set_learned(&format!("{},desconocida", h.learned()));
        assert_eq!(again, h);
        h.turn(false);
        assert_eq!(h.pick(&c), None);
        h.turn(true);
        assert_eq!(h.pick(&c), Some(Hint::Filter));
    }
}
