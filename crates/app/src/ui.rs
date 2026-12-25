//! Traduce entre el motor y la ventana. Vive entero en el hilo de la interfaz.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use slint::platform::WindowEvent;
use slint::{
    ComponentHandle, Image, Model, ModelRc, SharedPixelBuffer, SharedString, Timer, TimerMode,
    VecModel, Weak,
};
use tdl_core::parser::split_extension;
use tdl_core::text::{fold, is_vague, words};
use tdl_core::{
    Filter, Ideas, Kind, Kinds, Outcome, ResultGroup, Shot, Source, Tier, Trust, Wanted,
};
use tdl_metadata::catalog::{Ask as Catalog, Event as Told, Guess};
use tdl_metadata::covers::Pixels;
use tdl_metadata::leaf::Lock;
use tdl_metadata::{Ask as Cards, Failure as Refused};
use tdl_telegram::state::{MAX_PARALLEL, Settings};
use tdl_telegram::{
    ChatKind, ChatRow, Client, DownloadState, DownloadView, Engine, Event, Hit, Hunt, Login, Query,
    SyncStatus, Taste,
};

use crate::account;
use crate::assistant::{self, Answer, Trouble};
use crate::finder::{Ask, Bundle, Cover, Details, Found, Request, Subject};
use crate::format::{bytes, count, duration, tidy};
use crate::hints::{Hint, Hints};
use crate::identify::Readings;
use crate::peek::{Peeker, Place, Seen, Task};
use crate::prefs::{MIN_HEIGHT, MIN_WIDTH, Prefs};
use crate::provider::{Api, Chosen, Effort};
use crate::research::{Ask as Research, Told as Researched};
use crate::shelf::Shelf;
use crate::spend::{self, Meter, Price};
use crate::theme::{Look, Painter};
use crate::update::{Ask as Renew, Hub, Told as Renewed};

/// Copias de un cómic que se comparan con la primera.
const COPIES: usize = 4;

slint::include_modules!();

type Slot = Arc<OnceLock<Engine<Client>>>;

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

/// Ejecuta algo sobre la interfaz desde cualquier hilo.
pub(crate) fn on_ui(f: impl FnOnce(&mut Ui) + Send + 'static) {
    // Falla solo cuando la ventana ya se cerró.
    let _ = slint::invoke_from_event_loop(move || with(f));
}

pub(crate) fn with(f: impl FnOnce(&mut Ui)) {
    UI.with_borrow_mut(|ui| {
        if let Some(ui) = ui {
            f(ui);
        }
    });
}

/// En qué está la ayuda del modelo con lo que hay escrito.
#[derive(Default)]
enum Advice {
    #[default]
    None,
    Asking,
    Given(Ideas),
    Failed(Trouble),
}

pub(crate) struct Ui {
    app: Weak<App>,
    engine: Slot,
    finder: Sender<Ask>,
    model: Sender<assistant::Ask>,
    chosen: Chosen,
    chosen_file: PathBuf,
    /// Lo gastado este mes en él.
    meter: Arc<Meter>,
    /// Lo que se está comprobando antes de guardarlo.
    draft: Option<Api>,
    models: Vec<assistant::Model>,
    /// Los niveles de razonamiento que se ofrecen, en su orden.
    efforts: Vec<Effort>,
    model_rows: Rc<VecModel<SharedString>>,

    query: String,
    /// Lo encontrado al buscar; vacío si lo que se ve es el catálogo.
    outcome: Outcome,
    catalogue: Option<Catalogue>,
    /// La próxima respuesta es a otra pregunta: se enseña desde el principio.
    fresh: bool,
    advice: Advice,
    /// Se pulsó Intro: si no hay nada claro, se pregunta al modelo.
    entered: bool,
    /// Se pidió ver más allá del resultado inequívoco.
    all: bool,
    expanded: HashSet<usize>,
    picked: HashSet<i64>,
    rows: Rc<Shelf>,

    /// Tipos de archivo que se enseñan.
    kinds: Kinds,
    kind_rows: Rc<VecModel<KindItem>>,
    /// Extensiones que no se enseñan, aunque su tipo sí.
    without: BTreeSet<String>,
    /// Las que hay en el índice, con cuántos archivos.
    exts: Vec<(Kind, String, u64)>,
    ext_rows: Rc<VecModel<ExtItem>>,
    /// El tipo cuyas extensiones se están viendo.
    open_kind: Option<Kind>,
    look: Look,
    painter: Painter,
    /// Lo marcado para descargar a la vez, por su primer elemento, y en qué orden.
    marks: HashMap<i64, (usize, Bundle)>,
    /// Son muchos, y ya se ha dicho que sí una vez.
    sure: bool,

    downloads: Vec<DownloadView>,
    /// En qué está cada una: chat y mensaje.
    states: HashMap<(i64, i64), DownloadState>,
    download_rows: Rc<VecModel<Download>>,

    chats: Vec<ChatRow>,
    chats_all: bool,
    chats_filter: String,
    /// De qué se recomiendan chats, con qué palabras y lo que se ha encontrado.
    taste: Taste,
    wanted: Query,
    hunt: Hunt,
    chat_rows: Rc<VecModel<Chat>>,
    /// Los que se acaban de elegir con «Seleccionar todos», por si fue sin querer.
    added: Vec<i64>,
    picks: Rc<VecModel<Pick>>,
    /// Hay sesión: las imágenes de Telegram pueden llegar.
    inside: bool,
    /// Ya se decidió con qué vista empezar.
    settled: bool,
    indexed: u64,

    zoom: f32,
    /// Escala que pide el escritorio, sin nuestra ampliación.
    system_scale: f32,
    /// La última que se puso; si la ventana tiene otra, la cambió el escritorio.
    window_scale: f32,

    hints: Hints,
    /// La que se ve en el buscador.
    hint: Option<Hint>,
    /// Se cerró una a mano: hasta la próxima vez no sale otra.
    hushed: bool,

    /// Quien completa las fichas, cuando ya está en marcha.
    cards: Option<Sender<Cards>>,
    cards_on: bool,
    /// Quien busca versiones nuevas, y con quién se avisa de ellas.
    updater: Option<(Sender<Renew>, Arc<dyn Hub>)>,
    update: Update,

    catalog: Option<Sender<Catalog>>,
    token_file: PathBuf,
    /// El cómic cuya ficha se está viendo.
    seen: Option<Subject>,
    details: Details,
    quest: Quest,
    /// Lecturas de la ficha pedidas y aún sin contestar.
    reading: u32,
    /// Quien busca en internet lo que el catálogo no sabe.
    pub(crate) research: Option<Sender<Research>>,
    readings: Arc<Readings>,
    /// Quien abre los cómics por dentro.
    pub(crate) peeker: Option<Peeker>,
    /// El que está abriendo ahora.
    peeking: Option<Place>,
    /// El archivo del que es la ficha, si es un cómic en el que se puede mirar.
    main: Option<Task>,
    key: Key,
    /// Las demás copias de lo que se ve, para saber si de verdad son el mismo cómic.
    copies: Vec<Task>,
    /// La que se está leyendo.
    comparing: Option<Task>,
    /// Las que se ha visto que son otro.
    strangers: HashSet<Place>,
    /// Cómo se llama en Telegram lo que se está viendo.
    seen_file: String,
    /// De qué chat es, y cuánto ocupa.
    seen_source: String,
    /// En qué está ahora: una cosa cada vez.
    looking: Option<Wanted>,
    /// Serie cuya ficha se ha descartado y aún no se ha quitado.
    rejected: Option<String>,
    /// Por qué no se ha podido buscar lo que se ve.
    failed: Option<Trouble>,
    /// Portadas de la lista que ya se han mirado, las haya o no, por el primer elemento
    /// de cada cómic: dos que se llaman igual pueden no ser el mismo.
    thumbs: HashMap<i64, Thumb>,
    /// Imágenes de Telegram ya pedidas: chat y mensaje. No se repiten.
    asked: HashSet<(i64, i64)>,
    /// De ellas, las que han llegado o no existen.
    arrived: HashSet<(i64, i64)>,
    /// Primera fila que se ve y cuántas caben.
    view: (usize, usize),
    /// Al pasar deprisa por la lista no se pide nada.
    settle: Timer,
    /// Al teclear, menos aún: lo que se ve cambia con cada letra.
    fetch: Timer,
}

/// Todo lo que hay en los chats elegidos, repartido en tramos.
#[derive(Default)]
struct Catalogue {
    /// Archivos que hay.
    total: u64,
    /// Cuántos cómics se esperan en cada tramo.
    sizes: Vec<usize>,
    /// Los que están leídos: solo los de cerca de lo que se ve.
    read: HashMap<usize, Vec<ResultGroup>>,
    /// Lo último que se ha pedido.
    near: Range<usize>,
}

impl Catalogue {
    /// Lo leído en los dos es lo mismo.
    fn agrees(&self, o: &Self) -> bool {
        let both = self
            .read
            .iter()
            .filter_map(|(i, new)| Some((new, o.read.get(i)?)));
        both.into_iter().all(|(a, b)| titles(a) == titles(b))
    }
}

/// Más de los cómics que puede tener un tramo: así cada fila lleva un número propio,
/// que no cambia al leer otros.
const MOST: usize = 10_000;
/// Filas que se tienen listas por encima y por debajo de lo que se ve.
const AHEAD: usize = 120;

/// En qué está la versión nueva: decide qué hace la opción del menú.
#[derive(Default, PartialEq)]
enum Update {
    #[default]
    None,
    Busy,
    New,
    Ready,
}

/// Cómo va la búsqueda de lo que falta de la ficha.
#[derive(Default)]
enum Quest {
    #[default]
    Going,
    /// Nadie sabe más.
    Over,
    /// No se puede preguntar hasta entonces.
    Until(Instant),
}

/// Cómo se dice lo que se cree una ficha.
fn verdict(t: Trust) -> (Certainty, &'static str) {
    match t {
        Trust::Label => (Certainty::Sure, "Es este: lo dice el propio archivo."),
        Trust::Cover => (Certainty::Sure, "Es este: su portada es la misma."),
        Trust::Title => (
            Certainty::Likely,
            "Probablemente es este: coincide el título de su portada.",
        ),
        Trust::Name => (
            Certainty::Doubtful,
            "Puede no ser este: solo coincide el nombre.",
        ),
        Trust::Other => (
            Certainty::Wrong,
            "Muy probablemente está mal identificado: su portada es otra.",
        ),
    }
}

/// Cómo va la contraseña de lo que se ve, si la tiene.
#[derive(Clone, Copy, PartialEq)]
enum Key {
    /// Hace falta escribirla.
    Asked,
    Trying,
    Wrong,
    /// No se ha podido leer el archivo para probarla.
    Failed,
}

/// Lo que le falta a una ficha.
#[derive(Clone, Copy, PartialEq)]
enum Lacking {
    Nothing,
    /// Saber si de verdad es ese.
    Proof,
    Cover,
    Summary,
    Both,
    /// No se sabe ni qué es.
    All,
}

/// La portada de una fila.
#[derive(Default)]
struct Thumb {
    image: Option<Image>,
    of: Subject,
    /// La de Telegram, si falta por bajar.
    shot: Option<Shot>,
    settled: bool,
    /// Es justo la que se publicó con él.
    posted: bool,
}

/// Cómo se llama un tipo de archivo, y qué incluye.
fn kind_name(k: Kind) -> (&'static str, &'static str) {
    match k {
        Kind::Comic => ("Lectura", "Cómics y libros: cbr, cbz, pdf, epub…"),
        Kind::Archive => ("Comprimidos", "zip, rar, 7z, tar"),
        Kind::Image => ("Imágenes", "Fotos y jpg, png, webp…"),
        Kind::Video => ("Vídeos", "mp4, mkv, avi…"),
        Kind::Audio => ("Música y audio", "mp3, flac, m4a…"),
        Kind::Document => ("Documentos", "docx, txt, xlsx…"),
        Kind::Other => ("Otros", "Programas y todo lo demás"),
    }
}

/// De qué tipo es lo que lleva esa extensión; sin ninguna, lo que se cree un cómic.
fn kind_of_ext(ext: &str) -> Kind {
    let known = Kind::of_ext(ext);
    known.unwrap_or(if ext.is_empty() {
        Kind::Comic
    } else {
        Kind::Other
    })
}

fn ext_name(ext: &str) -> String {
    if ext.is_empty() {
        "Sin extensión".into()
    } else {
        ext.to_uppercase()
    }
}

/// Lo que distingue un cómic de la lista de los demás.
fn first_item(r: &ResultGroup) -> Option<i64> {
    Some(r.sources.first()?.parts.first()?.item)
}

/// Por qué copias vale una fila: plegada, la de un cómic vale por todas las suyas.
fn copies(r: &ResultGroup, index: usize, expanded: bool) -> &[Source] {
    if index == 0 && !expanded {
        &r.sources
    } else {
        r.sources.get(index..=index).unwrap_or_default()
    }
}

/// Cómo se llama en Telegram.
fn file_name(s: Option<&Source>) -> &str {
    s.and_then(|s| s.parts.first()).map_or("", |p| &p.name)
}

fn subject(r: &ResultGroup) -> Subject {
    let parts = r.sources.iter().flat_map(|s| &s.parts);
    Subject {
        wanted: Wanted::of(&r.info),
        items: parts.map(|p| p.item).take(50).collect(),
    }
}

/// Resultados de una búsqueda como mucho.
const RESULTS: usize = 1000;
/// Extensiones de un tipo que se ofrecen como mucho: las que más archivos tienen.
const EXTS: usize = 16;
/// Con más que estos marcados se pregunta antes de descargar.
const MANY: usize = 200;

