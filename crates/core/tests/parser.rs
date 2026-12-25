//! Nombres con los formatos habituales. Son inventados a partir de esos
//! formatos; los reales que vayan fallando se añaden aquí.

use tdl_core::Range;
use tdl_core::parser::{ParsedName, parse};

fn show(p: &ParsedName) -> String {
    let mut s = p.title.clone();
    let mut add = |tag: &str, v: Option<String>| {
        if let Some(v) = v {
            s.push_str(&format!(" | {tag}={v}"));
        }
    };
    add("sub", (!p.subtitle.is_empty()).then(|| p.subtitle.clone()));
    add("n", p.issue.map(|r| r.to_string()));
    add("vol", p.volume.map(|r| r.to_string()));
    add("año", p.year.map(|y| y.to_string()));
    add("lang", p.lang.map(str::to_owned));
    add("ext", (!p.ext.is_empty()).then(|| p.ext.clone()));
    add("part", p.part.map(|n| n.to_string()));
    add("all", p.complete.then(|| "sí".to_owned()));
    s
}

#[test]
fn nombres_habituales() {
    let cases = [
        (
            "Batman - Año Uno (2005) [CRG].cbr",
            "Batman - Año Uno | año=2005 | ext=cbr",
        ),
        (
            "Ultimate Spiderman #001 (de 160) [Grupo].cbr",
            "Ultimate Spiderman | n=1 | ext=cbr",
        ),
        ("Spawn_023_by_Fulano.cbz", "Spawn | n=23 | ext=cbz"),
        ("Watchmen 01 de 12.cbr", "Watchmen | n=1 | ext=cbr"),
        (
            "The Walking Dead v03 #018 (2005) (Digital) (Grupo).cbr",
            "The Walking Dead | n=18 | vol=3 | año=2005 | ext=cbr",
        ),
        (
            "Astérix - 05 - La vuelta a la Galia.pdf",
            "Astérix | sub=La vuelta a la Galia | n=5 | ext=pdf",
        ),
        ("One Piece Tomo 45.cbz", "One Piece | vol=45 | ext=cbz"),
        (
            "Dragon Ball Vol. 1-42 Completo.rar",
            "Dragon Ball | vol=1-42 | ext=rar | all=sí",
        ),
        (
            "Superman.Red.Son.01-03.cbr",
            "Superman Red Son | n=1-3 | ext=cbr",
        ),
        ("Batman05.cbr", "Batman | n=5 | ext=cbr"),
        ("Batman-05.cbr", "Batman | n=5 | ext=cbr"),
        (
            "Akira nº 3 [Español].cbz",
            "Akira | n=3 | lang=es | ext=cbz",
        ),
        ("Akira Nº3.cbz", "Akira | n=3 | ext=cbz"),
        (
            "Batman 01 Año Uno.cbr",
            "Batman | sub=Año Uno | n=1 | ext=cbr",
        ),
        ("01 - Watchmen.cbr", "Watchmen | n=1 | ext=cbr"),
        (
            "Hellboy número 7 castellano.cbr",
            "Hellboy | n=7 | lang=es | ext=cbr",
        ),
        ("Naruto 1 al 72.zip", "Naruto | n=1-72 | ext=zip"),
        ("X-Men #1.MU.cbr", "X-Men | sub=mu | n=1 | ext=cbr"),
        (
            "Thorgal 29 El sacrificio.cbr",
            "Thorgal | sub=El sacrificio | n=29 | ext=cbr",
        ),
        (
            "Batman. La broma asesina [por Fulano].cbr",
            "Batman La broma asesina | ext=cbr",
        ),
        ("Saga 01 [ES-EN].cbr", "Saga | n=1 | lang=es | ext=cbr"),
        ("Maus (Completo).pdf", "Maus | ext=pdf | all=sí"),
        (
            "Action Comics 1000 (2018).cbr",
            "Action Comics | n=1000 | año=2018 | ext=cbr",
        ),
    ];
    check(&cases);
}

#[test]
fn numeros_que_son_titulo() {
    check(&[
        ("300.cbr", "300 | ext=cbr"),
        ("300 (1998).cbr", "300 | año=1998 | ext=cbr"),
        ("100 Balas 001.cbr", "100 Balas | n=1 | ext=cbr"),
        ("52 #12.cbr", "52 | n=12 | ext=cbr"),
        ("Spider-Man 2099.cbr", "Spider-Man 2099 | ext=cbr"),
        ("Spider-Man 2099 003.cbr", "Spider-Man 2099 | n=3 | ext=cbr"),
        (
            "Los 4 Fantásticos 012.cbr",
            "Los 4 Fantásticos | n=12 | ext=cbr",
        ),
        ("Los 4 Fantásticos.cbr", "Los 4 Fantásticos | ext=cbr"),
        ("B.P.R.D. 04.cbr", "B.P.R.D. | n=4 | ext=cbr"),
        ("2000 AD 1234.cbr", "2000 AD | n=1234 | ext=cbr"),
    ]);
}

