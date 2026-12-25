//! Fichas: qué se pregunta, qué se guarda y cómo ayudan a buscar.

use tdl_core::{
    Card, Cards, Check, Edition, FileInfo, Filter, Issue, Message, Outcome, Searcher, Store, Tier,
    Trust, Wanted,
};
use tempfile::TempDir;

const COMICS: i64 = 1;
const TRABAJO: i64 = 2;

fn setup() -> (TempDir, Cards, Searcher) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut store = Store::open(&path).unwrap();
    store.add_chat(COMICS, "Cómics").unwrap();
    store.add_chat(TRABAJO, "Trabajo").unwrap();
    let files = |names: &[&str]| -> Vec<Message> {
        let one = |(i, name): (usize, &&str)| Message {
            id: i as i64 + 1,
            date: 1_700_000_000,
            file: Some(FileInfo {
                name: (*name).into(),
                size: 1000,
            }),
            ..Default::default()
        };
        names.iter().enumerate().map(one).collect()
    };
    let comics = files(&[
        "Superman - Hijo Rojo 01.cbr",
        "Superman - Hijo Rojo 02.cbr",
        "Superman - Hijo Rojo 03.cbr",
        "Superman 01.cbr",
        "Arrugas.pdf",
        "Blacksad 01.cbz",
        "Blacksad 02.cbz",
    ]);
    store.upsert(COMICS, &comics).unwrap();
    let work = files(&["Contrato de alquiler.pdf", "Nómina mayo.pdf"]);
    store.upsert(TRABAJO, &work).unwrap();
    let searcher = Searcher::open(&path).unwrap();
    (dir, Cards::open(&path).unwrap(), searcher)
}

fn red_son() -> Card {
    Card {
        source: "Wikipedia".into(),
        title: "Superman: Hijo Rojo".into(),
        aliases: vec!["Superman: Red Son".into()],
        summary: "La nave de Kal-El aterriza en una granja colectiva de Ucrania.".into(),
        authors: vec!["Mark Millar".into(), "Dave Johnson".into()],
        year: Some(2003),
        ..Card::default()
    }
}

const SERIES: &str = "supermanhijorojo";

fn first(o: &Outcome) -> Option<&str> {
    o.results.first().map(|r| r.info.title.as_str())
}

#[test]
fn solo_se_pregunta_por_comics_y_una_vez() {
    let (_dir, mut cards, _) = setup();
    let titles = |cards: &Cards, source: &str| -> Vec<String> {
        let all = cards.pending(source, 10).unwrap();
        all.into_iter().map(|s| s.title).collect()
    };
    // Las de más archivos primero, y nada del chat del trabajo.
    let all = ["Superman - Hijo Rojo", "Blacksad", "Arrugas", "Superman"];
    assert_eq!(titles(&cards, "a"), all);
    cards.save(SERIES, "a", &[red_son()]).unwrap();
    cards.save("arrugas", "a", &[]).unwrap();
    assert_eq!(titles(&cards, "a"), ["Blacksad", "Superman"]);
    assert_eq!(titles(&cards, "b"), all);
    assert!(cards.asked("arrugas", "a").unwrap() && !cards.asked("arrugas", "b").unwrap());
}

#[test]
fn se_encuentra_por_otro_nombre() {
    let (_dir, mut cards, searcher) = setup();
    let find = |q: &str| searcher.search(q, &Filter::default()).unwrap();
    assert_ne!(
        find("red son").results.first().map(|r| r.tier),
        Some(Tier::Series)
    );
    cards.save(SERIES, "a", &[red_son()]).unwrap();
    let found = find("Red Son");
    assert_eq!(first(&found), Some("Superman - Hijo Rojo"));
    assert_eq!(found.results.len(), 3);
    assert!(found.corrected.is_none());
    let found = find("red son 2");
    assert_eq!(found.results[0].info.issue.map(|n| n.start), Some(2));
    assert!(found.confident);
    // El título propio sigue mandando sobre el de una ficha.
    assert_eq!(first(&find("superman")), Some("Superman"));
}

#[test]
fn se_encuentra_por_la_sinopsis_y_los_autores() {
    let (_dir, mut cards, searcher) = setup();
    cards.save(SERIES, "a", &[red_son()]).unwrap();
    for q in ["una nave que cae en ucrania", "mark millar"] {
        let found = searcher.search(q, &Filter::default()).unwrap();
        assert_eq!(first(&found), Some("Superman - Hijo Rojo"), "{q}");
        assert_eq!(found.results[0].tier, Tier::Approx);
        let snippet = found.results[0].snippet.as_deref().unwrap_or("");
        assert!(snippet.contains("Kal-El"), "{q}: {snippet}");
    }
    let only = Filter {
        chats: vec![TRABAJO],
        limit: 0,
        ..Filter::default()
    };
    let found = searcher.search("mark millar", &only).unwrap();
    assert!(found.results.is_empty());
}