/// Portadas pequeñas que se guardan en memoria: unos 25 kB cada una.
const THUMBS: usize = 200;

/// El nombre de una web, a partir de una dirección suya.
fn site(url: &str) -> &str {
    let host = tdl_metadata::net::host(url);
    host.strip_prefix("www.").unwrap_or(host)
}

fn picture(p: &Pixels) -> Image {
    let buffer = SharedPixelBuffer::clone_from_slice(&p.rgb, p.width, p.height);
    Image::from_rgb8(buffer)
}

impl Ui {
    pub(crate) fn install(
        app: &App,
        engine: Slot,
        finder: Sender<Ask>,
        model: Sender<assistant::Ask>,
        (chosen, chosen_file, meter, readings): (Chosen, PathBuf, Arc<Meter>, Arc<Readings>),
        token_file: PathBuf,
        (painter, prefs): (Painter, &Prefs),
    ) {
        let ui = Ui {
            app: app.as_weak(),
            engine,
            finder,
            model,
            chosen,
            chosen_file,
            meter,
            draft: None,
            models: Vec::new(),
            efforts: Vec::new(),
            model_rows: Rc::default(),
            query: String::new(),
            outcome: Outcome::default(),
            catalogue: None,
            fresh: true,
            advice: Advice::None,
            entered: false,
            all: false,
            expanded: HashSet::new(),
            picked: HashSet::new(),
            rows: Rc::default(),
            kinds: prefs.kinds,
            kind_rows: Rc::default(),
            without: prefs.without.iter().cloned().collect(),
            exts: Vec::new(),
            ext_rows: Rc::default(),
            open_kind: None,
            look: prefs.look,
            painter,
            marks: HashMap::new(),
            sure: false,
            downloads: Vec::new(),
            states: HashMap::new(),
            download_rows: Rc::default(),
            chats: Vec::new(),
            chats_all: false,
            chats_filter: String::new(),
            taste: prefs.taste,
            wanted: Query::default(),
            hunt: Hunt::default(),
            chat_rows: Rc::default(),
            added: Vec::new(),
            picks: Rc::default(),
            inside: false,
            settled: false,
            indexed: 0,
            zoom: prefs.zoom,
            system_scale: 1.0,
            window_scale: 0.0,
            hints: prefs.hints.clone(),
            hint: None,
            hushed: false,
            cards: None,
            cards_on: prefs.cards,
            updater: None,
            update: Update::None,
            catalog: None,
            token_file,
            seen: None,
            details: Details::default(),
            quest: Quest::default(),
            reading: 0,
            research: None,
            readings,
            peeker: None,
            peeking: None,
            main: None,
            key: Key::Asked,
            copies: Vec::new(),
            comparing: None,
            strangers: HashSet::new(),
            seen_file: String::new(),
            seen_source: String::new(),
            looking: None,
            rejected: None,
            failed: None,
            thumbs: HashMap::new(),
            asked: HashSet::new(),
            arrived: HashSet::new(),
            view: (0, 10),
            settle: Timer::default(),
            fetch: Timer::default(),
        };
        app.set_rows(ModelRc::from(ui.rows.clone()));
        app.set_downloads(ModelRc::from(ui.download_rows.clone()));
        app.set_chats(ModelRc::from(ui.chat_rows.clone()));
        app.set_picks(ModelRc::from(ui.picks.clone()));
        app.set_model_list(ModelRc::from(ui.model_rows.clone()));
        app.set_cards_on(prefs.cards);
        app.set_kinds(ModelRc::from(ui.kind_rows.clone()));
        app.set_exts(ModelRc::from(ui.ext_rows.clone()));
        app.set_look(Look::ALL.iter().position(|l| *l == ui.look).unwrap_or(0) as i32);
        app.set_max_parallel(MAX_PARALLEL as i32);
        UI.set(Some(ui));
        with(|ui| {
            ui.show_kinds();
            ui.show_results();
            ui.ask();
        });

        app.on_login_submit(|stage, text| with(|ui| ui.submit(stage, text.into())));
        app.on_login_keys(|id, hash| {
            with(|ui| {
                ui.app(|a| a.set_login_error("".into()));
                if let Some(e) = ui.engine.get() {
                    e.set_keys(id.into(), hash.into());
                }
            })
        });
        app.on_login_change_keys(|| with(|ui| ui.login(Login::Keys)));
        app.on_login_get_keys(|| with(|ui| ui.browse("https://my.telegram.org/apps")));
        app.on_login_again(|| with(|ui| ui.login(Login::Phone)));
        app.on_search(|t| {
            with(|ui| {
                if t != ui.query {
                    ui.query = t.into();
                    ui.advice = Advice::None;
                }
                ui.entered = false;
                ui.ask();
            });
        });
        app.on_enter(|| with(|ui| ui.entered = true));
        app.on_ask_model(|| with(|ui| ui.ask_model()));
        app.on_open_model(|| with(|ui| ui.open_model()));
        app.on_model_fetch(|url, key| {
            with(|ui| ui.fetch_models(&url, &key));
        });
        app.on_model_filter(|t| {
            with(|ui| {
                ui.show_model_list(&t);
                ui.show_efforts(&t);
            });
        });
        app.on_model_picked(|t| with(|ui| ui.show_efforts(&t)));
        app.on_model_save(|url, key, model, effort| {
            with(|ui| ui.save_model(&url, &key, &model, effort));
        });
        app.on_model_limited(|t| with(|ui| ui.limit_model(&t)));
        app.on_model_drop(|| with(|ui| ui.drop_model()));
        app.on_close_hint(|| {
            with(|ui| {
                if let Some(h) = ui.hint {
                    ui.hints.learn(h);
                    ui.hushed = true;
                    ui.show_hints();
                }
            });
        });
        app.on_close_chats_hint(|| with(|ui| ui.learn(Hint::Chats)));
        app.on_set_hints(|on| {
            with(|ui| {
                ui.hints.turn(on);
                ui.hushed = false;
                ui.show_hints();
            });
        });
        app.on_set_cards(|on| {
            with(|ui| {
                ui.cards_on = on;
                ui.app(|a| a.set_cards_on(on));
                ui.tell_cards(Cards::Enable(on));
                ui.tell_catalog(Catalog::Enable(on));
                ui.show_card();
                ui.want_covers();
            });
        });
        app.on_show_card(|i| with(|ui| ui.open_card(i)));
        app.on_look_again(|| with(|ui| ui.research_again()));
        app.on_unlock(|key| with(|ui| ui.unlock(&key)));
        app.on_visit_card(|| {
            with(|ui| {
                if let Some(url) = ui.details.url() {
                    ui.browse(&url);
                }
            });
        });
        app.on_reject_card(|| with(|ui| ui.reject_card()));
        app.on_viewed(|top, fit| {
            with(|ui| {
                ui.view = (top.max(0) as usize, fit.max(0) as usize);
                ui.read_near();
                ui.want_covers();
            });
        });
        app.on_renew(|| with(|ui| ui.renew()));
        app.on_open_account(|| {
            with(|ui| {
                ui.account_status(false, Ok(""));
                ui.app(|a| a.set_account_open(true));
            });
        });
        app.on_account_enter(|user, password| {
            with(|ui| {
                if user.trim().is_empty() || password.is_empty() {
                    return ui.account_status(false, Err("Faltan el usuario o la contraseña."));
                }
                ui.account_status(true, Ok("Entrando…"));
                ui.tell_catalog(Catalog::Login(user.trim().into(), password.into()));
            });
        });
        app.on_account_drop(|| {
            with(|ui| {
                ui.tell_catalog(Catalog::Token(None));
                ui.keep_token(None);
            });
        });
        app.on_account_sign_up(|| with(|ui| ui.browse(account::SIGN_UP)));
        app.on_get(|r| with(|ui| ui.get(&r)));
        app.on_toggle_kind(|i| with(|ui| ui.toggle_kind(i as usize)));
        app.on_toggle_ext(|i| with(|ui| ui.toggle_ext(i as usize)));
        app.on_expand_kind(|i| with(|ui| ui.expand_kind(i)));
        app.on_set_look(|i| with(|ui| ui.set_look(i)));
        app.on_mark(|r| with(|ui| ui.mark(&r)));
        app.on_mark_all(|| with(|ui| ui.mark_all()));
        app.on_mark_none(|| with(|ui| ui.mark_none()));
        app.on_get_marked(|| with(|ui| ui.get_marked()));
        app.on_toggle(|i| {
            with(|ui| {
                let i = i as usize;
                if !ui.expanded.remove(&i) {
                    ui.expanded.insert(i);
                }
                ui.show_results();
                ui.learn(Hint::Copies);
            });
        });
        app.on_show_all(|| {
            with(|ui| {
                ui.all = true;
                ui.show_results();
            });
        });
        app.on_pick(|k| {
            with(|ui| {
                let Ok(id) = k.parse() else { return };
                if !ui.picked.remove(&id) {
                    ui.picked.insert(id);
                }
                ui.show_chats();
                ui.ask();
                ui.learn(Hint::Filter);
            });
        });
        app.on_pick_none(|| {
            with(|ui| {
                ui.picked.clear();
                ui.show_chats();
                ui.ask();
            });
        });

        app.on_pause(|i| with(|ui| ui.queue(|q| q.pause(Some(i.into())))));
        app.on_resume(|i| with(|ui| ui.queue(|q| q.resume(Some(i.into())))));
        app.on_remove(|i| with(|ui| ui.queue(|q| q.remove(i.into()))));
        app.on_pause_all(|| with(|ui| ui.queue(|q| q.pause(None))));
        app.on_resume_all(|| with(|ui| ui.queue(|q| q.resume(None))));
        app.on_clear_done(|| with(|ui| ui.queue(|q| q.clear_done())));
        app.on_open(|i| with(|ui| ui.open(i, false)));
        app.on_folder(|i| with(|ui| ui.open(i, true)));
        app.on_open_folder(|| with(|ui| ui.open_folder()));

        app.on_set_chats_all(|b| {
            with(|ui| {
                ui.chats_all = b;
                ui.chats_filter.clear();
                ui.added.clear();
                ui.show_chats();
            });
        });
        app.on_filter_chats(|t| {
            with(|ui| {
                ui.chats_filter = fold(t.trim());
                ui.show_chats();
            });
        });
        app.on_set_taste(|i| {
            with(|ui| {
                ui.taste = Taste::ALL.get(i as usize).copied().unwrap_or_default();
                ui.recommend();
            });
        });
        app.on_recommend(|t| {
            with(|ui| {
                ui.wanted = Query::parse(&t);
                ui.recommend();
                ui.app(|a| a.set_chats_words(t));
            });
        });
        app.on_select_chat(|k, on| {
            with(|ui| {
                if let Ok(id) = k.parse() {
                    ui.added.clear();
                    ui.select(&[id], on);
                }
            });
        });
        app.on_select_all_chats(|| with(|ui| ui.select_all()));

        app.on_choose_folder(choose_folder);
        app.on_set_parallel(|n| {
            with(|ui| {
                if let Some(e) = ui.engine.get() {
                    let s = Settings {
                        parallel: n.max(1) as usize,
                        ..e.settings()
                    };
                    e.set_settings(s.clone());
                    ui.settings(&s);
                }
            });
        });
        app.on_change_zoom(|step| with(|ui| ui.change_zoom(step)));
        app.on_scale_changed(|| with(|ui| ui.check_scale()));
        app.on_sign_out(|| {
            with(|ui| {
                if let Some(e) = ui.engine.get() {
                    e.sign_out();
                }
            });
        });
    }

    fn app(&self, f: impl FnOnce(&App)) {
        if let Some(app) = self.app.upgrade() {
            f(&app);
        }
    }

    pub(crate) fn event(&mut self, e: Event) {
        match e {
            Event::Login(l) => self.login(l),
            Event::LoginError(e) => self.app(|a| {
                a.set_login_busy(false);
                a.set_login_error(e.into());
            }),
            Event::Chats { rows, analysing } => {
                self.chats = rows;
                self.app(|a| a.set_analysing(analysing));
                if !self.settled {
                    self.settled = true;
                    if !self.chats.iter().any(|c| c.selected) {
                        self.app(|a| a.set_view(View::Chats));
                    }
                }
                self.show_chats();
            }
            Event::Hunt(h) => {
                if h.turn == self.hunt.turn {
                    self.hunt = h;
                    self.show_chats();
                }
            }
            Event::Sync(s) => self.sync(&s),
            Event::Changed => {
                let _ = self.finder.send(Ask::Changed);
                self.look_again();
                self.tell_cards(Cards::Look);
                self.tell_catalog(Catalog::Look);
            }
            Event::Pictures(all) => self.pictures(all),
            Event::Downloads(v) => {
                let before: Vec<_> = self
                    .downloads
                    .iter()
                    .map(|d| (d.chat, d.msg, d.state))
                    .collect();
                self.downloads = v;
                let states = self.downloads.iter();
                self.states = states.map(|d| ((d.chat, d.msg), d.state)).collect();
                self.show_downloads();
                let same = self
                    .downloads
                    .iter()
                    .map(|d| (d.chat, d.msg, d.state))
                    .eq(before);
                if !same {
                    self.show_results();
                }
            }
            Event::Error(e) => self.app(|a| a.invoke_show_toast(e.into())),
        }
    }

    pub(crate) fn fatal(&mut self, e: &str) {
        self.app(|a| {
            a.set_stage(Stage::Phone);
            a.set_login_error(e.into());
        });
    }

    // ---- Acceso.

    fn submit(&mut self, stage: Stage, text: String) {
        let Some(e) = self.engine.get() else { return };
        self.app(|a| a.set_login_error("".into()));
        match stage {
            Stage::Phone => e.request_code(text),
            Stage::Code => e.sign_in(text),
            Stage::Password => e.check_password(text),
            Stage::Loading | Stage::Keys | Stage::Inside => {}
        }
    }

