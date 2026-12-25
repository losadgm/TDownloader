//! RAR: los archivos van uno detrás de otro y no hay índice. Se lee desde el principio
//! hasta tener unas páginas; cortado entre dos archivos, sigue siendo un RAR entero.

use rars::{Archive, ArchiveReadOptions, ArchiveReader};

use super::{Inside, MOST, PAGE, PAGES, Result, Trouble, What, Window, label, order, what};

const NEW: &[u8] = b"Rar!\x1a\x07\x01\x00";
/// Lo que ocupa la cabecera más larga que se espera.
const HEAD: u64 = 4096;
/// Menos no puede ser una página: es una carpeta, un texto o una miniatura.
const SMALL: u64 = 20_000;
/// Cabeceras que se siguen antes de dejarlo.
const BLOCKS: usize = 200;

/// Lo que puede ocupar el diccionario.
const MEMORY: u64 = 256 << 20;
/// Lo que se va leyendo de uno que no deja ver ni los nombres.
const STEPS: [u64; 7] = [1 << 20, 2 << 20, 3 << 20, 4 << 20, 6 << 20, 8 << 20, MOST];

/// Uno de los bloques que forman un RAR.
struct Block {
    /// Lo que ocupa con sus datos.
    len: u64,
    data: u64,
    kind: u64,
    file: bool,
    end: bool,
}

pub(super) fn look(w: &mut Window) -> Result<Inside> {
    if hidden(w)? {
        return behind(w);
    }
    let part = visible(w)?;
    let archive = open(&part, None).map_err(|_| Trouble::Closed)?;
    if !archive.members().any(|m| m.meta.is_encrypted) {
        return Ok(pages(&archive, None));
    }
    // Sin páginas a la vista, ninguna contraseña las va a sacar.
    if !archive
        .members()
        .any(|m| what(&m.meta.name_lossy()) == What::Page)
    {
        return Err(Trouble::Closed);
    }
    for key in w.candidates() {
        let inside = pages(&archive, Some(&key));
        if !inside.pages.is_empty() {
            w.password = Some(key);
            return Ok(inside);
        }
    }
    Err(w.locked())
}

/// Si están cifrados hasta los nombres.
fn hidden(w: &mut Window) -> Result<bool> {
    let new = w.get(0, NEW.len() as u64)?.starts_with(NEW);
    let head = w.get(if new { NEW.len() as u64 } else { 7 }, HEAD)?;
    Ok(if new {
        block5(&head).is_some_and(|b| b.kind == 4)
    } else {
        head.get(2) == Some(&0x73) && head.get(3).is_some_and(|flags| flags & 0x80 != 0)
    })
}

/// Lo que ocupan las primeras páginas, cortado entre dos archivos.
fn visible(w: &mut Window) -> Result<Vec<u8>> {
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
    w.get(0, at)
}

/// Sin ver los nombres no se sabe dónde acaba cada página: se lee cada vez más, hasta tener
/// las que hacen falta.
fn behind(w: &mut Window) -> Result<Inside> {
    let mut best = Inside::default();
    for most in STEPS {
        let part = w.get(0, most)?;
        for key in w.candidates() {
            let Ok(archive) = open(&part, Some(&key)) else {
                continue;
            };
            w.password = Some(key.clone());
            best = pages(&archive, Some(&key));
            break;
        }
        if w.password.is_none() {
            return Err(w.locked());
        }
        if best.pages.len() == PAGES || most >= w.size {
            break;
        }
    }
    Ok(best)
}

fn options(key: Option<&str>) -> ArchiveReadOptions<'_> {
    ArchiveReadOptions::with_optional_password(key.map(str::as_bytes))
        .with_max_header_count(10_000)
        .with_max_member_output_bytes(PAGE as u64)
        .with_max_total_output_bytes(4 * PAGE as u64)
        .with_max_rar50_dictionary_bytes(MEMORY)
        .with_max_reader_workspace_bytes(2 * MEMORY)
        .with_threads(1)
}

