//! Aplicación de escritorio. La ventana se abre primero; la base de datos, la
//! sesión y la búsqueda arrancan en otros hilos y van avisando.

mod account;
mod assistant;
mod finder;
mod format;
mod hints;
mod identify;
mod peek;
mod prefs;
mod provider;
mod research;
mod shelf;
mod spend;
mod theme;
mod ui;
pub mod update;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use slint::ComponentHandle;
use tdl_core::Secrets;
use tdl_metadata::{Net, Web};
use tdl_telegram::engine::index_path;
use tdl_telegram::sim::SimOptions;
use tdl_telegram::{Client, Engine, Real, Sim};

use prefs::Prefs;
use provider::Chosen;
use spend::Meter;
pub use ui::*;
use update::{GitHub, Hub};

pub type Failure = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone)]
pub struct Options {
    /// Chats inventados en lugar de los de Telegram.
    pub demo: Option<SimOptions>,
    /// Índice, estado y sesión.
    pub data: PathBuf,
    /// Carpeta de descargas mientras no se elija otra.
    pub downloads: PathBuf,
    /// De dónde salen las fichas.
    pub net: Arc<dyn Net>,
    /// De dónde salen las versiones nuevas.
    pub hub: Arc<dyn Hub>,
}

/// Lo elegido en la demostración sigue valiendo con la cuenta de verdad.
fn inherit(from: &Path, to: &Path) {
    for name in ["modelo.json", "catalogo.clave", "ventana.conf"] {
        let new = to.join(name);
        if new.exists() {
            continue;
        }
        if let Ok(bytes) = std::fs::read(from.join(name))
            && let Err(e) =
                std::fs::create_dir_all(to).and_then(|()| tdl_core::write_private(&new, &bytes))
        {
            eprintln!("TDownloader: no se pudo conservar {name}: {e}");
        }
    }
}

impl Options {
    pub fn from_args(mut args: impl Iterator<Item = OsString>) -> Result<Self, Failure> {
        let mut data = None;
        let mut demo = false;
        while let Some(a) = args.next() {
            match a.to_str() {
                Some("--datos") => {
                    data = Some(PathBuf::from(
                        args.next().ok_or("falta la carpeta tras --datos")?,
                    ))
                }
                Some("--demostracion") => demo = true,
                _ => {
                    return Err(format!(
                        "opción desconocida: {}\nUso: tdownloader [--demostracion] [--datos CARPETA] [--version]",
                        a.display()
                    )
                    .into());
                }
            }
        }
        // Lo inventado no se mezcla con lo de verdad.
        let data = match data {
            Some(d) => d,
            None => {
                let dirs = directories::ProjectDirs::from("", "", "TDownloader")
                    .ok_or("no se encuentra la carpeta personal")?;
                let invented = dirs.data_local_dir().join("demostracion");
                if demo {
                    invented
                } else {
                    let real = dirs.data_local_dir().join("cuenta");
                    inherit(&invented, &real);
                    real
                }
            }
        };
        let mine = directories::UserDirs::new()
            .and_then(|u| Some(u.download_dir()?.join("TDownloader")))
            .filter(|_| !demo);
        Ok(Self {
            downloads: mine.unwrap_or_else(|| data.join("descargas")),
            demo: demo.then(|| SimOptions::demo(data.join("sesion"))),
            net: Arc::new(Web::default()),
            hub: Arc::new(GitHub::new(std::env::current_exe()?)),
            data,
        })
    }
}

/// Abre la ventana y no vuelve hasta que se cierra.
pub fn run(options: Options) -> Result<(), Failure> {
    // Tras actualizarse, preguntarlo daría el archivo que ya no existe.
    let exe = std::env::current_exe()?;
    let running = open(options)?;
    running.app.run()?;
    if let Err(e) = running.save_layout() {
        eprintln!("TDownloader: no se pudo guardar la disposición de la ventana: {e}");
    }
    let again = running.app.get_restart();
    drop(running);
    if again {
        std::process::Command::new(exe)
            .args(std::env::args_os().skip(1))
            .spawn()?;
    }
    Ok(())
}

/// La aplicación en marcha. Al soltarla se detiene todo.
pub struct Running {
    pub app: App,
    layout: PathBuf,
    _runtime: tokio::runtime::Runtime,
}

impl Running {
    /// Recuerda para la próxima vez el tamaño de la ventana y de sus paneles.
    pub fn save_layout(&self) -> std::io::Result<()> {
        let mut now = Prefs::default();
        ui::with(|ui| now = ui.prefs(&self.app));
        now.save(&self.layout)
    }
}