#[test]
fn puestos_fechas_y_firmas() {
    check(&[
        (
            "01_02 Memorias del faro.pdf",
            "Memorias del faro | n=2 | ext=pdf",
        ),
        (
            "100 - 125 Superman The Man Steel - Byrne.pdf",
            "Superman The Man Steel - Byrne | n=100-125 | ext=pdf",
        ),
        (
            "01 Thor Mata Dioses #5.cbr",
            "Thor Mata Dioses | n=5 | ext=cbr",
        ),
        ("007 James Bond 03.cbr", "007 James Bond | n=3 | ext=cbr"),
        ("1995_08 Star 33.cbr", "Star | n=33 | año=1995 | ext=cbr"),
        (
            "1987 01 - The Fall 012.@canal1.cbr",
            "The Fall | n=12 | año=1987 | ext=cbr",
        ),
        ("@canal Akira 03.cbr", "Akira | n=3 | ext=cbr"),
        ("300 01 Honor.cbr", "300 | sub=Honor | n=1 | ext=cbr"),
        ("52 #12 La isla.cbr", "52 | sub=La isla | n=12 | ext=cbr"),
        ("1984.cbr", "1984 | ext=cbr"),
    ]);
}

#[test]
fn archivos_partidos() {
    check(&[
        ("Akira.part02.rar", "Akira | ext=rar | part=2"),
        ("Akira Completo.7z.003", "Akira | ext=7z | part=3 | all=sí"),
        ("Akira.r00", "Akira | ext=rar | part=2"),
        ("Akira.z01", "Akira | ext=zip | part=1"),
    ]);
}

#[test]
fn casos_degenerados() {
    // Nada de esto debe provocar un fallo ni dejar el título vacío.
    for name in [
        "01.cbr",
        "[Batman].cbr",
        "((",
        "2005.pdf",
        "___",
        "#",
        "v",
        "nº.cbr",
        "(2005).cbr",
        "- - -.cbr",
        "日本語 01.cbz",
        "é.r9ñ",
    ] {
        assert!(!parse(name).title.is_empty(), "{name}");
    }
    assert_eq!(parse("").title, "");
    assert_eq!(show(&parse("[Batman] 01.cbr")), "Batman | n=1 | ext=cbr");
    assert_eq!(show(&parse("300 [Grupo].cbr")), "300 | ext=cbr");
}

fn check(cases: &[(&str, &str)]) {
    let wrong: Vec<String> = cases
        .iter()
        .map(|(name, want)| (name, want, show(&parse(name))))
        .filter(|(_, want, got)| *want != got)
        .map(|(name, want, got)| format!("{name}\n  esperado: {want}\n  obtenido: {got}"))
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn corchetes_japoneses_y_parejas() {
    let p = parse("｢00-10｣ Retornando del infierno.pdf");
    assert_eq!(p.title, "Retornando del infierno");
    assert_eq!(p.issue, Some(Range { start: 0, end: 10 }));
    assert_eq!(parse("【81】 El faro.pdf").title, "El faro");
    assert_eq!(
        parse("El faro 1 y 2.cbr").issue,
        Some(Range { start: 1, end: 2 })
    );
}

#[test]
fn un_numero_no_dice_de_que_serie_es() {
    use tdl_core::parser::parse_at;
    let zero = parse_at("0.cbr", -5, 7);
    assert_eq!(zero.issue, Some(Range::one(0)));
    assert_ne!(zero.title_key(), parse_at("0.cbr", -5, 90).title_key());
    assert_ne!(
        parse_at("1 y 2.cbr", 1, 1).title_key(),
        parse_at("1 y 2.cbr", 1, 2).title_key()
    );
    for name in [
        "52.cbr",
        "1984.cbr",
        "El faro 01.cbr",
        "V.cbr",
        "X 01.cbr",
        "X-23 05.cbr",
        "303 #003.cbr",
        "L.E.G.I.O.N. '89 04.cbr",
        "Año 1.cbr",
    ] {
        assert_eq!(parse_at(name, 1, 1).place, None, "{name}");
    }
}
