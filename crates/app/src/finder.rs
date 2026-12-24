//! Hilo de búsqueda. Solo importa la última consulta: si se teclea más rápido
//! de lo que se busca, las intermedias se saltan.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use tdl_core::{Card, Cursor, Edition, Filter, Ideas, Issue, Outcome, Page, Searcher, Wanted};
use tdl_metadata::covers::{self, Pixels};

pub enum Ask {
    /// El índice ya existe y se puede abrir.
    Open(PathBuf),
    Query(Request),
    /// El siguiente tramo del catálogo.
    More,
    /// Lo que se sabe de un cómic.
    Card(Wanted),
    /// Portadas pequeñas, para la lista.
    Covers(Vec<Wanted>),
    /// Hay contenido nuevo: conviene repetir la última consulta.
    Changed,
}

/// Sin texto se pide el catálogo.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub text: String,
    pub filter: Filter,
    /// Lo que ha propuesto el modelo para este texto.
    pub ideas: Option<Ideas>,
}

/// Lo que se sabe de un cómic, junto.
#[derive(Default)]
pub struct Details {
    pub edition: Option<Edition>,
    pub issue: Option<Issue>,
    /// Lo que dicen otras fuentes de la serie.
    pub card: Option<Card>,
    pub cover: Option<Pixels>,
}

impl Details {
    /// Dónde está esto en internet.
    pub fn url(&self) -> Option<String> {
        let site = "https://www.comics.org";
        match (&self.issue, &self.edition, &self.card) {
            (Some(i), ..) => Some(format!("{site}/issue/{}/", i.id)),
            (None, Some(e), _) => Some(format!("{site}/series/{}/", e.id)),
            (None, None, Some(c)) => Some(c.url.clone()),
            (None, None, None) => None,
        }
    }
}

pub enum Found {
    Results(Outcome),
    Card(Wanted, Box<Details>),
    /// Las que ya se tienen, y `None` en las que no.
    Covers(Vec<(Wanted, Option<Pixels>)>),
    Catalogue {
        page: Page,
        /// Va a continuación de lo ya enviado; si no, lo sustituye.
        append: bool,
        /// Archivos que hay en total.
        total: u64,
    },
}

/// Tamaño de las portadas de la lista: el doble de lo que ocupan.
const THUMB: (u32, u32) = (90, 110);
/// Pausa mínima entre repeticiones por contenido nuevo.
const SETTLE: Duration = Duration::from_millis(700);
/// Archivos en cada tramo del catálogo.
const PAGE: usize = 300;

/// `folder`: donde están las portadas.
pub fn start(
    folder: PathBuf,
    answer: impl Fn(String, Result<Found, String>) + Send + 'static,
) -> Sender<Ask> {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("busqueda".into())
        .spawn(move || run(&rx, &folder, &answer))
        .expect("no se pudo crear el hilo de búsqueda");
    tx
}

/// Hasta dónde se ha enseñado el catálogo.
#[derive(Default)]
struct Shown {
    rows: usize,
    next: Option<Cursor>,
}

fn run(rx: &Receiver<Ask>, folder: &Path, answer: &dyn Fn(String, Result<Found, String>)) {
    let mut searcher: Option<Searcher> = None;
    let mut last: Option<Request> = None;
    let mut shown = Shown::default();
    let mut asked = false;
    let mut more = false;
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
                Ask::Query(request) => {
                    last = Some(request);
                    shown = Shown::default();
                    more = false;
                    asked = true;
                }
                Ask::More => more = true,
                Ask::Card(w) => {
                    if let Some(s) = &searcher {
                        let known = details(s, folder, &w).map_err(|e| e.to_string());
                        answer(String::new(), known.map(|d| Found::Card(w, Box::new(d))));
                    }
                }
                Ask::Covers(all) => {
                    let read = all.into_iter().map(|w| {
                        let cover = covers::load(&covers::path(folder, &w), Some(THUMB));
                        (w, cover)
                    });
                    answer(String::new(), Ok(Found::Covers(read.collect())));
                }
                Ask::Changed => changed = true,
            }
        }
        let Some(s) = &mut searcher else { continue };
        let t = Instant::now();
        let repeat = !asked && changed && refreshed.elapsed() >= pause;
        if repeat {
            if let Err(e) = s.refresh() {
                answer(String::new(), Err(e.to_string()));
            }
            changed = false;
            asked = last.is_some();
        }
        if let Some(request) = &last
            && (asked || more)
        {
            let found = find(s, request, &mut shown, more && !asked);
            if let Some(found) = found.transpose() {
                answer(request.text.clone(), found.map_err(|e| e.to_string()));
            }
            asked = false;
            more = false;
        }
        if repeat {
            // Con mucho que repetir se espacia: nunca más del 5 % del tiempo.
            pause = SETTLE.max(t.elapsed() * 20);
            refreshed = Instant::now();
        }
    }
}

fn details(s: &Searcher, folder: &Path, w: &Wanted) -> tdl_core::Result<Details> {
    let (edition, issue) = s.issue(w)?.unzip();
    Ok(Details {
        edition,
        issue: issue.flatten(),
        card: s.card(&w.series)?,
        cover: covers::load(&covers::path(folder, w), None),
    })
}

fn find(
    s: &Searcher,
    request: &Request,
    shown: &mut Shown,
    append: bool,
) -> tdl_core::Result<Option<Found>> {
    let Request {
        text,
        filter,
        ideas,
    } = request;
    if !text.trim().is_empty() {
        if append {
            return Ok(None);
        }
        let outcome = match ideas {
            Some(ideas) => s.search_with(text, ideas, filter)?,
            None => s.search(text, filter)?,
        };
        return Ok(Some(Found::Results(outcome)));
    }
    let page = if append {
        if shown.next.is_none() {
            return Ok(None);
        }
        shown.rows += PAGE;
        s.browse(filter, shown.next.as_ref(), PAGE)?
    } else {
        // Al repetir se vuelve a dar todo lo que ya se había enseñado.
        shown.rows = shown.rows.max(PAGE);
        s.browse(filter, None, shown.rows)?
    };
    shown.next.clone_from(&page.next);
    Ok(Some(Found::Catalogue {
        page,
        append,
        total: s.count(filter)?,
    }))
}
