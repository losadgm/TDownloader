//! Cuánto acierta la búsqueda cuando se describe el argumento y no el título.
//!
//!     cargo test -p tdl-core --test synopsis -- --nocapture

use std::collections::BTreeMap;

use tdl_core::{FileInfo, Filter, Ideas, Message, Searcher, Store};

/// Cada cómic como se publica: título y sinopsis, y debajo el archivo. Alrededor
/// hay series largas sin sinopsis, que solo estorban.
fn corpus(path: &std::path::Path) -> Searcher {
    let mut store = Store::open(path).unwrap();
    store.add_chat(1, "Cómics").unwrap();
    let mut messages = Vec::new();
    let mut push = |text: String, file: Option<String>| {
        let id = messages.len() as i64 + 1;
        messages.push(Message {
            id,
            date: 1_700_000_000 + id * 60,
            text,
            file: file.map(|name| FileInfo { name, size: 1000 }),
            ..Default::default()
        });
    };
    for (i, line) in include_str!("datos/sinopsis.txt").lines().enumerate() {
        let f: Vec<&str> = line.split('|').collect();
        push(format!("{}\n{}", f[1], f[2]), None);
        push(String::new(), Some(f[0].to_owned()));
        if i % 8 == 0 {
            let series = [
                "El hombre enmascarado",
                "Superman",
                "Batman",
                "El guerrero",
                "Dos amigos",
            ][i / 8];
            push(format!("Seguimos con {series}, que la disfrutéis"), None);
            for n in 1..=60 {
                push(String::new(), Some(format!("{series} {n:03}.cbr")));
            }
        }
    }
    store.upsert(1, &messages).unwrap();
    Searcher::open(path).unwrap()
}

#[test]
fn acierta_por_el_argumento() {
    let dir = tempfile::tempdir().unwrap();
    let searcher = corpus(&dir.path().join("t.db"));
    // Por tipo: preguntas, aciertos en el primer puesto y entre los cinco primeros.
    let mut score: BTreeMap<&str, [usize; 3]> = BTreeMap::new();
    for line in include_str!("datos/preguntas.txt").lines() {
        if line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('|').collect();
        let found = searcher.search(f[1], &Filter::default()).unwrap();
        let place = found
            .results
            .iter()
            .position(|r| r.sources.iter().any(|s| s.parts[0].name == f[2]));
        let s = score.entry(f[0]).or_default();
        s[0] += 1;
        s[1] += usize::from(place == Some(0));
        s[2] += usize::from(place.is_some_and(|p| p < 5));
        if place != Some(0) {
            let first = found
                .results
                .first()
                .map_or("nada", |r| r.sources[0].parts[0].name.as_str());
            println!(
                "  {}: «{}» → puesto {:?}; sale {first}",
                f[0],
                f[1],
                place.map(|p| p + 1)
            );
        }
    }
    for (kind, [n, first, five]) in &score {
        println!("{kind}: {first}/{n} a la primera, {five}/{n} entre los cinco primeros");
    }
    // Lo que ya se consigue sin ningún modelo; que no vaya a menos.
    assert_eq!(score["literal"], [12, 12, 12]);
    assert_eq!(score["formas"], [12, 12, 12]);
    assert!(score["propias"][2] >= 12, "{score:?}");
}

/// Aquí las ideas están escritas a mano: se prueba qué se hace con ellas, no lo
/// que acierta ningún modelo.
#[test]
fn las_ideas_de_un_modelo_van_delante() {
    let dir = tempfile::tempdir().unwrap();
    let searcher = corpus(&dir.path().join("t.db"));
    let ideas = Ideas {
        titles: [
            "Un título inventado",
            "Arrugas",
            "Superman: Red Son",
            "Saga",
        ]
        .map(String::from)
        .to_vec(),
        words: ["anciano", "residencia"].map(String::from).to_vec(),
    };
    let query = "un señor mayor con problemas de memoria en un asilo";
    let found = searcher
        .search_with(query, &ideas, &Filter::default())
        .unwrap();
    let titles: Vec<&str> = found
        .results
        .iter()
        .map(|r| r.info.title.as_str())
        .collect();
    assert_eq!(titles[..2], ["Arrugas", "Saga"], "{titles:?}");
    assert_eq!(titles.iter().filter(|t| **t == "Arrugas").count(), 1);
    assert!(!found.confident);

    let only = Filter {
        chats: vec![99],
        limit: 0,
        ..Filter::default()
    };
    let none = searcher.search_with(query, &ideas, &only).unwrap();
    assert!(none.results.is_empty());
}
