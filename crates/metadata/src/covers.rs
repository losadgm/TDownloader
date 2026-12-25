//! Portadas en disco, reducidas a lo que se llega a ver.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::{ImageReader, Limits};
use tdl_core::Wanted;

/// El doble de lo que ocupan en la ficha, para pantallas de mucha resolución.
const WIDTH: u32 = 360;
const HEIGHT: u32 = 560;
const MOST: u64 = 200 << 20;
/// Al pasarse se deja sitio de sobra, para no andar borrando siempre.
pub(crate) const KEEP: u64 = 150 << 20;

/// Dónde va la portada de un cómic.
pub fn path(folder: &Path, w: &Wanted) -> PathBuf {
    let name = format!("{}|{:?}|{:?}", w.series, w.num, w.year);
    // FNV-1a: tiene que dar siempre lo mismo, también en otra versión.
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    folder.join(format!("{hash:016x}.jpg"))
}

/// Dónde va la imagen con la que se publicó un mensaje.
pub fn posted(folder: &Path, chat: i64, msg: i64) -> PathBuf {
    folder.join(format!("t{chat}_{msg}.jpg"))
}

/// Guarda una imagen recién bajada. Falso si no es una imagen.
pub fn save(to: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    let Some(small) = shrink(bytes) else {
        return Ok(false);
    };
    let part = to.with_extension("part");
    std::fs::write(&part, small)?;
    std::fs::rename(part, to)?;
    Ok(true)
}

pub(crate) fn decode(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8000);
    limits.max_image_height = Some(8000);
    limits.max_alloc = Some(128 << 20);
    reader.limits(limits);
    reader.decode().ok()
}

/// Si es una imagen con la forma y el tamaño de una portada, y no un logotipo.
pub(crate) fn is_cover(bytes: &[u8]) -> bool {
    decode(bytes).is_some_and(|i| {
        let (w, h) = (i.width(), i.height());
        w >= 120 && h * 10 >= w * 11 && h <= w * 2
    })
}

/// Una portada guardada, lista para dibujar.
#[derive(Clone)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    /// Tres octetos por punto.
    pub rgb: Vec<u8>,
}

/// Lee una portada guardada; con `most`, reducida a ese tamaño como mucho.
pub fn load(from: &Path, most: Option<(u32, u32)>) -> Option<Pixels> {
    let mut image = decode(&std::fs::read(from).ok()?)?;
    if let Some((w, h)) = most {
        image = image.thumbnail(w, h);
    }
    let image = image.into_rgb8();
    Some(Pixels {
        width: image.width(),
        height: image.height(),
        rgb: image.into_raw(),
    })
}

/// Reduce una imagen a lo que se guarda.
pub fn shrink(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut image = decode(bytes)?;
    if image.width() > WIDTH || image.height() > HEIGHT {
        image = image.thumbnail(WIDTH, HEIGHT);
    }
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 82)
        .encode_image(&image.to_rgb8())
        .ok()?;
    Some(out)
}

/// Quita las más antiguas si ocupan demasiado, y dice cuánto ocupan las que quedan.
pub(crate) fn prune(folder: &Path) -> std::io::Result<u64> {
    let mut all = Vec::new();
    for f in std::fs::read_dir(folder)? {
        let f = f?;
        let m = f.metadata()?;
        all.push((m.modified()?, m.len(), f.path()));
    }
    let mut total: u64 = all.iter().map(|(_, len, _)| len).sum();
    if total <= MOST {
        return Ok(total);
    }
    all.sort_unstable();
    for (_, len, path) in all {
        if total <= KEEP {
            break;
        }
        std::fs::remove_file(path)?;
        total -= len;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_y_rechaza_lo_que_no_es_imagen() {
        let dir = tempfile::tempdir().unwrap();
        let w = Wanted {
            series: "saga".into(),
            num: Some(3),
            ..Wanted::default()
        };
        let to = path(dir.path(), &w);
        assert_ne!(to, path(dir.path(), &Wanted { num: Some(4), ..w }));
        assert!(!save(&to, b"<html>no</html>").unwrap() && !to.exists());
        let mut big = Vec::new();
        let image = image::RgbImage::new(1000, 1500);
        JpegEncoder::new(&mut big).encode_image(&image).unwrap();
        assert!(is_cover(&big) && !is_cover(b"<html>"));
        let mut logo = Vec::new();
        let square = image::RgbImage::new(600, 600);
        JpegEncoder::new(&mut logo).encode_image(&square).unwrap();
        assert!(!is_cover(&logo));
        assert!(save(&to, &big).unwrap());
        let (w, h) = image::image_dimensions(&to).unwrap();
        assert!(w <= WIDTH && h <= HEIGHT && w >= 350, "{w}x{h}");
    }
}
