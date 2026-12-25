//! Consultas de referencia sobre un corpus pequeño con las trampas habituales.

use tdl_core::{
    FileInfo, Filter, Kind, Kinds, Link, Message, Outcome, Picture, Searcher, Store, Tier,
};
use tempfile::TempDir;

struct Corpus {
    _dir: TempDir,
    store: Store,
    searcher: Searcher,
}

fn file(id: i64, name: &str) -> Message {
    Message {
        id,
        date: 1_700_000_000 + id,
        file: Some(FileInfo {
            name: name.into(),
            size: 1000,
        }),
        ..Default::default()
    }
}

fn text(id: i64, text: &str) -> Message {
    Message {
        id,
        date: 1_700_000_000 + id,
        text: text.into(),
        ..Default::default()
    }
}

const DC: i64 = -1001;
const EUROPA: i64 = -1002;
const MANGA: i64 = 7;

fn corpus() -> Corpus {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    for (id, title) in [(DC, "Cómics DC"), (EUROPA, "BD europea"), (MANGA, "Manga")] {
        store.add_chat(id, title).unwrap();
    }
    let mut dc: Vec<Message> = (1..=12)
        .map(|n| file(n, &format!("Batman {n:03} (2011) [CRG].cbr")))
        .collect();
    dc.extend([
        file(20, "Batman - Año Uno (Completo).cbr"),
        file(21, "Watchmen (Completo) [Español].cbz"),
        file(22, "Before Watchmen - Rorschach 01.cbr"),
        file(23, "Ultimate Spider-Man 005.cbr"),
        file(24, "Spiderman Azul.cbr"),
        file(25, "Spider Man Blue ENG.pdf"),
        file(26, "300.cbr"),
        file(27, "Batman 1-50.rar"),
        text(
            300,
            "Superman: Hijo Rojo\n¿Y si la nave de Kal-El hubiera caído en la Unión Soviética?",
        ),
        file(301, "SHR_completo.cbr"),
        text(600, "Sandman integral https://mega.nz/file/abc"),
    ]);
    store.upsert(DC, &dc).unwrap();
    store
        .upsert(
            EUROPA,
            &[
                file(1, "Astérix - 05 - La vuelta a la Galia.pdf"),
                file(2, "Asterix 05.cbr"),
                file(3, "Astérix - 06 - Astérix y Cleopatra.pdf"),
                file(4, "Blacksad 01 Un lugar entre las sombras.cbr"),
                file(5, "Batman 003 (2011).cbz"),
            ],
        )
        .unwrap();
    store
        .upsert(
            MANGA,
            &[
                file(1, "One Piece Tomo 45.cbz"),
                file(2, "One Piece Tomo 46.cbz"),
                file(3, "Akira.part1.rar"),
                file(4, "Akira.part2.rar"),
                file(5, "Akira.part4.rar"),
                file(6, "Dragon Ball 1-42.zip"),
            ],
        )
        .unwrap();
    let searcher = Searcher::open(&path).unwrap();
    Corpus {
        _dir: dir,
        store,
        searcher,
    }
}

impl Corpus {
    fn find(&self, q: &str) -> Outcome {
        self.searcher.search(q, &Filter::default()).unwrap()
    }
    fn first(&self, q: &str) -> String {
        first(&self.find(q))
    }
}

fn first(o: &Outcome) -> String {
    o.results
        .first()
        .map_or_else(String::new, |r| r.sources[0].parts[0].name.clone())
}

