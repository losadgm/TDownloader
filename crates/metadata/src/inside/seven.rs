//! 7z: el índice está al final y las páginas suelen ir juntas en bloques, que solo se
//! pueden descomprimir desde su principio. Se calcula cuánto hay que leer para llegar a la
//! portada y, si es demasiado, no se empieza.

use std::io::{Error, ErrorKind, Read, Result as IoResult, Seek, SeekFrom};

use sevenz_rust2::{Archive, BlockDecoder, Password};

use super::{CHUNK, Inside, MOST, PAGE, PAGES, Result, Trouble, What, Window, label, order, what};

pub(super) const MAGIC: &[u8] = b"7z\xbc\xaf\x27\x1c";
/// En KiB, lo que puede ocupar el diccionario. Crece según se lee: casi nunca se llega.
const MEMORY: usize = 320 << 10;
/// Lo que se descomprime de un bloque como mucho.
const UNPACKED: u64 = 4 * PAGE as u64;
/// Lo que se lee de más por la etiqueta, que puede estar detrás de todas las páginas.
const EXTRA: u64 = 2 * CHUNK;

/// Un archivo de los que hay dentro.
struct Entry {
    index: usize,
    block: usize,
    size: u64,
    /// Lo que hay que descomprimir de su bloque para tenerlo entero.
    unpacked: u64,
    /// Lo que hay que leer para eso, más o menos.
    packed: u64,
}

impl Entry {
    fn fits(&self) -> bool {
        self.size <= PAGE as u64 && self.unpacked <= UNPACKED
    }
}

pub(super) fn look(w: &mut Window) -> Result<Inside> {
    let (archive, mut key) = open(w)?;
    let entries = entries(&archive);
    let name = |e: &Entry| archive.files[e.index].name();
    let mut pages: Vec<&Entry> = entries
        .iter()
        .filter(|e| what(name(e)) == What::Page)
        .collect();
    pages.sort_by_cached_key(|e| order(name(e)));
    // Las primeras que se alcancen. Sin la portada, las demás no dicen qué cómic es.
    let mut wanted: Vec<&Entry> = Vec::new();
    for e in pages.into_iter().take(PAGES) {
        wanted.push(e);
        if !e.fits() || cost(&wanted) > MOST {
            wanted.pop();
            break;
        }
    }
    let pages = wanted.len();
    if let Some(e) = entries.iter().find(|e| what(name(e)) == What::Label) {
        let most = (cost(&wanted) + EXTRA).min(MOST);
        wanted.push(e);
        if !e.fits() || cost(&wanted) > most {
            wanted.pop();
        }
    }

    let mut found: Vec<Option<Vec<u8>>> = vec![None; wanted.len()];
    for (i, e) in wanted.iter().enumerate() {
        if wanted[..i].iter().any(|x| x.block == e.block) {
            continue;
        }
        if key.is_empty() && archive.is_file_encrypted(e.index) {
            // El índice se puede leer, pero las páginas no.
            for k in w.candidates() {
                let password = Password::new(&k);
                unpack(&archive, e.block, &wanted, w, &password, &mut found)?;
                if found[i].is_some() {
                    (w.password, key) = (Some(k), password);
                    break;
                }
            }
            if key.is_empty() {
                return Err(w.locked());
            }
        } else {
            unpack(&archive, e.block, &wanted, w, &key, &mut found)?;
        }
    }
    let label = found.split_off(pages).pop().flatten();
    Ok(Inside {
        pages: found.into_iter().map_while(|p| p).collect(),
        label: label.and_then(|x| self::label(&x)),
        password: None,
    })
}

/// El índice, y la contraseña si ha hecho falta para leerlo.
fn open(w: &mut Window) -> Result<(Archive, Password)> {
    let mut read = |key: &Password| {
        let mut from = Stream::new(w);
        Archive::read_with_memory_limit(&mut from, key, MEMORY).map_err(|e| (e, from.trouble()))
    };
    let empty = Password::empty();
    match read(&empty) {
        Ok(archive) => return Ok((archive, empty)),
        Err((sevenz_rust2::Error::PasswordRequired, _)) => {}
        Err((_, trouble)) => return Err(trouble),
    }
    for k in w.candidates() {
        let key = Password::new(&k);
        let mut from = Stream::new(w);
        match Archive::read_with_memory_limit(&mut from, &key, MEMORY) {
            // Con otra puede salir por casualidad algo que no dice nada.
            Ok(archive) if !archive.files.is_empty() => {
                w.password = Some(k);
                return Ok((archive, key));
            }
            Ok(_) => {}
            Err(_) => {
                if let e @ Trouble::Later(_) = from.trouble() {
                    return Err(e);
                }
            }
        }
    }
    Err(w.locked())
}

