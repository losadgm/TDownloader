//! La clave de la cuenta en el catálogo de cómics, solo para quien usa el equipo.

use std::io::ErrorKind;
use std::path::Path;

use tdl_core::write_private;

pub const SIGN_UP: &str = "https://www.comics.org/accounts/register/";

pub fn load(path: &Path) -> Option<String> {
    let token = std::fs::read_to_string(path).ok()?;
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

/// Sin clave se borra el archivo.
pub fn save(path: &Path, token: Option<&str>) -> std::io::Result<()> {
    match token {
        Some(t) => write_private(path, t.as_bytes()),
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn se_guarda_y_se_quita() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalogo.clave");
        assert_eq!(load(&path), None);
        save(&path, Some("secreta")).unwrap();
        assert_eq!(load(&path).as_deref(), Some("secreta"));
        save(&path, None).unwrap();
        save(&path, None).unwrap();
        assert!(!path.exists());
    }
}