    fn login(&mut self, l: Login) {
        self.inside = matches!(l, Login::Ready(_));
        if l == Login::Phone {
            self.mark_none();
            self.settled = false;
            self.chats.clear();
            self.wanted = Query::default();
            self.app(|a| a.set_chats_words("".into()));
            self.recommend();
        }
        self.app(|a| {
            a.set_login_busy(false);
            a.set_login_error("".into());
            a.set_stage(match l {
                Login::Keys => Stage::Keys,
                Login::Phone => {
                    a.set_login_keyed(true);
                    Stage::Phone
                }
                Login::Code => Stage::Code,
                Login::Password { hint } => {
                    a.set_login_hint(hint.into());
                    Stage::Password
                }
                Login::Ready(name) => {
                    a.set_account(name.into());
                    a.set_view(View::Search);
                    Stage::Inside
                }
            });
        });
    }

    // ---- Búsqueda.

    fn ask(&mut self) {
        self.fresh = true;
        let _ = self.finder.send(Ask::Query(Request {
            text: self.query.clone(),
            filter: self.filter(),
            ideas: match &self.advice {
                Advice::Given(ideas) => Some(ideas.clone()),
                _ => None,
            },
        }));
    }

    fn filter(&self) -> Filter {
        let mut chats: Vec<i64> = self.picked.iter().copied().collect();
        chats.sort_unstable();
        Filter {
            chats,
            kinds: self.kinds,
            without: self.without.iter().cloned().collect(),
            limit: RESULTS,
        }
    }

    pub(crate) fn found(&mut self, text: &str, found: Result<Found, String>) {
        let found = match found {
            Ok(f) => f,
            Err(e) => {
                self.reading = 0;
                self.app(|a| a.set_marking(false));
                return self.app(|a| a.invoke_show_toast(format!("Falló la búsqueda: {e}").into()));
            }
        };
        let found = match found {
            Found::Card(w, details) => {
                if self.is_seen(&w) {
                    self.details = *details;
                    let cover = &self.details.cover;
                    let coming = self.is_coming(cover.shot);
                    self.reading = self.reading.saturating_sub(1);
                    // Una lectura posterior puede traer más.
                    let settled = !coming && self.peeking.is_none() && self.reading == 0;
                    self.readings.show(&w, cover.proof.clone(), settled);
                    if (coming || self.peeking.is_some()) && !cover.posted {
                        self.details.cover.pixels = None;
                    }
                    self.research();
                    self.show_card();
                    if self.details.cover.shot.is_some() {
                        self.show_missing();
                    }
                }
                return;
            }
            Found::Covers(all) => return self.covers_read(all),
            Found::Stretch(i, results) => return self.stretch_read(i, results),
            Found::All(filter, all) => return self.all_read(&filter, all),
            Found::Extensions(all) => {
                self.exts = all;
                return self.show_kinds();
            }
            f => f,
        };
        // Una respuesta a lo que ya no está escrito solo haría parpadear.
        if text != self.query {
            return;
        }
        let (outcome, catalogue) = match found {
            Found::Card(..)
            | Found::Covers(_)
            | Found::Stretch(..)
            | Found::All(..)
            | Found::Extensions(_) => return,
            Found::Results(o) => (o, None),
            Found::Catalogue { sizes, near, total } => {
                let read = near.into_iter().collect();
                let new = Catalogue {
                    total,
                    sizes,
                    read,
                    near: 0..0,
                };
                (Outcome::default(), Some(new))
            }
        };
        let same = match (&catalogue, &self.catalogue) {
            (Some(new), Some(old)) => new.agrees(old),
            (None, None) => titles(&outcome.results) == titles(&self.outcome.results),
            _ => false,
        };
        if !same {
            self.expanded.clear();
            self.all = false;
        }
        self.outcome = outcome;
        self.catalogue = catalogue;
        self.show_results();
        if std::mem::take(&mut self.fresh) {
            self.view.0 = 0;
            self.app(|a| a.set_epoch(a.get_epoch().wrapping_add(1)));
        }
        self.read_near();
        let entered = std::mem::take(&mut self.entered);
        if entered && self.has_model() && self.offers_model() {
            self.ask_model();
        }
    }

    // ---- El catálogo, por tramos.

    /// El cómic de una fila, por el número que lleva puesto.
    fn result(&self, id: i32) -> Option<&ResultGroup> {
        let id = usize::try_from(id).ok()?;
        match &self.catalogue {
            Some(c) => c.read.get(&(id / MOST))?.get(id % MOST),
            None => self.outcome.results.get(id),
        }
    }

    /// Lo primero de lo que se está enseñando.
    fn first_results(&self) -> &[ResultGroup] {
        match &self.catalogue {
            Some(c) => c.read.get(&0).map_or(&[], Vec::as_slice),
            None => &self.outcome.results,
        }
    }

    fn stretch_read(&mut self, i: usize, results: Vec<ResultGroup>) {
        let rows = self.rows_of(&results, i * MOST);
        let Some(c) = self.catalogue.as_mut().filter(|c| i < c.sizes.len()) else {
            return;
        };
        c.read.insert(i, results);
        self.rows.fill(i, rows);
        self.want_covers();
    }

    /// Tiene leído lo de alrededor de lo que se ve, para que al llegar ya esté, y
    /// suelta lo que queda lejos.
    fn read_near(&mut self) {
        let Some(c) = &mut self.catalogue else {
            return;
        };
        let (top, fit) = self.view;
        let near = self
            .rows
            .around(top.saturating_sub(AHEAD)..top + fit + AHEAD);
        let seen = self.rows.around(top..top + fit);
        let keep = near.start.saturating_sub(2)..near.end + 2;
        c.read.retain(|i, _| {
            let near = keep.contains(i);
            if !near {
                c.sizes[*i] = self.rows.empty(*i);
            }
            near
        });
        let mut missing: Vec<usize> = near.clone().filter(|i| !c.read.contains_key(i)).collect();
        if c.near == near {
            return;
        }
        c.near = near.clone();
        // Primero lo que ya se está viendo.
        missing.sort_by_key(|i| (seen.start.abs_diff(*i), *i));
        let _ = self.finder.send(Ask::Near(near, missing));
    }

    // ---- Ayuda del modelo.

    /// Parece el argumento de un cómic y no hay ninguno que encaje claramente.
    fn offers_model(&self) -> bool {
        let useful = words(&fold(&self.query))
            .iter()
            .filter(|w| !is_vague(w))
            .count();
        let vague = self
            .outcome
            .results
            .first()
            .is_none_or(|r| r.tier == Tier::Approx);
        self.indexed > 0
            && vague
            && useful
                >= if self.outcome.results.is_empty() {
                    2
                } else {
                    3
                }
    }

    fn ask_model(&mut self) {
        match &self.advice {
            Advice::Asking | Advice::Given(_) => return,
            Advice::Failed(t) if t.needs_setup() => return self.open_model(),
            _ => {}
        }
        let Some(api) = self.chosen.current() else {
            return self.open_model();
        };
        let question = assistant::Ask::Question(self.query.clone(), api.clone());
        let _ = self.model.send(question);
        self.advice = Advice::Asking;
        self.show_advice();
    }

    pub(crate) fn assisted(&mut self, answer: Answer) {
        match answer {
            Answer::Ideas(text, ideas) => {
                if text != self.query || !matches!(self.advice, Advice::Asking) {
                    return;
                }
                match ideas {
                    Ok(ideas) => {
                        self.advice = Advice::Given(ideas);
                        self.ask();
                    }
                    Err(t) => self.advice = Advice::Failed(t),
                }
                self.show_advice();
            }
            Answer::Checked(done) => self.model_checked(done),
            Answer::Models(list) => {
                let status = match &list {
                    Ok(l) => Ok(format!("{} modelos disponibles", l.len())),
                    Err(t) => Err(t.to_string()),
                };
                self.models = list.unwrap_or_default();
                self.show_model_list("");
                let mut id = SharedString::new();
                self.app(|a| id = a.get_model_id());
                self.show_efforts(&id);
                self.model_status(false, status);
            }
        }
    }

    fn has_model(&self) -> bool {
        self.chosen.current().is_some()
    }

    fn show_advice(&self) {
        let api = self.chosen.current();
        let (name, to) = api.map_or(("ninguno", ""), |a| (a.name(), a.host()));
        let (text, action) = match &self.advice {
            Advice::None if self.has_model() && self.offers_model() => (
                format!("¿No es ninguno? {name} puede deducir el título por lo que cuentas."),
                "Preguntar",
            ),
            Advice::None => (String::new(), ""),
            Advice::Asking => (format!("Preguntando a {name}…"), ""),
            Advice::Given(i) if i.titles.is_empty() => {
                (format!("{name} no sabe qué cómic puede ser."), "")
            }
            Advice::Given(i) => {
                let some: Vec<&str> = i.titles.iter().take(3).map(String::as_str).collect();
                let hit = self
                    .outcome
                    .results
                    .first()
                    .is_some_and(|r| r.tier != Tier::Approx);
                let lead = if hit {
                    "Según"
                } else {
                    "No está en tus chats, pero según"
                };
                (format!("{lead} {name}: {}", some.join(", ")), "")
            }
            Advice::Failed(Trouble::Limit) => (Trouble::Limit.to_string(), "Cambiar el límite"),
            Advice::Failed(t) if t.needs_setup() => (t.to_string(), "Elegir modelo"),
            Advice::Failed(t) => (t.to_string(), "Reintentar"),
        };
        self.app(|a| {
            a.set_advice(text.into());
            a.set_advice_action(action.into());
            a.set_advice_tip(match action {
                "Elegir modelo" | "Cambiar el límite" => SharedString::new(),
                _ => format!("Envía solo esta frase a {to} (Intro)").into(),
            });
            a.set_advice_busy(matches!(self.advice, Advice::Asking));
            a.set_model_name(name.into());
        });
    }

    // ---- Elección del modelo.

    fn open_model(&mut self) {
        self.draft = None;
        self.models.clear();
        self.show_model_list("");
        // La clave guardada no se enseña.
        let saved = self.chosen.api.clone().unwrap_or_default();
        self.app(|a| {
            a.set_model_url(saved.url.as_str().into());
            a.set_model_id(saved.model.as_str().into());
            a.set_model_key("".into());
            a.set_model_has_key(!saved.key.is_empty());
            a.set_model_active(self.chosen.active);
            a.set_model_limit(spend::show(self.chosen.limit).into());
            a.set_model_open(true);
        });
        self.show_spent();
        self.offer_efforts(&saved.model, saved.effort);
        self.model_status(false, Ok(String::new()));
    }

    fn show_spent(&self) {
        let spent = spend::show(self.meter.spent());
        let api = self.chosen.current();
        let note = match api.map(Api::known_price) {
            Some(Some(p)) if p == Price::default() => " Este modelo no cobra.",
            Some(None) => " No se sabe lo que cobra este modelo: se cuenta como si fuera caro.",
            _ => "",
        };
        self.app(|a| {
            let text = format!("Este mes van {spent} $, contados por lo alto.{note}");
            a.set_model_spent(text.into());
        });
    }

    /// El límite vale según se escribe: no hace falta volver a probar el modelo.
    fn limit_model(&mut self, text: &str) {
        let Some(limit) = spend::read(text) else {
            let e = "El límite es una cantidad en dólares, por ejemplo 0,50.";
            return self.model_status(false, Err(e.into()));
        };
        self.chosen.limit = limit;
        self.meter.set_limit(limit);
        if matches!(self.advice, Advice::Failed(Trouble::Limit)) {
            self.advice = Advice::None;
            self.show_advice();
        }
        self.offer_guess();
        self.resume_research();
        let saved = self.chosen.save(&self.chosen_file);
        self.model_status(
            false,
            match saved {
                Ok(()) => Ok(String::new()),
                Err(e) => Err(format!("No se ha podido guardar: {e}")),
            },
        );
    }

    /// Deja al catálogo preguntar al modelo por lo que no encuentra.
    fn offer_guess(&self) {
        let api = self.chosen.current().cloned();
        let guess = api.map(|api| {
            let (meter, readings) = (self.meter.clone(), self.readings.clone());
            let ask = move |w: &Wanted| match readings.of(&api, &meter, w) {
                Ok(r) => Some(r.into()),
                Err(e) => {
                    eprintln!("TDownloader: el modelo no ha puesto nombre a un cómic: {e}");
                    None
                }
            };
            Arc::new(ask) as Guess
        });
        self.tell_catalog(Catalog::Guess(guess));
    }

    /// Los niveles que admite ese modelo, conservando el que estuviera puesto.
    fn show_efforts(&mut self, model: &str) {
        let mut now = 0;
        self.app(|a| now = a.get_model_effort());
        let now = self.efforts.get(now as usize).copied();
        self.offer_efforts(model, now.unwrap_or_default());
    }

    fn offer_efforts(&mut self, model: &str, now: Effort) {
        let known = self.models.iter().find(|m| m.id == model);
        self.efforts = match known.and_then(|m| m.efforts.as_ref()) {
            Some(some) => std::iter::once(Effort::Auto)
                .chain(some.iter().copied())
                .collect(),
            None => Effort::ALL.to_vec(),
        };
        let index = self.efforts.iter().position(|e| *e == now).unwrap_or(0);
        let items = self.efforts.iter().map(|e| TabItem {
            title: e.title().into(),
            ..Default::default()
        });
        let items: Vec<TabItem> = items.collect();
        self.app(|a| {
            a.set_model_efforts(ModelRc::new(VecModel::from(items)));
            a.set_model_effort(index as i32);
        });
    }