fn entries(archive: &Archive) -> Vec<Entry> {
    let map = &archive.stream_map;
    let mut all = Vec::new();
    let mut last = None;
    let mut unpacked = 0_u64;
    for (index, file) in archive.files.iter().enumerate() {
        let Some(block) = map.file_block_index.get(index).copied().flatten() else {
            continue;
        };
        if last.replace(block) != Some(block) {
            unpacked = 0;
        }
        unpacked = unpacked.saturating_add(file.size());
        let whole = archive.blocks[block].get_unpack_size().max(1);
        let size = u128::from(packed(archive, block));
        let part = size * u128::from(unpacked.min(whole)) / u128::from(whole);
        all.push(Entry {
            index,
            block,
            size: file.size(),
            unpacked,
            packed: part as u64,
        });
    }
    all
}

/// Lo que ocupa un bloque, comprimido.
fn packed(archive: &Archive, block: usize) -> u64 {
    let first = archive.stream_map.block_first_pack_stream_index();
    let sizes = archive.pack_sizes();
    let from = first.get(block).copied().unwrap_or_default();
    let to = first.get(block + 1).copied().unwrap_or(sizes.len());
    let sizes = sizes.get(from..to).unwrap_or_default();
    sizes.iter().fold(0, |sum, s| sum.saturating_add(*s))
}

/// Lo que hay que leer para tenerlos todos: de cada bloque, hasta el último.
fn cost(wanted: &[&Entry]) -> u64 {
    let last = |(i, e): (usize, &&Entry)| {
        let further = |x: &&Entry| x.block == e.block && x.packed > e.packed;
        let twin = |x: &&Entry| x.block == e.block && x.packed == e.packed;
        let counts = !wanted.iter().any(further) && !wanted[..i].iter().any(twin);
        if counts { e.packed } else { 0 }
    };
    let each = wanted.iter().enumerate().map(last);
    each.fold(0, u64::saturating_add)
}

/// Saca de un bloque los que se quieren, y deja de leer en cuanto los tiene.
fn unpack(
    archive: &Archive,
    block: usize,
    wanted: &[&Entry],
    w: &mut Window,
    password: &Password,
    found: &mut [Option<Vec<u8>>],
) -> Result<()> {
    let mut from = Stream::new(w);
    let mut left = wanted.iter().filter(|e| e.block == block).count();
    let mut index = archive.stream_map.block_first_file_index[block];
    let done = BlockDecoder::new_with_memory_limit(1, MEMORY, block, archive, password, &mut from)
        .for_each_entries(&mut |file, bytes| {
            if let Some(i) = wanted.iter().position(|e| e.index == index) {
                let mut out = Vec::new();
                // Hasta el final: ahí es donde dice si estaba mal.
                bytes.take(file.size() + 1).read_to_end(&mut out)?;
                found[i] = Some(out);
                left -= 1;
            }
            index += 1;
            Ok(left > 0)
        });
    match done.map_err(|_| from.trouble()) {
        Err(Trouble::Later(e)) => Err(Trouble::Later(e)),
        // Con lo que haya salido ya vale.
        _ => Ok(()),
    }
}

/// El archivo como lo quiere la biblioteca, que pide los octetos de pocos en pocos.
struct Stream<'a, 'b> {
    w: &'a mut Window<'b>,
    at: u64,
    /// El trozo por el que va.
    chunk: Option<(u64, Vec<u8>)>,
    /// Por qué no se ha podido leer: la biblioteca no lo cuenta tal cual.
    trouble: Option<Trouble>,
}

impl<'a, 'b> Stream<'a, 'b> {
    fn new(w: &'a mut Window<'b>) -> Self {
        Self {
            w,
            at: 0,
            chunk: None,
            trouble: None,
        }
    }

    /// Lo que ha pasado: si no ha sido al leer, es que está mal o no se entiende.
    fn trouble(&mut self) -> Trouble {
        self.trouble.take().unwrap_or(Trouble::Closed)
    }
}

impl Read for Stream<'_, '_> {
    fn read(&mut self, out: &mut [u8]) -> IoResult<usize> {
        let n = self.at / CHUNK;
        if self.chunk.as_ref().is_none_or(|(have, _)| *have != n) {
            match self.w.get(n * CHUNK, CHUNK) {
                Ok(bytes) => self.chunk = Some((n, bytes)),
                Err(e) => {
                    self.trouble = Some(e);
                    return Err(Error::other("no se ha podido leer"));
                }
            }
        }
        let bytes = self.chunk.as_ref().map_or(&[][..], |(_, b)| b);
        let mut rest = bytes.get((self.at % CHUNK) as usize..).unwrap_or_default();
        let read = rest.read(out)?;
        self.at += read as u64;
        Ok(read)
    }
}

