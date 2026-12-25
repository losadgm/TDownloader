//! ZIP: el índice está al final, así que se lee eso y luego solo las páginas que hacen
//! falta.

use super::cipher::{self, Cipher};
use super::{Inside, PAGE, PAGES, Result, Trouble, What, Window, find, label, order, what};

const END: &[u8] = b"PK\x05\x06";
/// Lo que ocupa el final, con el comentario más largo.
const TAIL: u64 = 22 + 65_535;
/// Un índice mayor que esto no es de un cómic.
const INDEX: u64 = 4 << 20;

struct Entry {
    name: String,
    deflated: bool,
    packed: u64,
    at: u64,
    cipher: Option<Cipher>,
    /// Suma de comprobación de lo que contiene.
    sum: u32,
}

fn u16_at(b: &[u8], at: usize) -> Option<u64> {
    let b = b.get(at..at + 2)?;
    Some(u16::from_le_bytes(b.try_into().ok()?).into())
}

fn u32_at(b: &[u8], at: usize) -> Option<u64> {
    let b = b.get(at..at + 4)?;
    Some(u32::from_le_bytes(b.try_into().ok()?).into())
}

pub(super) fn look(w: &mut Window) -> Result<Inside> {
    let start = w.size.saturating_sub(TAIL);
    let tail = w.get(start, TAIL)?;
    let mut end = None;
    let mut from = 0;
    while let Some(at) = find(&tail, END, from) {
        end = Some(at);
        from = at + 1;
    }
    let end = &tail[end.ok_or(Trouble::Closed)?..];
    let size = u32_at(end, 12).ok_or(Trouble::Closed)?;
    let at = u32_at(end, 16).ok_or(Trouble::Closed)?;
    if size > INDEX {
        return Err(Trouble::Closed);
    }
    let index = w.get(at, size)?;
    let entries = entries(&index);
    let mut pages: Vec<&Entry> = entries
        .iter()
        .filter(|e| what(&e.name) == What::Page)
        .collect();
    pages.sort_by_cached_key(|e| order(&e.name));
    let mut inside = Inside::default();
    if let Some(e) = entries.iter().find(|e| what(&e.name) == What::Label) {
        inside.label = match read(w, e) {
            Ok(bytes) => label(&bytes),
            // Sin ella siguen valiendo las páginas.
            Err(Trouble::Closed) => None,
            Err(e) => return Err(e),
        };
    }
    for e in pages.into_iter().take(PAGES) {
        match read(w, e) {
            Ok(page) => inside.pages.push(page),
            // Con la portada ya vale.
            Err(Trouble::Closed) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(inside)
}

fn entries(index: &[u8]) -> Vec<Entry> {
    let mut all = Vec::new();
    let mut at = 0;
    let mut next = || -> Option<Option<Entry>> {
        let b = index.get(at..)?;
        if !b.starts_with(b"PK\x01\x02") {
            return None;
        }
        let name = u16_at(b, 28)? as usize;
        let skip = name + u16_at(b, 30)? as usize + u16_at(b, 32)? as usize;
        let (flags, method) = (u16_at(b, 8)?, u16_at(b, 10)?);
        let extra = b.get(46 + name..)?.get(..u16_at(b, 30)? as usize)?;
        let name = String::from_utf8_lossy(b.get(46..46 + name)?).into_owned();
        at += 46 + skip;
        let sum = u32_at(b, 16)? as u32;
        let (method, cipher) = match (flags & 1, method) {
            (0, m) => (m, None),
            (_, 99) => match modern(extra) {
                Some((m, strength)) => (m, Some(Cipher::Aes(strength))),
                None => return Some(None),
            },
            // Según el programa, se comprueba con la suma o con la hora.
            (_, m) => {
                let check = [(sum >> 24) as u8, b[13]];
                (m, Some(Cipher::Classic(check)))
            }
        };
        Some(matches!(method, 0 | 8).then_some(Entry {
            name,
            deflated: method == 8,
            packed: u32_at(b, 20)?,
            at: u32_at(b, 42)?,
            cipher,
            sum,
        }))
    };
    while let Some(e) = next() {
        all.extend(e);
    }
    all
}

/// Con AES, el método de compresión de verdad y lo larga que es la clave.
fn modern(mut extra: &[u8]) -> Option<(u64, u8)> {
    loop {
        let (id, size) = (u16_at(extra, 0)?, u16_at(extra, 2)? as usize);
        let field = extra.get(4..4 + size)?;
        if id == 0x9901 {
            return Some((u16_at(field, 5)?, *field.get(4)?));
        }
        extra = &extra[4 + size..];
    }
}

fn read(w: &mut Window, e: &Entry) -> Result<Vec<u8>> {
    let head = w.get(e.at, 30)?;
    if !head.starts_with(b"PK\x03\x04") {
        return Err(Trouble::Closed);
    }
    let skip = u16_at(&head, 26).zip(u16_at(&head, 28));
    let (name, extra) = skip.ok_or(Trouble::Closed)?;
    let packed = w.get(e.at + 30 + name + extra, e.packed)?;
    let Some(cipher) = e.cipher else {
        return unpack(e, packed);
    };
    for key in w.candidates() {
        let plain = cipher.open(&key, &packed);
        let Some(Ok(bytes)) = plain.map(|p| unpack(e, p)) else {
            continue;
        };
        // El cifrado clásico no dice si la contraseña era otra.
        if matches!(cipher, Cipher::Aes(_)) || cipher::sum(&bytes) == e.sum {
            w.password = Some(key);
            return Ok(bytes);
        }
    }
    Err(w.locked())
}

fn unpack(e: &Entry, packed: Vec<u8>) -> Result<Vec<u8>> {
    if !e.deflated {
        return Ok(packed);
    }
    miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, PAGE).map_err(|_| Trouble::Closed)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::CHUNK;
    use super::super::tests::{look, page, spy};

    /// Escribe un ZIP. `deflated`: comprime lo que lleva.
    pub fn zip(files: &[(&str, Vec<u8>)], deflated: bool) -> Vec<u8> {
        let (mut out, mut index) = (Vec::new(), Vec::new());
        for (name, bytes) in files {
            let packed = if deflated {
                miniz_oxide::deflate::compress_to_vec(bytes, 6)
            } else {
                bytes.clone()
            };
            let mut common = Vec::new();
            common.extend([20, 0, 0, 0, if deflated { 8 } else { 0 }, 0, 0, 0, 0, 0]);
            // La suma no se comprueba: una página rota no se dibuja y ya está.
            common.extend([0; 4]);
            common.extend((packed.len() as u32).to_le_bytes());
            common.extend((bytes.len() as u32).to_le_bytes());
            common.extend((name.len() as u16).to_le_bytes());
            common.extend([0; 2]);
            index.extend(b"PK\x01\x02\x14\x00");
            index.extend(&common);
            index.extend([0; 10]);
            index.extend((out.len() as u32).to_le_bytes());
            index.extend(name.as_bytes());
            out.extend(b"PK\x03\x04");
            out.extend(&common);
            out.extend(name.as_bytes());
            out.extend(packed);
        }
        let at = out.len() as u32;
        out.extend(&index);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend([files.len() as u8, 0, files.len() as u8, 0]);
        out.extend((index.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    #[test]
    fn solo_se_pide_lo_que_hace_falta() {
        let names: Vec<String> = (1..=30).map(|n| format!("Saga/{n}.jpg")).collect();
        let mut files: Vec<_> = names
            .iter()
            .zip(1..)
            .map(|(n, i)| (n.as_str(), page(i, 410, 800_000)))
            .collect();
        files.reverse();
        let info = "<ComicInfo><Series>Saga</Series><Number>3</Number></ComicInfo>";
        files.push(("ComicInfo.xml", info.into()));
        for deflated in [false, true] {
            let bytes = zip(&files, deflated);
            let mut from = spy(bytes);
            let whole = from.bytes.len() as u64 / CHUNK;
            assert!(whole > 14, "{whole}");
            let inside = look(&mut from).unwrap();
            assert_eq!(inside.label.unwrap().number, Some(3));
            assert_eq!(inside.pages.len(), 3);
            for (i, p) in inside.pages.iter().enumerate() {
                assert!(*p == page(i as u32 + 1, 410, 800_000));
            }
            let asked = from.asked.len() as u64;
            assert!(asked < whole / 2, "{asked} de {whole}");
        }
    }

    #[test]
    fn la_etiqueta_rota_no_estropea_las_paginas() {
        let info = ("ComicInfo.xml", b"<ComicInfo></ComicInfo>".to_vec());
        let mut bytes = zip(&[info, ("1.jpg", page(1, 410, 0))], true);
        // Un bloque de un tipo que no existe.
        bytes[30 + "ComicInfo.xml".len()] = 0xff;
        let inside = look(&mut spy(bytes)).unwrap();
        assert_eq!((inside.pages.len(), inside.label), (1, None));
    }

    #[test]
    fn cortado_por_cualquier_sitio() {
        let whole = zip(&[("1.jpg", page(1, 20, 0))], true);
        for n in 0..whole.len() {
            let _ = look(&mut spy(whole[..n].to_vec()));
        }
    }
}
