//! Cantidades en español para la interfaz.

use std::path::Path;

pub fn bytes(n: u64) -> String {
    const UNITS: &[&str] = &["B", "kB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 999.5 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    let digits = if unit >= 2 && value < 99.95 { 1 } else { 0 };
    format!("{value:.digits$} {}", UNITS[unit]).replace('.', ",")
}

/// Con punto de millares a partir de cinco cifras, como pide la norma.
pub fn count(n: u64) -> String {
    let s = n.to_string();
    if s.len() < 5 {
        return s;
    }
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

pub fn duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs.div_ceil(60)),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

/// Ruta con la carpeta personal abreviada, como en el gestor de archivos.
pub fn tidy(path: &Path) -> String {
    directories::UserDirs::new()
        .and_then(|u| {
            let rest = path.strip_prefix(u.home_dir()).ok()?;
            Some(Path::new("~").join(rest).to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cantidades() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(8_440_000), "8,4 MB");
        assert_eq!(bytes(999_999), "1,0 MB");
        assert_eq!(bytes(250_000_000), "250 MB");
        assert_eq!(bytes(1_500_000_000), "1,5 GB");
        assert_eq!(count(1234), "1234");
        assert_eq!(count(1_234_567), "1.234.567");
        assert_eq!(duration(59), "59 s");
        assert_eq!(duration(61), "2 min");
        assert_eq!(duration(3700), "1 h 1 min");
    }
}
