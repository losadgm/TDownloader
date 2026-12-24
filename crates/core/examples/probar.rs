//! Prueba el buscador con una lista de nombres, uno por línea.
//!
//!     cargo run --release --example probar -- nombres.txt
//!     cargo run --release --example probar -- nombres.txt "batman 5"
//!
//! Sin consulta, enseña cómo se interpreta cada nombre.

use tdl_core::{FileInfo, Filter, Message, ParsedName, Searcher, Store, parser};

fn describe(p: &ParsedName) -> String {
    let mut s = format!("«{}»", p.title);
    let fields = [
        (
            "título",
            (!p.subtitle.is_empty()).then(|| p.subtitle.clone()),
        ),
        ("nº", p.issue.map(|n| n.to_string())),
        ("tomo", p.volume.map(|n| n.to_string())),
        ("año", p.year.map(|n| n.to_string())),
        ("idioma", p.lang.map(str::to_owned)),
        ("formato", (!p.ext.is_empty()).then(|| p.ext.clone())),
        ("parte", p.part.map(|n| n.to_string())),
        ("completo", p.complete.then(|| "sí".to_owned())),
    ];
    for (label, value) in fields {
        if let Some(v) = value {
            s.push_str(&format!("  {label}: {v}"));
        }
    }
    s
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let list = args.next().ok_or("falta el archivo con los nombres")?;
    let query = args.collect::<Vec<_>>().join(" ");
    let content = std::fs::read_to_string(&list)?;
    let names = content.lines().map(str::trim).filter(|l| !l.is_empty());

    if query.is_empty() {
        for n in names {
            println!("{n}\n    {}", describe(&parser::parse(n)));
        }
        return Ok(());
    }

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("prueba.db");
    let mut store = Store::open(&path)?;
    store.add_chat(1, "Prueba")?;
    let messages: Vec<Message> = names
        .zip(1..)
        .map(|(n, id)| Message {
            id,
            date: id,
            file: Some(FileInfo {
                name: n.into(),
                size: 0,
            }),
            ..Default::default()
        })
        .collect();
    store.upsert(1, &messages)?;

    let found = Searcher::open(&path)?.search(&query, &Filter::default())?;
    if let Some(c) = &found.corrected {
        println!("Buscando «{c}»");
    }
    let shown = if found.confident { 1 } else { 15 };
    for r in found.results.iter().take(shown) {
        println!("[{:?}] {}", r.tier, describe(&r.info));
        for s in &r.sources {
            let missing = if s.incomplete { " (faltan partes)" } else { "" };
            println!(
                "      {} · {} parte(s){missing}",
                s.parts[0].name,
                s.parts.len()
            );
        }
    }
    println!(
        "{} resultados{}",
        found.results.len(),
        if found.confident {
            "; el primero es inequívoco"
        } else {
            ""
        }
    );
    Ok(())
}