pub fn open(options: Options) -> Result<Running, Failure> {
    let layout = options.data.join("ventana.conf");
    let prefs = Prefs::load(&layout);
    // Leer el tema del escritorio cuesta unos 50 ms: mientras, se va creando la ventana.
    let theme = theme::Loader::start(prefs.look);
    // Con él, el escritorio encuentra el icono y agrupa las ventanas.
    let _ = slint::set_xdg_app_id("tdownloader");

    let app = App::new()?;
    let painter = theme.finish(&app);
    app.set_sidebar_open(prefs.sidebar_open);
    app.set_side_width(prefs.side_width);
    app.set_panel_open(prefs.panel_open);
    app.set_panel_width(prefs.panel_width);
    app.window()
        .set_size(slint::LogicalSize::new(prefs.width, prefs.height));
    app.set_version(env!("CARGO_PKG_VERSION").into());
    if options.demo.is_some() {
        app.set_banner("Modo demostración: los chats y los archivos son inventados.".into());
        app.set_login_help(
            "Modo demostración: vale cualquier teléfono, el código es 12345 y la contraseña es «demo»."
                .into(),
        );
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .thread_name("telegram")
        .enable_all()
        .build()?;

    let covers = options.data.join("portadas");
    let finder = finder::start(covers.clone(), |text, found| {
        on_ui(move |ui| ui.found(&text, found))
    });
    let slot = Arc::new(std::sync::OnceLock::new());
    let models = options.data.join("modelo.json");
    let chosen = Chosen::load(&models);
    let meter = Meter::open(&options.data.join("gasto.json"), chosen.limit);
    let meter = Arc::new(meter);
    let spending = meter.clone();
    let readings = Arc::new(identify::Readings::new(tdl_metadata::ocr::Reader::new(
        options.data.join("lectura"),
        options.net.clone(),
    )));
    let read = readings.clone();
    let assistant = assistant::start(meter.clone(), |a| on_ui(move |ui| ui.assisted(a)));
    Ui::install(
        &app,
        slot.clone(),
        finder.clone(),
        assistant,
        (chosen, models, meter, readings),
        options.data.join("catalogo.clave"),
        (painter, &prefs),
    );
    let updater = update::start(options.hub.clone(), |t| on_ui(move |ui| ui.updated(t)));
    ui::with(|ui| ui.updates_ready(updater, options.hub));
    app.show()?;
    slint::Timer::single_shot(std::time::Duration::ZERO, || {
        ui::with(|ui| {
            ui.check_scale();
            ui.check_frame();
        })
    });

    let handle = runtime.handle().clone();
    runtime.spawn_blocking(move || {
        let _inside = handle.enter();
        let client = match options.demo {
            Some(o) => Client::Demo(Sim::demo(o)),
            None => Client::Real(Real::new(&options.data)),
        };
        let events = |e| on_ui(move |ui| ui.event(e));
        match Engine::start(client, &options.data, &options.downloads, events) {
            Ok(engine) => {
                let index = index_path(&options.data);
                let _ = finder.send(finder::Ask::Open(index.clone()));
                let changed = |series: &str| {
                    let series = series.to_owned();
                    on_ui(move |ui| ui.card_changed(&series));
                };
                let net = options.net;
                let told = |e| on_ui(move |ui| ui.catalogued(e));
                let tools = research::Tools {
                    folder: covers.clone(),
                    net: net.clone(),
                    meter: spending,
                    readings: read,
                };
                match research::start(&index, tools, |t| on_ui(move |ui| ui.researched(t))) {
                    Ok(r) => on_ui(move |ui| ui.research = Some(r)),
                    Err(e) => eprintln!("TDownloader: no se buscará en internet: {e}"),
                }
                let covers_for_peek = covers.clone();
                match tdl_metadata::catalog::start(&index, covers, net.clone(), told) {
                    Ok(c) => on_ui(move |ui| ui.catalogue_ready(c)),
                    Err(e) => eprintln!("TDownloader: no habrá portadas nuevas: {e}"),
                }
                match tdl_metadata::start(&index, net, changed) {
                    Ok(cards) => on_ui(move |ui| ui.cards_ready(cards)),
                    Err(e) => eprintln!("TDownloader: no habrá fichas nuevas: {e}"),
                }
                let (reader, folder) = (engine.clone(), covers_for_peek);
                match Secrets::open(&index) {
                    Ok(secrets) => {
                        let peeker = peek::Peeker::start(
                            folder,
                            secrets,
                            move |(chat, msg)| reader.reader(chat, msg),
                            |place, seen| on_ui(move |ui| ui.peeked(place, seen)),
                        );
                        on_ui(move |ui| ui.peeker = Some(peeker));
                    }
                    Err(e) => eprintln!("TDownloader: no se mirará dentro de los cómics: {e}"),
                }
                let settings = engine.settings();
                let _ = slot.set(engine);
                on_ui(move |ui| ui.settings(&settings));
            }
            Err(e) => on_ui(move |ui| ui.fatal(&format!("No se pudieron abrir los datos: {e}"))),
        }
    });
    Ok(Running {
        app,
        layout,
        _runtime: runtime,
    })
}