#[test]
fn encuentra_lo_pedido() {
    let c = corpus();
    let cases = [
        ("batman 5", "Batman 005 (2011) [CRG].cbr"),
        ("Batman #005", "Batman 005 (2011) [CRG].cbr"),
        ("batman número 5", "Batman 005 (2011) [CRG].cbr"),
        ("quiero el cómic de batman 5", "Batman 005 (2011) [CRG].cbr"),
        ("batman año uno", "Batman - Año Uno (Completo).cbr"),
        ("año uno", "Batman - Año Uno (Completo).cbr"),
        ("watchmen", "Watchmen (Completo) [Español].cbz"),
        ("wathcmen", "Watchmen (Completo) [Español].cbz"),
        (
            "la vuelta a la galia",
            "Astérix - 05 - La vuelta a la Galia.pdf",
        ),
        ("vuelta galia", "Astérix - 05 - La vuelta a la Galia.pdf"),
        (
            "asterix cleopatra",
            "Astérix - 06 - Astérix y Cleopatra.pdf",
        ),
        ("ultimate spiderman 5", "Ultimate Spider-Man 005.cbr"),
        ("ultimate spider man 5", "Ultimate Spider-Man 005.cbr"),
        ("spider-man azul", "Spiderman Azul.cbr"),
        ("spiderman blue", "Spider Man Blue ENG.pdf"),
        ("300", "300.cbr"),
        ("one piece 45", "One Piece Tomo 45.cbz"),
        ("one piece tomo 46", "One Piece Tomo 46.cbz"),
        ("dragon ball 7", "Dragon Ball 1-42.zip"),
        ("blacksad", "Blacksad 01 Un lugar entre las sombras.cbr"),
        ("sandman", "Sandman integral"),
        ("superman hijo rojo", "SHR_completo.cbr"),
        ("kal-el unión soviética", "SHR_completo.cbr"),
    ];
    let wrong: Vec<String> = cases
        .iter()
        .filter(|(q, want)| c.first(q) != *want)
        .map(|(q, want)| format!("«{q}»: esperado {want}, obtenido {}", c.first(q)))
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn muestra_uno_solo_cuando_no_hay_duda() {
    let c = corpus();
    for q in [
        "batman 5",
        "batman año uno",
        "watchmen",
        "la vuelta a la galia",
        "300",
        "wathcmen",
        "one piece 45",
    ] {
        assert!(c.find(q).confident, "«{q}» debería ser inequívoca");
    }
    for q in ["batman", "one piece", "asterix", "spiderman"] {
        assert!(!c.find(q).confident, "«{q}» es ambigua");
    }
}

#[test]
fn una_serie_sale_en_orden() {
    let c = corpus();
    let o = c.find("batman");
    let numbers: Vec<u32> = o
        .results
        .iter()
        .filter(|r| r.tier == Tier::Series)
        .filter_map(|r| r.info.issue)
        .filter(|r| r.start == r.end)
        .map(|r| r.start)
        .collect();
    assert_eq!(numbers, (1..=12).collect::<Vec<_>>());
}

#[test]
fn numero_inexistente_no_se_da_por_bueno() {
    let c = corpus();
    let o = c.find("one piece 99");
    assert!(!o.confident);
    assert!(o.results.iter().all(|r| r.tier == Tier::Approx));
}

#[test]
fn junta_copias_y_partes() {
    let c = corpus();
    let o = c.find("batman 3");
    assert_eq!(o.results[0].sources.len(), 2, "una copia en cada chat");

    // «Asterix 05» y «Astérix - 05 - La vuelta a la Galia» son el mismo.
    let o = c.find("asterix 5");
    assert!(o.confident);
    assert_eq!(o.results[0].sources.len(), 2);

    let o = c.find("akira");
    assert_eq!(o.results.len(), 1);
    let s = &o.results[0].sources[0];
    assert_eq!(s.parts.len(), 3);
    assert!(s.incomplete, "falta la parte 3");
}

#[test]
fn zip_partido_completo() {
    let mut c = corpus();
    c.store
        .upsert(
            MANGA,
            &[
                file(10, "Berserk.z01"),
                file(11, "Berserk.z02"),
                file(12, "Berserk.zip"),
            ],
        )
        .unwrap();
    let o = c.find("berserk");
    let s = &o.results[0].sources[0];
    let names: Vec<&str> = s.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Berserk.z01", "Berserk.z02", "Berserk.zip"]);
    assert!(!s.incomplete);
}

#[test]
fn filtra_por_chats() {
    let c = corpus();
    let only = |chats: Vec<i64>| {
        c.searcher
            .search(
                "batman 3",
                &Filter {
                    chats,
                    ..Filter::default()
                },
            )
            .unwrap()
    };
    let o = only(vec![EUROPA]);
    assert_eq!(first(&o), "Batman 003 (2011).cbz");
    assert!(
        o.results
            .iter()
            .flat_map(|r| &r.sources)
            .all(|s| s.chat_id == EUROPA)
    );
    assert!(only(vec![MANGA]).results.is_empty());
    assert_eq!(only(vec![DC, EUROPA]).results[0].sources.len(), 2);
}

#[test]
fn idioma_y_formato_desempatan() {
    let mut c = corpus();
    c.store
        .upsert(
            EUROPA,
            &[
                file(50, "Maus [ENG].cbr"),
                file(51, "Maus [ESP].cbr"),
                file(52, "Maus [ESP].pdf"),
            ],
        )
        .unwrap();
    assert_eq!(c.first("maus español pdf"), "Maus [ESP].pdf");
    assert_eq!(c.first("maus inglés"), "Maus [ENG].cbr");
}

#[test]
fn el_corpus_esta_vivo() {
    let mut c = corpus();
    assert!(c.find("persepolis").results.is_empty());

    // Lo nuevo aparece sin recargar nada.
    c.store
        .upsert(EUROPA, &[file(100, "Persépolis.pdf")])
        .unwrap();
    assert_eq!(c.first("persepolis"), "Persépolis.pdf");

    // Repetir un lote no duplica.
    let before = c.store.item_count().unwrap();
    c.store
        .upsert(EUROPA, &[file(100, "Persépolis.pdf")])
        .unwrap();
    assert_eq!(c.store.item_count().unwrap(), before);

    // Una edición sustituye y un borrado elimina.
    c.store
        .upsert(EUROPA, &[file(100, "Pyongyang.pdf")])
        .unwrap();
    assert!(c.find("persepolis").results.is_empty());
    assert_eq!(c.first("pyongyang"), "Pyongyang.pdf");
    c.store.delete(EUROPA, &[100]).unwrap();
    assert!(c.find("pyongyang").results.is_empty());

    c.store.remove_chat(EUROPA).unwrap();
    assert!(c.find("cleopatra").results.is_empty());
}

#[test]
fn el_texto_puede_llegar_despues_que_los_archivos() {
    let mut c = corpus();
    c.store
        .upsert(EUROPA, &[file(201, "tomo_unico_v2_final.cbr")])
        .unwrap();
    assert!(c.find("detective gato noir").results.is_empty());
    c.store
        .upsert(EUROPA, &[text(200, "Un detective gato en un mundo noir")])
        .unwrap();
    assert_eq!(c.first("detective gato noir"), "tomo_unico_v2_final.cbr");
    c.store
        .upsert(EUROPA, &[text(200, "Otra cosa distinta")])
        .unwrap();
    assert!(c.find("detective gato noir").results.is_empty());
}

#[test]
fn cada_sinopsis_con_su_comic() {
    let mut c = corpus();
    c.store
        .upsert(
            EUROPA,
            &[
                text(210, "Un submarino perdido en el Ártico"),
                file(211, "uno.cbr"),
                text(212, "Una panadera resuelve crímenes"),
                file(213, "dos.cbr"),
            ],
        )
        .unwrap();
    assert_eq!(c.first("submarino ártico"), "uno.cbr");
    assert_eq!(c.first("panadera crímenes"), "dos.cbr");
}

#[test]
fn enlaces_externos() {
    let mut c = corpus();
    let m = Message {
        id: 400,
        text: "Hoy traemos cosas".into(),
        links: vec![Link {
            label: "Corto Maltés 03".into(),
            url: "https://www.mediafire.com/file/x".into(),
        }],
        ..Default::default()
    };
    c.store.upsert(EUROPA, &[m]).unwrap();
    let o = c.find("corto maltes 3");
    assert!(o.confident);
    assert_eq!(o.results[0].sources[0].ext, "mediafire.com");
    assert!(o.results[0].sources[0].parts[0].url.is_some());
}

#[test]
fn entradas_raras_no_fallan() {
    let c = corpus();
    for q in [
        "",
        " ",
        "\"",
        "* OR (",
        "NEAR(a b)",
        "title:batman",
        "-",
        "#",
        "a",
        "de la",
        "日本",
        "%_'",
        "0",
        "99999999999",
        "batman 1 al 4000",
        "x".repeat(5000).as_str(),
        "a b c d e f g h i j k l m n",
    ] {
        c.searcher
            .search(q, &Filter::default())
            .unwrap_or_else(|e| panic!("«{q}»: {e}"));
    }
}

#[test]
fn catalogo_completo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    for (chat, names) in [
        (1, ["Zeta 1.cbr", "Akira 10.cbz", "Akira 2.cbz"].as_slice()),
        (2, &["Akira 2.cbr", "Bone.pdf"]),
        (3, &["Maus.cbr"]),
    ] {
        store.add_chat(chat, "Chat").unwrap();
        let messages: Vec<Message> = names
            .iter()
            .enumerate()
            .map(|(i, n)| Message {
                id: i as i64 + 1,
                file: Some(FileInfo {
                    name: n.to_string(),
                    size: 1,
                }),
                ..Default::default()
            })
            .collect();
        store.upsert(chat, &messages).unwrap();
    }
    let s = Searcher::open(&path).unwrap();
    let all = |chats: &[i64], rows: usize| {
        let filter = Filter {
            chats: chats.to_vec(),
            limit: 0,
            ..Filter::default()
        };
        let mut out = Vec::new();
        for part in s.stretches(&filter, rows).unwrap() {
            let found = s.stretch(&filter, &part).unwrap();
            assert_eq!(found.len(), part.comics);
            assert_eq!(
                found.iter().map(|g| g.sources.len() as u64).sum::<u64>(),
                part.files
            );
            for g in found {
                let n = g.info.number().map_or(0, |n| n.start);
                out.push((g.info.title.clone(), n, g.sources.len()));
            }
        }
        out
    };
    let expected = [
        ("Akira", 2, 2),
        ("Akira", 10, 1),
        ("Bone", 0, 1),
        ("Maus", 0, 1),
        ("Zeta", 1, 1),
    ]
    .map(|(t, n, c)| (t.to_owned(), n, c));
    // Da igual por dónde se corte: ni repite, ni se salta, ni parte un cómic.
    for rows in 1..8 {
        assert_eq!(all(&[], rows), expected, "tramos de {rows}");
    }
    assert_eq!(all(&[3], 5), expected[3..4]);
    let two = all(&[1, 3], 2);
    assert_eq!(two.len(), 4);
    assert_eq!(two[0], ("Akira".to_owned(), 2, 1));
}

