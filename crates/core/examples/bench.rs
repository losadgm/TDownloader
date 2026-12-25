//! Mide ingesta, arranque, memoria y latencia con un corpus sintético.
//!
//!     cargo run --release --example bench -- [archivos] [base.db]
//!
//! Con un segundo argumento conserva la base de datos, y si ya existe se salta
//! la ingesta: así se repiten las consultas en segundos.

use std::time::Instant;

use tdl_core::{Card, Cards, FileInfo, Filter, Message, Searcher, Store};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, v: &[&'a str]) -> &'a str {
        v[self.below(v.len())]
    }
    /// Pocas series acaparan casi todo, como en la realidad.
    fn skewed(&mut self, n: usize) -> usize {
        let u = self.below(1 << 24) as f64 / (1 << 24) as f64;
        (n as f64 * u.powi(3)) as usize
    }
}

const FAMOUS: &[&str] = &[
    "Batman",
    "Superman",
    "The Amazing Spider-Man",
    "X-Men",
    "Watchmen",
    "Spawn",
    "Hellboy",
    "Akira",
    "One Piece",
    "Naruto",
    "Dragon Ball",
    "Astérix",
    "Tintín",
    "Mortadelo y Filemón",
    "Blacksad",
    "Sandman",
    "The Walking Dead",
    "Los Vengadores",
    "Daredevil",
    "Hulk",
    "Thor",
    "Iron Man",
    "Flash",
    "Green Lantern",
    "Wonder Woman",
    "Aquaman",
    "Liga de la Justicia",
    "Corto Maltés",
    "Berserk",
    "100 Balas",
    "Los 4 Fantásticos",
    "Lobezno",
    "Conan el Bárbaro",
    "Predicador",
    "Saga",
    "Invencible",
];
const SYLLABLES: &[&str] = &[
    "ba", "ro", "mi", "tan", "ke", "lu", "sor", "vi", "da", "gre", "no", "pal", "shi", "ter", "ma",
    "ko", "el", "ran", "du", "fe", "lis", "tor", "ne", "bru", "ca", "xi", "zo", "hal", "ir", "um",
];
const ADJ: &[&str] = &[
    "Oscuro", "Eterno", "Rojo", "Perdido", "Final", "Secreto", "Infinito", "Salvaje", "Nocturno",
    "Caído",
];
const PROSE: &[&str] = &[
    "un",
    "detective",
    "ciudad",
    "noche",
    "héroe",
    "que",
    "busca",
    "venganza",
    "tras",
    "la",
    "muerte",
    "de",
    "su",
    "familia",
    "y",
    "descubre",
    "una",
    "conspiración",
    "en",
    "el",
    "corazón",
    "del",
    "imperio",
    "mientras",
    "guerra",
    "planeta",
    "nave",
    "robots",
    "magia",
    "reino",
    "dragón",
    "espada",
    "crimen",
];
const TAGS: &[&str] = &[
    "[CRG]",
    "[Grupo]",
    "(Digital)",
    "[ESP]",
    "[Español]",
    "[ENG]",
    "",
    "",
];
const EXTS: &[&str] = &["cbr", "cbr", "cbz", "cbz", "pdf", "rar"];

fn word(r: &mut Rng) -> String {
    let n = 2 + r.below(3);
    let mut s: String = (0..n).map(|_| r.pick(SYLLABLES)).collect();
    s[..1].make_ascii_uppercase();
    s
}

fn memory_mb() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let kb = status.lines().find_map(|l| {
        l.strip_prefix("VmRSS:")?
            .trim()
            .strip_suffix(" kB")?
            .parse::<f64>()
            .ok()
    });
    kb.unwrap_or(0.0) / 1024.0
}

