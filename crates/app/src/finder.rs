//! Hilo de búsqueda. Solo importa la última consulta: si se teclea más rápido
//! de lo que se busca, las intermedias se saltan.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use tdl_core::{
    Card, Edition, Filter, Find, Ideas, Issue, Outcome, ResultGroup, Searcher, Shot, Stretch,
    Wanted,
};
use tdl_metadata::covers::{self, Pixels};

pub enum Ask {
    /// El índice ya existe y se puede abrir.
    Open(PathBuf),
    Query(Request),
    /// Los tramos del catálogo que hay cerca de lo que se ve, y cuáles de ellos
    /// faltan, por orden de prisa. Sustituye a lo pedido antes.
    Near(Range<usize>, Vec<usize>),
    /// Lo que se sabe de un cómic.
    Card(Subject),
    /// Portadas pequeñas, para la lista.
    Covers(Vec<Subject>),
    /// Imágenes recién llegadas de Telegram: chat, mensaje y contenido.
    Keep(Vec<(i64, i64, Vec<u8>)>),
    /// Hay contenido nuevo: conviene repetir la última consulta.
    Changed,
}

/// Un cómic y los archivos o enlaces que se tienen de él.
#[derive(Debug, Clone, PartialEq)]
pub struct Subject {
    pub wanted: Wanted,
    pub items: Vec<i64>,
}

/// La portada de un cómic, venga de donde venga.
#[derive(Default)]
pub struct Cover {
    pub pixels: Option<Pixels>,
    /// Imagen de Telegram que aún no se ha bajado.
    pub shot: Option<Shot>,
    /// No la hay mejor en el catálogo.
    pub settled: bool,
    /// Es la de Telegram, y solo de este cómic.
    pub posted: bool,
    /// Dónde está la imagen de Telegram, o estará cuando se baje.
    pub own: Option<Own>,
}

/// La imagen con la que se publicó un cómic.
#[derive(Debug, Clone, PartialEq)]
pub struct Own {
    pub path: PathBuf,
    /// Encabeza varios archivos: puede ser la de otro número.
    pub shared: bool,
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
    /// Lo encontrado en internet, si ya se ha buscado.
    pub find: Option<Find>,
    pub cover: Cover,
}

impl Details {
    /// Dónde está esto en internet.
    pub fn url(&self) -> Option<String> {
        let site = "https://www.comics.org";
        match (&self.issue, &self.edition, &self.card) {
            (Some(i), ..) => Some(format!("{site}/issue/{}/", i.id)),
            (None, Some(e), _) => Some(format!("{site}/series/{}/", e.id)),
            (None, None, Some(c)) => Some(c.url.clone()),
            (None, None, None) => self.found().map(|f| f.url.clone()),
        }
    }

    /// Lo encontrado en internet, si había algo.
    pub fn found(&self) -> Option<&Find> {
        self.find.as_ref().filter(|f| !f.is_empty())
    }

    pub fn has_summary(&self) -> bool {
        self.issue.as_ref().is_some_and(|i| !i.summary.is_empty())
            || self.card.as_ref().is_some_and(|c| !c.summary.is_empty())
            || self.found().is_some_and(|f| !f.summary.is_empty())
    }
}

pub enum Found {
    Results(Outcome),
    Card(Wanted, Box<Details>),
    Covers(Vec<(Subject, Cover)>),
    /// El catálogo entero: cuántos cómics tiene cada tramo, y los que se ven.
    Catalogue {
        sizes: Vec<usize>,
        near: Vec<(usize, Vec<ResultGroup>)>,
        /// Archivos que hay en total.
        total: u64,
    },
    /// Otro de sus tramos.
    Stretch(usize, Vec<ResultGroup>),
}

/// Tamaño de las portadas de la lista: el doble de lo que ocupan.
const THUMB: (u32, u32) = (90, 110);
/// Pausa mínima entre repeticiones por contenido nuevo.
const SETTLE: Duration = Duration::from_millis(700);
/// Cómics en cada tramo del catálogo: varias pantallas, y se lee en pocos milisegundos.
const STRETCH: usize = 60;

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

/// El catálogo que se está enseñando.
#[derive(Default)]
struct Shown {
    parts: Vec<Stretch>,
    near: Range<usize>,
    /// Los que faltan por leer.
    missing: Vec<usize>,
}

impl Shown {
    fn new() -> Self {
        Self {
            near: 0..2,
            ..Self::default()
        }
    }
}

