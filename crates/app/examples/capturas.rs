//! Recorre la aplicación en modo demostración y guarda una imagen de cada paso.
//! Escribe y pulsa como lo haría una persona, así que también sirve de prueba.
//!
//!     xvfb-run cargo run --example capturas -- CARPETA

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, Timer};
use tdl_metadata::{Failure, Net};
use tdl_telegram::sim::{self, SimOptions};
use tdownloader::update::{Hub, Release};
use tdownloader::{App, Certainty, Fetch, Offer, Options, Phase, Stage, Theme, View};

async fn sleep(ms: u64) {
    #[derive(Default)]
    struct Shared {
        done: bool,
        waker: Option<Waker>,
    }
    let shared = Rc::new(RefCell::new(Shared::default()));
    let s = shared.clone();
    Timer::single_shot(Duration::from_millis(ms), move || {
        let mut s = s.borrow_mut();
        s.done = true;
        if let Some(w) = s.waker.take() {
            w.wake();
        }
    });
    std::future::poll_fn(move |cx| {
        let mut s = shared.borrow_mut();
        if s.done {
            return Poll::Ready(());
        }
        s.waker = Some(cx.waker().clone());
        Poll::Pending
    })
    .await;
}

/// Segundos de procesador gastados hasta ahora; cero si el sistema no lo dice.
fn cpu() -> f32 {
    std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| {
            let after = s.rsplit_once(')')?.1;
            let n: Vec<f32> = after
                .split_whitespace()
                .skip(11)
                .take(2)
                .filter_map(|x| x.parse().ok())
                .collect();
            Some(n.iter().sum::<f32>() / 100.0)
        })
        .unwrap_or_default()
}

async fn until(app: &App, what: &str, ok: impl Fn() -> bool) {
    let start = Instant::now();
    while !ok() {
        if start.elapsed() > Duration::from_secs(20) {
            save(app, &std::env::temp_dir(), "tdownloader-fallo");
            let rows: Vec<_> = app.get_rows().iter().map(|r| r.title).collect();
            panic!(
                "no se llegó a: {what}; {} · {} · {rows:?}",
                app.get_sync_text(),
                app.get_sync_detail()
            );
        }
        sleep(50).await;
    }
    println!("{what}: {:.1} s", start.elapsed().as_secs_f32());
}

