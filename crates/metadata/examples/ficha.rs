//! Enseña qué cómic se cree que es cada archivo, preguntando de verdad, y deja las
//! portadas en una carpeta:
//!
//!     cargo run -p tdl-metadata --example ficha -- CARPETA "Blacksad 02.cbr" "Akira 03.cbz"

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use tdl_core::{FileInfo, Message, Searcher, Store, Wanted, parser};
use tdl_metadata::catalog::{Ask, Event, start};
use tdl_metadata::{Web, covers};

fn main() {
    let mut args = std::env::args().skip(1);
    let folder = PathBuf::from(args.next().expect("falta la carpeta"));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    store.add_chat(1, "Cómics").unwrap();
    let names: Vec<String> = args.collect();
    let file = |(i, name): (usize, &String)| Message {
        id: i as i64 + 1,
        file: Some(FileInfo {
            name: name.clone(),
            size: 1,
        }),
        ..Default::default()
    };
    let messages: Vec<Message> = names.iter().enumerate().map(file).collect();
    store.upsert(1, &messages).unwrap();
    let (tx, rx) = channel();
    let net = Arc::new(Web::default());
    // Primero, cómo se llama cada serie en otras fuentes.
    let (found, series) = channel();
    let names_of = tdl_metadata::start(&path, net.clone(), move |s| {
        let _ = found.send(s.to_owned());
    })
    .unwrap();
    names_of.send(tdl_metadata::Ask::Enable(true)).unwrap();
    while series.recv_timeout(Duration::from_secs(12)).is_ok() {}
    let ask = start(&path, folder.clone(), net, move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    // Con cuenta caben más consultas: CLAVE=…/catalogo.clave
    let token = std::env::var("CLAVE")
        .ok()
        .map(|p| std::fs::read_to_string(p).expect("la clave"));
    ask.send(Ask::Token(token.map(|t| t.trim().to_owned())))
        .unwrap();
    ask.send(Ask::Enable(true)).unwrap();
    let searcher = Searcher::open(&path).unwrap();
    for name in names {
        let begin = Instant::now();
        let w = Wanted::of(&parser::parse(&name));
        ask.send(Ask::Open(w.clone())).unwrap();
        while let Ok(e) = rx.recv_timeout(Duration::from_secs(8)) {
            match e {
                Event::Done(_) => break,
                Event::Exhausted(t) => {
                    println!("sin consultas durante {t:.0?}");
                    break;
                }
                _ => {}
            }
        }
        println!("{name} ({:.1?})", begin.elapsed());
        let cover = covers::path(&folder, &w);
        if cover.exists() {
            println!("   {}", cover.display());
        }
        if let Some(c) = searcher.card(&w.series).unwrap() {
            let short: String = c.summary.chars().take(120).collect();
            println!("   {} · {} · {short}", c.source, c.title);
        }
        let Some((e, issue)) = searcher.issue(&w).unwrap() else {
            println!("   no se encuentra");
            continue;
        };
        println!(
            "   {} · {} · {:?} · {} · {} números",
            e.name, e.publisher, e.year, e.language, e.issues
        );
        if let Some(i) = issue {
            println!(
                "   n.º {} «{}» · {} · {:?} págs. · guion {} · dibujo {} · {}",
                i.number,
                i.title,
                i.date,
                i.pages,
                i.writers.join(", "),
                i.artists.join(", "),
                i.characters.join(", ")
            );
        }
    }
}
