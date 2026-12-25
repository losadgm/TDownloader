//! Lo que se lleva gastado este mes en el modelo de IA, y el tope que no se pasa.
//!
//! Antes de preguntar se aparta lo que podría costar como mucho, y al responder se
//! cambia por lo que ha costado: así no se pasa del límite aunque haya dos preguntas
//! a la vez o se cierre la aplicación a medias.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Dólares al mes mientras no se elija otra cosa.
pub const LIMIT: f64 = 0.5;
/// El mayor que se puede poner: por encima será un error al escribirlo.
const MOST: f64 = 1000.0;
/// Con menos que esto un modelo que razona no llega a contestar.
const SHORTEST: u32 = 400;

/// Dólares por millón de fichas (tokens).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub input: f64,
    pub output: f64,
}

impl Price {
    pub fn cost(self, input: u64, output: u64) -> f64 {
        (input as f64 * self.input + output as f64 * self.output) / 1e6
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Month {
    /// «2026-12».
    month: String,
    dollars: f64,
}

#[derive(Debug)]
pub struct Meter {
    path: PathBuf,
    now: Mutex<(Month, f64)>,
}

/// Lo apartado para una pregunta.
#[derive(Debug, PartialEq)]
pub struct Hold {
    pub dollars: f64,
    /// Lo más larga que puede ser la respuesta, en fichas.
    pub longest: u32,
}

/// El mes de un momento, en hora universal.
fn month(seconds: u64) -> String {
    // Días civiles desde 1970, con el año empezando en marzo.
    let z = seconds / 86_400 + 719_468;
    let era_day = z % 146_097;
    let year = (era_day - era_day / 1460 + era_day / 36_524 - era_day / 146_096) / 365;
    let day = era_day - (365 * year + year / 4 - year / 100);
    let m = (5 * day + 2) / 153;
    let m = if m < 10 { m + 3 } else { m - 9 };
    let year = year + z / 146_097 * 400 + u64::from(m <= 2);
    format!("{year}-{m:02}")
}

fn today() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    month(now.unwrap_or_default().as_secs())
}

impl Meter {
    pub fn open(path: &Path, limit: f64) -> Self {
        let read = std::fs::read(path).ok();
        let saved = read.and_then(|b| serde_json::from_slice(&b).ok());
        Self {
            path: path.to_owned(),
            now: Mutex::new((saved.unwrap_or_default(), limit)),
        }
    }

    /// Lo de este mes: al cambiar, se empieza de cero.
    fn now(&self) -> MutexGuard<'_, (Month, f64)> {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let month = today();
        if now.0.month != month {
            now.0 = Month {
                month,
                dollars: 0.0,
            };
        }
        now
    }

    pub fn set_limit(&self, dollars: f64) {
        self.now().1 = dollars;
    }

    pub fn spent(&self) -> f64 {
        self.now().0.dollars
    }

    fn add(&self, now: &mut Month, dollars: f64) {
        if dollars == 0.0 {
            return;
        }
        now.dollars = (now.dollars + dollars).max(0.0);
        let saved = serde_json::to_vec(now).map_err(std::io::Error::other);
        let saved = saved.and_then(|b| tdl_core::write_private(&self.path, &b));
        if let Err(e) = saved {
            eprintln!("TDownloader: no se pudo apuntar el gasto del modelo: {e}");
        }
    }

    /// Aparta lo que puede costar una pregunta, acortando la respuesta si hace falta.
    /// `None`: ya no cabe en el límite.
    /// `fixed`: lo que cuesta además, por buscar en internet.
    pub fn hold(&self, price: Price, input: u64, longest: u32, fixed: f64) -> Option<Hold> {
        let ask = price.cost(input, 0) + fixed;
        // Mirar y apartar van juntos: otra pregunta a la vez contaría con lo mismo.
        let mut now = self.now();
        let left = now.1 - now.0.dollars - ask;
        let longest = if price.output > 0.0 {
            (left * 1e6 / price.output).clamp(0.0, f64::from(longest)) as u32
        } else {
            longest
        };
        let free = price == Price::default() && fixed == 0.0;
        if !free && (left < 0.0 || longest < SHORTEST) {
            return None;
        }
        let dollars = price.cost(input, longest.into()) + fixed;
        self.add(&mut now.0, dollars);
        Some(Hold { dollars, longest })
    }

    /// Cambia lo apartado por lo que ha costado de verdad.
    pub fn settle(&self, held: &Hold, dollars: f64) {
        self.add(&mut self.now().0, dollars - held.dollars);
    }
}

/// Un límite escrito a mano, con coma o con punto.
pub fn read(text: &str) -> Option<f64> {
    let text = text.trim().trim_end_matches('$').trim().replace(',', ".");
    let dollars: f64 = text.parse().ok()?;
    (0.0..=MOST).contains(&dollars).then_some(dollars)
}

pub fn show(dollars: f64) -> String {
    let digits = if dollars > 0.0 && dollars < 0.095 {
        4
    } else {
        2
    };
    format!("{dollars:.digits$}").replace('.', ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLASH: Price = Price {
        input: 0.3,
        output: 1.2,
    };

    #[test]
    fn meses() {
        for (seconds, expected) in [
            (0, "1970-01"),
            (951_782_400, "2000-02"),
            (951_868_800, "2000-03"),
            (1_798_761_599, "2026-12"),
            (1_798_761_600, "2027-01"),
        ] {
            assert_eq!(month(seconds), expected);
        }
    }

    #[test]
    fn no_se_pasa_del_limite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gasto.json");
        let m = Meter::open(&path, 0.01);
        let held = m.hold(FLASH, 500, 4000, 0.0).unwrap();
        assert_eq!(held.longest, 4000);
        assert!((m.spent() - 0.00495).abs() < 1e-9);
        // Con otra a medias, a la segunda solo le queda el resto.
        let second = m.hold(FLASH, 500, 8000, 0.0).unwrap();
        assert!((4000..4200).contains(&second.longest), "{second:?}");
        assert!(m.spent() <= 0.01 && m.hold(FLASH, 500, 4000, 0.0).is_none());
        m.settle(&held, FLASH.cost(500, 100));
        m.settle(&second, 0.0);
        assert!((m.spent() - 0.00027).abs() < 1e-9, "{}", m.spent());
        // Se recuerda, y lo gratuito no cuenta ni con el límite a cero.
        let again = Meter::open(&path, 0.0);
        assert!((again.spent() - 0.00027).abs() < 1e-9);
        assert!(again.hold(FLASH, 1, 1000, 0.0).is_none());
        assert_eq!(
            again.hold(Price::default(), 1, 1000, 0.0).unwrap().longest,
            1000
        );
        let search = again.hold(Price::default(), 1, 1000, 0.02);
        assert!(
            search.is_none(),
            "buscar cuesta aunque el modelo sea gratuito"
        );
        // El mes siguiente se empieza de cero.
        std::fs::write(&path, r#"{"month":"2020-01","dollars":9.0}"#).unwrap();
        assert_eq!(Meter::open(&path, 1.0).spent(), 0.0);
    }

    #[test]
    fn se_escribe_como_se_quiera() {
        for (text, expected) in [("0,50", 0.5), (" 2 $", 2.0), ("0", 0.0), ("1.25", 1.25)] {
            assert_eq!(read(text), Some(expected));
        }
        for bad in ["", "mucho", "-1", "NaN", "inf", "5000", "1,2,3"] {
            assert_eq!(read(bad), None, "{bad}");
        }
        assert_eq!(show(0.5), "0,50");
        assert_eq!(show(0.0012), "0,0012");
    }
}
