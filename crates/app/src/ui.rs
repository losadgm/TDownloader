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
use tdl_core::text::fold;
use tdl_core::{Filter, Outcome, ResultGroup, Source};
use tdl_telegram::state::{MAX_PARALLEL, Settings};
use tdl_telegram::{
    ChatKind, ChatRow, DownloadState, DownloadView, Engine, Event, Login, NewDownload, Sim,
    SyncStatus,
};

use crate::finder::Ask;
use crate::format::{bytes, count, duration, tidy};
use crate::prefs::{MIN_HEIGHT, MIN_WIDTH, Prefs};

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

pub(crate) struct Ui {
    app: Weak<App>,
    engine: Slot,
    finder: Sender<Ask>,

    query: String,
    outcome: Outcome,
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
    picks: Rc<VecModel<Pick>>,
    /// Ya se decidió con qué vista empezar.
    settled: bool,
    indexed: u64,

    zoom: f32,
    /// Escala que pide el escritorio, sin nuestra ampliación.
    system_scale: f32,
    /// La última que se puso; si la ventana tiene otra, la cambió el escritorio.
    window_scale: f32,
}

impl Ui {
    pub(crate) fn install(app: &App, engine: Slot, finder: Sender<Ask>, prefs: &Prefs) {
        let ui = Ui {
            app: app.as_weak(),
            engine,
            finder,
            query: String::new(),
            outcome: Outcome::default(),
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
            picks: Rc::default(),
            settled: false,
            indexed: 0,
            zoom: prefs.zoom,
            system_scale: 1.0,
            window_scale: 0.0,
        };
        app.set_rows(ModelRc::from(ui.rows.clone()));
        app.set_downloads(ModelRc::from(ui.download_rows.clone()));
        app.set_chats(ModelRc::from(ui.chat_rows.clone()));
        app.set_picks(ModelRc::from(ui.picks.clone()));
        app.set_max_parallel(MAX_PARALLEL as i32);
        UI.set(Some(ui));
        with(|ui| ui.show_results());

        app.on_login_submit(|stage, text| with(|ui| ui.submit(stage, text.into())));
        app.on_search(|t| {
            with(|ui| {
                ui.query = t.into();
                ui.ask();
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
                ui.show_chats();
            });
        });
        app.on_filter_chats(|t| {
            with(|ui| {
                ui.chats_filter = fold(t.trim());
                ui.show_chats();
            });
        });
        app.on_select_chat(|k, on| with(|ui| ui.select(&k, on)));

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
        let filter = Filter {
            chats: self.picked.iter().copied().collect(),
            limit: 0,
        };
        let _ = self.finder.send(Ask::Query(self.query.clone(), filter));
    }

    pub(crate) fn found(&mut self, text: &str, found: Result<Outcome, String>) {
        match found {
            Ok(o) => {
                // Una respuesta a lo que ya no está escrito solo haría parpadear.
                if text != self.query {
                    return;
                }
                if titles(&o) != titles(&self.outcome) {
                    self.expanded.clear();
                    self.all = false;
                }
                self.outcome = o;
                self.show_results();
            }
            Err(e) => self.app(|a| a.invoke_show_toast(format!("Falló la búsqueda: {e}").into())),
        }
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
        let blank = self.query.trim().is_empty();
        let (title, detail) = if self.indexed == 0 {
            (
                "Aún no hay nada que buscar",
                "Elige en «Chats» dónde buscar los cómics.",
            )
        } else if blank {
            (
                "¿Qué cómic buscas?",
                "Por ejemplo: «batman 5», «la vuelta a la galia» o «detective gato».",
            )
        } else {
            (
                "Sin resultados",
                "Prueba con menos palabras o quita el filtro de chats.",
            )
        };
        self.app(|a| {
            a.set_single(shown == 1);
            a.set_note(note.into());
            a.set_can_show_all(only_first && hidden > 0);
            a.set_empty_title(title.into());
            a.set_empty_detail(detail.into());
        });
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
            if let Err(err) = opener::open_browser(url) {
                self.app(|a| {
                    a.invoke_show_toast(format!("No se pudo abrir el navegador: {err}").into())
                });
            }
            return;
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

    fn select(&mut self, key: &str, on: bool) {
        let Ok(id) = key.parse::<i64>() else { return };
        if let Some(e) = self.engine.get() {
            e.select_chat(id, on);
        }
        if let Some(c) = self.chats.iter_mut().find(|c| c.info.id == id) {
            c.selected = on;
        }
        if !on {
            self.picked.remove(&id);
        }
        self.show_chats();
        self.ask();
    }

    fn show_chats(&mut self) {
        let mut shown: Vec<&ChatRow> = self
            .chats
            .iter()
            .filter(|c| {
                if self.chats_all {
                    fold(&c.info.title).contains(&self.chats_filter)
                } else {
                    c.recommended() || c.selected
                }
            })
            .collect();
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
            a.set_any_picked(!self.picked.is_empty());
            a.set_selected_count(selected.len() as i32);
        });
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
