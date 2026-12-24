//! Archivos con secretos.

use std::io::{ErrorKind, Write};
use std::path::Path;

/// Escribe un archivo que solo puede leer su dueño.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let part = path.with_extension("part");
    // Los permisos se ponen al crearlo: lo que hubiera de antes no vale.
    match std::fs::remove_file(&part) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&part)?.write_all(bytes)?;
    std::fs::rename(part, path)
}