/// Qué foto le toca a cada archivo, y si es solo suya.
#[test]
fn la_foto_con_la_que_se_publico() {
    let photo = |id, album| Message {
        album,
        picture: Some(Picture::Photo),
        ..text(id, "")
    };
    let in_album = |id, name| Message {
        album: Some(5),
        ..file(id, name)
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    store.add_chat(1, "Cómics").unwrap();
    let link = |id, word: &str| Message {
        picture: Some(Picture::Preview),
        ..text(id, &format!("{word}\nhttps://mega.nz/file/abc{id}"))
    };
    let all = [
        file(1, "Sin foto 01.cbr"),
        // Una foto con su sinopsis y su archivo, y otro que abre un texto.
        photo(10, None),
        text(11, "Un detective gato"),
        file(12, "Blacksad 01.cbr"),
        text(13, "Ahora, otra cosa"),
        file(14, "Corto Maltés 01.cbr"),
        // Una para toda la serie.
        photo(20, None),
        file(21, "Saga 01.cbr"),
        file(22, "Saga 02.cbr"),
        // En el mismo álbum; la primera es la portada.
        photo(30, Some(5)),
        photo(31, Some(5)),
        in_album(32, "Pluto 03.cbz"),
        file(33, "Monster 01.cbz"),
        // La vista previa de un enlace es solo del enlace.
        link(40, "Akira"),
        file(41, "Nausicaä 01.cbz"),
    ];
    store.upsert(1, &all).unwrap();
    let searcher = Searcher::open(&path).unwrap();
    let shot = |q: &str| {
        let o = searcher.search(q, &Filter::default()).unwrap();
        let s = &o.results[0].sources[0];
        let shot = searcher.picture(&[s.parts[0].item]).unwrap();
        shot.map(|s| (s.msg, s.exact))
    };
    assert_eq!(shot("sin foto"), None);
    assert_eq!(shot("blacksad"), Some((10, true)));
    assert_eq!(shot("corto maltes"), None);
    assert_eq!(shot("saga 2"), Some((20, false)));
    assert_eq!(shot("pluto"), Some((30, true)));
    assert_eq!(shot("monster"), None);
    assert_eq!(shot("akira"), Some((40, true)));
    assert_eq!(shot("nausicaa"), None);
    store.delete(1, &[10]).unwrap();
    assert_eq!(shot("blacksad"), None);
    store.remove_chat(1).unwrap();
}

/// Al actualizar, los nombres se vuelven a leer y se olvidan las búsquedas sin fruto.
#[test]
fn un_indice_anterior_se_pone_al_dia() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    store.add_chat(1, "Cómics").unwrap();
    let file = Message {
        id: 1,
        file: Some(FileInfo {
            name: "01_02 Memorias del faro.pdf".into(),
            size: 1,
        }),
        ..Message::default()
    };
    store.upsert(1, &[file]).unwrap();
    drop(store);
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch(
        "DROP INDEX items_title;
         CREATE INDEX items_title ON items(title_key, num, chat_id);
         ALTER TABLE items DROP COLUMN kind;
         ALTER TABLE items DROP COLUMN ext;
         DROP TABLE checks;
         DROP TABLE secrets;
         ALTER TABLE editions DROP COLUMN main;
         ALTER TABLE finds DROP COLUMN trust;
         UPDATE items SET title_key = '1';
         INSERT INTO finds VALUES('1', 2, 0, '', '', NULL, '', '', '', 0);
         INSERT INTO finds VALUES('memoriasdelfaro', 2, 0, 'Algo', '', NULL, '', '', 'https://x.es', 0);
         PRAGMA user_version = 6;",
    )
    .unwrap();
    drop(Store::open(&path).unwrap());
    let read = |sql: &str| old.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(read("SELECT title_key FROM items"), "memoriasdelfaro");
    assert_eq!(read("SELECT group_concat(title) FROM finds"), "Algo");
    let found = Searcher::open(&path).unwrap();
    let found = found.search("memorias faro", &Filter::default()).unwrap();
    assert_eq!(found.results.len(), 1);
}