fn open(part: &[u8], key: Option<&str>) -> rars::Result<Archive> {
    // Está cortado a propósito. Lo que se saque de él sí tiene que estar entero.
    ArchiveReader::read_with_options(part, options(key).with_salvage(true))
}

fn pages(archive: &Archive, key: Option<&str>) -> Inside {
    let mut inside = Inside::default();
    let names: Vec<String> = archive.members().map(|m| m.meta.name_lossy()).collect();
    let wanted = |(i, name): (usize, &String)| (what(name) != What::Nothing).then_some(i);
    let wanted: Vec<usize> = names.iter().enumerate().filter_map(wanted).collect();
    let mut found = Vec::new();
    // En el orden en que están: los de un archivo compacto dependen de los anteriores.
    let all = archive.read_members_iter(&wanted, options(key));
    for (i, bytes) in all.into_iter().flatten().flatten() {
        match what(&names[i]) {
            What::Label => inside.label = label(&bytes),
            What::Page if bytes.len() as u64 > SMALL => found.push((order(&names[i]), bytes)),
            _ => {}
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    inside.pages = found.into_iter().map(|(_, p)| p).take(PAGES).collect();
    inside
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
        kind: kind.into(),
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
        kind,
        file: kind == 2,
        end: kind == 5,
    })
}

#[cfg(test)]
mod tests {
    use rars::ArchiveVersion;
    use rars::builder::Builder;

    use super::super::tests::{Spy, look, page, spy, with_key};
    use super::super::{Bytes, CHUNK, Trouble};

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

    fn built(format: ArchiveVersion, pages: u32, how: impl Fn(Builder) -> Builder) -> Spy {
        let mut to = how(Builder::new(format).compression_level(Some(1)));
        for n in 1..=pages {
            let name = format!("Saga/{n:02}.jpg").into_bytes();
            to.add_bytes(name, page(n, 410, 300_000), None, None)
                .unwrap();
        }
        spy(to.to_bytes().unwrap())
    }

    #[test]
    fn con_contrasena() {
        for format in [ArchiveVersion::Rar40, ArchiveVersion::Rar50] {
            for hidden in [false, true] {
                let locked = |b: Builder| {
                    b.store(true)
                        .password(Some("clave".into()))
                        .header_encryption(hidden)
                };
                let mut from = built(format, 20, locked);
                let whole = from.size() / CHUNK;
                let inside = with_key(&mut from, "clave").unwrap();
                assert_eq!(inside.pages.len(), 3, "{format:?} {hidden}");
                assert!(inside.pages[2] == page(3, 410, 300_000));
                assert_eq!(inside.password.as_deref(), Some("clave"));
                let asked = from.asked.len() as u64;
                assert!(asked <= 4 && whole > 10, "{asked} de {whole}");
                let bad = with_key(&mut spy(from.bytes), "mala");
                assert!(matches!(bad, Err(Trouble::Locked(t)) if t.len() == 2));
            }
        }
    }

    /// Un RAR con contraseña que lleva dentro otro cómic: no es que la clave sea mala.
    #[test]
    fn sin_paginas_no_se_pide_la_contrasena() {
        let mut to = Builder::new(ArchiveVersion::Rar50)
            .store(true)
            .password(Some("clave".into()));
        to.add_bytes(b"Saga 01.cbr".to_vec(), vec![7; 90_000], None, None)
            .unwrap();
        let mut from = spy(to.to_bytes().unwrap());
        for key in ["clave", "mala"] {
            assert!(matches!(with_key(&mut from, key), Err(Trouble::Closed)));
        }
    }

    /// En los compactos cada archivo depende de los anteriores.
    #[test]
    fn los_compactos() {
        for format in [ArchiveVersion::Rar40, ArchiveVersion::Rar50] {
            let mut from = built(format, 5, |b| b.solid(true));
            let inside = look(&mut from).unwrap();
            assert_eq!(inside.pages.len(), 3, "{format:?}");
            assert!(inside.pages[1] == page(2, 410, 300_000));
        }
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
            let found = with_key(&mut from, "clave")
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
