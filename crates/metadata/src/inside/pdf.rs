//! PDF: un cómic escaneado es una imagen por página, y suelen ir en orden. En vez de
//! interpretar el documento se buscan las imágenes JPEG desde el principio.

use std::io::Cursor;

use super::{CHUNK, Inside, MOST, PAGES, Result, Trouble, Window, find};

/// Menos ancho no es una página, sino un adorno o una miniatura.
const NARROW: u32 = 400;

pub(super) fn look(w: &mut Window) -> Result<Inside> {
    let mut inside = Inside::default();
    let mut read = Vec::new();
    let mut from = 0;
    while inside.pages.len() < PAGES && (read.len() as u64) < w.size.min(MOST) {
        read.extend(w.get(read.len() as u64, CHUNK)?);
        while let Some(start) = find(&read, b"stream", from) {
            let Some(end) = find(&read, b"endstream", start + 6) else {
                // Le falta un trozo.
                from = start;
                break;
            };
            let bytes = &read[start + 6..end];
            let bytes = bytes.strip_prefix(b"\r").unwrap_or(bytes);
            let bytes = bytes.strip_prefix(b"\n").unwrap_or(bytes);
            if bytes.starts_with(&[0xff, 0xd8, 0xff]) && is_page(bytes) {
                inside.pages.push(bytes.to_vec());
                if inside.pages.len() == PAGES {
                    break;
                }
            }
            from = end + 9;
        }
        // La palabra puede estar partida entre dos trozos.
        if find(&read, b"stream", from).is_none() {
            from = from.max(read.len().saturating_sub(5));
        }
    }
    if inside.pages.is_empty() {
        return Err(Trouble::Closed);
    }
    Ok(inside)
}

fn is_page(jpeg: &[u8]) -> bool {
    let reader = image::ImageReader::with_format(Cursor::new(jpeg), image::ImageFormat::Jpeg);
    let size = reader.into_dimensions();
    size.is_ok_and(|(w, h)| w >= NARROW && h >= NARROW)
}

#[cfg(test)]
mod tests {
    use super::super::look;
    use super::super::tests::{page, spy};

    fn pdf(images: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n1 0 obj <</Length 4>> stream\nq Q\nendstream endobj\n".to_vec();
        for i in images {
            out.extend(b"5 0 obj <</Subtype/Image/Filter/DCTDecode>> stream\r\n");
            out.extend(i);
            out.extend(b"\nendstream endobj\n");
        }
        out
    }

    #[test]
    fn las_paginas_de_un_escaneo() {
        let pages: Vec<_> = (1..=12).map(|n| page(n, 410, 800_000)).collect();
        let mut all = vec![page(99, 80, 0)];
        all.extend(pages.clone());
        let mut from = spy(pdf(&all));
        let inside = look(&mut from).unwrap();
        assert_eq!(inside.pages.len(), 3);
        for (got, want) in inside.pages.iter().zip(&pages) {
            assert!(got.starts_with(want));
        }
        assert!(from.asked.len() <= 6, "{}", from.asked.len());
        assert!(look(&mut spy(pdf(&[]))).is_err());
    }

    #[test]
    fn cortado_por_cualquier_sitio() {
        let whole = pdf(&[page(1, 410, 0)]);
        for n in (0..whole.len()).step_by(97) {
            let _ = look(&mut spy(whole[..n].to_vec()));
        }
    }
}