#[test]
fn una_imagen_no_es_un_comic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    store.add_chat(1, "Cómics").unwrap();
    let file = |id: i64, name: &str| Message {
        id,
        file: Some(FileInfo {
            name: name.into(),
            size: 1,
        }),
        picture: Some(Picture::Preview),
        ..Message::default()
    };
    let bare = Message {
        picture: None,
        ..file(2, "El faro 01.cbr")
    };
    let all = [file(1, "0124IM219.jpg"), bare, file(3, "Presentación.mp4")];
    store.upsert(1, &all).unwrap();
    let check = || {
        let s = Searcher::open(&path).unwrap();
        let faro = s.search("faro", &Filter::default()).unwrap();
        let item = faro.results[0].sources[0].parts[0].item;
        // La imagen es la portada del que la sigue.
        let shot = s.picture(&[item]).unwrap().unwrap();
        assert_eq!((shot.msg, shot.exact), (1, true));
    };
    assert_eq!(store.item_count().unwrap(), 1);
    check();
    drop(store);

    // Como los guardaba la versión anterior.
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch(
        "DROP INDEX items_title;
         CREATE INDEX items_title ON items(title_key, num, chat_id);
         ALTER TABLE items DROP COLUMN kind;
         ALTER TABLE items DROP COLUMN ext;
         DROP TABLE checks;
         DROP TABLE secrets;
         ALTER TABLE editions DROP COLUMN main;
         ALTER TABLE finds DROP COLUMN trust;
         INSERT INTO items VALUES(90, 1, 1, 0, 0, NULL, '0124IM219.jpg', NULL, 1, '0124im219', NULL, NULL);
         INSERT INTO items VALUES(91, 1, 3, 0, 0, NULL, 'Presentación.mp4', NULL, 1, 'presentacion', NULL, NULL);
         UPDATE pictures SET photo = 0;
         PRAGMA user_version = 7;",
    )
    .unwrap();
    assert_eq!(Store::open(&path).unwrap().item_count().unwrap(), 1);
    check();
}