fn main() -> tdl_core::Result<()> {
    let total: usize = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(500_000);
    let dir = tempfile::tempdir().expect("directorio temporal");
    let path = std::env::args()
        .nth(2)
        .map_or_else(|| dir.path().join("bench.db"), Into::into);
    let reuse = path.exists();
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);

    let mut series: Vec<String> = FAMOUS.iter().map(|s| s.to_string()).collect();
    for i in 0..25_000 {
        series.push(match i % 3 {
            0 => word(&mut r),
            1 => format!("{} {}", word(&mut r), word(&mut r)),
            _ => format!("{} {}", word(&mut r), r.pick(ADJ)),
        });
    }

    const CHATS: usize = 40;
    let t = Instant::now();
    let mut store = Store::open(&path)?;
    let mut samples = Vec::new();
    for chat in 0..CHATS {
        let chat_id = -1000 - chat as i64;
        store.add_chat(chat_id, &format!("Chat {chat}"))?;
        let mut id = 0;
        let mut done = 0;
        while done < total / CHATS && !(reuse && samples.len() >= 300) {
            let mut batch = Vec::new();
            while batch.len() < 100 {
                let s = &series[r.skewed(series.len())];
                id += 1;
                let synopsis: Vec<&str> = (0..30).map(|_| r.pick(PROSE)).collect();
                let text = format!("{s}\n{}", synopsis.join(" "));
                batch.push(Message {
                    id,
                    date: id * 60,
                    text,
                    ..Default::default()
                });
                let first = 1 + r.below(80);
                for n in first..first + 1 + r.below(20) {
                    id += 1;
                    let (tag, ext) = (r.pick(TAGS), r.pick(EXTS));
                    let name = match r.below(4) {
                        0 => format!("{s} {n:03} {tag}.{ext}"),
                        1 => format!("{s} #{n} ({}) {tag}.{ext}", 1960 + r.below(65)),
                        2 => format!("{} - {n:02} - {} {}.{ext}", s, word(&mut r), r.pick(ADJ)),
                        _ => format!("{}_{n:02}.{ext}", s.replace(' ', "_")),
                    };
                    if samples.len() < 2000 && r.below(100) == 0 {
                        samples.push((s.clone(), n));
                    }
                    let file = Some(FileInfo {
                        name,
                        size: 40_000_000,
                    });
                    batch.push(Message {
                        id,
                        date: id * 60,
                        file,
                        ..Default::default()
                    });
                    done += 1;
                }
            }
            if !reuse {
                store.upsert(chat_id, &batch)?;
            }
        }
    }
    let count = store.item_count()?;
    let secs = t.elapsed().as_secs_f64();
    if !reuse {
        println!(
            "Ingesta: {count} archivos en {secs:.1} s ({:.0}/s)",
            count as f64 / secs
        );
        let t = Instant::now();
        store.optimize()?;
        println!("Compactar: {:.1} s", t.elapsed().as_secs_f64());
    }
    drop(store);

    let mut cards = Cards::open(&path)?;
    let t = Instant::now();
    let pending = cards.pending("banco", 4000)?;
    println!(
        "Ver qué series no tienen ficha: {:.0} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    let t = Instant::now();
    for s in &pending {
        let summary: Vec<&str> = (0..120).map(|_| r.pick(PROSE)).collect();
        let card = Card {
            source: "Banco".into(),
            title: s.title.clone(),
            aliases: (0..6)
                .map(|_| format!("{} {}", word(&mut r), word(&mut r)))
                .collect(),
            summary: summary.join(" "),
            ..Card::default()
        };
        cards.save(&s.key, "banco", &[card])?;
    }
    println!(
        "Guardar {} fichas: {:.1} s",
        pending.len(),
        t.elapsed().as_secs_f64()
    );
    drop(cards);
    let mb = std::fs::metadata(&path).map_or(0.0, |m| m.len() as f64 / 1e6);
    println!("Base de datos: {mb:.0} MB");

    let before = memory_mb();
    let t = Instant::now();
    let searcher = Searcher::open(&path)?;
    println!(
        "Abrir para buscar: {:.0} ms",
        t.elapsed().as_secs_f64() * 1e3
    );

    let typo = |s: &str| {
        let mut c: Vec<char> = s.chars().collect();
        if c.len() > 5 {
            c.swap(2, 3);
        }
        c.into_iter().collect::<String>()
    };
    let take = |f: &dyn Fn(&(String, usize)) -> String| {
        samples.iter().take(300).map(f).collect::<Vec<_>>()
    };
    let famous = || FAMOUS.iter().map(|s| s.to_string());
    let groups: Vec<(&str, Vec<String>)> = vec![
        ("serie y número", take(&|(s, n)| format!("{s} {n}"))),
        ("solo serie", take(&|(s, _)| s.clone())),
        ("series famosas", famous().collect()),
        ("con errata", take(&|(s, n)| format!("{} {n}", typo(s)))),
        (
            "tecleando",
            famous()
                .flat_map(|s| {
                    let c: Vec<char> = s.chars().collect();
                    (1..=c.len())
                        .map(|n| c[..n].iter().collect::<String>())
                        .collect::<Vec<_>>()
                })
                .collect(),
        ),
        (
            "palabras sueltas",
            vec![
                "oscuro",
                "eterno rojo",
                "digital",
                "español pdf",
                "crg",
                "cbr",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        ),
        (
            "sinopsis",
            vec![
                "detective venganza familia",
                "dragón espada reino magia",
                "batman conspiración imperio",
                "nave robots planeta guerra",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        ),
        (
            "sin resultados",
            vec![
                "qwertyuiop asdfghjk",
                "batman zzzzxxxx 5",
                "wolframio inexistente 12",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        ),
    ];
    println!(
        "\n{:<18} {:>5} {:>8} {:>8} {:>8}  peor consulta",
        "Consulta (ms)", "n", "p50", "p95", "máx"
    );
    for (label, queries) in groups {
        for (suffix, filter) in [
            ("", Filter::default()),
            (
                " (1 chat)",
                Filter {
                    chats: vec![-1003],
                    limit: 0,
                    ..Filter::default()
                },
            ),
        ] {
            let mut times: Vec<(f64, &str)> = queries
                .iter()
                .map(|q| {
                    let t = Instant::now();
                    std::hint::black_box(searcher.search(q, &filter).expect("búsqueda"));
                    (t.elapsed().as_secs_f64() * 1e3, q.as_str())
                })
                .collect();
            times.sort_by(|a, b| a.0.total_cmp(&b.0));
            let at = |p: f64| times[((times.len() - 1) as f64 * p) as usize].0;
            let (max, worst) = times[times.len() - 1];
            println!(
                "{:<27} {:>4} {:>7.1} {:>8.1} {:>8.1}  {worst}",
                format!("{label}{suffix}"),
                times.len(),
                at(0.5),
                at(0.95),
                max
            );
        }
    }
    for (label, filter) in [
        ("todo", Filter::default()),
        (
            "1 chat",
            Filter {
                chats: vec![-1003],
                limit: 0,
                ..Filter::default()
            },
        ),
    ] {
        let t = Instant::now();
        let parts = searcher.stretches(&filter, 60)?;
        let counted = t.elapsed().as_secs_f64() * 1e3;
        let n: u64 = parts.iter().map(|p| p.files).sum();
        let mut times = Vec::new();
        for part in parts.iter().step_by(parts.len() / 100 + 1) {
            let t = Instant::now();
            searcher.stretch(&filter, part)?;
            times.push(t.elapsed().as_secs_f64() * 1e3);
        }
        let worst = times.iter().copied().fold(0.0, f64::max);
        println!(
            "Catálogo ({label}, {n}): repartir {counted:.1} ms, primer tramo {:.1}, peor {worst:.1}",
            times[0]
        );
    }
    println!(
        "\nMemoria del proceso: {:.0} MB antes de abrir, {:.0} MB tras buscar",
        before,
        memory_mb()
    );
    Ok(())
}