    fn model_status(&self, busy: bool, status: Result<String, String>) {
        self.app(|a| {
            a.set_model_busy(busy);
            a.set_model_failed(status.is_err());
            a.set_model_status(status.unwrap_or_else(|e| e).into());
        });
    }

    fn show_model_list(&self, filter: &str) {
        let filter = filter.trim().to_lowercase();
        let some = self.models.iter().map(|m| &m.id);
        let some = some.filter(|m| m.to_lowercase().contains(&filter));
        sync_model(&self.model_rows, some.map(SharedString::from).collect());
    }

    fn fetch_models(&mut self, url: &str, key: &str) {
        match self.chosen.draft(url, key, "") {
            Ok(api) => {
                let _ = self.model.send(assistant::Ask::Models(api));
                self.model_status(true, Ok("Pidiendo la lista…".into()));
            }
            Err(e) => self.model_status(false, Err(e)),
        }
    }

    /// Solo se guarda lo que se ha visto funcionar.
    fn save_model(&mut self, url: &str, key: &str, model: &str, effort: i32) {
        let mut api = match self.chosen.draft(url, key, model) {
            Ok(a) if a.model.is_empty() => {
                return self.model_status(false, Err("Falta elegir el modelo.".into()));
            }
            Ok(a) => a,
            Err(e) => return self.model_status(false, Err(e)),
        };
        api.effort = self
            .efforts
            .get(effort as usize)
            .copied()
            .unwrap_or_default();
        let same = self.models.iter().find(|m| m.id == api.model);
        api.price = same.and_then(|m| m.price);
        let _ = self.model.send(assistant::Ask::Check(api.clone()));
        self.draft = Some(api);
        self.model_status(true, Ok("Comprobando con una pregunta de prueba…".into()));
    }

    /// Pone en marcha lo que se acaba de elegir y lo guarda.
    fn use_model(&mut self) -> std::io::Result<()> {
        self.advice = Advice::None;
        self.show_advice();
        self.show_hints();
        self.offer_guess();
        self.resume_research();
        self.chosen.save(&self.chosen_file)
    }

    /// Deja de usar cualquier modelo. Lo escrito se conserva.
    fn drop_model(&mut self) {
        self.draft = None;
        self.chosen.active = false;
        let status = match self.use_model() {
            Ok(()) => Ok("Ya no se usa ningún modelo.".into()),
            Err(e) => Err(format!("No se ha podido guardar: {e}")),
        };
        self.app(|a| a.set_model_active(false));
        self.model_status(false, status);
    }

    fn model_checked(&mut self, done: Result<(f32, Option<Price>), Trouble>) {
        // Se cambió de idea mientras se comprobaba.
        let Some(mut api) = self.draft.take() else {
            return;
        };
        self.show_spent();
        let seconds = match done {
            Ok((s, price)) => {
                api.price = price;
                s
            }
            Err(t) => return self.model_status(false, Err(t.to_string())),
        };
        let has_key = !api.key.is_empty();
        self.chosen.set(api);
        let saved = self.use_model();
        self.app(|a| {
            a.set_model_key("".into());
            a.set_model_has_key(has_key);
            a.set_model_active(true);
        });
        self.show_spent();
        let seconds = format!("{seconds:.1}").replace('.', ",");
        self.model_status(
            false,
            match saved {
                Ok(()) => Ok(format!("Listo: responde en {seconds} s.")),
                Err(e) => Err(format!("Funciona, pero no se ha podido guardar: {e}")),
            },
        );
    }

    // ---- Pistas.

    fn learn(&mut self, h: Hint) {
        self.hints.learn(h);
        self.show_hints();
    }

    fn show_hints(&mut self) {
        let blank = self.query.trim().is_empty();
        let first = self.first_results();
        let any = !first.is_empty();
        let copies = first.iter().take(6);
        let candidates = [
            (Hint::Model, !self.has_model() && self.offers_model()),
            (Hint::Describe, blank && any),
            (Hint::Card, any && self.cards_on),
            (Hint::Filter, any && self.picks.row_count() > 1),
            (
                Hint::Copies,
                copies.into_iter().any(|r| r.sources.len() > 1),
            ),
            (Hint::Keys, any),
        ];
        self.hint = self.hints.pick(&candidates).filter(|_| !self.hushed);
        let chats = self.hints.pick(&[(Hint::Chats, !self.chats.is_empty())]);
        let text = |h: Option<Hint>| h.map_or("", Hint::text).into();
        self.app(|a| {
            a.set_hint(text(self.hint));
            a.set_chats_hint(text(chats));
            a.set_hints_on(self.hints.on);
        });
    }

    fn show_results(&mut self) {
        let o = &self.outcome;
        let only_first = o.confident && !self.all;
        let shown = if only_first { 1 } else { o.results.len() };
        self.rows.lay(match &self.catalogue {
            Some(c) => {
                let read = |i| Some(self.rows_of(c.read.get(&i)?, i * MOST));
                let sizes = c.sizes.iter().enumerate();
                sizes.map(|(i, size)| (*size, read(i))).collect()
            }
            None => vec![(shown, Some(self.rows_of(&o.results[..shown], 0)))],
        });
        self.want_covers();

        let hidden = o.results.len() - shown.min(o.results.len());
        let mut note = String::new();
        if let Some(c) = &o.corrected {
            note = format!("Resultados de «{c}»");
        }
        match self.catalogue.as_ref().map(|c| c.total) {
            Some(1) => note = "1 archivo".into(),
            Some(n) if n > 0 => note = format!("{} archivos, de la A a la Z", count(n)),
            _ => {}
        }
        let blank = self.query.trim().is_empty();
        let (title, detail) = if self.indexed == 0 {
            (
                "Aún no hay nada que buscar",
                "Elige en «Chats» dónde buscar los cómics.",
            )
        } else if blank {
            (
                "Aquí no hay nada todavía",
                "Los chats que buscas no tienen archivos, o aún se están leyendo.",
            )
        } else {
            (
                "Sin resultados",
                "Prueba con menos palabras, con otros tipos de archivo o en todos los chats.",
            )
        };
        self.app(|a| {
            a.set_single(shown == 1 && !blank);
            a.set_note(note.into());
            a.set_can_show_all(only_first && hidden > 0);
            a.set_empty_title(title.into());
            a.set_empty_detail(detail.into());
            a.set_can_mark_all(self.rows.row_count() > 0);
        });
        if self
            .outcome
            .results
            .first()
            .is_some_and(|r| r.snippet.is_some())
        {
            self.hints.learn(Hint::Describe);
        }
        self.show_advice();
        self.show_hints();
    }

    /// Las filas de unos cómics, numerados desde `base`.
    fn rows_of(&self, results: &[ResultGroup], base: usize) -> Vec<Row> {
        let mut rows = Vec::with_capacity(results.len());
        for (i, r) in results.iter().take(MOST).enumerate() {
            let i = base + i;
            let expanded = self.expanded.contains(&i);
            let shown = if expanded { usize::MAX } else { 1 };
            for (j, s) in r.sources.iter().enumerate().take(shown) {
                rows.push(self.row(r, s, i, j, expanded));
            }
        }
        rows
    }