/// Al quitar un chat, sus números no pasan a los archivos de otro.
#[test]
fn los_numeros_no_se_repiten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    let file = |name: &str| Message {
        id: 1,
        file: Some(FileInfo {
            name: name.into(),
            size: 1,
        }),
        ..Message::default()
    };
    let item = |q: &str| {
        let s = Searcher::open(&path).unwrap();
        let found = s.search(q, &Filter::default()).unwrap();
        found.results[0].sources[0].parts[0].item
    };
    store.add_chat(1, "Uno").unwrap();
    store.upsert(1, &[file("El faro 01.cbr")]).unwrap();
    let old = item("faro");
    store.remove_chat(1).unwrap();
    store.add_chat(2, "Otro").unwrap();
    store.upsert(2, &[file("La isla 01.cbr")]).unwrap();
    assert_ne!(item("isla"), old);
}

/// Un mensaje con enlace puede llevar un vídeo que antes no se pedía.
#[test]
fn faltan_los_que_solo_tienen_el_enlace() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("t.db")).unwrap();
    store.add_chat(1, "Cine").unwrap();
    let file = |id: i64, name: &str, text: &str| Message {
        id,
        text: text.into(),
        file: Some(FileInfo {
            name: name.into(),
            size: 1,
        }),
        ..Message::default()
    };
    let link = "El faro\nhttps://mega.nz/file/abc";
    let all = [file(1, "El faro.mp4", link), file(2, "El faro.cbr", "")];
    store.upsert(1, &all).unwrap();
    assert_eq!(store.item_count().unwrap(), 2);
    assert_eq!(store.gaps(1, 3, 10).unwrap(), [1]);
    assert_eq!(store.gap_count(1, 3).unwrap(), 1);
}

