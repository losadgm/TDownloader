//! Hilo de búsqueda. Solo importa la última consulta: si se teclea más rápido
//! de lo que se busca, las intermedias se saltan.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use tdl_core::{Filter, Outcome, Searcher};

pub enum Ask {
    /// El índice ya existe y se puede abrir.
    Open(PathBuf),
    Query(String, Filter),
    /// Hay contenido nuevo: conviene repetir la última consulta.
    Changed,
}

/// Pausa mínima entre repeticiones por contenido nuevo.
const SETTLE: Duration = Duration::from_millis(700);

pub fn start(answer: impl Fn(String, Result<Outcome, String>) + Send + 'static) -> Sender<Ask> {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("busqueda".into())
        .spawn(move || run(&rx, &answer))
        .expect("no se pudo crear el hilo de búsqueda");
    tx
}

fn run(rx: &Receiver<Ask>, answer: &dyn Fn(String, Result<Outcome, String>)) {
    let mut searcher: Option<Searcher> = None;
    let mut last: Option<(String, Filter)> = None;
    let mut asked = false;
    let mut changed = false;
    let mut refreshed = Instant::now();
    let mut pause = SETTLE;
    loop {
        // Sin nada pendiente se espera sin gastar CPU.
        let first = if changed {
            match rx.recv_timeout(pause.saturating_sub(refreshed.elapsed())) {
                Ok(a) => Some(a),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match rx.recv() {
                Ok(a) => Some(a),
                Err(_) => return,
            }
        };
        for a in first.into_iter().chain(rx.try_iter()) {
            match a {
                Ask::Open(path) => match Searcher::open(&path) {
                    Ok(s) => {
                        searcher = Some(s);
                        asked = last.is_some();
                    }
                    Err(e) => answer(String::new(), Err(e.to_string())),
                },
                Ask::Query(text, filter) => {
                    last = Some((text, filter));
                    asked = true;
                }
                Ask::Changed => changed = true,
            }
        }
        let Some(s) = &mut searcher else { continue };
        if !asked && changed && refreshed.elapsed() >= pause {
            let t = Instant::now();
            if let Err(e) = s.refresh() {
                answer(String::new(), Err(e.to_string()));
            }
            changed = false;
            asked = last.is_some();
            // Con un índice grande se espacia: nunca más del 5 % del tiempo.
            pause = SETTLE.max(t.elapsed() * 20);
            refreshed = Instant::now();
        }
        if asked {
            asked = false;
            if let Some((text, filter)) = &last {
                let found = s.search(text, filter).map_err(|e| e.to_string());
                answer(text.clone(), found);
            }
        }
    }
}