#[test]
fn lo_descartado_no_vuelve() {
    let (_dir, mut cards, searcher) = setup();
    let other = Card {
        source: "Otra".into(),
        ..Card::default()
    };
    cards
        .save(SERIES, "a", &[other.clone(), red_son()])
        .unwrap();
    // Se enseña antes la que tiene sinopsis.
    assert_eq!(searcher.card(SERIES).unwrap(), Some(red_son()));
    cards.reject(SERIES, "Wikipedia").unwrap();
    assert_eq!(searcher.card(SERIES).unwrap(), Some(other));
    cards.save(SERIES, "a", &[red_son()]).unwrap();
    for q in ["red son", "mark millar"] {
        let found = searcher.search(q, &Filter::default()).unwrap();
        assert!(
            found
                .results
                .iter()
                .all(|r| r.tier == Tier::Approx && r.snippet.is_none()),
            "{q}"
        );
    }
}

/// La ingesta y las fichas escriben a la vez, cada una por su conexión.
#[test]
fn escribir_a_la_vez_no_pierde_nada() {
    let (dir, mut cards, _) = setup();
    let mut store = Store::open(&dir.path().join("t.db")).unwrap();
    let before = store.item_count().unwrap();
    let writer = std::thread::spawn(move || {
        for n in 0..300 {
            let card = Card {
                source: "Otra".into(),
                ..red_son()
            };
            cards.save(&format!("serie{n}"), "a", &[card]).unwrap();
        }
    });
    for n in 0..300 {
        let new = Message {
            id: 1000 + n,
            text: "Sinopsis".into(),
            file: Some(FileInfo {
                name: format!("Batman {n}.cbr"),
                size: 1,
            }),
            ..Default::default()
        };
        store.upsert(COMICS, &[new]).unwrap();
    }
    writer.join().unwrap();
    assert_eq!(store.item_count().unwrap(), before + 300);
}

#[test]
fn lo_oculto_ayuda_a_buscar_pero_no_se_ve() {
    let (_dir, mut cards, searcher) = setup();
    let hidden = Card {
        hidden: true,
        ..red_son()
    };
    cards.save(SERIES, "a", &[hidden]).unwrap();
    assert_eq!(searcher.card(SERIES).unwrap(), None);
    let found = searcher.search("red son", &Filter::default()).unwrap();
    assert_eq!(first(&found), Some("Superman - Hijo Rojo"));
    assert!(
        cards
            .names(SERIES)
            .unwrap()
            .contains(&"Superman: Red Son".into())
    );
}

#[test]
fn cada_archivo_con_su_edicion_y_su_numero() {
    let (_dir, mut cards, searcher) = setup();
    let wanted = |num, year| Wanted {
        series: "blacksad".into(),
        title: "Blacksad".into(),
        num,
        year,
        ..Wanted::default()
    };
    let norma = Edition {
        id: 7,
        name: "Blacksad".into(),
        publisher: "Norma Editorial".into(),
        year: Some(2000),
        issues: 2,
        ..Edition::default()
    };
    let issue = |id: i64, number: &str, title: &str| Issue {
        id,
        number: number.into(),
        title: title.into(),
        ..Issue::default()
    };
    assert_eq!(searcher.issue(&wanted(Some(2), None)).unwrap(), None);
    cards.save_edition(&wanted(None, None), &norma).unwrap();
    let list = [issue(70, "1", "Sombras"), issue(71, "2", "Arctic-Nation")];
    cards.save_issues(7, &list).unwrap();
    let detail = Issue {
        detailed: true,
        writers: vec!["Juan Díaz Canales".into()],
        ..list[1].clone()
    };
    cards.save_issues(7, std::slice::from_ref(&detail)).unwrap();
    // Volver a leer la lista no borra lo que se sabía de más.
    cards.save_issues(7, &list).unwrap();
    let (e, found) = searcher.issue(&wanted(Some(2), None)).unwrap().unwrap();
    assert_eq!((e, found), (norma.clone(), Some(detail)));
    let (_, other) = searcher.issue(&wanted(Some(9), None)).unwrap().unwrap();
    assert_eq!(other, None);
    // Un álbum que se llama por su título.
    let album = Wanted {
        series: "arcticnation".into(),
        title: "Arctic Nation".into(),
        ..Wanted::default()
    };
    cards.save_edition(&album, &norma).unwrap();
    let (_, by_title) = searcher.issue(&album).unwrap().unwrap();
    assert_eq!(by_title.unwrap().number, "2");
    // Con otro año es otra edición, y una descartada no vuelve.
    assert_eq!(searcher.issue(&wanted(Some(2), Some(2010))).unwrap(), None);
    cards.reject_edition(&wanted(None, None), 7).unwrap();
    cards.save_edition(&wanted(None, None), &norma).unwrap();
    assert_eq!(searcher.issue(&wanted(Some(2), None)).unwrap(), None);
    assert_eq!(cards.rejected_editions(&wanted(None, None)).unwrap(), [7]);
}