/// Se guardan solo los tipos pedidos, y se busca solo en los elegidos.
#[test]
fn cada_tipo_por_su_lado() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    store.add_chat(1, "Mezcla").unwrap();
    let file = |id: i64, name: &str| Message {
        id,
        file: Some(FileInfo {
            name: name.into(),
            size: 1,
        }),
        ..Message::default()
    };
    let photo = Message {
        text: "El faro del fin del mundo".into(),
        picture: Some(Picture::Photo),
        ..file(1, "El faro.jpg")
    };
    let all = [
        photo,
        file(2, "El faro 01.cbr"),
        file(3, "El faro 02.zip"),
        file(4, "El faro.mp4"),
        file(5, "El faro.mp4"),
        file(6, "El faro.mp3"),
    ];
    store.upsert(1, &all).unwrap();
    assert_eq!(store.item_count().unwrap(), 2, "lo demás no se ha pedido");
    store.keep(Kinds::all());
    store.upsert(1, &all).unwrap();
    assert_eq!(store.item_count().unwrap(), 6);

    let s = Searcher::open(&path).unwrap();
    let names = |kinds: &[Kind], text: &str| {
        let filter = Filter {
            kinds: kinds.iter().copied().collect(),
            ..Filter::default()
        };
        let results = if text.is_empty() {
            let parts = s.stretches(&filter, 100).unwrap();
            let read = parts.iter().flat_map(|p| s.stretch(&filter, p).unwrap());
            read.collect()
        } else {
            s.search(text, &filter).unwrap().results
        };
        let sources = results.iter().flat_map(|r| &r.sources);
        let mut names: Vec<_> = sources.map(|s| s.parts[0].name.clone()).collect();
        names.sort();
        (results.len(), names.join(", "))
    };
    for text in ["", "faro", "fin del mundo"] {
        let some = |kinds: &[Kind]| names(kinds, text);
        assert_eq!(some(&[Kind::Comic]), (1, "El faro 01.cbr".into()), "{text}");
        assert_eq!(some(&[Kind::Archive]).1, "El faro 02.zip", "{text}");
        assert_eq!(some(&[Kind::Image]).1, "El faro.jpg", "{text}");
        assert_eq!(some(&[Kind::Comic, Kind::Archive]).0, 2, "{text}");
    }
    // Dos vídeos que se llaman igual no tienen por qué ser el mismo.
    assert_eq!(names(&[Kind::Video], "faro").0, 2);
    assert_eq!(names(&Kind::ALL, "").0, 6);
    // Que se guarde la foto no le quita la portada al cómic que la sigue.
    let comic = s.search("faro 1", &Filter::default()).unwrap();
    let item = comic.results[0].sources[0].parts[0].item;
    assert_eq!(s.picture(&[item]).unwrap().map(|s| s.msg), Some(1));
}