fn run(rx: &Receiver<Ask>, folder: &Path, answer: &dyn Fn(String, Result<Found, String>)) {
    let mut searcher: Option<Searcher> = None;
    let mut last: Option<Request> = None;
    let mut shown = Shown::new();
    let mut asked = false;
    let mut changed = false;
    let mut refreshed = Instant::now();
    let mut pause = SETTLE;
    loop {
        // Sin nada pendiente se espera sin gastar CPU.
        let first = if !shown.missing.is_empty() {
            rx.try_recv().ok()
        } else if changed {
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
                    shown = Shown::new();
                    asked = true;
                }
                Ask::Near(near, missing) => {
                    shown.near = near;
                    shown.missing = missing;
                    shown.missing.reverse();
                }
                Ask::Card(of) => {
                    if let Some(s) = &searcher {
                        let known = details(s, folder, &of).map_err(|e| e.to_string());
                        let card = known.map(|d| Found::Card(of.wanted, Box::new(d)));
                        answer(String::new(), card);
                    }
                }
                Ask::Covers(all) => {
                    let read = all.into_iter().map(|of| {
                        let cover = cover(searcher.as_ref(), folder, &of, Some(THUMB));
                        (of, cover)
                    });
                    answer(String::new(), Ok(Found::Covers(read.collect())));
                }
                Ask::Keep(all) => {
                    for (chat, msg, bytes) in all {
                        let to = covers::posted(folder, chat, msg);
                        let kept = std::fs::create_dir_all(folder)
                            .and_then(|()| covers::save(&to, &bytes));
                        if let Err(e) = kept {
                            answer(String::new(), Err(e.to_string()));
                        }
                    }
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
        if let Some(request) = &last {
            if asked {
                let found = find(s, request, &mut shown);
                answer(request.text.clone(), found.map_err(|e| e.to_string()));
                asked = false;
            } else if let Some(i) = shown.missing.pop()
                && let Some(part) = shown.parts.get(i)
            {
                // De uno en uno: entre medias se puede haber ido a otra parte.
                let read = s.stretch(&request.filter, part);
                let read = read.map(|found| Found::Stretch(i, found));
                answer(request.text.clone(), read.map_err(|e| e.to_string()));
            }
        }
        if repeat {
            // Con mucho que repetir se espacia: nunca más del 5 % del tiempo.
            pause = SETTLE.max(t.elapsed() * 20);
            refreshed = Instant::now();
        }
    }
}

/// Primero la imagen con que se publicó, si es solo de ese cómic; luego la del
/// catálogo, y si no, la que encabeza varios números.
fn cover(s: Option<&Searcher>, folder: &Path, of: &Subject, most: Option<(u32, u32)>) -> Cover {
    let shot = s.and_then(|s| s.picture(&of.items).unwrap_or_default());
    let posted = shot.map(|s| covers::posted(folder, s.chat, s.msg));
    let own = || covers::load(posted.as_deref()?, most);
    let known = || covers::load(&covers::path(folder, &of.wanted), most);
    let missing = shot.filter(|_| posted.as_ref().is_some_and(|p| !p.exists()));
    let exact = shot.is_some_and(|s| s.exact);
    if exact && let Some(pixels) = own() {
        return Cover {
            pixels: Some(pixels),
            shot: None,
            settled: true,
            posted: true,
            own: posted.clone().map(|path| Own {
                path,
                shared: false,
            }),
        };
    }
    let known = known();
    let settled = known.is_some();
    // Con la del catálogo, la compartida ya no hace falta.
    let missing = missing.filter(|_| exact || !settled);
    let path = posted.clone().filter(|p| missing.is_some() || p.exists());
    Cover {
        pixels: known.or_else(own),
        shot: missing,
        settled,
        posted: false,
        own: path.map(|path| Own {
            path,
            shared: !exact,
        }),
    }
}

fn details(s: &Searcher, folder: &Path, of: &Subject) -> tdl_core::Result<Details> {
    let w = &of.wanted;
    let (edition, issue) = s.issue(w)?.unzip();
    Ok(Details {
        edition,
        issue: issue.flatten(),
        card: s.card(&w.series)?,
        find: s.find(w)?,
        cover: cover(Some(s), folder, of, None),
    })
}

fn find(s: &Searcher, request: &Request, shown: &mut Shown) -> tdl_core::Result<Found> {
    let Request {
        text,
        filter,
        ideas,
    } = request;
    shown.missing.clear();
    if !text.trim().is_empty() {
        shown.parts.clear();
        return Ok(Found::Results(match ideas {
            Some(ideas) => s.search_with(text, ideas, filter)?,
            None => s.search(text, filter)?,
        }));
    }
    shown.parts = s.stretches(filter, STRETCH)?;
    let near = shown.near.clone().filter(|i| *i < shown.parts.len());
    let near = near.map(|i| Ok((i, s.stretch(filter, &shown.parts[i])?)));
    Ok(Found::Catalogue {
        near: near.collect::<tdl_core::Result<_>>()?,
        sizes: shown.parts.iter().map(|p| p.comics).collect(),
        total: shown.parts.iter().map(|p| p.files).sum(),
    })
}