impl Seek for Stream<'_, '_> {
    fn seek(&mut self, to: SeekFrom) -> IoResult<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.w.size.checked_add_signed(n),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
        };
        self.at = at.ok_or(ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};

    use super::super::Bytes;
    use super::super::tests::{Spy, look, page, spy};
    use super::*;

    /// Escribe un 7z, con todo en un bloque o con cada archivo en el suyo.
    fn seven(files: &[(String, Vec<u8>)], solid: bool) -> Spy {
        let mut to = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
        // Comprimir ruido es lento y no sirve de nada.
        if files.iter().any(|(_, b)| b.len() > 100_000) {
            to.set_content_methods(vec![EncoderMethod::COPY.into()]);
        }
        for part in files.chunks(if solid { files.len() } else { 1 }) {
            let entry = |(name, _): &(String, Vec<u8>)| ArchiveEntry::new_file(name);
            let bytes = part.iter().map(|(_, b)| b.as_slice().into());
            to.push_archive_entries(part.iter().map(entry).collect(), bytes.collect())
                .unwrap();
        }
        spy(to.finish().unwrap().into_inner())
    }

    fn comic(pages: u32) -> Vec<(String, Vec<u8>)> {
        let one = |n| (format!("Saga/{n:02}.jpg"), page(n, 410, 800_000));
        (1..=pages).map(one).collect()
    }

    fn info() -> (String, Vec<u8>) {
        let xml = "<ComicInfo><Series>Saga</Series></ComicInfo>";
        ("ComicInfo.xml".into(), xml.into())
    }

    #[test]
    fn se_lee_solo_el_principio_y_el_indice() {
        for solid in [true, false] {
            let mut files = comic(12);
            files.insert(0, ("leeme.txt".into(), b"hola".to_vec()));
            files.push(info());
            let mut from = seven(&files, solid);
            let whole = from.size() / CHUNK;
            let inside = look(&mut from).unwrap();
            assert_eq!(inside.pages.len(), 3);
            assert!(inside.pages[0] == page(1, 410, 800_000));
            assert!(inside.pages[2] == page(3, 410, 800_000));
            // En un bloque, la etiqueta está detrás de todas las páginas: no compensa.
            assert_eq!(inside.label.is_some(), !solid);
            let asked = from.asked.len() as u64;
            assert!(asked <= 7 && whole > 16, "{asked} de {whole}");
        }
    }

    #[test]
    fn la_etiqueta_si_esta_cerca() {
        let mut files = comic(4);
        files.push(info());
        let inside = look(&mut seven(&files, true)).unwrap();
        assert_eq!(inside.label.unwrap().series, "Saga");
        assert_eq!(inside.pages.len(), 3);
    }

    /// No se bajan doce megas para no llegar.
    #[test]
    fn una_portada_demasiado_lejos_ni_se_intenta() {
        let mut files = comic(18);
        files.rotate_left(1);
        let mut from = seven(&files, true);
        assert!(matches!(look(&mut from), Err(Trouble::Closed)));
        assert!(from.asked.len() <= 3, "{:?}", from.asked);
        // Suelta sí se alcanza.
        assert_eq!(look(&mut seven(&files, false)).unwrap().pages.len(), 3);
    }

    #[test]
    fn roto_o_sin_red() {
        let files = [("1.jpg", 1), ("2.jpg", 2)];
        let files = files.map(|(name, n)| (name.to_owned(), page(n, 20, 0)));
        let whole = seven(&files, true).bytes;
        for n in 0..whole.len() {
            let _ = look(&mut spy(whole[..n].to_vec()));
            let mut bad = whole.clone();
            bad[n] ^= 0x55;
            // Lo que se da por bueno está entero.
            for p in look(&mut spy(bad)).map(|i| i.pages).unwrap_or_default() {
                assert!(files.iter().any(|(_, b)| *b == p));
            }
        }
        // Se corta a mitad de una página: se deja para otra vez.
        struct Cut(Spy);
        impl Bytes for Cut {
            fn size(&self) -> u64 {
                self.0.size()
            }
            fn chunk(&mut self, n: u64) -> IoResult<Vec<u8>> {
                self.0.down = n == 1;
                self.0.chunk(n)
            }
        }
        let cut = look(&mut Cut(seven(&comic(4), true)));
        assert!(matches!(cut, Err(Trouble::Later(_))));
    }
}
