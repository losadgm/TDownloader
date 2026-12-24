//! Enseña lo que se encuentra de unos títulos, preguntando de verdad:
//!
//!     cargo run -p tdl-metadata --example ficha -- "Hijo Rojo" Blacksad

use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use tdl_core::{FileInfo, Message, Searcher, Store};
use tdl_metadata::{Ask, Web, start};

fn main() {
    let titles: Vec<String> = std::env::args().skip(1).collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    store.add_chat(1, "Cómics").unwrap();
    let file = |(i, t): (usize, &String)| Message {
        id: i as i64 + 1,
        file: Some(FileInfo {
            name: format!("{t}.cbr"),
            size: 1,
        }),
        ..Default::default()
    };
    let messages: Vec<Message> = titles.iter().enumerate().map(file).collect();
    store.upsert(1, &messages).unwrap();
    let begin = Instant::now();
    let (tx, rx) = channel();
    let ask = start(&path, Arc::new(Web::default()), move |s| {
        let _ = tx.send(s.to_owned());
    })
    .unwrap();
    ask.send(Ask::Enable(true)).unwrap();
    let searcher = Searcher::open(&path).unwrap();
    let mut found = 0;
    // Quien no tenga ficha no avisa: se deja de esperar cuando hay silencio.
    while let Ok(series) = rx.recv_timeout(Duration::from_secs(40)) {
        found += 1;
        let Some(c) = searcher.card(&series).unwrap() else {
            continue;
        };
        let short: String = c.summary.chars().take(150).collect();
        println!(
            "{series} → {} · {} · {:?} · {}\n   {}\n   {short}\n   {}",
            c.source,
            c.title,
            c.year,
            c.authors.join(", "),
            c.aliases
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(" | "),
            c.url
        );
    }
    println!("{found} de {} en {:.0?}", titles.len(), begin.elapsed());
}