    fn row(&self, r: &ResultGroup, s: &Source, result: usize, index: usize, expanded: bool) -> Row {
        let detail: Vec<String> = [
            r.info.year.map(|y| y.to_string()),
            r.info.lang.map(|l| language(l).to_owned()),
            r.info.complete.then(|| "Completo".to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();

        let chat = self.chats.iter().find(|c| c.info.id == s.chat_id);
        let external = s.parts.iter().any(|p| p.url.is_some());
        let size: u64 = s.parts.iter().map(|p| p.size).sum();
        let mut source = if index == 0 { detail } else { Vec::new() };
        source.push(
            chat.map_or("Chat sin nombre", |c| c.info.title.as_str())
                .to_owned(),
        );
        source.push(if external {
            s.ext.clone()
        } else {
            s.ext.to_uppercase()
        });
        if size > 0 {
            source.push(bytes(size));
        }
        if s.parts.len() > 1 {
            source.push(format!("{} partes", s.parts.len()));
        }
        source.retain(|s| !s.is_empty());
        let cover = (index == 0)
            .then(|| self.thumbs.get(&first_item(r)?)?.image.clone())
            .flatten();
        let fetch = if external {
            Fetch::External
        } else {
            self.fetch_state(s)
        };
        let picked = copies(r, index, expanded).iter().any(|s| self.is_marked(s));
        Row {
            head: index == 0,
            loading: false,
            // Tal como está en Telegram: el de verdad se averigua al abrirlo.
            title: file_name(Some(s)).into(),
            has_cover: cover.is_some(),
            cover: cover.unwrap_or_default(),
            source: source.join(" · ").into(),
            snippet: r.snippet.as_deref().unwrap_or_default().into(),
            warning: if s.incomplete {
                "Faltan partes".into()
            } else if s
                .parts
                .first()
                .is_some_and(|p| self.strangers.contains(&(s.chat_id, p.msg_id)))
            {
                "Parece otro cómic: su portada es distinta".into()
            } else {
                SharedString::new()
            },
            more: r.sources.len() as i32 - 1,
            expanded,
            fetch,
            pickable: picked || matches!(fetch, Fetch::None | Fetch::Stopped),
            picked,
            result: result as i32,
            index: index as i32,
        }
    }

    fn fetch_state(&self, s: &Source) -> Fetch {
        let states: Vec<Option<DownloadState>> = s
            .parts
            .iter()
            .map(|p| self.states.get(&(s.chat_id, p.msg_id)).copied())
            .collect();
        let any = |w: &[DownloadState]| states.iter().flatten().any(|s| w.contains(s));
        if states.iter().all(|s| *s == Some(DownloadState::Done)) {
            Fetch::Done
        } else if any(&[DownloadState::Paused, DownloadState::Failed]) {
            Fetch::Stopped
        } else if any(&[DownloadState::Queued, DownloadState::Running]) {
            Fetch::Active
        } else {
            Fetch::None
        }
    }

    fn get(&mut self, r: &Row) {
        let source = self.result(r.result);
        let source = source.and_then(|g| g.sources.get(r.index as usize));
        let (Some(s), Some(e)) = (source, self.engine.get()) else {
            return;
        };
        if let Some(url) = s.parts.iter().find_map(|p| p.url.as_ref()) {
            return self.browse(url);
        }
        if let Some(b) = Bundle::of(s) {
            e.download(b.files);
        }
    }

    // ---- Varios a la vez.

    fn is_marked(&self, s: &Source) -> bool {
        let first = s.parts.first();
        first.is_some_and(|p| self.marks.contains_key(&p.item))
    }

    fn mark(&mut self, r: &Row) {
        let Some(g) = self.result(r.result) else {
            return;
        };
        let copies = copies(g, r.index as usize, r.expanded).iter();
        if r.picked {
            let items = copies.filter_map(|s| Some(s.parts.first()?.item));
            let items: Vec<i64> = items.collect();
            items.iter().for_each(|i| drop(self.marks.remove(i)));
        } else if let Some(b) = { copies }.find_map(Bundle::of) {
            self.add_marks([b]);
        }
        self.show_marks();
    }

    fn add_marks(&mut self, all: impl IntoIterator<Item = Bundle>) {
        let mut next = self.marks.values().map(|(at, _)| at + 1).max().unwrap_or(0);
        for b in all {
            let has = |w: DownloadState| {
                let mut files = b.files.iter();
                files.all(|f| self.states.get(&(f.chat, f.msg)) == Some(&w))
            };
            let there = [
                DownloadState::Done,
                DownloadState::Queued,
                DownloadState::Running,
            ];
            if !there.into_iter().any(has) {
                self.marks.entry(b.item).or_insert((next, b));
                next += 1;
            }
        }
    }

    /// Marca todo lo que sale. El catálogo entero no está leído: se pide.
    fn mark_all(&mut self) {
        if self.catalogue.is_some() {
            self.app(|a| a.set_marking(true));
            let _ = self.finder.send(Ask::All(self.filter()));
            return;
        }
        let shown = if self.outcome.confident && !self.all {
            1
        } else {
            self.outcome.results.len()
        };
        let all = self.outcome.results.iter().take(shown);
        let all: Vec<Bundle> = all.filter_map(Bundle::best).collect();
        self.add_marks(all);
        self.show_marks();
    }

    fn all_read(&mut self, filter: &Filter, all: Vec<Bundle>) {
        self.app(|a| a.set_marking(false));
        // Se ha podido cambiar de filtro mientras se leía.
        if *filter == self.filter() {
            self.add_marks(all);
            self.show_marks();
        }
    }

    fn mark_none(&mut self) {
        self.marks.clear();
        self.show_marks();
    }

    fn get_marked(&mut self) {
        let Some(e) = self.engine.get() else { return };
        // Bajar medio canal sin querer sería un disgusto.
        if self.marks.len() > MANY && !self.sure {
            self.sure = true;
            return self.show_marked();
        }
        let mut all: Vec<(usize, Bundle)> = self.marks.drain().map(|(_, b)| b).collect();
        all.sort_unstable_by_key(|(at, _)| *at);
        e.download(all.into_iter().flat_map(|(_, b)| b.files).collect());
        self.show_marks();
        self.app(|a| {
            a.set_card_open(false);
            a.set_panel_open(true);
        });
    }

    /// Ha cambiado lo que está marcado.
    fn show_marks(&mut self) {
        self.sure = false;
        self.show_marked();
        for i in self.rows.loaded().into_iter().flatten() {
            let Some(mut row) = self.rows.row_data(i) else {
                continue;
            };
            let Some(g) = self.result(row.result) else {
                continue;
            };
            let copies = copies(g, row.index as usize, row.expanded);
            let picked = copies.iter().any(|s| self.is_marked(s));
            if picked != row.picked {
                row.picked = picked;
                self.rows.set_row_data(i, row);
            }
        }
    }

    fn show_marked(&self) {
        let n = self.marks.len();
        let size: u64 = self.marks.values().map(|(_, b)| b.size()).sum();
        let text = match n {
            0 => String::new(),
            1 => format!("1 seleccionado · {}", bytes(size)),
            n => format!("{} seleccionados · {}", count(n as u64), bytes(size)),
        };
        let action = if self.sure {
            format!("Sí, descargar los {}", count(n as u64))
        } else {
            "Descargar".into()
        };
        self.app(|a| {
            a.set_marked_text(text.into());
            a.set_marked_action(action.into());
        });
    }

    // ---- Tipos de archivo.

    fn toggle_kind(&mut self, i: usize) {
        let Some(kind) = Kind::ALL.get(i).copied() else {
            return;
        };
        // Con solo parte de sus extensiones, primero vuelven todas.
        let partial = self.kinds.has(kind) && self.hides(kind);
        let new = if partial {
            self.kinds
        } else {
            self.kinds.toggled(kind)
        };
        let without = self.without_of(kind, |_| false);
        self.set_kinds(new, without);
    }

    fn toggle_ext(&mut self, i: usize) {
        let Some(kind) = self.open_kind else { return };
        let Some(ext) = self.exts_of(kind).nth(i).map(|e| e.1.clone()) else {
            return;
        };
        let on = self.kinds.has(kind);
        // En un tipo que no se veía, elegir una es querer solo esa.
        let hide = |e: &str| {
            if on {
                self.without.contains(e) != (e == ext)
            } else {
                e != ext
            }
        };
        let none = self.exts_of(kind).all(|e| hide(&e.1));
        if none {
            let without = self.without_of(kind, |_| false);
            self.set_kinds(self.kinds.toggled(kind), without);
        } else {
            let without = self.without_of(kind, hide);
            let kinds = if on {
                self.kinds
            } else {
                self.kinds.toggled(kind)
            };
            self.set_kinds(kinds, without);
        }
    }

    /// Las extensiones que hay de un tipo.
    fn exts_of(&self, kind: Kind) -> impl Iterator<Item = &(Kind, String, u64)> {
        self.exts.iter().filter(move |e| e.0 == kind).take(EXTS)
    }

    /// Lo que no se enseña si de este tipo se esconde esto.
    fn without_of(&self, kind: Kind, hide: impl Fn(&str) -> bool) -> BTreeSet<String> {
        let rest = self.without.iter().filter(|e| kind_of_ext(e) != kind);
        let own = self.exts_of(kind).map(|e| &e.1).filter(|e| hide(e));
        rest.chain(own).cloned().collect()
    }

    fn hides(&self, kind: Kind) -> bool {
        self.without.iter().any(|e| kind_of_ext(e) == kind)
    }

    fn set_kinds(&mut self, kinds: Kinds, without: BTreeSet<String>) {
        // Sin ninguno no habría nada que ver.
        if !kinds.is_empty() {
            (self.kinds, self.without) = (kinds, without);
            self.need_kinds();
            self.expanded.clear();
            self.ask();
        }
        self.show_kinds();
    }

    fn expand_kind(&mut self, i: i32) {
        self.open_kind = usize::try_from(i)
            .ok()
            .and_then(|i| Kind::ALL.get(i).copied());
        // Al abrir el menú: puede haber llegado de todo desde la última vez.
        if self.open_kind.is_none() {
            let _ = self.finder.send(Ask::Extensions);
        }
        self.show_kinds();
    }

    fn set_look(&mut self, i: i32) {
        self.look = Look::ALL.get(i as usize).copied().unwrap_or_default();
        self.painter.choose(self.look);
        self.app(|a| a.set_look(i));
    }

    /// La barra de título, cuando ya hay ventana.
    pub(crate) fn check_frame(&self) {
        if self.look != Look::System {
            self.app(|a| self.look.frame(a));
        }
    }

    fn need_kinds(&self) {
        if let Some(e) = self.engine.get() {
            e.need_kinds(self.kinds);
        }
    }

    fn show_kinds(&self) {
        let items = Kind::ALL.map(|k| {
            let (name, detail) = kind_name(k);
            let (hidden, shown): (Vec<_>, Vec<_>) = self
                .exts_of(k)
                .map(|e| &e.1)
                .partition(|e| self.without.contains(*e));
            let list = |all: Vec<&String>| {
                let all: Vec<String> = all.into_iter().map(|e| ext_name(e)).collect();
                all.join(", ")
            };
            let on = self.kinds.has(k);
            let partial = on && self.hides(k);
            KindItem {
                name: name.into(),
                choice: hidden.len() + shown.len() > 1,
                detail: match (hidden.len(), shown.len()) {
                    (1.., _) if !partial => detail.into(),
                    (0, _) => detail.into(),
                    (h, s) if s <= h => format!("Solo {}", list(shown)).into(),
                    _ => format!("Todo menos {}", list(hidden)).into(),
                },
                on,
                partial,
            }
        });
        sync_model(&self.kind_rows, items.to_vec());
        let exts = self.open_kind.into_iter().flat_map(|k| self.exts_of(k));
        let exts = exts.map(|(k, ext, n)| ExtItem {
            name: ext_name(ext).into(),
            count: count(*n).into(),
            on: self.kinds.has(*k) && !self.without.contains(ext),
        });
        sync_model(&self.ext_rows, exts.collect());
        let open = Kind::ALL.iter().position(|k| Some(*k) == self.open_kind);
        self.app(|a| a.set_open_kind(open.map_or(-1, |i| i as i32)));

        let on: Vec<&str> = self.kinds.iter().map(|k| kind_name(k).0).collect();
        let mut text = match on.as_slice() {
            _ if self.kinds == Kinds::all() => "Todos los archivos".into(),
            [one] => (*one).to_owned(),
            [one, two] => format!("{one} y {}", two.to_lowercase()),
            [first, rest @ ..] => format!("{first} y {} más", rest.len()),
            [] => String::new(),
        };
        if !self.without.is_empty() {
            text += " (en parte)";
        }
        self.app(|a| a.set_kinds_text(text.into()));
    }

    fn browse(&self, url: &str) {
        if let Err(e) = opener::open_browser(url) {
            let text = format!("No se pudo abrir el navegador: {e}");
            self.app(|a| a.invoke_show_toast(text.into()));
        }
    }

    // ---- Versiones nuevas.

    pub(crate) fn updates_ready(&mut self, updater: Sender<Renew>, hub: Arc<dyn Hub>) {
        self.updater = Some((updater, hub));
        self.show_update(Update::None, "Buscar actualizaciones");
    }

    fn show_update(&mut self, now: Update, text: &str) {
        self.app(|a| {
            a.set_update_text(text.into());
            a.set_update_busy(now == Update::Busy);
            a.set_update_pending(matches!(now, Update::New | Update::Ready));
        });
        self.update = now;
    }

    /// La opción del menú: mira si la hay, la instala o vuelve a abrir con ella.
    fn renew(&mut self) {
        let ask = match self.update {
            Update::Busy => return,
            Update::None => Renew::Check,
            Update::New => Renew::Install,
            Update::Ready => {
                self.app(|a| a.set_restart(true));
                let _ = slint::quit_event_loop();
                return;
            }
        };
        if let Some((updater, _)) = &self.updater {
            let _ = updater.send(ask);
        }
    }

    pub(crate) fn updated(&mut self, t: Renewed) {
        let toast = |ui: &Self, text: &str| ui.app(|a| a.invoke_show_toast(text.into()));
        match t {
            Renewed::Checking => {
                self.show_update(Update::Busy, "Buscando actualizaciones…");
                toast(self, "Buscando actualizaciones…");
            }
            Renewed::New { version, asked } => {
                self.show_update(Update::New, &format!("Actualizar a la versión {version}"));
                if asked {
                    toast(
                        self,
                        &format!("Hay una versión nueva, la {version}. Se instala desde el menú."),
                    );
                } else if let Some((_, hub)) = &self.updater {
                    let install = || {
                        on_ui(|ui| {
                            if ui.update == Update::New {
                                ui.renew();
                            }
                        });
                    };
                    hub.announce(&version, Box::new(install));
                }
            }
            Renewed::Current => {
                self.show_update(Update::None, "Buscar actualizaciones");
                toast(self, "Tienes la última versión.");
            }
            Renewed::Installing(version) => {
                self.show_update(Update::Busy, &format!("Instalando la versión {version}…"));
                toast(self, &format!("Descargando la versión {version}…"));
            }
            Renewed::Ready(version) => {
                self.show_update(
                    Update::Ready,
                    &format!("Reiniciar con la versión {version}"),
                );
                toast(
                    self,
                    &format!(
                        "Versión {version} instalada. Se usará al volver a abrir; en el menú puedes reiniciar ya."
                    ),
                );
            }
            Renewed::Failed(e) => {
                self.show_update(Update::None, "Buscar actualizaciones");
                toast(self, &e);
            }
        }
    }

    // ---- Fichas.

    pub(crate) fn cards_ready(&mut self, cards: Sender<Cards>) {
        self.cards = Some(cards);
        self.tell_cards(Cards::Enable(self.cards_on));
    }

    fn tell_cards(&self, a: Cards) {
        if let Some(cards) = &self.cards {
            let _ = cards.send(a);
        }
    }

    pub(crate) fn catalogue_ready(&mut self, catalog: Sender<Catalog>) {
        self.catalog = Some(catalog);
        let token = account::load(&self.token_file);
        self.app(|a| a.set_account_active(token.is_some()));
        self.tell_catalog(Catalog::Token(token));
        self.offer_guess();
        let readings = self.readings.clone();
        self.tell_catalog(Catalog::Witness(Arc::new(move |w| readings.wait(w))));
        self.tell_catalog(Catalog::Enable(self.cards_on));
    }

    fn tell_catalog(&self, a: Catalog) {
        if let Some(catalog) = &self.catalog {
            let _ = catalog.send(a);
        }
    }

    pub(crate) fn catalogued(&mut self, e: Told) {
        match e {
            Told::Cover(w) => {
                self.ask_card(&w);
                self.read_cover(w);
            }
            Told::Issue(w) => self.ask_card(&w),
            Told::Done(w) => {
                if self.is_seen(&w) {
                    self.quest = Quest::Over;
                    // Con lo último que se haya guardado se decide si falta algo.
                    self.ask_card(&w);
                }
            }
            Told::Exhausted(time) => {
                self.quest = Quest::Until(Instant::now() + time);
                self.research();
                self.show_card();
            }
            Told::BadToken => {
                self.keep_token(None);
                let text = "El catálogo de cómics ya no acepta la cuenta. Se puede volver a entrar desde el menú.";
                self.app(|a| a.invoke_show_toast(text.into()));
            }
            Told::Login(Ok(token)) => {
                self.keep_token(Some(&token));
                // Lo que esperaba se pide ya. De lo terminado no habrá más avisos.
                if matches!(self.quest, Quest::Until(_)) {
                    self.quest = Quest::Going;
                }
                self.show_seen();
                self.want_covers();
            }
            Told::Login(Err(e)) => {
                let why = match e {
                    Refused::Denied | Refused::Missing => {
                        "No reconoce ese usuario o esa contraseña.".to_owned()
                    }
                    Refused::Later => "El catálogo no responde. Prueba dentro de un rato.".into(),
                    // Entrar gasta de las consultas sin cuenta, que pueden estar agotadas.
                    Refused::Busy(t) => format!(
                        "Las consultas de esta hora están agotadas, y entrar también cuenta. Prueba dentro de {} min.",
                        t.as_secs().div_ceil(60).max(1)
                    ),
                };
                self.account_status(false, Err(&why));
            }
        }
    }

    fn has_account(&self) -> bool {
        self.app.upgrade().is_some_and(|a| a.get_account_active())
    }

    fn keep_token(&mut self, token: Option<&str>) {
        let saved = account::save(&self.token_file, token);
        self.app(|a| a.set_account_active(token.is_some()));
        match saved {
            Ok(()) => self.account_status(false, Ok("")),
            Err(e) => self.account_status(false, Err(&format!("No se ha podido guardar: {e}"))),
        }
    }

    fn account_status(&self, busy: bool, status: Result<&str, &str>) {
        self.app(|a| {
            a.set_account_busy(busy);
            a.set_account_failed(status.is_err());
            a.set_account_status(status.unwrap_or_else(|e| e).into());
        });
    }

    /// Hay algo nuevo de una serie, o se ha descartado lo que tenía.
    pub(crate) fn card_changed(&mut self, series: &str) {
        self.rejected.take_if(|r| r == series);
        let seen = self.seen.as_ref();
        if let Some(s) = seen.filter(|s| s.wanted.series == series).cloned() {
            self.ask_card(&s.wanted);
        }
        // El catálogo no depende de las fichas; lo que se busca, sí.
        if !self.query.trim().is_empty() {
            let _ = self.finder.send(Ask::Changed);
        }
    }

    /// Vuelve a leer la ficha, si es la que se ve.
    fn ask_card(&mut self, w: &Wanted) {
        if let Some(s) = self.seen.as_ref().filter(|s| s.wanted == *w) {
            self.reading += 1;
            let _ = self.finder.send(Ask::Card(s.clone()));
        }
    }

    /// Vuelve a mirar la portada de una fila.
    fn read_cover(&self, w: Wanted) {
        let same = self.thumbs.values().filter(|t| t.of.wanted == w);
        let same: Vec<Subject> = same.map(|t| t.of.clone()).collect();
        if !same.is_empty() {
            let _ = self.finder.send(Ask::Covers(same));
        }
    }

    /// La fila se queda sin portada hasta que llegue otra.
    fn drop_cover(&mut self, w: &Wanted) {
        for t in self.thumbs.values_mut() {
            if t.of.wanted == *w && !t.posted {
                (t.image, t.settled) = (None, false);
            }
        }
        self.show_results();
    }

    /// Si esa imagen de Telegram aún puede llegar.
    fn is_coming(&self, shot: Option<Shot>) -> bool {
        self.inside && shot.is_some_and(|s| !self.arrived.contains(&(s.chat, s.msg)))
    }

    /// Si lo que se ve puede ser un cómic: de una foto o de un vídeo no hay nada que
    /// buscar en internet.
    fn sees_comic(&self) -> bool {
        Kind::of(&self.seen_file).is_comic()
    }

    fn is_seen(&self, w: &Wanted) -> bool {
        self.seen.as_ref().is_some_and(|s| s.wanted == *w)
    }

    fn open_card(&mut self, result: i32) {
        let Some(r) = self.result(result) else {
            return;
        };
        let of = subject(r);
        let w = of.wanted.clone();
        let row = r.sources.first().map(|s| self.row(r, s, 0, 0, false));
        let mut files = r.sources.iter().filter_map(Bundle::of);
        let mut files = files.by_ref().filter_map(|b| b.files.into_iter().next());
        let file = files.next();
        // Las que ocupan lo mismo son el mismo archivo.
        let main = file.as_ref().map(|f| ((f.chat, f.msg), f.size));
        let others = files.filter(|f| Kind::of(&f.name).is_comic());
        let others = others.filter(|f| main.is_some_and(|(_, size)| size != f.size));
        let others = others.take(COPIES).map(|f| Task {
            place: (f.chat, f.msg),
            size: f.size,
            like: main.map(|(place, _)| place),
            key: None,
        });
        let copies: Vec<Task> = others.collect();
        self.seen_file = file_name(r.sources.first()).to_owned();
        self.seen_source = row.map(|r| r.source.into()).unwrap_or_default();
        self.seen = Some(of);
        self.details = Details::default();
        self.reading = 0;
        self.failed = None;
        self.readings.expect(&w);
        self.peeking = None;
        self.main = None;
        self.key = Key::Asked;
        self.copies.clear();
        self.comparing = None;
        if let Some(p) = &self.peeker {
            p.stop();
            if let Some(f) = file.filter(|_| self.inside && self.sees_comic()) {
                let task = Task {
                    place: (f.chat, f.msg),
                    size: f.size,
                    like: None,
                    key: None,
                };
                self.main = Some(task.clone());
                self.peeking = Some(task.place);
                self.copies = copies;
                p.look(task);
            }
        }
        self.ask_card(&w);
        if self.sees_comic() {
            self.quest = Quest::Going;
            self.tell_catalog(Catalog::Open(w));
        } else {
            self.quest = Quest::Over;
        }
        self.learn(Hint::Card);
        self.app(|a| {
            a.set_card_open(true);
            a.set_panel_open(true);
        });
    }

    /// Prueba una contraseña con lo que se ve.
    fn unlock(&mut self, key: &str) {
        let key = key.trim();
        let (Some(w), Some(main), Some(p)) = (&self.seen, &self.main, &self.peeker) else {
            return;
        };
        if key.is_empty() || self.key == Key::Trying {
            return;
        }
        self.readings.expect(&w.wanted);
        self.peeking = Some(main.place);
        // La que se estuviera comparando se deja para después.
        self.copies.extend(self.comparing.take());
        self.key = Key::Trying;
        p.look(Task {
            key: Some(key.into()),
            ..main.clone()
        });
        self.show_card();
    }

    /// Ya se ha mirado por dentro, se haya podido abrir o no.
    pub(crate) fn peeked(&mut self, place: Place, seen: Seen) {
        let main = self.peeking.take_if(|p| *p == place).is_some();
        let copy = self.comparing.take_if(|t| t.place == place).is_some();
        // Un aviso atrasado, de otra ficha, no puede interrumpir lo que se está leyendo.
        if (main || copy)
            && self.peeking.is_none()
            && let Some(p) = &self.peeker
        {
            self.comparing = self.copies.pop();
            if let Some(next) = &self.comparing {
                p.look(next.clone());
            }
        }
        if seen == Seen::Other && self.strangers.insert(place) {
            self.show_results();
        }
        if !main {
            return;
        }
        self.key = match (self.key, seen) {
            (Key::Trying, Seen::Shut) => Key::Wrong,
            (Key::Trying, Seen::Failed) => Key::Failed,
            _ => Key::Asked,
        };
        if let Some(w) = self.seen.as_ref().map(|s| s.wanted.clone()) {
            self.ask_card(&w);
            self.read_cover(w.clone());
            if seen == Seen::Unlocked {
                // Lo que se dijo de él fue sin haberlo visto.
                if self.details.is_unproven() {
                    self.forget_find(&w, true);
                }
                self.quest = Quest::Going;
                self.tell_catalog(Catalog::Again(w));
            }
        }
    }

    // ---- Lo que el catálogo no sabe.

    /// Qué se echa en falta de lo que se está viendo.
    fn lacking(&self) -> Lacking {
        let d = &self.details;
        // La de Telegram puede estar todavía de camino.
        let coming = self.is_coming(d.cover.shot) || self.peeking.is_some();
        let cover = d.cover.pixels.is_none();
        // Con solo el nombre todavía no se sabe nada.
        let found = d.found().is_some_and(|f| !f.url.is_empty());
        if d.edition.is_none() && d.card.is_none() && !found {
            return Lacking::All;
        }
        match (cover && !coming, !d.has_summary()) {
            (true, true) => Lacking::Both,
            (true, false) => Lacking::Cover,
            (false, true) => Lacking::Summary,
            // Con su portada delante se puede salir de dudas.
            (false, false) if d.is_doubtful() && d.find.is_none() => Lacking::Proof,
            (false, false) => Lacking::Nothing,
        }
    }

    /// Busca en internet lo que le falte a la ficha abierta. Cuesta dinero: una vez
    /// por cómic, y cuando el catálogo ya ha dicho todo lo que sabía.
    fn research(&mut self) {
        let ready = self.cards_on
            && self.sees_comic()
            && self.reading == 0
            && !matches!(self.quest, Quest::Going)
            && self.looking.is_none()
            && self.failed.is_none()
            && self.details.find.is_none();
        if !ready || self.lacking() == Lacking::Nothing {
            return;
        }
        let (Some(seen), Some(tx)) = (&self.seen, &self.research) else {
            return;
        };
        // Se buscaría con el nombre que se acaba de descartar.
        if self.rejected.as_ref() == Some(&seen.wanted.series) {
            return;
        }
        let Some(api) = self.chosen.current() else {
            return;
        };
        let d = &self.details;
        let began = number(d.edition.as_ref().and_then(|e| e.year));
        // Si no se está seguro, que lo busque sin ideas previas.
        let known = match (&d.edition, &d.card) {
            _ if d.is_doubtful() => Vec::new(),
            (Some(e), _) => {
                let title = d.issue.as_ref().map_or("", |i| i.title.as_str());
                vec![e.name.as_str(), title, &e.publisher, &began]
            }
            (None, Some(c)) => vec![c.title.as_str()],
            (None, None) => Vec::new(),
        };
        let known = known.into_iter().filter(|k| !k.is_empty());
        let known = known.map(str::to_owned).collect();
        let wanted = seen.wanted.clone();
        self.looking = Some(wanted.clone());
        let _ = tx.send(Research::Look {
            wanted,
            known,
            api: api.clone(),
        });
    }

    /// Se ha cambiado el modelo o su límite: lo que se ve se puede buscar ya.
    fn resume_research(&mut self) {
        self.failed.take_if(|why| why.needs_setup());
        self.research();
        self.show_card();
    }

    pub(crate) fn researched(&mut self, told: Researched) {
        // Puede ser de uno anterior, con otro todavía pendiente.
        let (Researched::Done(of) | Researched::Failed(of, _)) = &told;
        self.looking.take_if(|w| w == of);
        self.show_spent();
        match told {
            Researched::Done(w) => {
                self.ask_card(&w);
                self.read_cover(w);
            }
            Researched::Failed(w, why) => {
                if self.is_seen(&w) {
                    self.failed = Some(why);
                }
            }
        }
        // Mientras tanto se ha podido abrir otro.
        self.research();
        self.show_card();
    }

    /// Olvida lo que se encontró en internet. Con `again`, se busca otra vez.
    fn forget_find(&mut self, w: &Wanted, again: bool) {
        self.failed = None;
        if self.details.find.take().is_none() {
            return;
        }
        if let Some(tx) = &self.research {
            self.looking = Some(w.clone());
            let wanted = w.clone();
            let _ = tx.send(Research::Drop { wanted, again });
        }
    }

    fn research_again(&mut self) {
        let Some(w) = self.seen.as_ref().map(|s| s.wanted.clone()) else {
            return;
        };
        self.forget_find(&w, true);
        self.research();
        self.show_card();
    }

    /// Lo que se ve no es ese cómic: se busca otra edición.
    fn reject_card(&mut self) {
        let Some(Subject { wanted: w, .. }) = self.seen.clone() else {
            return;
        };
        if let Some(e) = &self.details.edition {
            let id = e.id;
            self.quest = Quest::Going;
            // Se buscó con el nombre de esa edición.
            self.forget_find(&w, true);
            self.drop_cover(&w);
            self.tell_catalog(Catalog::Reject(w, id));
        } else if let Some(card) = &self.details.card {
            let source = card.source.clone();
            self.forget_find(&w, true);
            self.rejected = self.cards.is_some().then(|| w.series.clone());
            self.tell_cards(Cards::Reject {
                series: w.series,
                source,
            });
        } else {
            self.forget_find(&w, false);
            self.drop_cover(&w);
        }
    }

    /// Pide las portadas de lo que se ve, cuando se deja de mover.
    fn want_covers(&self) {
        self.settle
            .start(TimerMode::SingleShot, Duration::from_millis(200), || {
                with(|ui| ui.read_covers())
            });
    }

    /// Los cómics que hay ahora en pantalla.
    fn in_view(&self) -> Vec<Subject> {
        let (top, fit) = self.view;
        let rows = (top..top + fit).map_while(|i| self.rows.row_data(i));
        let heads = rows.filter(|r| r.head);
        heads
            .filter_map(|r| self.result(r.result))
            .map(subject)
            .collect()
    }

    fn read_covers(&mut self) {
        let seen = self.in_view();
        if self.thumbs.len() > THUMBS {
            self.thumbs
                .retain(|i, _| seen.iter().any(|s| s.items.first() == Some(i)));
        }
        let new: Vec<Subject> = seen
            .into_iter()
            .filter(|s| {
                s.items
                    .first()
                    .is_some_and(|i| !self.thumbs.contains_key(i))
            })
            .collect();
        if new.is_empty() {
            return self.show_missing();
        }
        for s in &new {
            let new = Thumb {
                of: s.clone(),
                ..Thumb::default()
            };
            self.thumbs.insert(s.items[0], new);
        }
        let _ = self.finder.send(Ask::Covers(new));
    }

    /// Lo que no tenía portada puede tenerla ya: se vuelve a mirar.
    fn look_again(&mut self) {
        self.thumbs.retain(|_, t| t.image.is_some());
        if !self.settle.running() {
            self.want_covers();
        }
    }

    /// Han llegado imágenes de Telegram, o se sabe que no las hay.
    fn pictures(&mut self, all: Vec<(i64, i64, Option<Vec<u8>>)>) {
        let mut keep = Vec::new();
        // También las que no existen: ya se puede enseñar la del catálogo.
        let known: HashSet<(i64, i64)> = all.iter().map(|a| (a.0, a.1)).collect();
        for (chat, msg, bytes) in all {
            self.arrived.insert((chat, msg));
            keep.extend(bytes.map(|b| (chat, msg, b)));
        }
        let here = |s: &Shot| known.contains(&(s.chat, s.msg));
        let waiting = self.thumbs.values();
        let waiting = waiting.filter(|t| t.shot.as_ref().is_some_and(here));
        let again: Vec<Subject> = waiting.map(|t| t.of.clone()).collect();
        // La ficha que se está leyendo puede no haberla visto llegar.
        let card = self.details.cover.shot.as_ref().is_some_and(here) || self.reading > 0;
        let _ = self.finder.send(Ask::Keep(keep));
        let _ = self.finder.send(Ask::Covers(again));
        if card && let Some(w) = self.seen.as_ref().map(|s| s.wanted.clone()) {
            self.ask_card(&w);
        }
    }

    fn covers_read(&mut self, all: Vec<(Subject, Cover)>) {
        let mut any = false;
        for (of, c) in all {
            let Some(&item) = of.items.first() else {
                continue;
            };
            // Mientras pueda llegar la suya no se enseña otra.
            let pixels = c.pixels.filter(|_| !self.is_coming(c.shot));
            any |= pixels.is_some();
            let new = Thumb {
                image: pixels.as_ref().map(picture),
                of,
                shot: c.shot,
                settled: c.settled,
                posted: c.posted,
            };
            self.thumbs.insert(item, new);
        }
        if any {
            for i in self.rows.loaded().into_iter().flatten() {
                self.dress(i);
            }
        }
        self.show_missing();
    }

    /// Pone a una fila su portada, si ya se tiene.
    fn dress(&self, i: usize) {
        let Some(mut row) = self.rows.row_data(i).filter(|r| r.head) else {
            return;
        };
        let Some(r) = self.result(row.result) else {
            return;
        };
        let known = first_item(r).and_then(|i| self.thumbs.get(&i));
        if let Some(image) = known.and_then(|t| t.image.as_ref())
            && (!row.has_cover || row.cover != *image)
        {
            row.cover = image.clone();
            row.has_cover = true;
            self.rows.set_row_data(i, row);
        }
    }

    /// Pide a Telegram y al catálogo las portadas que faltan de lo que se ve.
    fn show_missing(&self) {
        let wait = Duration::from_millis(700);
        self.fetch.start(TimerMode::SingleShot, wait, || {
            with(|ui| ui.fetch_missing());
        });
    }

    fn fetch_missing(&mut self) {
        let seen = self.in_view();
        let thumb = |s: &Subject| self.thumbs.get(s.items.first()?);
        let shown = seen.iter().filter_map(thumb);
        let shots = shown.filter_map(|t| t.shot).chain(self.details.cover.shot);
        let mut wanted: Vec<(i64, i64)> = shots.map(|s| (s.chat, s.msg)).collect();
        wanted.retain(|s| !self.arrived.contains(s));
        wanted.sort_unstable();
        wanted.dedup();
        if let Some(e) = self.engine.get()
            && (!wanted.is_empty() || self.asked != self.arrived)
        {
            self.asked.clone_from(&self.arrived);
            self.asked.extend(&wanted);
            e.pictures(wanted);
        }
        // La del catálogo sobra si va a llegar la suya.
        let open = |s: &&Subject| {
            let t = self.thumbs.get(s.items.first().unwrap_or(&0));
            t.is_some_and(|t| !t.settled && !self.is_coming(t.shot))
        };
        let all = seen.iter().filter(open);
        self.tell_catalog(Catalog::Show {
            all: all.map(|s| s.wanted.clone()).collect(),
            browsing: self.query.trim().is_empty(),
        });
    }

    /// Vuelve a dibujar la ficha, si se está viendo.
    fn show_seen(&self) {
        if self.seen.is_some() {
            self.show_card();
        }
    }

    fn show_card(&self) {
        let Some(Subject { wanted: w, .. }) = &self.seen else {
            return;
        };
        let d = &self.details;
        let found = d.found();
        let mut card = Card {
            title: found.map_or(w.title.as_str(), |f| &f.title).into(),
            file: self.seen_file.as_str().into(),
            ..Card::default()
        };
        if let Some(p) = &d.cover.pixels {
            card.cover = picture(p);
            card.has_cover = true;
            let sure = d.trust.is_some_and(|t| t >= Trust::Cover);
            card.found_cover = !d.cover.posted && !sure;
        }
        match &d.cover.lock {
            Lock::Shut(_) if self.main.is_some() => {
                card.locked = true;
                card.trying = self.key == Key::Trying;
                card.wrong_key = self.key == Key::Wrong;
                card.failed_key = self.key == Key::Failed;
            }
            Lock::Open(key) => card.password = key.as_str().into(),
            _ => {}
        }
        if !self.sees_comic() {
            card.title = self.seen_file.as_str().into();
            card.file = self.seen_source.as_str().into();
            return self.app(|a| a.set_card(card));
        }
        let lacking = self.lacking();
        let known = lacking != Lacking::All || d.cover.pixels.is_some();
        let looking = self.looking.is_some() && d.find.is_none() && self.failed.is_none();
        let web = self.web_progress(lacking, looking);
        let progress = match &self.quest {
            _ if !self.cards_on => String::new(),
            Quest::Going if lacking != Lacking::All => "Comprobando que es este cómic…".into(),
            Quest::Going => "Buscándolo en el catálogo…".into(),
            Quest::Over => String::new(),
            Quest::Until(at) => {
                let left = at.saturating_duration_since(Instant::now()).as_secs();
                let left = left.div_ceil(60).max(1);
                if self.has_account() {
                    format!("El catálogo no responde. Se volverá a intentar solo en {left} min.")
                } else {
                    format!(
                        "Se han gastado las 30 consultas por hora que el catálogo da sin cuenta. Seguirá solo en {left} min, o ahora mismo con una cuenta gratuita."
                    )
                }
            }
        };
        if let Some(t) = d
            .trust
            .filter(|_| found.is_some() || d.edition.is_some() || d.card.is_some())
        {
            let (trust, text) = verdict(t);
            card.trust = trust;
            card.verdict = text.into();
        }
        let exhausted = matches!(self.quest, Quest::Until(_)) && !self.has_account();
        let (web, offer) = match web {
            Some((text, offer)) if self.cards_on => (text, offer),
            _ => (String::new(), Offer::None),
        };
        card.offer = match offer {
            Offer::None if self.cards_on && exhausted && !looking => Offer::Account,
            o => o,
        };
        if !known {
            card.missing = if !self.cards_on {
                "Las fichas de internet están desactivadas. Se activan en el menú.".into()
            } else {
                join([web.as_str(), &progress], "\n\n")
            };
        } else {
            let whole = d.issue.as_ref().is_some_and(|i| i.detailed) && d.cover.pixels.is_some();
            if whole && card.offer == Offer::Account {
                card.offer = Offer::None;
            }
            let progress = if whole { "" } else { &progress };
            card.note = join([web.as_str(), progress], "\n");
            if let Some(f) = found {
                card.origin = join([f.publisher.as_str(), &number(f.year)], " · ");
                card.authors = f.authors.join(", ").into();
                card.source = site(&f.url).into();
            }
            if let Some(c) = &d.card {
                card.title = c.title.as_str().into();
                card.origin = join([c.source.as_str(), &number(c.year), &c.publisher], " · ");
                card.authors = SharedString::new();
                card.summary = c.summary.as_str().into();
                card.writers = c.authors.join(", ").into();
                card.genres = c.genres.join(", ").into();
                card.names = c
                    .aliases
                    .iter()
                    .take(12)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" · ")
                    .into();
                card.source = c.source.as_str().into();
            }
            if let Some(e) = &d.edition {
                card.title = e.name.as_str().into();
                let issues = match e.issues {
                    1 => String::new(),
                    n => format!("{n} números"),
                };
                card.origin = join([e.publisher.as_str(), &number(e.year), &issues], " · ");
                card.source = "Grand Comics Database".into();
            }
            if let Some(i) = &d.issue {
                let single = d.edition.as_ref().is_some_and(|e| e.issues == 1);
                let number = if single || !i.number.contains(|c: char| c.is_ascii_digit()) {
                    String::new()
                } else {
                    format!("Nº {}", i.number)
                };
                card.issue = join([number.as_str(), &i.title], " · ");
                let pages = i.pages.map(|p| format!("{p} páginas")).unwrap_or_default();
                let isbn = if i.isbn.is_empty() {
                    String::new()
                } else {
                    format!("ISBN {}", i.isbn)
                };
                card.details = join([i.date.as_str(), &pages, &isbn], "\n");
                if !i.summary.is_empty() {
                    card.summary = i.summary.as_str().into();
                }
                if !i.writers.is_empty() {
                    card.writers = i.writers.join(", ").into();
                }
                card.artists = i.artists.join(", ").into();
                card.characters = i.characters.join(", ").into();
            }
            if !card.writers.is_empty() || !card.artists.is_empty() {
                card.authors = SharedString::new();
            }
            if let Some(f) = found.filter(|f| card.summary.is_empty() && !f.summary.is_empty()) {
                card.summary = f.summary.as_str().into();
                card.credit = format!("Resumido por IA a partir de {}", site(&f.url)).into();
            }
        }
        self.app(|a| a.set_card(card));
    }

    /// Cómo va la búsqueda en internet, y qué se puede hacer.
    fn web_progress(&self, lacking: Lacking, looking: bool) -> Option<(String, Offer)> {
        let what = match lacking {
            Lacking::Nothing => return None,
            Lacking::All => "",
            Lacking::Cover => "la portada",
            Lacking::Summary => "el argumento",
            Lacking::Both => "ni la portada ni el argumento",
            Lacking::Proof => "",
        };
        let all = lacking == Lacking::All;
        let name = self.chosen.current().map_or("", Api::name);
        if looking {
            let what = match lacking {
                Lacking::All => "Buscándolo",
                Lacking::Cover => "Buscando la portada",
                Lacking::Summary => "Buscando el argumento",
                Lacking::Proof => "Comprobando qué cómic es",
                _ => "Buscando la portada y el argumento",
            };
            return Some((format!("{what} en internet con {name}…"), Offer::None));
        }
        if matches!(self.quest, Quest::Going) {
            return None;
        }
        if let Some(why) = &self.failed {
            let offer = if why.needs_setup() {
                Offer::Model
            } else {
                Offer::Retry
            };
            return Some((format!("No se ha podido buscar en internet. {why}"), offer));
        }
        if lacking == Lacking::Proof {
            return None;
        }
        if self.details.find.is_some() {
            return Some(if all {
                let mut text =
                    "No se ha encontrado nada, ni en el catálogo ni en internet.".to_owned();
                if self.details.found().is_some() {
                    text +=
                        " El título lo ha deducido la IA del nombre del archivo y de su portada.";
                }
                let wide = self.chosen.current().is_none_or(|a| a.engine().is_some());
                if !wide {
                    text += " Con DeepSeek u OpenRouter se busca en toda la web, y no solo en catálogos abiertos.";
                }
                (text, Offer::Retry)
            } else {
                (
                    format!("No se ha encontrado {what} en internet."),
                    Offer::None,
                )
            });
        }
        if !all {
            return None;
        }
        let able = self.chosen.current().is_some();
        let over = matches!(self.quest, Quest::Over);
        let missing = if over {
            "Este cómic no aparece en el catálogo. "
        } else {
            ""
        };
        let text = if able {
            missing.trim_end().to_owned()
        } else {
            format!("{missing}Con un modelo de IA también se puede buscar en internet.")
        };
        let offer = if able || !over {
            Offer::None
        } else {
            Offer::Model
        };
        Some((text, offer))
    }

    // ---- Descargas.

    fn queue(&self, f: impl FnOnce(&tdl_telegram::Downloads)) {
        if let Some(e) = self.engine.get() {
            f(e.downloads());
        }
    }

    fn show_downloads(&mut self) {
        // Lo activo arriba y lo terminado abajo; en cada grupo, lo último primero.
        let mut views: Vec<&DownloadView> = self.downloads.iter().collect();
        views.sort_by_key(|d| {
            let done = d.state == DownloadState::Done;
            (done, if done { -d.id } else { d.id })
        });
        let has = |w: &[DownloadState]| self.downloads.iter().any(|d| w.contains(&d.state));
        let pending = self
            .downloads
            .iter()
            .filter(|d| matches!(d.state, DownloadState::Queued | DownloadState::Running))
            .count();
        let speed: u64 = self
            .downloads
            .iter()
            .filter(|d| d.state == DownloadState::Running)
            .map(|d| d.speed)
            .sum();
        let summary = match pending {
            0 => String::new(),
            1 => format!("1 pendiente · {}/s", bytes(speed)),
            n => format!("{n} pendientes · {}/s", bytes(speed)),
        };
        sync_model(
            &self.download_rows,
            views.into_iter().map(download_row).collect(),
        );
        self.app(|a| {
            a.set_downloads_summary(summary.into());
            a.set_downloads_badge(if pending > 0 {
                pending.to_string().into()
            } else {
                SharedString::new()
            });
            a.set_can_pause(has(&[DownloadState::Queued, DownloadState::Running]));
            a.set_can_resume(has(&[DownloadState::Paused, DownloadState::Failed]));
            a.set_can_clear(has(&[DownloadState::Done]));
        });
    }

    fn open(&self, id: i32, folder: bool) {
        let Some(d) = self.downloads.iter().find(|d| d.id == i64::from(id)) else {
            return;
        };
        let path = if folder {
            d.path.parent().unwrap_or(&d.path)
        } else {
            &d.path
        };
        if let Err(e) = opener::open(path) {
            self.app(|a| {
                a.invoke_show_toast(format!("No se pudo abrir «{}»: {e}", path.display()).into())
            });
        }
    }

    fn open_folder(&self) {
        let Some(e) = self.engine.get() else { return };
        let folder = e.settings().folder;
        let opened = std::fs::create_dir_all(&folder)
            .map_err(|e| e.to_string())
            .and_then(|()| opener::open(&folder).map_err(|e| e.to_string()));
        if let Err(e) = opened {
            self.app(|a| {
                a.invoke_show_toast(format!("No se pudo abrir «{}»: {e}", folder.display()).into())
            });
        }
    }

    // ---- Chats.

    fn select(&mut self, ids: &[i64], on: bool) {
        if on && !self.chats_all {
            self.see_taste();
        }
        if let Some(e) = self.engine.get() {
            e.select_chats(ids.to_vec(), on);
        }
        for c in &mut self.chats {
            if ids.contains(&c.info.id) {
                c.selected = on;
            }
        }
        if !on {
            self.picked.retain(|id| !ids.contains(id));
            self.marks
                .retain(|_, (_, b)| !b.files.iter().any(|f| ids.contains(&f.chat)));
            self.show_marks();
        }
        self.show_chats();
        self.ask();
    }

    /// Quien elige un canal de vídeos quiere verlos en el buscador.
    fn see_taste(&mut self) {
        let Some(kind) = self.taste.kind().filter(|k| !self.kinds.has(*k)) else {
            return;
        };
        self.set_kinds(self.kinds.toggled(kind), self.without.clone());
        let text = format!("El buscador enseña ahora también: {}.", kind_name(kind).0);
        self.app(|a| a.invoke_show_toast(text.into()));
    }

    /// Han cambiado el gusto o las palabras.
    fn recommend(&mut self) {
        self.added.clear();
        self.hunt = Hunt::default();
        if let Some(e) = self.engine.get() {
            if self.wanted.is_open() {
                e.stop_hunt();
            } else {
                self.hunt.turn = e.hunt(self.wanted.clone(), self.taste);
                self.hunt.busy = true;
            }
        }
        self.show_chats();
    }

    /// Un chat de los recomendados. Con palabras, los que tienen archivos con ellas, o
    /// los que se llaman así.
    fn suits(&self, c: &ChatRow) -> bool {
        let good = c.recommended(self.taste);
        let title = &c.info.title;
        !self.wanted.rejects(title)
            && if self.wanted.is_open() {
                good
            } else {
                self.hunt.hits.contains_key(&c.info.id) || good && self.wanted.matches(title)
            }
    }

    /// Elige todos los que se están viendo o, recién hecho, lo deshace. Nunca
    /// quita los que ya estaban: volver a leerlos puede llevar horas.
    fn select_all(&mut self) {
        if !self.added.is_empty() {
            let ids = std::mem::take(&mut self.added);
            return self.select(&ids, false);
        }
        self.added = self
            .shown_chats()
            .iter()
            .filter(|c| !c.selected)
            .map(|c| c.info.id)
            .collect();
        let ids = self.added.clone();
        self.select(&ids, true);
    }

    fn shown_chats(&self) -> Vec<&ChatRow> {
        self.chats
            .iter()
            .filter(|c| {
                if self.chats_all {
                    fold(&c.info.title).contains(&self.chats_filter)
                } else {
                    self.suits(c)
                }
            })
            .collect()
    }

    fn show_chats(&mut self) {
        let mut shown = self.shown_chats();
        let left = shown.iter().filter(|c| !c.selected).count();
        let all_action = match (shown.len(), left) {
            (0, _) => String::new(),
            _ if !self.added.is_empty() => "Deshacer".into(),
            (_, 0) => "Todos seleccionados".into(),
            _ => format!("Seleccionar todos ({left})"),
        };
        let can_all = left > 0 || !self.added.is_empty();
        let hunting = !self.chats_all && !self.wanted.is_open();
        let files = |c: &ChatRow| match self.hunt.hits.get(&c.info.id) {
            Some(h) if hunting => *h,
            _ => Hit::default(),
        };
        shown.sort_by(|a, b| {
            let (x, y) = (a.recommended(self.taste), b.recommended(self.taste));
            (files(b).files.cmp(&files(a).files))
                .then(y.cmp(&x))
                .then_with(|| fold(&a.info.title).cmp(&fold(&b.info.title)))
        });
        let rows = shown.into_iter().map(|c| Chat {
            key: c.info.id.to_string().into(),
            title: c.info.title.as_str().into(),
            kind: {
                let kind = match c.info.kind {
                    ChatKind::Channel => "Canal",
                    ChatKind::Group => "Grupo",
                    ChatKind::Private => "Chat privado",
                };
                match files(c) {
                    Hit { files: 0, .. } => kind.into(),
                    Hit { files, more } => {
                        let least = if more { "al menos " } else { "" };
                        let name = if files == 1 { "archivo" } else { "archivos" };
                        let files = count(files as u64);
                        format!("{kind} · {least}{files} {name} con «{}»", self.wanted.text)
                    }
                }
            }
            .into(),
            recommended: c.recommended(self.taste),
            selected: c.selected,
        });
        sync_model(&self.chat_rows, rows.collect());

        let selected: Vec<&ChatRow> = self.chats.iter().filter(|c| c.selected).collect();
        let picks = selected.iter().map(|c| Pick {
            key: c.info.id.to_string().into(),
            title: c.info.title.as_str().into(),
            initial: initial(&c.info.title),
            checked: self.picked.contains(&c.info.id),
        });
        sync_model(&self.picks, picks.collect());
        let (what, about) = taste_text(self.taste);
        let busy = !self.chats_all && self.hunt.busy;
        let (title, detail) = match () {
            () if self.chats_all => ("Ningún chat coincide".into(), String::new()),
            () if hunting && busy => (
                format!("Buscando «{}» en tus chats…", self.wanted.text),
                String::new(),
            ),
            () if hunting => (
                format!("Ningún chat {what} tiene «{}»", self.wanted.text),
                "Prueba con otras palabras o con otro filtro.".into(),
            ),
            () => (
                format!("No he encontrado chats {what}"),
                "Prueba con otro filtro, o elígelos tú en «Todos».".into(),
            ),
        };
        self.app(|a| {
            a.set_taste(self.taste as i32);
            a.set_hunting(busy);
            a.set_chats_what(what.into());
            a.set_chats_about(about.into());
            a.set_chats_none(title.into());
            a.set_chats_none_detail(detail.into());
            a.set_chats_all(self.chats_all);
            a.set_all_action(all_action.into());
            a.set_can_all(can_all);
            a.set_any_picked(!self.picked.is_empty());
            a.set_selected_count(selected.len() as i32);
        });
        self.show_hints();
    }

    fn sync(&mut self, s: &SyncStatus) {
        self.look_again();
        if s.indexed != self.indexed {
            let first = self.indexed == 0 || s.indexed == 0;
            self.indexed = s.indexed;
            let _ = self.finder.send(Ask::Changed);
            if first {
                self.show_results();
            }
        }
        let idle = s.chat.is_empty();
        let text = if !s.waiting.is_empty() {
            format!("Pausa: {}", s.waiting)
        } else if let [first, rest @ ..] = s.failed.as_slice() {
            let more = match rest.len() {
                0 => String::new(),
                n => format!(" y {n} más"),
            };
            format!("No se pudo leer {first}{more}; se reintentará")
        } else if idle {
            if s.indexed == 0 {
                String::new()
            } else {
                "Todo al día".into()
            }
        } else if s.files {
            format!("Buscando archivos en {}", s.chat)
        } else {
            let what = if self.kinds == Kinds::default() {
                "Leyendo las sinopsis de"
            } else {
                "Buscando más archivos y sinopsis en"
            };
            format!("{what} {}", s.chat)
        };
        let detail = match s.indexed {
            0 => String::new(),
            1 => "1 archivo listo".into(),
            n if !idle && !s.files => {
                format!("{} archivos listos; ahora, de qué van", count(n))
            }
            n => format!("{} archivos listos", count(n)),
        };
        self.app(|a| {
            a.set_sync_text(text.into());
            a.set_sync_detail(detail.into());
            a.set_sync_progress(if idle || s.total == 0 {
                -1.0
            } else {
                s.seen as f32 / s.total as f32
            });
        });
    }

    // ---- Tamaño de la interfaz.

    /// Amplía o reduce toda la interfaz (texto, iconos y márgenes) cambiando la
    /// escala de la ventana, como el zoom de un navegador.
    fn apply_zoom(&mut self) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let window = app.window();
        let scale = self.system_scale * self.zoom;
        app.set_zoom(self.zoom);
        if (window.scale_factor() - scale).abs() > 0.001 {
            let size = window.size();
            window.dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
            window.dispatch_event(WindowEvent::Resized {
                size: size.to_logical(scale),
            });
            window.request_redraw();
        }
        self.window_scale = scale;
    }

