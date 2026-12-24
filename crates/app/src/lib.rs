//! Aplicación de escritorio. La ventana se abre primero; la base de datos, la
//! sesión y la búsqueda arrancan en otros hilos y van avisando.

mod finder;
mod format;
mod ui;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use slint::ComponentHandle;
use tdl_telegram::engine::index_path;
use tdl_telegram::sim::SimOptions;
use tdl_telegram::{Engine, Sim};

pub use ui::*;

pub type Failure = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone)]
pub struct Options {
    /// Índice, estado y sesión.
    pub data: PathBuf,
    /// Carpeta de descargas mientras no se elija otra.
    pub downloads: PathBuf,
}

impl Options {
    pub fn from_args(mut args: impl Iterator<Item = OsString>) -> Result<Self, Failure> {
        let mut data = None;
        while let Some(a) = args.next() {
            match a.to_str() {
                Some("--datos") => {
                    data = Some(PathBuf::from(
                        args.next().ok_or("falta la carpeta tras --datos")?,
                    ))
                }
                _ => {
                    return Err(format!(
                        "opción desconocida: {}\nUso: tdownloader [--datos CARPETA]",
                        a.display()
                    )
                    .into());
                }
            }
        }
        // Mientras no haya conexión real, todo queda en una carpeta aparte.
        let data = match data {
            Some(d) => d,
            None => directories::ProjectDirs::from("", "", "TDownloader")
                .ok_or("no se encuentra la carpeta personal")?
                .data_local_dir()
                .join("demostracion"),
        };
        Ok(Self {
            downloads: data.join("descargas"),
            data,
        })
    }
}

/// Abre la ventana y no vuelve hasta que se cierra.
pub fn run(options: Options) -> Result<(), Failure> {
    let running = open(options)?;
    running.app.run()?;
    Ok(())
}

/// La aplicación en marcha. Al soltarla se detiene todo.
pub struct Running {
    pub app: App,
    _runtime: tokio::runtime::Runtime,
}

pub fn open(options: Options) -> Result<Running, Failure> {
    let app = App::new()?;
    app.set_version(env!("CARGO_PKG_VERSION").into());
    app.set_banner("Modo demostración: los chats y los archivos son inventados.".into());
    app.set_login_help(
        "Modo demostración: vale cualquier teléfono, el código es 12345 y la contraseña es «demo»."
            .into(),
    );

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .thread_name("telegram")
        .enable_time()
        .build()?;

    let finder = finder::start(|text, found| on_ui(move |ui| ui.found(&text, found)));
    let slot = Arc::new(std::sync::OnceLock::new());
    Ui::install(&app, slot.clone(), finder.clone());
    app.show()?;

    let handle = runtime.handle().clone();
    runtime.spawn_blocking(move || {
        let _inside = handle.enter();
        let sim = Sim::demo(SimOptions::demo(options.data.join("sesion")));
        let events = |e| on_ui(move |ui| ui.event(e));
        match Engine::start(sim, &options.data, &options.downloads, events) {
            Ok(engine) => {
                let _ = finder.send(finder::Ask::Open(index_path(&options.data)));
                let settings = engine.settings();
                let _ = slot.set(engine);
                on_ui(move |ui| ui.settings(&settings));
            }
            Err(e) => on_ui(move |ui| ui.fatal(&format!("No se pudieron abrir los datos: {e}"))),
        }
    });
    Ok(Running {
        app,
        _runtime: runtime,
    })
}