/// Dentro de un tipo se pueden quitar extensiones, buscando y en el catálogo.
#[test]
fn se_quitan_extensiones() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("i.db");
    let mut store = Store::open(&path).unwrap();
    store.add_chat(1, "Cómics").unwrap();
    let names = [
        "Batman 1.cbr",
        "Batman 2.pdf",
        "Batman 3.pdf",
        "Batman 4.zip",
    ];
    let all = names.iter().zip(1..).map(|(name, id)| Message {
        id,
        file: Some(FileInfo {
            name: (*name).into(),
            size: 1,
        }),
        ..Message::default()
    });
    store.upsert(1, &all.collect::<Vec<_>>()).unwrap();
    let s = Searcher::open(&path).unwrap();
    let exts = s.extensions().unwrap();
    assert_eq!(exts[0], (Kind::Comic, "pdf".into(), 2));
    assert_eq!(exts.len(), 3);
    let filter = Filter {
        without: vec!["pdf".into(), "o'dd".into()],
        ..Filter::default()
    };
    for q in ["batman", "batmn"] {
        let found = s.search(q, &filter).unwrap().results;
        let names: Vec<_> = found.iter().map(|r| &r.sources[0].parts[0].name).collect();
        assert_eq!(names.len(), 2, "{q}: {names:?}");
        assert!(names.iter().all(|n| !n.ends_with("pdf")));
    }
    let parts = s.stretches(&filter, 100).unwrap();
    let shown: usize = parts
        .iter()
        .map(|p| s.stretch(&filter, p).unwrap().len())
        .sum();
    assert_eq!(shown, 2);
}