#[test]
fn cada_archivo_con_lo_que_se_ha_comprobado_de_el() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    drop(Store::open(&path).unwrap());
    let mut cards = Cards::open(&path).unwrap();
    let file = |num| Wanted {
        series: "superman".into(),
        title: "Superman".into(),
        num: Some(num),
        ..Wanted::default()
    };
    let edition = |id, publisher: &str| Edition {
        id,
        name: "Superman".into(),
        publisher: publisher.into(),
        issues: 50,
        ..Edition::default()
    };
    let publisher = |cards: &Cards, num| cards.edition(&file(num)).unwrap().map(|e| e.publisher);
    let (zinco, ecc) = (edition(4, "Zinco"), edition(9, "ECC"));
    cards.save_edition(&file(1), &zinco).unwrap();
    cards.save_edition(&file(1), &ecc).unwrap();
    // Solo por el nombre no se cambia la de los demás.
    let mut check = Check {
        edition: Some(9),
        ..Check::default()
    };
    cards.save_check(&file(1), &check).unwrap();
    assert_eq!(publisher(&cards, 1).as_deref(), Some("ECC"));
    assert_eq!(publisher(&cards, 2).as_deref(), Some("Zinco"));
    check.trust = Trust::Cover;
    cards.save_check(&file(1), &check).unwrap();
    assert_eq!(publisher(&cards, 2).as_deref(), Some("ECC"));
    // Otro puede no ser de ninguna, o tener otro número del que dice.
    cards.save_check(&file(3), &Check::default()).unwrap();
    assert_eq!(publisher(&cards, 3), None);
    let issue = |id, number: &str| Issue {
        id,
        number: number.into(),
        ..Issue::default()
    };
    let both = [issue(70, "7"), issue(80, "8")];
    cards.save_issues(4, &both).unwrap();
    let odd = Check {
        edition: Some(4),
        issue: Some(80),
        trust: Trust::Label,
    };
    cards.save_check(&file(7), &odd).unwrap();
    assert_eq!(cards.issue(&zinco, &file(7)).unwrap().unwrap().number, "8");
    assert_eq!(cards.check(&file(7)).unwrap(), Some(odd));
    // Lo que sigue al número los distingue.
    let other = Wanted {
        subtitle: "La caída".into(),
        ..file(7)
    };
    assert_eq!(cards.check(&other).unwrap(), None);
    // Al descartarla se vuelve a empezar con ese.
    cards.reject_edition(&file(7), 4).unwrap();
    assert_eq!(cards.check(&file(7)).unwrap(), None);
    assert_eq!(publisher(&cards, 7).as_deref(), Some("ECC"));
}

/// En la 0.4.0 lo comprobado no distinguía subtítulos: vale para todos hasta que se
/// comprueba cada uno.
#[test]
fn lo_comprobado_antes_se_conserva() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    drop(Store::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE checks;
         CREATE TABLE checks(
           title_key TEXT NOT NULL, num INTEGER NOT NULL, year INTEGER NOT NULL,
           edition INTEGER, issue INTEGER, trust INTEGER NOT NULL,
           PRIMARY KEY(title_key, num, year)) WITHOUT ROWID;
         INSERT INTO checks SELECT 'batman', 5, 0, 9, NULL, 3;
         PRAGMA user_version = 11;",
    )
    .unwrap();
    drop(conn);
    drop(Store::open(&path).unwrap());
    let cards = Cards::open(&path).unwrap();
    let file = |subtitle: &str| Wanted {
        series: "batman".into(),
        title: "Batman".into(),
        subtitle: subtitle.into(),
        num: Some(5),
        ..Wanted::default()
    };
    let edition = |cards: &Cards, subtitle| {
        let check = cards.check(&file(subtitle)).unwrap();
        check.and_then(|c| c.edition)
    };
    assert_eq!(edition(&cards, "El regreso"), Some(9));
    let new = Check {
        edition: Some(4),
        ..Check::default()
    };
    cards.save_check(&file("La caída"), &new).unwrap();
    assert_eq!(edition(&cards, "La caída"), Some(4));
    assert_eq!(edition(&cards, "El regreso"), Some(9));
}