    /// `step`: +1 amplía, -1 reduce, 0 vuelve al tamaño normal.
    fn change_zoom(&mut self, step: i32) {
        const LEVELS: [f32; 11] = [0.7, 0.8, 0.9, 1.0, 1.1, 1.25, 1.4, 1.6, 1.8, 2.0, 2.4];
        let Some(app) = self.app.upgrade() else {
            return;
        };
        // Sin pasar de lo que cabe en la ventana con su tamaño mínimo.
        let size = app.window().size();
        let max = (size.width as f32 / MIN_WIDTH).min(size.height as f32 / MIN_HEIGHT)
            / self.system_scale;
        let zoom = self.zoom;
        let new = match step.signum() {
            0 => Some(1.0),
            1 => LEVELS.into_iter().find(|l| *l > zoom + 0.01 && *l <= max),
            _ => LEVELS.into_iter().rev().find(|l| *l < zoom - 0.01),
        };
        if let Some(new) = new {
            self.zoom = new;
            self.apply_zoom();
        }
    }

    /// Si el escritorio ha puesto otra escala (al abrir la ventana o cambiar de
    /// pantalla) se le vuelve a sumar la nuestra.
    pub(crate) fn check_scale(&mut self) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let current = app.window().scale_factor();
        if (current - self.window_scale).abs() > 0.001 {
            self.system_scale = current;
            self.apply_zoom();
        }
    }

    /// La disposición actual, para la próxima vez.
    pub(crate) fn prefs(&self, app: &App) -> Prefs {
        let size = app.window().size().to_logical(self.system_scale);
        Prefs {
            width: size.width,
            height: size.height,
            zoom: self.zoom,
            sidebar_open: app.get_sidebar_open(),
            side_width: app.get_side_width(),
            panel_open: app.get_panel_open(),
            panel_width: app.get_panel_width(),
            hints: self.hints.clone(),
            cards: self.cards_on,
            kinds: self.kinds,
            without: self.without.iter().cloned().collect(),
            look: self.look,
            taste: self.taste,
        }
    }

    // ---- Ajustes.

    pub(crate) fn settings(&mut self, s: &Settings) {
        self.app(|a| {
            a.set_download_folder(tidy(&s.folder).into());
            a.set_parallel(s.parallel as i32);
        });
        self.need_kinds();
    }

    fn set_folder(&mut self, folder: &Path) {
        let Some(e) = self.engine.get() else { return };
        if let Err(err) = std::fs::create_dir_all(folder) {
            let text = format!("No se puede usar «{}»: {err}", folder.display());
            return self.app(|a| a.invoke_show_toast(text.into()));
        }
        let s = Settings {
            folder: folder.to_owned(),
            ..e.settings()
        };
        e.set_settings(s.clone());
        self.settings(&s);
    }
}