fn write(app: &App, text: &str) {
    for c in text.chars() {
        let text: slint::SharedString = c.into();
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn clear(app: &App) {
    (0..60).for_each(|_| write(app, "\u{8}"));
}

fn click(app: &App, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    app.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    app.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
}

/// Arrastra de un punto a otro, como quien mueve un tirador.
async fn drag(app: &App, from: (f32, f32), to: (f32, f32)) {
    let button = PointerEventButton::Left;
    let at =
        |t: f32| LogicalPosition::new(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
    let w = app.window();
    w.dispatch_event(WindowEvent::PointerMoved { position: at(0.0) });
    w.dispatch_event(WindowEvent::PointerPressed {
        position: at(0.0),
        button,
    });
    for i in 1..=10 {
        w.dispatch_event(WindowEvent::PointerMoved {
            position: at(i as f32 / 10.0),
        });
        sleep(20).await;
    }
    w.dispatch_event(WindowEvent::PointerReleased {
        position: at(1.0),
        button,
    });
    sleep(200).await;
}

/// Tiradores, plegado de los paneles, ampliación y menú.
async fn layout(app: &App, out: &Path) {
    let (w, h) = (1180.0, 720.0);
    let middle = 52.0 + (h - 52.0) / 2.0;
    drag(app, (236.0, middle), (300.0, middle)).await;
    assert_eq!(
        app.get_side_width(),
        300.0,
        "el tirador izquierdo no ensancha"
    );
    drag(app, (300.0, middle), (80.0, middle)).await;
    assert!(!app.get_sidebar_open(), "el tirador izquierdo no pliega");
    save(app, out, "11-barra-plegada");
    drag(app, (92.0, middle), (236.0, middle)).await;
    assert!(app.get_sidebar_open(), "el tirador izquierdo no despliega");
    app.set_side_width(236.0);

    drag(app, (w - 391.0, middle), (w - 500.0, middle)).await;
    assert_eq!(
        app.get_panel_width(),
        500.0,
        "el tirador derecho no ensancha"
    );
    drag(app, (w - 501.0, middle), (w - 60.0, middle)).await;
    assert!(!app.get_panel_open(), "el tirador derecho no cierra");
    save(app, out, "12-panel-cerrado");
    click(app, w - 5.0, middle);
    sleep(200).await;
    assert!(app.get_panel_open(), "la pestaña no abre el panel");
    app.set_panel_width(390.0);

    app.invoke_change_zoom(1);
    sleep(300).await;
    assert_eq!(app.get_zoom(), 1.1);
    app.invoke_change_zoom(1);
    sleep(300).await;
    save(app, out, "13-ampliada");
    app.invoke_change_zoom(0);
    sleep(300).await;
    assert_eq!(app.window().scale_factor(), 1.0);

    click(app, w - 25.0, 26.0);
    sleep(300).await;
    save(app, out, "14-menu");
    click(app, w - 180.0, 392.0);
    sleep(300).await;
    save(app, out, "14b-acerca-de");
    click(app, 20.0, 700.0);
    sleep(100).await;
    click(app, w - 25.0, 26.0);
    // Fuera del menú, para cerrarlo.
    click(app, 600.0, 600.0);
    app.invoke_set_hints(false);
    assert_eq!(app.get_hint(), "");
    app.invoke_show_toast("No se pudo abrir «/una/carpeta»: no existe".into());
    sleep(200).await;
    save(app, out, "15-aviso");

    app.window().set_size(slint::LogicalSize::new(640.0, 400.0));
    sleep(500).await;
    save(app, out, "16-minima");
    app.window().set_size(slint::LogicalSize::new(w, h));
    sleep(500).await;
    assert!(
        app.get_panel_width() < 390.0,
        "el panel no cede sitio en una ventana estrecha"
    );
    app.set_panel_width(390.0);
}

/// Mira en pantalla qué interruptores de los chats se ven encendidos.
async fn switches(app: &App, expected: &[bool]) {
    sleep(300).await;
    let image = app.window().take_snapshot().expect("captura");
    let on = |i: usize| {
        let (x, y) = (727, 353 + 65 * i);
        let p = image.as_slice()[y * image.width() as usize + x];
        // Encendido, ahí está el color de realce; apagado, el botón blanco.
        p.r.abs_diff(p.b) > 40
    };
    let seen: Vec<bool> = (0..expected.len()).map(on).collect();
    let real: Vec<bool> = app.get_chats().iter().map(|c| c.selected).collect();
    assert_eq!(real, expected, "lo elegido");
    assert_eq!(seen, expected, "lo que se ve");
}

/// Qué chats se recomiendan, según lo que se busque y con qué palabras.
async fn tastes(app: &App, out: &Path) {
    let titles = || -> Vec<String> {
        let all = app.get_chats();
        all.iter().map(|c| c.title.to_string()).collect()
    };
    app.set_view(View::Chats);
    app.invoke_set_chats_all(false);
    app.invoke_set_taste(3);
    assert_eq!(titles(), ["Música libre"]);
    app.invoke_set_taste(2);
    assert_eq!(titles(), ["Cine clásico"]);
    sleep(200).await;
    save(app, out, "11-videos");
    // Al elegirlo, el buscador enseña también los vídeos.
    let videos = || app.get_kinds().row_data(3).unwrap().on;
    assert!(!videos());
    app.invoke_select_chat(app.get_chats().row_data(0).unwrap().key, true);
    assert!(videos());

    app.invoke_set_taste(0);
    let all = titles().len();
    // Escrito en la casilla y con el botón.
    click(app, 420.0, 241.0);
    write(app, "batman -anime");
    click(app, 720.0, 241.0);
    assert!(app.get_hunting());
    until(app, "chats con esas palabras", || !app.get_hunting()).await;
    sleep(200).await;
    save(app, out, "11b-palabras");
    let first = app.get_chats().row_data(0).unwrap();
    assert!(first.kind.contains("con «batman»"), "{}", first.kind);
    assert!(titles().len() < all && !titles().contains(&"Manga y anime".into()));
    // Las mismas palabras, en los vídeos.
    app.invoke_set_taste(2);
    until(app, "vídeos con esas palabras", || !app.get_hunting()).await;
    assert_eq!(titles(), ["Cine clásico"]);
    app.invoke_set_taste(3);
    until(app, "música con esas palabras", || !app.get_hunting()).await;
    assert!(titles().is_empty());
    sleep(200).await;
    save(app, out, "11c-ninguno");
    // Al volver siguen puestas; al borrarlas, sale todo otra vez.
    app.invoke_set_taste(0);
    app.set_view(View::Search);
    sleep(100).await;
    app.set_view(View::Chats);
    sleep(100).await;
    assert_eq!(app.get_chats_words(), "batman -anime");
    click(app, 420.0, 241.0);
    write(app, &"\u{8}".repeat(13));
    assert_eq!(titles().len(), all);
    app.invoke_toggle_kind(3);
    app.set_view(View::Search);
}

/// Lo que ocupa de alto una fila.
const ROW: f32 = 78.0;

/// Sin escribir nada sale todo, y se va leyendo al bajar.
async fn catalogue(app: &App, out: &Path) {
    clear(app);
    until(app, "catálogo", || {
        app.get_note().contains("de la A a la Z") && app.get_rows().row_count() > 200
    })
    .await;
    sleep(200).await;
    assert!(!app.get_hint().is_empty(), "sin pista en el buscador");
    save(app, out, "5b-catalogo");
    // Desde el principio se sabe lo larga que es, aunque solo se haya leído el principio.
    let all = app.get_rows();
    let long = all.row_count();
    let ready = |i: usize| all.row_data(i).is_some_and(|r| !r.loading);
    assert!(ready(0) && !ready(long - 1), "lee el catálogo entero");
    let scroll = |by: f32| {
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(500.0, 400.0),
            delta_x: 0.0,
            delta_y: -by,
        });
    };
    // A buen paso no se llega nunca a ver una fila sin leer.
    for step in 1..=200 {
        scroll(120.0);
        sleep(16).await;
        let top = (step as f32 * 120.0 / ROW) as usize;
        let seen = (top..(top + 9).min(long)).all(&ready);
        assert!(seen, "se ven huecos en la fila {top}");
    }
    save(app, out, "5c-catalogo-abajo");
    // De un salto al final, y vuelta.
    scroll(1e6);
    until(app, "el final del catálogo", || ready(long - 1)).await;
    assert!(!ready(0), "no suelta lo que queda lejos");
    sleep(100).await;
    save(app, out, "5d-catalogo-final");
    scroll(-1e6);
    until(app, "el principio otra vez", || ready(0)).await;
    assert!(
        all.row_count().abs_diff(long) < long / 20,
        "cambia de tamaño"
    );

    let picks = app.get_picks();
    let note = app.get_note();
    app.invoke_pick(picks.row_data(0).unwrap().key);
    until(app, "catálogo de un chat", || app.get_note() != note).await;
    let title = picks.row_data(0).unwrap().title;
    let rows: Vec<_> = app.get_rows().iter().filter(|r| !r.loading).collect();
    assert!(!rows.is_empty() && rows.iter().all(|r| r.source.contains(title.as_str())));
    let one = app.get_note();
    app.invoke_pick(picks.row_data(1).unwrap().key);
    until(app, "catálogo de dos chats", || app.get_note() != one).await;
    app.invoke_pick_none();
    // Puede haber llegado algo nuevo entretanto.
    until(app, "catálogo entero otra vez", || {
        all.row_count().abs_diff(long) < long / 20
    })
    .await;
}

/// Un internet que solo sabe de unos pocos cómics.
#[derive(Debug)]
struct Encyclopedia;

impl Net for Encyclopedia {
    fn fetch(&self, url: &str, _: Option<&Value>) -> Result<Value, Failure> {
        std::thread::sleep(Duration::from_millis(5));
        if url.contains("comics.org") {
            return Ok(Self::catalogue(url));
        }
        if url.contains("openlibrary.org/search.json?limit=4") && url.contains("Akira") {
            return Ok(
                json!({"docs": [{"key": "/works/OL1W", "title": "Akira", "cover_i": 7,
                "author_name": ["Katsuhiro Otomo"], "publisher": ["Norma Editorial"]}]}),
            );
        }
        if !url.contains("es.wikipedia.org") || !url.contains("Hijo%20Rojo") {
            return Ok(json!({}));
        }
        let names = ["Hijo Rojo", "Superman: Hijo Rojo", "Superman Red Son"];
        let names: Vec<Value> = names.iter().map(|n| json!({"title": n})).collect();
        Ok(json!({"query": {"pages": [{
            "title": "Superman: Red Son",
            "description": "serie limitada de cómics",
            "extract": "La nave de Kal-El aterriza en una granja colectiva de Ucrania y no en Kansas. \
                Criado en la Unión Soviética, Superman se convierte en el símbolo del régimen y en el \
                sucesor de Stalin, mientras Lex Luthor intenta acabar con él.\nEl guion es de Mark \
                Millar y el dibujo, de Dave Johnson y Kilian Plunkett.",
            "langlinks": [{"lang": "fr", "title": "Superman: Fils rouge"}],
            "redirects": names,
        }]}}))
    }

    /// Una portada distinta para cada dirección.
    fn image(&self, url: &str) -> Result<Vec<u8>, Failure> {
        let seed = url
            .bytes()
            .fold(7u32, |h, b| h.wrapping_mul(31) + u32::from(b));
        // La de ese es la misma que lleva dentro el archivo.
        let red_son = url.ends_with("/1000.png");
        Ok(sim::poster(if red_son {
            RED_SON
        } else {
            1000 + i64::from(seed % 1000)
        }))
    }

    fn page(&self, url: &str) -> Result<String, Failure> {
        if !url.contains("akira") {
            return Err(Failure::Missing);
        }
        Ok(r#"<meta property="og:image" content="/akira.jpg">"#.into())
    }

    fn set_token(&self, _: Option<String>) {}

    fn has_token(&self) -> bool {
        false
    }
}

impl Encyclopedia {
    fn catalogue(url: &str) -> Value {
        let series = |id: i64, name: &str, publisher: &str, issues: u32| {
            json!({"results": [{"id": id, "name": name, "year_began": 2013, "language": "es",
                                "issue_count": issues, "publisher": {"name": publisher}}]})
        };
        let issue = |id: u32, number: String, title: &str| {
            json!({"id": id, "number": number, "title": title, "publication_date": "abril 2013",
                   "page_count": "168.000", "isbn": "978-84-15844-39-6",
                   "cover_url": format!("https://ejemplo/{id}.png")})
        };
        if url.contains("/auth/token/") {
            json!({"token": "clave-de-prueba"})
        } else if url.contains("name=Hijo%20Rojo") && url.contains("language=es") {
            series(1, "Superman: Hijo Rojo", "ECC Ediciones", 1)
        } else if url.contains("name=Batman&") && url.contains("language=es") {
            series(2, "Batman", "Editorial de prueba", 60)
        } else if url.contains("series=1&") {
            json!({"results": [issue(1000, "[nn]".into(), "")]})
        } else if url.contains("series=2&") {
            let all: Vec<Value> = (1..=60)
                .map(|n| issue(2000 + n, n.to_string(), ""))
                .collect();
            json!({"results": all})
        } else if url.contains("/issues/1000/") {
            let mut whole = issue(1000, "[nn]".into(), "");
            whole["stories"] = json!([{
                "type": {"name": "comic story"}, "script": ["Mark Millar"],
                "pencils": ["Dave Johnson", "Kilian Plunkett"], "inks": ["Andrew Robinson"],
                "characters": "Superman [Kal-El]; Lex Luthor; Wonder Woman",
                "synopsis": "La nave de Kal-El aterriza en una granja colectiva de Ucrania y no en Kansas."}]);
            whole
        } else {
            json!({"results": []})
        }
    }
}

/// Unas versiones publicadas que no salen de aquí.
#[derive(Debug, Default)]
struct Shelf {
    version: Mutex<Option<String>>,
    announced: Mutex<Vec<String>>,
    broken: AtomicBool,
}

impl Hub for Shelf {
    fn latest(&self) -> Result<Option<Release>, String> {
        let version = self.version.lock().unwrap().clone();
        Ok(version.map(|version| Release {
            version,
            file: "x".into(),
            url: "x".into(),
            sum: "x".into(),
        }))
    }
    fn alone(&self) -> bool {
        false
    }
    fn install(&self, _: &Release) -> Result<(), String> {
        std::thread::sleep(Duration::from_millis(200));
        if self.broken.load(Ordering::Relaxed) {
            return Err("La descarga ha llegado dañada. Prueba otra vez.".into());
        }
        Ok(())
    }
    fn announce(&self, version: &str, _: Box<dyn FnOnce() + Send>) {
        self.announced.lock().unwrap().push(version.into());
    }
}

thread_local! {
    static HUB: RefCell<Option<std::sync::Arc<Shelf>>> = const { RefCell::new(None) };
}

/// Buscar una versión nueva, que falle al instalarla, e instalarla.
async fn updates(app: &App, out: &Path) {
    let hub = HUB.with_borrow(Clone::clone).unwrap();
    assert!(!app.get_update_pending());
    app.invoke_renew();
    until(app, "no hay versión nueva", || {
        app.get_toast_text().contains("última versión")
    })
    .await;
    *hub.version.lock().unwrap() = Some("99.0.0".into());
    app.invoke_renew();
    until(app, "hay versión nueva", || app.get_update_pending()).await;
    assert_eq!(app.get_update_text(), "Actualizar a la versión 99.0.0");
    // Se había pedido mirarlo: no hace falta avisar en el escritorio.
    assert!(hub.announced.lock().unwrap().is_empty());
    click(app, 1180.0 - 25.0, 26.0);
    sleep(300).await;
    save(app, out, "14c-version-nueva");
    click(app, 600.0, 600.0);
    hub.broken.store(true, Ordering::Relaxed);
    app.invoke_renew();
    until(app, "falla y se puede repetir", || {
        app.get_toast_text().contains("dañada") && !app.get_update_busy()
    })
    .await;
    hub.broken.store(false, Ordering::Relaxed);
    app.invoke_renew();
    until(app, "la vuelve a encontrar", || app.get_update_pending()).await;
    app.invoke_renew();
    until(app, "versión instalada", || {
        app.get_update_text().starts_with("Reiniciar")
    })
    .await;
    assert!(!app.get_restart());
}

/// Lo que se publicó con imagen la enseña, sin pasar por el catálogo.
async fn posted(app: &App, out: &Path) {
    clear(app);
    app.invoke_set_cards(false);
    write(app, "corto maltes balada");
    until(app, "la imagen del enlace", || {
        let first = app.get_rows().row_data(0);
        first.is_some_and(|r| r.title.contains("balada") && r.has_cover)
    })
    .await;
    app.invoke_show_card(0);
    until(app, "también en su ficha", || {
        app.get_card_open() && app.get_card().has_cover
    })
    .await;
    clear(app);
    write(app, "blacksad");
    until(app, "la foto que encabeza la serie", || {
        let rows: Vec<_> = app.get_rows().iter().filter(|r| r.head).collect();
        rows.len() >= 3 && rows.iter().take(3).all(|r| r.has_cover)
    })
    .await;
    sleep(200).await;
    save(app, out, "6k-imagen-de-telegram");
    app.set_card_open(false);
    app.invoke_set_cards(true);
}

/// El mensaje de «Superman - Hijo Rojo» en su chat.
const RED_SON: i64 = 362;

/// La ficha de una serie: se busca por otro título, se abre y se descarta.
async fn card(app: &App, out: &Path) {
    clear(app);
    write(app, "red son");
    until(app, "por su título original", || {
        let first = app.get_rows().row_data(0);
        first.is_some_and(|r| r.title.contains("Hijo Rojo"))
    })
    .await;
    // En el título de la primera fila.
    click(app, 420.0, 190.0);
    until(app, "abre la ficha", || {
        let c = app.get_card();
        app.get_card_open() && c.writers == "Mark Millar" && c.trust != Certainty::Unknown
    })
    .await;
    let c = app.get_card();
    assert_eq!(c.origin, "ECC Ediciones · 2013");
    assert!(c.has_cover && !c.found_cover, "no es su primera página");
    assert_eq!(c.trust, Certainty::Sure, "{}", c.verdict);
    assert!(c.summary.starts_with("La nave") && c.characters.contains("Lex Luthor"));
    until(app, "portada en la lista", || {
        app.get_rows().row_data(0).is_some_and(|r| r.has_cover)
    })
    .await;
    sleep(200).await;
    save(app, out, "6h-ficha");
    app.invoke_reject_card();
    until(app, "descarta la edición", || {
        let c = app.get_card();
        c.origin.is_empty() && c.note.contains("no aparece")
    })
    .await;
    // La portada es suya, sea el cómic que sea.
    assert!(app.get_card().has_cover && app.get_rows().row_data(0).unwrap().has_cover);
    assert_eq!(app.get_card().trust, Certainty::Unknown);
    save(app, out, "6i-sin-ficha");
    app.invoke_open_account();
    app.invoke_account_enter("".into(), "".into());
    assert!(app.get_account_failed());
    sleep(200).await;
    save(app, out, "6j-cuenta");
    app.invoke_account_enter("alguien".into(), "secreta".into());
    until(app, "entra en el catálogo", || app.get_account_active()).await;
    app.invoke_account_drop();
    assert!(!app.get_account_active());
    app.set_account_open(false);
    app.invoke_set_cards(false);
    assert!(app.get_card().note.is_empty() && app.get_card().has_cover);
    app.set_card_open(false);
    assert!(!app.get_card_open());
}

/// Tipos de archivo, extensiones y varias descargas a la vez.
/// Un cómic con contraseña: se escribe una vez, y vale para los demás de su chat.
async fn locked(app: &App, out: &Path) {
    clear(app);
    write(app, "lucky luke");
    until(app, "los dos con contraseña", || {
        let first = app.get_rows().row_data(0);
        first.is_some_and(|r| r.title.contains("Lucky Luke 01"))
    })
    .await;
    click(app, 420.0, 190.0);
    until(app, "pide la contraseña", || {
        app.get_card_open() && app.get_card().locked
    })
    .await;
    assert!(app.get_card().password.is_empty());
    sleep(300).await;
    save(app, out, "6v-con-contrasena");
    app.invoke_unlock("mala".into());
    assert!(app.get_card().trying);
    until(app, "no es esa", || app.get_card().wrong_key).await;
    sleep(100).await;
    save(app, out, "6w-no-es-esa");
    app.invoke_unlock(format!(" {} ", sim::SECRET).into());
    until(app, "se abre", || {
        let c = app.get_card();
        !c.locked && c.password == sim::SECRET && c.has_cover && !c.found_cover
    })
    .await;
    sleep(300).await;
    save(app, out, "6x-abierto");
    click(app, 420.0, 268.0);
    until(app, "el otro, sin preguntar", || {
        let c = app.get_card();
        c.file.contains("02") && c.password == sim::SECRET && c.has_cover
    })
    .await;
    app.set_card_open(false);
}

async fn kinds(app: &App, out: &Path) {
    clear(app);
    write(app, "batman");
    until(app, "lo de batman", || app.get_rows().row_count() > 5).await;
    let on = |i| app.get_kinds().row_data(i).unwrap().on;
    assert!(on(0) && on(1) && !on(2));
    // El botón de los tipos, a la derecha.
    click(app, 700.0, 83.0);
    until(app, "sabe qué extensiones hay", || {
        app.get_kinds().row_data(0).unwrap().choice
    })
    .await;
    sleep(200).await;
    save(app, out, "6l-tipos");
    app.invoke_expand_kind(0);
    sleep(200).await;
    save(app, out, "6m-extensiones");
    let exts = app.get_exts();
    let pdf = exts.iter().position(|e| e.name == "PDF").unwrap() as i32;
    for i in (0..exts.row_count() as i32).filter(|i| *i != pdf) {
        app.invoke_toggle_ext(i);
    }
    assert!(app.get_kinds().row_data(0).unwrap().partial);
    assert_eq!(app.get_kinds().row_data(0).unwrap().detail, "Solo PDF");
    app.invoke_toggle_kind(1);
    write(app, "\u{1b}");
    clear(app);
    until(app, "solo los pdf", || {
        let rows = app.get_rows();
        rows.row_count() > 0 && rows.iter().all(|r| r.title.ends_with(".pdf"))
    })
    .await;
    save(app, out, "6n-solo-pdf");
    // Quitar la última quitaría el tipo, y sin ninguno no se puede quedar.
    app.invoke_toggle_ext(pdf);
    assert!(on(0) && app.get_exts().row_data(pdf as usize).unwrap().on);
    app.invoke_toggle_kind(2);
    app.invoke_toggle_ext(pdf);
    assert!(!on(0) && on(2) && !app.get_kinds().row_data(0).unwrap().partial);
    until(app, "aparecen las fotos ya leídas", || {
        let rows = app.get_rows();
        rows.row_count() > 0 && rows.iter().all(|r| r.title.ends_with(".jpg"))
    })
    .await;
    app.invoke_show_card(0);
    until(app, "la ficha de una foto", || {
        let c = app.get_card();
        app.get_card_open() && c.title.ends_with(".jpg") && c.has_cover && !c.found_cover
    })
    .await;
    sleep(300).await;
    assert!(app.get_card().missing.is_empty());
    save(app, out, "6o-fotos");
    app.set_card_open(false);
    app.invoke_toggle_kind(0);
    app.invoke_toggle_kind(1);
    app.invoke_toggle_kind(2);

    clear(app);
    write(app, "blacksad");
    until(app, "lo de blacksad", || {
        let rows = app.get_rows();
        rows.row_count() > 2 && rows.iter().all(|r| !r.head || r.title.contains("Blacksad"))
    })
    .await;
    // La casilla de la primera fila.
    let first = app.get_rows().row_data(0).unwrap();
    assert!(first.pickable && !first.picked);
    app.invoke_mark(first);
    assert!(app.get_rows().row_data(0).unwrap().picked);
    assert!(app.get_marked_text().starts_with("1 seleccionado"));
    app.invoke_mark_all();
    let rows = app.get_rows();
    assert!(rows.iter().all(|r| !r.head || r.picked));
    let n = rows.iter().filter(|r| r.head).count();
    assert!(app.get_marked_text().starts_with(&format!("{n} selecc")));
    sleep(200).await;
    save(app, out, "6p-seleccion");
    app.invoke_mark(rows.row_data(0).unwrap());
    assert!(!app.get_rows().row_data(0).unwrap().picked);
    app.invoke_mark_none();
    assert!(app.get_marked_text().is_empty() && app.get_rows().iter().all(|r| !r.picked));
    // El catálogo entero, que no está leído, y sin descargarlo a la primera.
    clear(app);
    until(app, "el catálogo", || app.get_rows().row_count() > 200).await;
    app.invoke_mark_all();
    until(app, "marca el catálogo entero", || {
        !app.get_marking() && !app.get_marked_text().is_empty()
    })
    .await;
    println!("{}", app.get_marked_text());
    app.invoke_get_marked();
    assert!(app.get_marked_action().starts_with("Sí, descargar"));
    save(app, out, "6q-muchos");
    app.invoke_mark_none();
    assert_eq!(app.get_downloads().row_count(), 0);
}

/// Clara, oscura y como el sistema.
async fn looks(app: &App, out: &Path) {
    let before = app.global::<Theme>().get_dark();
    let dark = |d: bool| move || app.global::<Theme>().get_dark() == d;
    app.invoke_set_look(1);
    until(app, "se ve clara", dark(false)).await;
    click(app, 1155.0, 26.0);
    sleep(300).await;
    save(app, out, "17-clara");
    write(app, "\u{1b}");
    app.invoke_set_look(2);
    until(app, "se ve oscura", dark(true)).await;
    sleep(300).await;
    save(app, out, "17-oscura");
    app.invoke_set_look(0);
    until(app, "se ve como el sistema", dark(before)).await;
}

/// Lo que el catálogo no sabe se busca en internet al abrirlo, y solo una vez.
async fn internet(app: &App, out: &Path) {
    let missing = |what: &str| app.get_card().note.contains(what);
    clear(app);
    write(app, "akira");
    until(app, "akira", || {
        let first = app.get_rows().row_data(0);
        first.is_some_and(|r| r.title.to_lowercase().contains("akira"))
    })
    .await;
    // Sin modelo, se cuenta que podría hacerse.
    app.invoke_set_cards(true);
    app.invoke_show_card(0);
    until(app, "no está en el catálogo", || {
        missing("Con un modelo de IA") && app.get_card().offer == Offer::Model
    })
    .await;
    assert!(app.get_card_open() && app.get_panel_open());
    save(app, out, "6l-sin-modelo");
    let url: slint::SharedString = SERVICE.with_borrow(|s| s.as_str().into());
    app.invoke_model_save(url, "clave".into(), "modelo-grande".into(), 0);
    until(app, "modelo puesto", || app.get_model_active()).await;
    assert_eq!(SEARCHES.load(Ordering::Relaxed), 0, "busca sin abrir nada");
    app.invoke_show_card(0);
    until(app, "lo encuentra en internet", || {
        let c = app.get_card();
        c.summary.starts_with("Neo-Tokio") && c.has_cover
    })
    .await;
    let c = app.get_card();
    assert_eq!(c.trust, Certainty::Likely, "{}", c.verdict);
    assert_eq!(
        (c.title.as_str(), c.source.as_str()),
        ("Akira nº 1", "openlibrary.org")
    );
    let listed = app.get_rows().row_data(0).unwrap().title;
    assert_eq!(c.file, listed, "debajo va el nombre del archivo");
    assert!(
        listed.starts_with("Akira") && listed.contains('.'),
        "{listed}"
    );
    assert_eq!(
        (c.authors.as_str(), c.note.as_str()),
        ("Katsuhiro Otomo", "")
    );
    until(app, "y su portada, en la lista", || {
        app.get_rows().row_data(0).is_some_and(|r| r.has_cover)
    })
    .await;
    sleep(200).await;
    save(app, out, "6m-de-internet");
    // Volver a abrirlo no gasta.
    app.invoke_show_card(0);
    sleep(600).await;
    assert_eq!(SEARCHES.load(Ordering::Relaxed), 1);
    // Los dos botones: cambiar de lado, y cerrar pulsando el que ya se ve.
    let x = app.window().size().width as f32 - 25.0;
    click(app, x - 40.0, 26.0);
    assert!(
        app.get_panel_open() && !app.get_card_open(),
        "las descargas"
    );
    sleep(100).await;
    save(app, out, "6n-descargas");
    click(app, x - 80.0, 26.0);
    assert!(app.get_panel_open() && app.get_card_open(), "la ficha");
    assert_eq!(app.get_card().title, "Akira nº 1", "la ficha se olvida");
    click(app, x - 80.0, 26.0);
    assert!(!app.get_panel_open(), "no se cierra");
    click(app, x - 80.0, 26.0);
    // Si se descarta, no queda nada, y solo se repite si se pide.
    app.invoke_reject_card();
    until(app, "no se ha encontrado nada", || {
        missing("ni en el catálogo ni en internet") && app.get_card().offer == Offer::Retry
    })
    .await;
    sleep(100).await;
    save(app, out, "6o-nada");
    app.invoke_look_again();
    // La página descartada no se vuelve a proponer: queda el nombre.
    until(app, "se busca otra vez", || {
        missing("deducido la IA") && app.get_card().title == "Akira nº 1"
    })
    .await;
    sleep(100).await;
    save(app, out, "6p-solo-el-nombre");
    assert_eq!(SEARCHES.load(Ordering::Relaxed), 2);
    app.invoke_model_drop();
    app.invoke_set_cards(false);
    app.set_card_open(false);
    clear(app);
}

/// Una descripción que no comparte palabras con la sinopsis, y el modelo.
async fn model(app: &App, out: &Path) {
    clear(app);
    write(app, "héroe volador criado por comunistas rusos");
    // Sin modelo no se ofrece nada; solo se cuenta que lo hay.
    until(app, "pista del modelo", || app.get_hint().contains("IA")).await;
    save(app, out, "6c-sin-modelo");
    assert_eq!(app.get_model_name(), "ninguno");
    assert_eq!(app.get_advice(), "");
    let url: slint::SharedString = SERVICE.with_borrow(|s| s.as_str().into());
    app.invoke_model_save(url, "clave".into(), "modelo-grande".into(), 2);
    until(app, "ofrece el modelo", || {
        app.get_advice_action() == "Preguntar"
    })
    .await;
    save(app, out, "6c-ofrece-el-modelo");
    // El foco sigue en el buscador.
    write(app, "\n");
    until(app, "el modelo lo encuentra", || {
        app.get_advice().contains("Según")
            && app
                .get_rows()
                .row_data(0)
                .is_some_and(|r| r.title.contains("Hijo Rojo"))
    })
    .await;
    save(app, out, "6d-modelo");
    chooser(app, out).await;
    app.invoke_focus_search();
    clear(app);
    until(app, "retira la ayuda", || app.get_advice().is_empty()).await;
}

/// Cambia de modelo.
async fn chooser(app: &App, out: &Path) {
    app.invoke_open_model();
    sleep(200).await;
    assert_eq!(app.get_model_name(), "modelo-grande");
    assert!(app.get_model_active());
    app.invoke_model_save("http://ejemplo.com/v1".into(), "".into(), "x".into(), 2);
    assert!(app.get_model_failed(), "admite una dirección insegura");
    let url: slint::SharedString = SERVICE.with_borrow(|s| s.as_str().into());
    app.set_model_url(url.clone());
    app.invoke_model_fetch(url.clone(), "clave".into());
    until(app, "lista de modelos", || {
        app.get_model_list().row_count() == 2
    })
    .await;
    app.invoke_model_filter("MINI".into());
    assert_eq!(app.get_model_list().row_count(), 1);
    app.invoke_model_filter("".into());
    assert_eq!(app.get_model_efforts().row_count(), 5);
    app.set_model_id("modelo-mini".into());
    app.invoke_model_picked("modelo-mini".into());
    assert_eq!(app.get_model_efforts().row_count(), 3, "auto, nada y poco");
    assert_eq!(app.get_model_effort(), 2);
    sleep(100).await;
    save(app, out, "6g-mi-servidor");
    app.invoke_model_save(url, "".into(), "modelo-mini".into(), 1);
    until(app, "modelo guardado", || {
        app.get_model_status().starts_with("Listo")
    })
    .await;
    assert!(app.get_model_spent().contains("no cobra"));
    app.invoke_model_limited("mucho".into());
    assert!(app.get_model_failed(), "admite un límite sin sentido");
    app.invoke_model_limited("1,5".into());
    assert!(!app.get_model_failed());
    assert!(app.get_model_has_key(), "no conserva la clave que ya tenía");
    app.set_model_open(false);
    app.invoke_open_model();
    assert_eq!(app.get_model_effort(), 1, "no recuerda el razonamiento");
    assert_eq!(app.get_model_limit(), "1,50");
    let size = app.window().size();
    app.window().set_size(slint::PhysicalSize::new(640, 400));
    sleep(300).await;
    save(app, out, "6g-pequena");
    app.window().set_size(size);
    sleep(300).await;
    app.set_panel_width(390.0);
    assert_eq!(app.get_model_name(), "modelo-mini");
    app.invoke_model_drop();
    assert_eq!(app.get_model_name(), "ninguno");
    app.set_model_open(false);
    sleep(100).await;
}

thread_local! {
    static SERVICE: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Veces que se ha buscado en internet.
static SEARCHES: AtomicUsize = AtomicUsize::new(0);

/// Un servicio de modelos que contesta siempre lo mismo.
fn fake_service() {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let answer = r#"{"choices":[{"message":{"content":"{\"obras\":[{\"original\":\"Superman: Red Son\",\"es\":\"Superman: Hijo Rojo\"}],\"palabras\":[]}"}}]}"#;
    let said = |v: Value| json!({"choices": [{"message": {"content": v.to_string()}}]}).to_string();
    let read = said(json!({"title": "Akira nº 1", "names": ["Akira"], "queries": []}));
    let web = said(json!({"found": [1], "covers": [1], "title": "Akira nº 1",
        "publisher": "Norma Editorial", "year": 2019, "authors": ["Katsuhiro Otomo"],
        "summary": "Neo-Tokio, 2019. Una banda de moteros se cruza con un experimento militar \
                    que despierta en uno de ellos un poder imposible de contener."}));
    let models = r#"{"data":[{"id":"modelo-grande"},{"id":"modelo-mini","reasoning":{"supported_efforts":["low","none"]}}]}"#;
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(300)))
                .unwrap();
            let (mut buf, mut got) = ([0; 8192], Vec::new());
            while let Ok(n @ 1..) = stream.read(&mut buf) {
                got.extend_from_slice(&buf[..n]);
            }
            let list = got.starts_with(b"GET /v1/models");
            let has = |what: &[u8]| got.windows(what.len()).any(|w| w == what);
            let body = if list {
                models
            } else if has(b"work out which published comic") {
                &read
            } else if has(b"complete the record of a comic") {
                SEARCHES.fetch_add(1, Ordering::Relaxed);
                &web
            } else {
                answer
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    SERVICE.set(format!("http://127.0.0.1:{port}/v1"));
}

fn save(app: &App, folder: &Path, name: &str) {
    let image = app.window().take_snapshot().expect("captura");
    let file = std::fs::File::create(folder.join(format!("{name}.png"))).expect("archivo");
    let mut png = png::Encoder::new(file, image.width(), image.height());
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()
        .and_then(|mut w| w.write_image_data(image.as_bytes()))
        .expect("png");
}

async fn tour(app: App, out: PathBuf) {
    until(&app, "pide las claves", || app.get_stage() == Stage::Keys).await;
    sleep(200).await;
    write(&app, "1234567\nmal\n");
    until(&app, "rechaza un api_hash falso", || {
        !app.get_login_error().is_empty()
    })
    .await;
    save(&app, &out, "0-claves");
    let size = app.window().size();
    app.window().set_size(slint::PhysicalSize::new(640, 400));
    sleep(300).await;
    save(&app, &out, "0-claves-pequena");
    app.window().set_size(size);
    sleep(300).await;
    // El panel ha cedido sitio en la ventana estrecha.
    app.set_panel_width(390.0);
    clear(&app);
    write(&app, "0123456789abcdef0123456789abcdef\n");
    until(&app, "pide el teléfono", || {
        app.get_stage() == Stage::Phone
    })
    .await;
    sleep(200).await;
    save(&app, &out, "1-acceso");
    write(&app, "+34600000000\n");
    until(&app, "pide el código", || app.get_stage() == Stage::Code).await;
    sleep(100).await;
    write(&app, "00000\n");
    until(&app, "rechaza un código falso", || {
        !app.get_login_error().is_empty()
    })
    .await;
    save(&app, &out, "2-codigo-erroneo");
    clear(&app);
    write(&app, "12345\n");
    until(&app, "pide la contraseña", || {
        app.get_stage() == Stage::Password
    })
    .await;
    sleep(100).await;
    write(&app, "demo\n");
    until(&app, "entra", || app.get_stage() == Stage::Inside).await;

    until(&app, "propone chats", || {
        app.get_view() == View::Chats && !app.get_analysing()
    })
    .await;
    sleep(200).await;
    save(&app, &out, "3-recomendados");
    assert!(!app.get_chats_hint().is_empty(), "sin pista en los chats");
    let first = app.get_chats().row_data(0).unwrap().key;
    app.invoke_select_chat(first.clone(), true);
    switches(&app, &[true, false, false, false]).await;
    // Pulsados con el ratón, que es como se estropeaban.
    click(&app, 740.0, 353.0);
    click(&app, 740.0, 483.0);
    switches(&app, &[false, false, true, false]).await;
    app.invoke_select_all_chats();
    switches(&app, &[true; 4]).await;
    app.invoke_select_all_chats();
    switches(&app, &[false, false, true, false]).await;
    click(&app, 740.0, 483.0);
    app.invoke_select_chat(first, true);
    switches(&app, &[true, false, false, false]).await;
    let total = app.get_chats().row_count() as i32;
    let left = format!("Seleccionar todos ({})", total - 1);
    assert_eq!(app.get_all_action(), left);
    app.invoke_select_all_chats();
    assert_eq!(app.get_selected_count(), total);
    app.invoke_select_all_chats();
    assert_eq!(
        app.get_selected_count(),
        1,
        "deshacer quita de más o de menos"
    );
    app.invoke_select_all_chats();
    app.invoke_set_chats_all(true);
    assert_eq!(app.get_selected_count(), total);
    assert!(app.get_all_action().starts_with("Seleccionar todos ("));
    sleep(300).await;
    save(&app, &out, "4-todos-los-chats");
    // «Buscar», en la barra lateral.
    click(&app, 60.0, 84.0);
    assert!(
        app.get_view() == View::Search,
        "la barra lateral no responde"
    );
    until(&app, "empieza a indexar", || {
        app.get_sync_detail().contains("listos")
    })
    .await;
    write(&app, "batm");
    until(&app, "busca mientras indexa", || {
        let rows = app.get_rows();
        rows.row_count() > 0 && rows.iter().all(|r| !r.head || r.title.contains("Batman"))
    })
    .await;
    sleep(300).await;
    save(&app, &out, "5-tecleando");
    until(&app, "termina de indexar", || {
        app.get_sync_text() == "Todo al día" && !app.get_sync_detail().starts_with("3")
    })
    .await;

    catalogue(&app, &out).await;
    write(&app, "batman 5");
    until(&app, "un único resultado", || {
        app.get_rows().row_count() == 1
    })
    .await;
    app.invoke_toggle(0);
    sleep(200).await;
    save(&app, &out, "6-inequivoco");
    app.invoke_show_all();
    until(&app, "portadas de lo que se ve", || {
        let rows: Vec<_> = app.get_rows().iter().filter(|r| r.head).take(3).collect();
        rows.iter().all(|r| r.has_cover)
    })
    .await;
    save(&app, &out, "6a-portadas");
    clear(&app);
    write(&app, "unión soviética");
    until(&app, "por sinopsis", || {
        app.get_rows()
            .row_data(0)
            .is_some_and(|r| r.title.contains("Hijo Rojo"))
    })
    .await;
    save(&app, &out, "6b-sinopsis");
    posted(&app, &out).await;
    card(&app, &out).await;
    locked(&app, &out).await;
    kinds(&app, &out).await;
    model(&app, &out).await;
    internet(&app, &out).await;
    write(&app, "akira");
    until(&app, "en partes", || {
        app.get_rows()
            .row_data(0)
            .is_some_and(|r| r.source.contains("4 partes"))
    })
    .await;
    app.invoke_get(app.get_rows().row_data(0).unwrap());
    clear(&app);
    write(&app, "asterix");
    until(&app, "serie", || app.get_rows().row_count() == 6).await;
    for r in app.get_rows().iter() {
        app.invoke_get(r);
    }
    until(&app, "descargando", || {
        app.get_rows()
            .row_data(0)
            .is_some_and(|r| r.fetch == Fetch::Active)
    })
    .await;
    save(&app, &out, "7-serie");
    let before = cpu();
    sleep(2500).await;
    println!("CPU descargando: {:.0} %", (cpu() - before) / 2.5 * 100.0);
    let id = app.get_downloads().row_data(1).unwrap().id;
    app.invoke_pause(id);
    sleep(1200).await;
    save(&app, &out, "8-descargas");
    app.invoke_resume(id);
    until(&app, "descarga todo", || {
        app.get_downloads().iter().all(|d| d.phase == Phase::Done)
    })
    .await;
    save(&app, &out, "9-terminadas");
    let picks = app.get_picks();
    assert!(picks.row_count() > 1);
    app.invoke_pick(picks.row_data(0).unwrap().key);
    sleep(300).await;
    assert!(app.get_any_picked());
    save(&app, &out, "10-filtro");
    app.invoke_pick_none();
    layout(&app, &out).await;
    tastes(&app, &out).await;
    looks(&app, &out).await;
    updates(&app, &out).await;
    slint::quit_event_loop().unwrap();
}

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("falta la carpeta de salida"));
    std::fs::create_dir_all(&out).expect("carpeta de salida");
    let data = tempfile::tempdir().expect("carpeta temporal");
    // Restos de una sesión anterior: se abre con ellos.
    let layout = data.path().join("ventana.conf");
    std::fs::write(&layout, "barra_ancho = 236\npanel_ancho = 401\n").unwrap();
    let hub = std::sync::Arc::new(Shelf::default());
    let options = Options {
        demo: Some(SimOptions {
            keyless: true,
            ..SimOptions::demo(data.path().join("sesion"))
        }),
        data: data.path().into(),
        downloads: data.path().join("descargas"),
        net: std::sync::Arc::new(Encyclopedia),
        hub: hub.clone(),
    };
    fake_service();
    // Uno que busca en internet, sin usar todavía.
    let url = SERVICE.with_borrow(String::clone);
    let model = json!({"active": false, "api": {
        "url": url, "key": "", "model": "x", "effort": "auto", "engine": "deepseek"}});
    std::fs::write(data.path().join("modelo.json"), model.to_string()).unwrap();
    HUB.set(Some(hub));
    let running = tdownloader::open(options).expect("la aplicación no abre");
    assert_eq!(running.app.get_panel_width(), 401.0);
    running.app.set_panel_width(390.0);
    let finished = Rc::new(std::cell::Cell::new(false));
    let (app, f) = (running.app.clone_strong(), finished.clone());
    slint::spawn_local(async move {
        tour(app, out).await;
        f.set(true);
    })
    .unwrap();
    slint::run_event_loop().unwrap();
    assert!(finished.get(), "el recorrido no terminó");
    running.save_layout().unwrap();
    let saved = std::fs::read_to_string(layout).unwrap();
    assert!(
        saved.contains("ancho = 1180\n")
            && saved.contains("panel_ancho = 390\nfichas = no\ntipos = 3\n")
            && saved.contains("apariencia = sistema\nrecomendar = comics\npistas = no\n"),
        "{saved}"
    );
    println!("recorrido completo");
}
