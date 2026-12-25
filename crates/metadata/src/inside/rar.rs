//! RAR: los archivos van uno detrás de otro y no hay índice. Se lee desde el principio
//! hasta tener unas páginas; cortado entre dos archivos, sigue siendo un RAR entero.

use std::io::Cursor;

use rar_reader::{Archive, Limits};

use super::{Inside, PAGE, PAGES, Result, Trouble, What, Window, label, order, what};

const NEW: &[u8] = b"Rar!\x1a\x07\x01\x00";
/// Lo que ocupa la cabecera más larga que se espera.
const HEAD: u64 = 4096;
/// Menos no puede ser una página: es una carpeta, un texto o una miniatura.
const SMALL: u64 = 20_000;
/// Cabeceras que se siguen antes de dejarlo.
const BLOCKS: usize = 200;

/// Uno de los bloques que forman un RAR.
struct Block {
    /// Lo que ocupa con sus datos.
    len: u64,
    data: u64,
    file: bool,
    end: bool,
}

pub(super) fn look(w: &mut Window) -> Result<Inside> {
    let new = w.get(0, NEW.len() as u64)?.starts_with(NEW);
    let mut at = if new { NEW.len() as u64 } else { 7 };
    let mut pages = 0;
    for _ in 0..BLOCKS {
        let head = w.get(at, HEAD)?;
        let Some(b) = (if new { block5(&head) } else { block4(&head) }) else {
            break;
        };
        if b.end || at + b.len > w.size {
            break;
        }
        // Si no cabe, con lo que ya hay.
        if pages > 0 && matches!(w.get(at, b.len), Err(Trouble::Closed)) {
            break;
        }
        at += b.len;
        if b.file && b.data > SMALL {
            pages += 1;
        }
        if pages == PAGES {
            break;
        }
    }
    let mut limits = Limits::default();
    limits.max_memory = 160 << 20;
    limits.max_entry_size = PAGE as u64;
    limits.max_total_size = 4 * PAGE as u64;
    let part = Cursor::new(w.get(0, at)?);
    let mut all = Archive::with_limits(part, limits).map_err(|_| Trouble::Closed)?;
    let names: Vec<String> = all.entries().iter().map(|e| e.name.clone()).collect();
    let mut inside = Inside::default();
    let mut found = Vec::new();
    // En el orden en que están: los de un archivo compacto dependen de los anteriores.
    for (i, name) in names.iter().enumerate() {
        match what(name) {
            What::Nothing => {}
            What::Label => inside.label = all.extract_to_vec(i).ok().and_then(|x| label(&x)),
            What::Page => {
                let page = all.extract_to_vec(i).ok();
                let page = page.filter(|p| p.len() as u64 > SMALL);
                found.extend(page.map(|p| (order(name), p)));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    inside.pages = found.into_iter().map(|(_, p)| p).take(PAGES).collect();
    Ok(inside)
}

/// Hasta la versión 4.
fn block4(b: &[u8]) -> Option<Block> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let (kind, flags, head) = (*b.get(2)?, u16_at(3)?, u16_at(5)?);
    if head < 7 {
        return None;
    }
    let file = kind == 0x74;
    let mut data = 0;
    if flags & 0x8000 != 0 || file {
        data = u64::from(u32_at(7)?);
        if file && flags & 0x100 != 0 {
            data |= u64::from(u32_at(32)?) << 32;
        }
    }
    Some(Block {
        len: u64::from(head).checked_add(data)?,
        data,
        file,
        end: kind == 0x7b,
    })
}

/// La versión 5.
fn block5(b: &[u8]) -> Option<Block> {
    // Números de siete en siete bits.
    let mut at = 4;
    let mut number = || {
        let mut n = 0u64;
        for shift in (0..63).step_by(7) {
            let byte = *b.get(at)?;
            at += 1;
            n |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some((n, at as u64));
            }
        }
        None
    };
    let (size, after) = number()?;
    let (kind, _) = number()?;
    let (flags, _) = number()?;
    if flags & 1 != 0 {
        number()?;
    }
    let data = if flags & 2 != 0 { number()?.0 } else { 0 };
    Some(Block {
        len: after.checked_add(size)?.checked_add(data)?,
        data,
        file: kind == 2,
        end: kind == 5,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Spy, page, spy};
    use super::super::{Bytes, CHUNK, Trouble, look};

    /// Escribe un RAR 4 sin comprimir.
    fn rar(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let sum = |b: &[u8]| {
            let mut c = !0u32;
            for x in b {
                c ^= u32::from(*x);
                for _ in 0..8 {
                    c = (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
                }
            }
            !c
        };
        let block = |rest: Vec<u8>| {
            let sum = (sum(&rest) as u16).to_le_bytes();
            [sum.to_vec(), rest].concat()
        };
        let mut out = b"Rar!\x1a\x07\x00".to_vec();
        out.extend(block([&[0x73, 0, 0, 13, 0][..], &[0; 6]].concat()));
        for (name, bytes) in files {
            let size = (bytes.len() as u32).to_le_bytes();
            let mut b = vec![0x74, 0, 0x80];
            b.extend((32 + name.len() as u16).to_le_bytes());
            b.extend(size);
            b.extend(size);
            b.push(2);
            b.extend(sum(bytes).to_le_bytes());
            b.extend([0, 0, 0x21, 0x50, 29, 0x30]);
            b.extend((name.len() as u16).to_le_bytes());
            b.extend([0x20, 0, 0, 0]);
            b.extend(name.as_bytes());
            out.extend(block(b));
            out.extend(bytes);
        }
        out.extend([0xc4, 0x3d, 0x7b, 0, 0x40, 7, 0]);
        out
    }

    fn comic() -> Spy {
        let mut files = vec![("Saga\\leeme.txt", b"hola".to_vec())];
        let names: Vec<String> = (1..=30).map(|n| format!("Saga\\{n:02}.jpg")).collect();
        files.extend(names.iter().zip(1..).map(|(n, i)| {
            let bytes = page(i, 410, 800_000);
            (n.as_str(), bytes)
        }));
        spy(rar(&files))
    }

    #[test]
    fn se_lee_solo_el_principio() {
        let mut from = comic();
        let whole = from.size() / CHUNK;
        let inside = look(&mut from).unwrap();
        assert_eq!(inside.pages.len(), 3);
        assert!(inside.pages[0] == page(1, 410, 800_000));
        assert!(inside.pages[2] == page(3, 410, 800_000));
        let asked = from.asked.len() as u64;
        assert!(asked <= 6 && whole > 40, "{asked} de {whole}");
    }

    /// De los compactos antiguos solo se abre el primer archivo, y puede ser una miniatura.
    #[test]
    fn una_miniatura_no_es_la_portada() {
        let small = ("0.jpg", page(9, 20, 0));
        let mut from = spy(rar(&[small.clone(), ("1.jpg", page(1, 410, 30_000))]));
        let inside = look(&mut from).unwrap();
        assert!(inside.pages == [page(1, 410, 30_000)]);
        let alone = look(&mut spy(rar(&[small])));
        assert!(matches!(alone, Err(Trouble::Closed)));
    }

    #[test]
    fn cortado_por_cualquier_sitio() {
        let whole = rar(&[("1.jpg", page(1, 20, 0)), ("2.jpg", page(2, 20, 0))]);
        for n in 0..whole.len() {
            let _ = look(&mut spy(whole[..n].to_vec()));
        }
    }

    /// Los de verdad: `COMICS=carpeta`.
    #[test]
    #[ignore = "necesita cómics"]
    fn abre_comics_de_verdad() {
        let folder = std::env::var_os("COMICS").expect("falta COMICS");
        for f in std::fs::read_dir(folder).unwrap() {
            let path = f.unwrap().path();
            let mut from = spy(std::fs::read(&path).unwrap());
            let found = look(&mut from)
                .map(|i| (i.pages.iter().map(Vec::len).collect::<Vec<_>>(), i.label));
            println!(
                "{:?}: {found:?}, {} de {} trozos",
                path.file_name().unwrap(),
                from.asked.len(),
                from.size().div_ceil(CHUNK)
            );
        }
    }
}
