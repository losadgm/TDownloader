//! Traduce entre el motor y la ventana. Vive entero en el hilo de la interfaz.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};

use slint::platform::WindowEvent;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use tdl_core::parser::{is_comic_ext, split_extension};
use tdl_core::text::{fold, is_vague, words};
use tdl_core::{Filter, Ideas, Outcome, ResultGroup, Source, Tier};
use tdl_metadata::Ask as Cards;
use tdl_telegram::state::{MAX_PARALLEL, Settings};
use tdl_telegram::{
    ChatKind, ChatRow, DownloadState, DownloadView, Engine, Event, Login, NewDownload, Sim,
    SyncStatus,
};

use crate::assistant::{self, Answer, Trouble};
use crate::finder::{Ask, Found, Request};
use crate::format::{bytes, count, duration, tidy};
use crate::hints::{Hint, Hints};
use crate::prefs::{MIN_HEIGHT, MIN_WIDTH, Prefs};
use crate::provider::{Api, Effort, KINDS, Kind, Providers};

slint::include_modules!();

type Slot = Arc<OnceLock<Engine<Sim>>>;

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
    providers: Providers,
    providers_file: PathBuf,
    /// Lo que se está comprobando antes de guardarlo.
    draft: Option<(Kind, Api)>,
    models: Vec<assistant::Model>,
    /// Los niveles de razonamiento que se ofrecen, en su orden.
    efforts: Vec<Effort>,
    model_rows: Rc<VecModel<SharedString>>,

    query: String,
    outcome: Outcome,
    /// Archivos que hay en los chats elegidos, si lo que se ve es el catálogo.
    catalogue: Option<u64>,
    /// La próxima respuesta es a otra pregunta: se enseña desde el principio.
    fresh: bool,
    advice: Advice,
    /// Se pulsó Intro: si no hay nada claro, se pregunta al modelo.
    entered: bool,
    /// Se pidió ver más allá del resultado inequívoco.
    all: bool,
    expanded: HashSet<usize>,
    picked: HashSet<i64>,
    rows: Rc<VecModel<Row>>,

    downloads: Vec<DownloadView>,
    download_rows: Rc<VecModel<Download>>,

    chats: Vec<ChatRow>,
    chats_all: bool,
    chats_filter: String,
    chat_rows: Rc<VecModel<Chat>>,
    /// Los que se acaban de elegir con «Seleccionar todos», por si fue sin querer.
    added: Vec<i64>,
    picks: Rc<VecModel<Pick>>,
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
    /// La serie cuya ficha se está viendo, y cómo se llama en los archivos.
    series: Option<(String, String)>,
    card: Option<tdl_core::Card>,
}