/// Cómo se dice que un chat es de eso, y en qué se nota.
fn taste_text(t: Taste) -> (&'static str, &'static str) {
    match t {
        Taste::Comics => ("de cómics", "Parecen dedicados a compartir cómics"),
        Taste::Books => ("de libros", "Parecen dedicados a compartir libros"),
        Taste::Videos => ("de vídeos", "Parecen dedicados a compartir vídeos"),
        Taste::Music => ("de música", "Parecen dedicados a compartir música"),
        Taste::Any => ("con archivos", "Comparten archivos de cualquier tipo"),
    }
}

fn choose_folder() {
    let mut start: Option<PathBuf> = None;
    with(|ui| start = ui.engine.get().map(|e| e.settings().folder));
    let mut dialog = rfd::AsyncFileDialog::new().set_title("Carpeta de descargas");
    if let Some(s) = start {
        dialog = dialog.set_directory(s);
    }
    let _ = slint::spawn_local(async move {
        if let Some(f) = dialog.pick_folder().await {
            with(|ui| ui.set_folder(f.path()));
        }
    });
}

/// Lo que se ve en el redondel de un chat: su primera letra o cifra.
fn initial(title: &str) -> SharedString {
    title
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or("·".into(), |c| c.to_uppercase().to_string().into())
}

fn titles(all: &[ResultGroup]) -> Vec<(&str, Option<tdl_core::Range>)> {
    all.iter()
        .map(|r| (r.info.title.as_str(), r.info.number()))
        .collect()
}

fn language(code: &str) -> &'static str {
    match code {
        "es" => "Español",
        "en" => "Inglés",
        "ca" => "Catalán",
        "fr" => "Francés",
        "it" => "Italiano",
        "pt" => "Portugués",
        "ja" => "Japonés",
        _ => "Otro idioma",
    }
}

fn download_row(d: &DownloadView) -> Download {
    let progress = if d.size > 0 {
        d.done as f32 / d.size as f32
    } else {
        0.0
    };
    let amount = format!("{} de {}", bytes(d.done), bytes(d.size));
    let (phase, status) = match d.state {
        DownloadState::Queued if d.done > 0 => (Phase::Queued, format!("En cola · {amount}")),
        DownloadState::Queued => (Phase::Queued, format!("En cola · {}", bytes(d.size))),
        DownloadState::Running if d.speed > 0 => {
            let left = d.size.saturating_sub(d.done).div_ceil(d.speed);
            (
                Phase::Running,
                format!(
                    "{amount} · {}/s · quedan {}",
                    bytes(d.speed),
                    duration(left)
                ),
            )
        }
        DownloadState::Running => (Phase::Running, amount),
        DownloadState::Paused => (Phase::Paused, format!("En pausa · {amount}")),
        DownloadState::Done => (Phase::Done, format!("Terminada · {}", bytes(d.size))),
        DownloadState::Failed => (Phase::Failed, d.error.clone()),
    };
    Download {
        id: d.id as i32,
        name: d.name.as_str().into(),
        status: status.into(),
        progress,
        phase,
        // Abrir a ciegas un programa o un documento que sube cualquiera sería peligroso.
        openable: {
            let kind = Kind::of_ext(&split_extension(&d.name).1);
            kind.is_some_and(|k| matches!(k, Kind::Comic | Kind::Image | Kind::Video | Kind::Audio))
        },
    }
}

fn number(n: Option<u32>) -> String {
    n.map(|n| n.to_string()).unwrap_or_default()
}

/// Une lo que no esté vacío.
fn join<const N: usize>(parts: [&str; N], with: &str) -> SharedString {
    let some: Vec<&str> = parts.into_iter().filter(|s| !s.is_empty()).collect();
    some.join(with).into()
}

/// Cambia solo las filas distintas, para no redibujar la lista entera.
fn sync_model<T: PartialEq + Clone + 'static>(model: &VecModel<T>, new: Vec<T>) {
    while model.row_count() > new.len() {
        model.remove(model.row_count() - 1);
    }
    for (i, item) in new.into_iter().enumerate() {
        match model.row_data(i) {
            None => model.push(item),
            Some(old) if old != item => model.set_row_data(i, item),
            Some(_) => {}
        }
    }
}