impl Ui {
    pub(crate) fn install(
        app: &App,
        engine: Slot,
        finder: Sender<Ask>,
        model: Sender<assistant::Ask>,
        (providers, providers_file): (Providers, PathBuf),
        prefs: &Prefs,
    ) {
        let ui = Ui {
            app: app.as_weak(),
            engine,
            finder,
            model,
            providers,
            providers_file,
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
            downloads: Vec::new(),
            download_rows: Rc::default(),
            chats: Vec::new(),
            chats_all: false,
            chats_filter: String::new(),
            chat_rows: Rc::default(),
            added: Vec::new(),
            picks: Rc::default(),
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
            series: None,
            card: None,
        };
        app.set_rows(ModelRc::from(ui.rows.clone()));
        app.set_downloads(ModelRc::from(ui.download_rows.clone()));
        app.set_chats(ModelRc::from(ui.chat_rows.clone()));
        app.set_picks(ModelRc::from(ui.picks.clone()));
        app.set_model_list(ModelRc::from(ui.model_rows.clone()));
        app.set_cards_on(prefs.cards);
        app.set_max_parallel(MAX_PARALLEL as i32);
        UI.set(Some(ui));
        with(|ui| {
            ui.show_results();
            ui.ask();
        });

        app.on_login_submit(|stage, text| with(|ui| ui.submit(stage, text.into())));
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
        app.on_model_kind_changed(|k| with(|ui| ui.show_model(kind(k))));
        app.on_model_fetch(|k, url, key| {
            with(|ui| ui.fetch_models(kind(k), &url, &key));
        });
        app.on_model_filter(|t| {
            with(|ui| {
                ui.show_model_list(&t);
                ui.show_efforts(&t);
            });
        });
        app.on_model_picked(|t| with(|ui| ui.show_efforts(&t)));
        app.on_model_save(|k, url, key, model, effort| {
            with(|ui| ui.save_model(kind(k), &url, &key, &model, effort));
        });
        app.on_model_drop(|| with(|ui| ui.drop_model()));
        app.on_load_more(|| {
            with(|ui| {
                let _ = ui.finder.send(Ask::More);
            });
        });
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
                ui.show_card();
            });
        });
        app.on_show_card(|i| with(|ui| ui.open_card(i as usize)));
        app.on_close_card(|| {
            with(|ui| {
                ui.series = None;
                ui.app(|a| a.set_card_open(false));
            });
        });
        app.on_visit_card(|| {
            with(|ui| {
                if let Some(c) = &ui.card {
                    ui.browse(&c.url);
                }
            });
        });
        app.on_reject_card(|| {
            with(|ui| {
                if let (Some((series, _)), Some(card)) = (&ui.series, &ui.card) {
                    let (series, source) = (series.clone(), card.source.clone());
                    ui.tell_cards(Cards::Reject { series, source });
                }
            });
        });
        app.on_get(|r| with(|ui| ui.get(&r)));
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
            Event::Sync(s) => self.sync(&s),
            Event::Changed => {
                let _ = self.finder.send(Ask::Changed);
                self.tell_cards(Cards::Look);
            }
            Event::Downloads(v) => {
                let before: Vec<_> = self
                    .downloads
                    .iter()
                    .map(|d| (d.chat, d.msg, d.state))
                    .collect();
                self.downloads = v;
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
            Stage::Loading | Stage::Inside => {}
        }
    }

    fn login(&mut self, l: Login) {
        if l == Login::Phone {
            self.settled = false;
            self.chats.clear();
            self.show_chats();
        }
        self.app(|a| {
            a.set_login_busy(false);
            a.set_login_error("".into());
            a.set_stage(match l {
                Login::Phone => Stage::Phone,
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
            filter: Filter {
                chats: self.picked.iter().copied().collect(),
                limit: 0,
            },
            ideas: match &self.advice {
                Advice::Given(ideas) => Some(ideas.clone()),
                _ => None,
            },
        }));
    }

    pub(crate) fn found(&mut self, text: &str, found: Result<Found, String>) {
        let found = match found {
            Ok(f) => f,
            Err(e) => {
                return self.app(|a| a.invoke_show_toast(format!("Falló la búsqueda: {e}").into()));
            }
        };
        let found = match found {
            Found::Card(series, card) => {
                if self.series.as_ref().is_some_and(|(s, _)| *s == series) {
                    self.card = card;
                    self.show_card();
                }
                return;
            }
            f => f,
        };
        // Una respuesta a lo que ya no está escrito solo haría parpadear.
        if text != self.query {
            return;
        }
        let (outcome, total) = match found {
            Found::Card(..) => return,
            Found::Results(o) => (o, None),
            Found::Catalogue {
                page,
                append: true,
                total,
            } => {
                self.outcome.results.extend(page.results);
                self.catalogue = Some(total);
                return self.show_results();
            }
            Found::Catalogue { page, total, .. } => (
                Outcome {
                    results: page.results,
                    ..Outcome::default()
                },
                Some(total),
            ),
        };
        if titles(&outcome) != titles(&self.outcome) {
            self.expanded.clear();
            self.all = false;
        }
        self.outcome = outcome;
        self.catalogue = total;
        self.show_results();
        if std::mem::take(&mut self.fresh) {
            self.app(|a| a.set_epoch(a.get_epoch().wrapping_add(1)));
        }
        let entered = std::mem::take(&mut self.entered);
        if entered && self.has_model() && self.offers_model() {
            self.ask_model();
        }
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
        let Some(api) = self.providers.current() else {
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
        self.providers.current().is_some()
    }

    fn show_advice(&self) {
        let api = self.providers.current();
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
            Advice::Failed(t) if t.needs_setup() => (t.to_string(), "Elegir modelo"),
            Advice::Failed(t) => (t.to_string(), "Reintentar"),
        };
        self.app(|a| {
            a.set_advice(text.into());
            a.set_advice_action(action.into());
            a.set_advice_tip(match action {
                "Elegir modelo" => SharedString::new(),
                _ => format!("Envía solo esta frase a {to} (Intro)").into(),
            });
            a.set_advice_busy(matches!(self.advice, Advice::Asking));
            a.set_model_name(name.into());
        });
    }

    // ---- Elección del modelo.

    fn open_model(&mut self) {
        self.show_model(self.providers.active.unwrap_or(KINDS[0]));
        self.app(|a| a.set_model_open(true));
    }

    /// Enseña lo guardado de un servicio, sin su clave.
    fn show_model(&mut self, kind: Kind) {
        self.draft = None;
        self.models.clear();
        self.show_model_list("");
        let saved = self.providers.get(kind);
        let index = KINDS.iter().position(|k| *k == kind).unwrap_or(0);
        self.app(|a| {
            a.set_model_kind(index as i32);
            a.set_model_help(kind.help().into());
            a.set_model_url(saved.map_or(kind.url(), |s| &s.url).into());
            a.set_model_id(saved.map_or(kind.model(), |s| &s.model).into());
            a.set_model_key("".into());
            a.set_model_has_key(saved.is_some_and(|s| !s.key.is_empty()));
            a.set_model_active(self.providers.active == Some(kind));
        });
        let effort = saved.map_or(Effort::default(), |s| s.effort);
        let id = saved.map_or(kind.model(), |s| &s.model).to_owned();
        self.offer_efforts(&id, effort);
        self.model_status(false, Ok(String::new()));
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

    fn fetch_models(&mut self, kind: Kind, url: &str, key: &str) {
        match self.providers.draft(kind, url, key, "") {
            Ok(api) => {
                let _ = self.model.send(assistant::Ask::Models(api));
                self.model_status(true, Ok("Pidiendo la lista…".into()));
            }
            Err(e) => self.model_status(false, Err(e)),
        }
    }

    /// Solo se guarda lo que se ha visto funcionar.
    fn save_model(&mut self, kind: Kind, url: &str, key: &str, model: &str, effort: i32) {
        let mut api = match self.providers.draft(kind, url, key, model) {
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
        let _ = self.model.send(assistant::Ask::Check(api.clone()));
        self.draft = Some((kind, api));
        self.model_status(true, Ok("Comprobando con una pregunta de prueba…".into()));
    }

    /// Pone en marcha lo que se acaba de elegir y lo guarda.
    fn use_model(&mut self) -> std::io::Result<()> {
        self.advice = Advice::None;
        self.show_advice();
        self.show_hints();
        self.providers.save(&self.providers_file)
    }

    /// Deja de usar cualquier modelo. Las claves guardadas se quedan.
    fn drop_model(&mut self) {
        self.draft = None;
        self.providers.active = None;
        let status = match self.use_model() {
            Ok(()) => Ok("Ya no se usa ningún modelo.".into()),
            Err(e) => Err(format!("No se ha podido guardar: {e}")),
        };
        self.app(|a| a.set_model_active(false));
        self.model_status(false, status);
    }

    fn model_checked(&mut self, done: Result<f32, Trouble>) {
        // Se cambió de idea mientras se comprobaba.
        let Some((kind, api)) = self.draft.take() else {
            return;
        };
        let seconds = match done {
            Ok(s) => s,
            Err(t) => return self.model_status(false, Err(t.to_string())),
        };
        self.providers.set(kind, api);
        let saved = self.use_model();
        self.app(|a| {
            a.set_model_key("".into());
            let api = self.providers.get(kind);
            a.set_model_has_key(api.is_some_and(|s| !s.key.is_empty()));
            a.set_model_active(true);
        });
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
        let any = !self.outcome.results.is_empty();
        let copies = self.outcome.results.iter().take(6);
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
        let mut rows = Vec::new();
        for (i, r) in o.results.iter().take(shown).enumerate() {
            let expanded = self.expanded.contains(&i);
            for (j, s) in r
                .sources
                .iter()
                .enumerate()
                .take(if expanded { usize::MAX } else { 1 })
            {
                rows.push(self.row(r, s, i, j, expanded));
            }
        }
        sync_model(&self.rows, rows);

        let hidden = o.results.len() - shown.min(o.results.len());
        let mut note = String::new();
        if let Some(c) = &o.corrected {
            note = format!("Resultados de «{c}»");
        }
        match self.catalogue {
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
                "Prueba con menos palabras o quita el filtro de chats.",
            )
        };
        self.app(|a| {
            a.set_single(shown == 1 && !blank);
            a.set_note(note.into());
            a.set_can_show_all(only_first && hidden > 0);
            a.set_empty_title(title.into());
            a.set_empty_detail(detail.into());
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

    fn row(&self, r: &ResultGroup, s: &Source, result: usize, index: usize, expanded: bool) -> Row {
        let mut title = r.info.title.clone();
        if let Some(v) = r.info.volume {
            title.push_str(&format!(" · tomo {v}"));
        }
        if let Some(n) = r.info.issue {
            title.push_str(&format!(" · nº {n}"));
        }
        if !r.info.subtitle.is_empty() {
            title.push_str(&format!(" · {}", r.info.subtitle));
        }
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
        Row {
            head: index == 0,
            title: title.into(),
            source: source.join(" · ").into(),
            snippet: r.snippet.as_deref().unwrap_or_default().into(),
            warning: if s.incomplete {
                "Faltan partes".into()
            } else {
                SharedString::new()
            },
            more: r.sources.len() as i32 - 1,
            expanded,
            fetch: if external {
                Fetch::External
            } else {
                self.fetch_state(s)
            },
            result: result as i32,
            index: index as i32,
        }
    }

    fn fetch_state(&self, s: &Source) -> Fetch {
        let states: Vec<Option<DownloadState>> = s
            .parts
            .iter()
            .map(|p| {
                self.downloads
                    .iter()
                    .find(|d| d.chat == s.chat_id && d.msg == p.msg_id)
                    .map(|d| d.state)
            })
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
        let source = self
            .outcome
            .results
            .get(r.result as usize)
            .and_then(|g| g.sources.get(r.index as usize));
        let (Some(s), Some(e)) = (source, self.engine.get()) else {
            return;
        };
        if let Some(url) = s.parts.iter().find_map(|p| p.url.as_ref()) {
            return self.browse(url);
        }
        e.download(
            s.parts
                .iter()
                .map(|p| NewDownload {
                    chat: s.chat_id,
                    msg: p.msg_id,
                    name: p.name.clone(),
                    size: p.size,
                })
                .collect(),
        );
    }

    fn browse(&self, url: &str) {
        if let Err(e) = opener::open_browser(url) {
            let text = format!("No se pudo abrir el navegador: {e}");
            self.app(|a| a.invoke_show_toast(text.into()));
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

    /// Hay ficha nueva de una serie, o se ha descartado la que tenía.
    pub(crate) fn card_changed(&mut self, series: &str) {
        if self.series.as_ref().is_some_and(|(s, _)| s == series) {
            let _ = self.finder.send(Ask::Card(series.to_owned()));
        }
        // El catálogo no depende de las fichas; lo que se busca, sí.
        if !self.query.trim().is_empty() {
            let _ = self.finder.send(Ask::Changed);
        }
    }

    fn open_card(&mut self, result: usize) {
        let Some(r) = self.outcome.results.get(result) else {
            return;
        };
        let key = r.info.title_key();
        self.series = Some((key.clone(), r.info.title.clone()));
        self.card = None;
        let _ = self.finder.send(Ask::Card(key));
        self.learn(Hint::Card);
    }

    fn show_card(&self) {
        let Some((_, name)) = &self.series else {
            return;
        };
        let card = match &self.card {
            Some(c) => {
                let year = c.year.map(|y| y.to_string()).unwrap_or_default();
                let mut origin = vec![c.source.as_str(), &year, &c.publisher];
                origin.retain(|s| !s.is_empty());
                let names = c.aliases.iter().take(12).map(String::as_str);
                Card {
                    title: c.title.as_str().into(),
                    origin: origin.join(" · ").into(),
                    summary: c.summary.as_str().into(),
                    authors: c.authors.join(", ").into(),
                    genres: c.genres.join(", ").into(),
                    names: names.collect::<Vec<_>>().join(" · ").into(),
                    source: c.source.as_str().into(),
                    missing: SharedString::new(),
                }
            }
            None => Card {
                title: name.as_str().into(),
                missing: if self.cards_on {
                    "Todavía no tiene ficha. Se van buscando poco a poco, y algunas no se encuentran."
                } else {
                    "Las fichas de internet están desactivadas. Se activan en el menú."
                }
                .into(),
                ..Card::default()
            },
        };
        self.app(|a| {
            a.set_card(card);
            a.set_card_open(true);
            a.set_panel_open(true);
        });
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
        }
        self.show_chats();
        self.ask();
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
                    c.recommended() || c.selected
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
        shown.sort_by(|a, b| {
            b.recommended()
                .cmp(&a.recommended())
                .then_with(|| fold(&a.info.title).cmp(&fold(&b.info.title)))
        });
        let rows = shown.into_iter().map(|c| Chat {
            key: c.info.id.to_string().into(),
            title: c.info.title.as_str().into(),
            kind: match c.info.kind {
                ChatKind::Channel => "Canal",
                ChatKind::Group => "Grupo",
                ChatKind::Private => "Chat privado",
            }
            .into(),
            recommended: c.recommended(),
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
        self.app(|a| {
            a.set_chats_all(self.chats_all);
            a.set_all_action(all_action.into());
            a.set_can_all(can_all);
            a.set_any_picked(!self.picked.is_empty());
            a.set_selected_count(selected.len() as i32);
        });
        self.show_hints();
    }

    fn sync(&mut self, s: &SyncStatus) {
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
            format!("En espera: {}", s.waiting)
        } else if idle {
            if s.indexed == 0 {
                String::new()
            } else {
                "Todo al día".into()
            }
        } else if s.files {
            format!("Leyendo {}", s.chat)
        } else {
            format!("Textos de {}", s.chat)
        };
        let detail = match s.indexed {
            0 => String::new(),
            1 => "1 archivo indexado".into(),
            n => format!("{} archivos indexados", count(n)),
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
        }
    }

    // ---- Ajustes.

    pub(crate) fn settings(&mut self, s: &Settings) {
        self.app(|a| {
            a.set_download_folder(tidy(&s.folder).into());
            a.set_parallel(s.parallel as i32);
        });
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

fn kind(index: i32) -> Kind {
    KINDS.get(index as usize).copied().unwrap_or(KINDS[0])
}

/// Lo que se ve en el redondel de un chat: su primera letra o cifra.
fn initial(title: &str) -> SharedString {
    title
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or("·".into(), |c| c.to_uppercase().to_string().into())
}

fn titles(o: &Outcome) -> Vec<(&str, Option<tdl_core::Range>)> {
    o.results
        .iter()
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
        // Solo cómics: abrir a ciegas lo que sube cualquiera sería peligroso.
        openable: is_comic_ext(&split_extension(&d.name).1),
    }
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
