//! El hilo que averigua qué número exacto es cada cómic y consigue su portada.
//!
//! El catálogo admite pocas consultas, así que van por orden: lo que se ha abierto,
//! lo que se está viendo y, si sobran, las series que aún no se conocen.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use tdl_core::{Card, Cards, Edition, Issue, Wanted};

use crate::net::{Failure, Net};
use crate::worker::GENERAL;
use crate::{covers, gcd, sources};

const NAME: &str = "Grand Comics Database";
/// Lo que valen las direcciones de las portadas, que caducan.
const FRESH: Duration = Duration::from_secs(20 * 60);
/// Con este nombre se guardan los títulos que ha dado el modelo de IA.
const MODEL: &str = "modelo de IA";
/// Si el modelo no contesta, se deja en paz este tiempo.
const MODEL_REST: Duration = Duration::from_secs(300);
/// Consultas que puede necesitar comprobar lo que diga.
const TO_CHECK: f32 = 4.0;
const REST: Duration = Duration::from_secs(60);
const LONGEST_REST: Duration = Duration::from_secs(3600);

/// Con qué nombres puede estar en el catálogo uno que no aparece. `None` si ahora no se
/// puede saber; vacío, si no lo reconoce.
pub type Guess = Arc<dyn Fn(&Wanted) -> Option<Vec<String>> + Send + Sync>;

pub enum Ask {
    /// Puede haber series nuevas.
    Look,
    /// Buscar, o dejar de hacerlo.
    Enable(bool),
    /// Clave de la cuenta; sin ella se admiten muchas menos consultas.
    Token(Option<String>),
    /// Usuario y contraseña, para conseguir la clave. No se guardan.
    Login(String, String),
    /// Lo que se ve ahora en pantalla: hacen falta sus portadas. Si solo se está
    /// hojeando, se dejan más consultas para lo que se busque o se abra.
    Show { all: Vec<Wanted>, browsing: bool },
    /// Lo que se ha abierto: hace falta todo.
    Open(Wanted),
    /// Ese archivo no es de esa edición.
    Reject(Wanted, i64),
    /// A quién preguntar por los que no aparecen, si se puede.
    Guess(Option<Guess>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Ya está en disco la portada de este.
    Cover(Wanted),
    /// Se sabe algo nuevo de este.
    Issue(Wanted),
    /// De este ya se ha mirado todo.
    Done(Wanted),
    /// Se han acabado las consultas; habrá más dentro de este tiempo.
    Exhausted(Duration),
    /// El catálogo ya no acepta la clave.
    BadToken,
    /// La clave conseguida.
    Login(Result<String, Failure>),
}

pub fn start(
    index: &Path,
    folder: PathBuf,
    net: Arc<dyn Net>,
    tell: impl Fn(Event) + Send + 'static,
) -> tdl_core::Result<Sender<Ask>> {
    let cards = Cards::open(index)?;
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("portadas".into())
        .spawn(move || {
            let ready = std::fs::create_dir_all(&folder).and_then(|()| covers::prune(&folder));
            let used = ready.unwrap_or_else(|e| {
                eprintln!("TDownloader: no se pueden guardar portadas: {e}");
                0
            });
            let mut c = Catalog {
                cards,
                folder,
                net,
                tell: Box::new(tell),
                budget: Budget::new(false),
                rest: REST,
                resting: Instant::now(),
                fresh: HashMap::new(),
                open: None,
                open_at: Instant::now(),
                show: VecDeque::new(),
                browsing: false,
                extras: VecDeque::new(),
                room: covers::KEEP.saturating_sub(used),
                candidates: HashMap::new(),
                waiting: Vec::new(),
                volumes: None,
                nothing: HashSet::new(),
                guess: None,
                guess_at: Instant::now(),
                guessed: HashMap::new(),
                puzzles: VecDeque::new(),
            };
            if let Err(e) = c.run(&rx) {
                eprintln!("TDownloader: se dejan de buscar portadas: {e}");
            }
        })
        .expect("no se pudo crear el hilo de las portadas");
    Ok(tx)
}

/// Consultas que quedan. Se van reponiendo con el tiempo.
struct Budget {
    left: f32,
    most: f32,
    per_second: f32,
    at: Instant,
}

impl Budget {
    fn new(account: bool) -> Self {
        // Un poco por debajo de lo que admite: 30 por hora, o 2000 al día.
        let (most, per_second) = if account {
            (300.0, 1900.0 / 86_400.0)
        } else {
            (28.0, 28.0 / 3600.0)
        };
        Self {
            left: most,
            most,
            per_second,
            at: Instant::now(),
        }
    }

    fn left(&mut self) -> f32 {
        let now = Instant::now();
        let more = now.duration_since(self.at).as_secs_f32() * self.per_second;
        self.left = (self.left + more).min(self.most);
        self.at = now;
        self.left
    }

    /// Cuánto falta para que queden `n`.
    fn until(&mut self, n: f32) -> Duration {
        let missing = (n - self.left()).max(0.0);
        Duration::from_secs_f32(missing / self.per_second + 0.1)
    }
}

/// Por qué no se puede seguir ahora.
enum Stop {
    /// Quedan pocas consultas, y son para otra cosa.
    Budget,
    Down,
    Db(tdl_core::Error),
}

impl From<tdl_core::Error> for Stop {
    fn from(e: tdl_core::Error) -> Self {
        Self::Db(e)
    }
}

struct Catalog {
    cards: Cards,
    folder: PathBuf,
    net: Arc<dyn Net>,
    tell: Box<dyn Fn(Event) + Send>,
    budget: Budget,
    /// Tras un fallo se deja en paz al catálogo hasta entonces.
    resting: Instant,
    rest: Duration,
    /// Portadas de las últimas ediciones vistas, mientras valgan.
    fresh: HashMap<i64, (Instant, Vec<(Issue, String)>)>,
    open: Option<Wanted>,
    /// Desde cuándo se puede volver a intentar.
    open_at: Instant,
    show: VecDeque<Wanted>,
    browsing: bool,
    /// Portadas de los demás números que se tienen de las series preguntadas: ya se
    /// sabe dónde están, y bajarlas no gasta consultas.
    extras: VecDeque<(Wanted, String)>,
    /// Lo que pueden ocupar aún.
    room: u64,
    /// Lo que se ha respondido en esta sesión de cada título y filtro.
    candidates: HashMap<(String, String), Vec<gcd::Candidate>>,
    /// Lo que se ve y no se pudo pedir.
    waiting: Vec<Wanted>,
    /// Portadas del último manga: se suelen pedir varios tomos seguidos.
    volumes: Option<(String, Vec<sources::Volume>)>,
    /// En esta sesión ya se ha visto que no la hay.
    nothing: HashSet<Wanted>,
    guess: Option<Guess>,
    /// Desde cuándo se le puede volver a preguntar.
    guess_at: Instant,
    /// Lo que ha contestado y aún no se ha podido comprobar.
    guessed: HashMap<String, Vec<String>>,
    /// Lo que se ve y no se ha encontrado: se pregunta cuando no quede otra cosa.
    puzzles: VecDeque<Wanted>,
}

impl Catalog {
    fn run(&mut self, rx: &Receiver<Ask>) -> tdl_core::Result<()> {
        let mut on = false;
        loop {
            let wait = if on { self.step()? } else { None };
            let first = match wait {
                Some(t) => match rx.recv_timeout(t) {
                    Ok(a) => Some(a),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                },
                None => match rx.recv() {
                    Ok(a) => Some(a),
                    Err(_) => return Ok(()),
                },
            };
            for a in first.into_iter().chain(rx.try_iter()) {
                match a {
                    Ask::Enable(yes) => on = yes,
                    Ask::Token(t) => self.token(t),
                    Ask::Look => {}
                    Ask::Login(user, password) => {
                        let done = gcd::login(&*self.net, &user, &password);
                        if let Ok(token) = &done {
                            self.token(Some(token.clone()));
                        }
                        (self.tell)(Event::Login(done));
                    }
                    // Lo que ya no se ve no hace falta.
                    Ask::Show { all, browsing } => {
                        self.show = all.into();
                        self.browsing = browsing;
                        self.waiting.clear();
                        self.puzzles.clear();
                    }
                    Ask::Guess(g) => {
                        self.guess = g;
                        self.guess_at = Instant::now();
                    }
                    Ask::Open(w) => {
                        self.open = Some(w);
                        self.open_at = Instant::now();
                    }
                    Ask::Reject(w, id) => self.reject(w, id)?,
                }
            }
        }
    }

    fn token(&mut self, token: Option<String>) {
        self.budget = Budget::new(token.is_some());
        self.resting = Instant::now();
        self.open_at = Instant::now();
        self.net.set_token(token);
    }

    /// Hace una cosa y dice cuánto esperar hasta la siguiente; `None`, hasta que avisen.
    fn step(&mut self) -> tdl_core::Result<Option<Duration>> {
        // Unas cuantas consultas se guardan para lo que se abra.
        let part = if self.browsing { 2.0 } else { 3.0 };
        let reserve = self.budget.most / part;
        if let Some(w) = self.open.take_if(|_| self.open_at <= Instant::now()) {
            let wait = match self.complete(&w) {
                Ok(()) => return Ok(Some(Duration::ZERO)),
                Err(Stop::Db(e)) => return Err(e),
                Err(Stop::Budget) => self.budget.until(1.0),
                Err(Stop::Down) => self.rested(),
            };
            // La del manga no depende del catálogo.
            if !covers::path(&self.folder, &w).exists()
                && let Err(Stop::Db(e)) = self.manga_cover(&w)
            {
                return Err(e);
            }
            if wait > Duration::from_secs(5) {
                (self.tell)(Event::Exhausted(wait));
            }
            self.open = Some(w);
            self.open_at = Instant::now() + wait;
            return Ok(Some(Duration::ZERO));
        }
        if let Some(w) = self.show.pop_front() {
            match self.cover(&w, reserve) {
                Ok(true) => {}
                Ok(false) => {
                    if self.can_guess(&w)? {
                        self.puzzles.push_back(w);
                    }
                }
                Err(Stop::Db(e)) => return Err(e),
                // Las demás puede que ya se sepan o sean de otra fuente.
                Err(_) => self.waiting.push(w),
            }
            return Ok(Some(Duration::ZERO));
        }
        if let Some((w, url)) = self.extras.pop_front() {
            let path = covers::path(&self.folder, &w);
            if self.room > 0 && !path.exists() && self.download(&w, &url) {
                let size = std::fs::metadata(path).map_or(0, |m| m.len());
                self.room = self.room.saturating_sub(size);
            }
            return Ok(Some(Duration::ZERO));
        }
        if self.budget.left() >= reserve + TO_CHECK
            && let Some(w) = self.puzzles.pop_front()
        {
            if !self.can_guess(&w)? {
                return Ok(Some(Duration::ZERO));
            }
            match self.guess(&w, reserve) {
                Ok(None) => {}
                Ok(Some(_)) => {
                    (self.tell)(Event::Issue(w.clone()));
                    // Con su nombre ya se sabe dónde está la portada.
                    self.nothing.remove(&w);
                    self.show.push_front(w);
                }
                Err(Stop::Db(e)) => return Err(e),
                Err(_) => {}
            }
            return Ok(Some(Duration::ZERO));
        }
        let wait = if self.waiting.is_empty() {
            self.background()?
        } else {
            self.show = std::mem::take(&mut self.waiting).into();
            Some(self.budget.until(reserve + 3.0).max(self.rested()))
        };
        let open = self.open.as_ref();
        let open = open.map(|_| self.open_at.saturating_duration_since(Instant::now()));
        let puzzles = !self.puzzles.is_empty();
        let puzzles = puzzles.then(|| self.budget.until(reserve + TO_CHECK));
        Ok(wait.into_iter().chain(open).chain(puzzles).min())
    }

    /// Lo que falta para poder volver a preguntar tras un fallo.
    fn rested(&self) -> Duration {
        let left = self.resting.saturating_duration_since(Instant::now());
        left.max(Duration::from_secs(1))
    }

    /// Una serie de las que no se sabe nada, para poder encontrarla por los títulos
    /// de sus números.
    fn background(&mut self) -> tdl_core::Result<Option<Duration>> {
        let enough = self.budget.most * 0.8;
        if self.budget.left() < enough {
            return Ok(Some(self.budget.until(enough)));
        }
        let Some(s) = self.cards.pending(sources::GCD, 1)?.pop() else {
            return Ok(None);
        };
        // Antes conviene saber cómo se llama en otros idiomas.
        if !self.cards.asked(&s.key, GENERAL)? {
            return Ok(Some(REST));
        }
        let w = Wanted {
            series: s.key,
            title: s.title,
            ..Wanted::default()
        };
        let found = self.edition(&w, 0.0).and_then(|e| match e {
            Some(e) => self.list(&e, &w, 0.0).map(|l| Some((e, l))),
            None => Ok(None),
        });
        let card = match found {
            Ok(found) => found.map(|(e, list)| summary(&e, &list)),
            Err(Stop::Db(e)) => return Err(e),
            Err(Stop::Budget) => return Ok(Some(self.budget.until(enough))),
            Err(Stop::Down) => return Ok(Some(self.rested())),
        };
        self.cards.save(&w.series, sources::GCD, card.as_slice())?;
        if card.is_some() {
            (self.tell)(Event::Issue(w));
        }
        Ok(Some(Duration::ZERO))
    }

    fn reject(&mut self, w: Wanted, id: i64) -> tdl_core::Result<()> {
        self.cards.reject_edition(&w, id)?;
        self.cards.ask_again(&w.series, &asked(&w))?;
        self.cards.reject(&w.series, NAME)?;
        self.cards.reject(&w.series, MODEL)?;
        // La portada también era de esa edición; las demás de la serie se irán
        // sustituyendo al pedirlas.
        let _ = std::fs::remove_file(covers::path(&self.folder, &w));
        self.nothing.remove(&w);
        (self.tell)(Event::Issue(w.clone()));
        self.open = Some(w);
        self.open_at = Instant::now();
        Ok(())
    }

    /// Todo lo de un cómic: edición, número con su contenido y portada.
    fn complete(&mut self, w: &Wanted) -> Result<(), Stop> {
        let mut edition = self.edition(w, 0.0)?;
        if edition.is_none() && self.can_guess(w)? && self.budget.left() >= TO_CHECK {
            edition = self.guess(w, 0.0)?;
        }
        if let Some(e) = &edition {
            self.nothing.remove(w);
            (self.tell)(Event::Issue(w.clone()));
            if self.cards.issue(e, w)?.is_none() {
                self.list(e, w, 0.0)?;
            }
            if let Some(i) = self.cards.issue(e, w)?.filter(|i| !i.detailed) {
                let id = i.id;
                let (whole, cover) = self.gcd(0.0, |net| gcd::issue(net, id))?.unwrap_or((
                    Issue {
                        detailed: true,
                        ..i
                    },
                    String::new(),
                ));
                self.cards.save_issues(e.id, &[whole])?;
                (self.tell)(Event::Issue(w.clone()));
                if !covers::path(&self.folder, w).exists() {
                    self.download(w, &cover);
                }
            }
        }
        self.cover(w, 0.0)?;
        (self.tell)(Event::Done(w.clone()));
        Ok(())
    }

    /// Consigue la portada, si no la tiene ya. Dice si la hay.
    fn cover(&mut self, w: &Wanted, reserve: f32) -> Result<bool, Stop> {
        if covers::path(&self.folder, w).exists() {
            return Ok(true);
        }
        if self.nothing.contains(w) {
            return Ok(false);
        }
        // Del manga hay portadas de cada tomo sin gastar consultas del catálogo.
        if self.manga_cover(w)? {
            return Ok(true);
        }
        if let Some(e) = self.edition(w, reserve)? {
            let list = self.list(&e, w, reserve)?;
            let known = self.cards.issue(&e, w)?.map(|i| i.id);
            // Una serie entera se representa con su primer número.
            let first = || w.num.is_none().then(|| list.first()).flatten();
            let entry = list.iter().find(|(i, _)| Some(i.id) == known);
            let url = entry.or_else(first).map(|(_, url)| url.clone());
            if url.is_some_and(|url| self.download(w, &url)) {
                return Ok(true);
            }
        }
        self.nothing.insert(w.clone());
        Ok(false)
    }

    fn manga_cover(&mut self, w: &Wanted) -> Result<bool, Stop> {
        let Some(url) = self.cards.url(&w.series, sources::MANGADEX)? else {
            return Ok(false);
        };
        if self.volumes.as_ref().is_none_or(|(page, _)| *page != url) {
            let Ok(all) = sources::mangadex_covers(&*self.net, &url) else {
                return Ok(false);
            };
            self.volumes = Some((url, all));
        }
        let all = self.volumes.as_ref().map_or(&[][..], |(_, all)| all);
        let cover = sources::volume(all, w.num).map(str::to_owned);
        Ok(cover.is_some_and(|url| self.download(w, &url)))
    }

    fn download(&self, w: &Wanted, url: &str) -> bool {
        if !url.starts_with("https://") {
            return false;
        }
        let Ok(bytes) = self.net.image(url) else {
            return false;
        };
        match covers::save(&covers::path(&self.folder, w), &bytes) {
            Ok(done) => {
                if done {
                    (self.tell)(Event::Cover(w.clone()));
                }
                done
            }
            Err(e) => {
                eprintln!("TDownloader: no se pudo guardar una portada: {e}");
                false
            }
        }
    }

    /// Una consulta al catálogo, si quedan más de `reserve`.
    fn gcd<T>(
        &mut self,
        reserve: f32,
        f: impl FnOnce(&dyn Net) -> Result<T, Failure>,
    ) -> Result<Option<T>, Stop> {
        if self.resting > Instant::now() {
            return Err(Stop::Down);
        }
        if self.budget.left() < reserve + 1.0 {
            return Err(Stop::Budget);
        }
        self.budget.left -= 1.0;
        match f(&*self.net) {
            Ok(t) => {
                self.rest = REST;
                Ok(Some(t))
            }
            Err(Failure::Missing) => Ok(None),
            Err(Failure::Denied) if self.net.has_token() => {
                self.net.set_token(None);
                self.budget = Budget::new(false);
                (self.tell)(Event::BadToken);
                Err(Stop::Down)
            }
            Err(Failure::Busy(time)) => {
                // Se habían gastado consultas en otra sesión.
                self.budget.left = 0.0;
                self.resting = Instant::now() + time;
                Err(Stop::Down)
            }
            Err(_) => {
                self.resting = Instant::now() + self.rest;
                self.rest = (self.rest * 2).min(LONGEST_REST);
                Err(Stop::Down)
            }
        }
    }

    /// De qué edición es, preguntando si no se sabe.
    fn edition(&mut self, w: &Wanted, reserve: f32) -> Result<Option<Edition>, Stop> {
        if let Some(e) = self.cards.edition(w)? {
            return Ok(Some(e));
        }
        if self.cards.asked(&w.series, &asked(w))? {
            return Ok(None);
        }
        let rejected = self.cards.rejected_editions(w)?;
        let title = w.title.as_str();
        let mut all = self.editions(title, "&language=es", reserve)?;
        let mut found = gcd::best(&all, w, &rejected);
        if let Some(year) = w.year
            && !found.is_some_and(|c| c.plausible(w))
        {
            // El año es de la edición original.
            all.extend(self.editions(title, &format!("&year_began={year}"), reserve)?);
            found = gcd::best(&all, w, &rejected);
        }
        if !found.is_some_and(|c| c.plausible(w)) {
            all.extend(self.editions(title, "", reserve)?);
            found = gcd::best(&all, w, &rejected);
        }
        if found.is_none() {
            // Con los nombres que tiene en otros idiomas.
            let mut names = self.cards.names(&w.series)?;
            names.retain(|n| tdl_core::text::key(n) != w.series);
            names.truncate(2);
            for name in names {
                all.extend(self.editions(&name, "", reserve)?);
                found = gcd::best(&all, w, &rejected);
                if found.is_some() {
                    break;
                }
            }
        }
        let found = found.map(|c| c.edition.clone());
        match &found {
            Some(e) => self.cards.save_edition(w, e)?,
            None => self.cards.save(&w.series, &asked(w), &[])?,
        }
        Ok(found)
    }

    /// Si se puede preguntar al modelo por este, que no se ha encontrado.
    fn can_guess(&self, w: &Wanted) -> tdl_core::Result<bool> {
        Ok(self.guess.is_some()
            && self.guess_at <= Instant::now()
            && self.cards.edition(w)?.is_none()
            && self.cards.rejected_editions(w)?.is_empty()
            // Al manga ya se le ha puesto nombre.
            && self.cards.url(&w.series, sources::MANGADEX)?.is_none()
            && !self.cards.asked(&w.series, MODEL)?)
    }

    /// Busca la edición con los nombres que diga el modelo. Él solo propone: vale lo
    /// que esté de verdad en el catálogo, con ese mismo nombre.
    fn guess(&mut self, w: &Wanted, reserve: f32) -> Result<Option<Edition>, Stop> {
        let names = match self.guessed.get(&w.series) {
            Some(n) => n.clone(),
            None => {
                let Some(n) = self.guess.as_ref().and_then(|ask| ask(w)) else {
                    self.guess_at = Instant::now() + MODEL_REST;
                    return Ok(None);
                };
                self.guessed.insert(w.series.clone(), n.clone());
                n
            }
        };
        let mut found = None;
        for name in names {
            if tdl_core::text::key(&name) == w.series {
                continue;
            }
            let all = self.editions(&name, "", reserve)?;
            if let Some(c) = gcd::best(&all, w, &[]).filter(|c| fits(c, w)) {
                found = Some((name, c.edition.clone()));
                break;
            }
        }
        let card = found.as_ref().map(|(name, _)| Card {
            source: MODEL.into(),
            title: name.clone(),
            hidden: true,
            ..Card::default()
        });
        self.cards.save(&w.series, MODEL, card.as_slice())?;
        self.guessed.remove(&w.series);
        let Some((_, e)) = found else {
            return Ok(None);
        };
        self.cards.save_edition(w, &e)?;
        Ok(Some(e))
    }

    fn editions(
        &mut self,
        title: &str,
        filter: &str,
        reserve: f32,
    ) -> Result<Vec<gcd::Candidate>, Stop> {
        let what = (title.to_owned(), filter.to_owned());
        if let Some(known) = self.candidates.get(&what) {
            return Ok(known.clone());
        }
        let found = self.gcd(reserve, |net| gcd::editions(net, title, filter))?;
        let found = found.unwrap_or_default();
        self.candidates.insert(what, found.clone());
        Ok(found)
    }

    /// Los números de una edición, con portadas que aún se pueden bajar.
    fn list(
        &mut self,
        e: &Edition,
        w: &Wanted,
        reserve: f32,
    ) -> Result<Vec<(Issue, String)>, Stop> {
        self.fresh.retain(|_, (at, _)| at.elapsed() < FRESH);
        let has = |list: &[(Issue, String)]| {
            let number = w.num.map(|n| n.to_string());
            e.issues == 1 || number.is_none_or(|n| list.iter().any(|(i, _)| i.number == n))
        };
        if let Some((_, list)) = self.fresh.get(&e.id)
            && has(list)
        {
            return Ok(list.clone());
        }
        // De las largas, el tramo en el que debería estar.
        let last = e.issues.div_ceil(gcd::PAGE).max(1);
        let page = w.num.map_or(1, |n| n.div_ceil(gcd::PAGE).clamp(1, last));
        let mut found = self.numbers(e, &format!("&page={page}"), reserve)?;
        if last > 1
            && let Some(n) = w.num
            && !has(&found)
        {
            found.extend(self.numbers(e, &format!("&number={n}"), reserve)?);
        }
        let issues: Vec<Issue> = found.iter().map(|(i, _)| i.clone()).collect();
        self.cards.save_issues(e.id, &issues)?;
        self.gather(w, &found)?;
        let (at, list) = self
            .fresh
            .entry(e.id)
            .or_insert_with(|| (Instant::now(), Vec::new()));
        *at = Instant::now();
        list.retain(|(i, _)| !issues.iter().any(|n| n.id == i.id));
        list.extend(found);
        Ok(list.clone())
    }

    fn numbers(
        &mut self,
        e: &Edition,
        which: &str,
        reserve: f32,
    ) -> Result<Vec<(Issue, String)>, Stop> {
        let found = self.gcd(reserve, |net| gcd::issues(net, e, which))?;
        Ok(found.unwrap_or_default())
    }

    /// Apunta las portadas de los demás números de la serie que hay en los chats.
    fn gather(&mut self, w: &Wanted, list: &[(Issue, String)]) -> Result<(), Stop> {
        let urls: HashMap<&str, &String> = list
            .iter()
            .map(|(i, url)| (i.number.as_str(), url))
            .collect();
        for other in self.cards.owned(&w.series)? {
            // Con otro año puede ser otra edición.
            let Some(number) = other.num.filter(|_| other.year == w.year && other != *w) else {
                continue;
            };
            if let Some(url) = urls.get(number.to_string().as_str()) {
                self.extras.push_back((other, (*url).clone()));
            }
        }
        Ok(())
    }
}

/// Que una edición propuesta tenga ese número y se publicase ese año.
fn fits(c: &gcd::Candidate, w: &Wanted) -> bool {
    c.plausible(w) && w.num.is_none_or(|n| n <= c.edition.issues)
}

/// Con qué nombre se apunta que ya se ha buscado la edición de un archivo.
fn asked(w: &Wanted) -> String {
    format!("{}:{}", sources::GCD, w.year.unwrap_or(0))
}

/// La ficha de una edición entera.
fn summary(e: &Edition, list: &[(Issue, String)]) -> Card {
    let titles = list.iter().map(|(i, _)| i.title.clone());
    let titles = sources::unique(titles, 40).join("; ");
    Card {
        source: NAME.into(),
        title: e.name.clone(),
        summary: if titles.is_empty() {
            titles
        } else {
            sources::tidy(&format!("Incluye: {titles}."))
        },
        publisher: e.publisher.clone(),
        year: e.year,
        url: format!("https://{}/series/{}/", gcd::HOST, e.id),
        ..Card::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use tdl_core::{FileInfo, Message, Searcher, Store};

    #[derive(Debug, Default)]
    struct Fake {
        asked: Mutex<Vec<String>>,
        token: Mutex<Option<String>>,
        down: bool,
    }

    fn cover() -> Vec<u8> {
        let mut out = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new(&mut out);
        let image = image::RgbImage::new(40, 60);
        image.write_with_encoder(encoder).unwrap();
        out
    }

    impl Net for Fake {
        fn fetch(&self, url: &str, _: Option<&Value>) -> Result<Value, Failure> {
            self.asked.lock().unwrap().push(url.to_owned());
            if self.down {
                return Err(Failure::Later);
            }
            if self.has_token() {
                return Err(Failure::Denied);
            }
            let series = |id: i64, publisher: &str, language: &str| {
                json!({"id": id, "name": "Blacksad", "year_began": 2000, "issue_count": 2,
                       "language": language, "publisher": {"name": publisher}})
            };
            Ok(if url.contains("/series/?") && url.contains("Blacksad") {
                if url.contains("language=es") {
                    json!({"results": [series(7, "Norma", "es")]})
                } else {
                    json!({"results": [series(7, "Norma", "es"), series(8, "Dargaud", "fr")]})
                }
            } else if url.contains("/issues/?series=7") {
                json!({"results": [
                    {"id": 70, "number": "1", "title": "Sombras", "cover_url": "https://x/1.jpg"},
                    {"id": 71, "number": "2", "title": "Arctic", "cover_url": "https://x/2.jpg"}]})
            } else if url.contains("/issues/71/") {
                json!({"id": 71, "number": "2", "title": "Arctic", "cover_url": "https://x/2.jpg",
                       "page_count": "56.000", "stories": [
                    {"type": {"name": "cover"}, "script": ["Nadie"]},
                    {"type": {"name": "comic story"}, "script": ["Díaz Canales", "? (traducción)"],
                     "pencils": ["Guarnido"], "characters": "John Blacksad [detective]; Weekly"}]})
            } else {
                json!({"results": []})
            })
        }
        fn image(&self, url: &str) -> Result<Vec<u8>, Failure> {
            self.asked.lock().unwrap().push(url.to_owned());
            Ok(cover())
        }
        fn set_token(&self, token: Option<String>) {
            *self.token.lock().unwrap() = token;
        }
        fn has_token(&self) -> bool {
            self.token.lock().unwrap().is_some()
        }
    }

    struct Setup {
        dir: tempfile::TempDir,
        net: Arc<Fake>,
        ask: Sender<Ask>,
        events: Receiver<Event>,
        searcher: Searcher,
    }

    fn setup(down: bool) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        drop(Store::open(&path).unwrap());
        let net = Arc::new(Fake {
            down,
            ..Fake::default()
        });
        let (tx, events) = channel();
        let folder = dir.path().join("portadas");
        let ask = start(&path, folder, net.clone(), move |e| {
            let _ = tx.send(e);
        });
        Setup {
            ask: ask.unwrap(),
            net,
            events,
            searcher: Searcher::open(&path).unwrap(),
            dir,
        }
    }

    impl Setup {
        fn until(&self, event: &Event) {
            while self.events.recv_timeout(Duration::from_secs(5)).unwrap() != *event {}
        }
        fn show(&self, all: Vec<Wanted>, browsing: bool) {
            self.ask.send(Ask::Show { all, browsing }).unwrap();
        }
        fn asked(&self) -> Vec<String> {
            self.net.asked.lock().unwrap().clone()
        }
        fn has_cover(&self, w: &Wanted) -> bool {
            covers::path(&self.dir.path().join("portadas"), w).exists()
        }
    }

    fn blacksad(num: u32) -> Wanted {
        Wanted {
            series: "blacksad".into(),
            title: "Blacksad".into(),
            num: Some(num),
            year: None,
        }
    }

    #[test]
    fn abre_el_numero_exacto_y_aprovecha_lo_preguntado() {
        let s = setup(false);
        let two = blacksad(2);
        s.ask.send(Ask::Open(two.clone())).unwrap();
        assert!(s.events.recv_timeout(Duration::from_millis(150)).is_err());
        assert!(s.asked().is_empty(), "pregunta sin permiso");
        s.ask.send(Ask::Enable(true)).unwrap();
        s.until(&Event::Cover(two.clone()));
        let (e, issue) = s.searcher.issue(&two).unwrap().unwrap();
        let issue = issue.unwrap();
        assert_eq!((e.publisher.as_str(), issue.pages), ("Norma", Some(56)));
        assert_eq!(issue.writers, ["Díaz Canales"]);
        assert_eq!(issue.characters, ["John Blacksad", "Weekly"]);
        assert!(s.has_cover(&two));
        // Edición, lista, detalle y portada.
        assert_eq!(s.asked().len(), 4, "{:?}", s.asked());
        // El otro número ya venía en la lista: solo falta bajar su portada.
        s.show(vec![blacksad(1), two], false);
        s.until(&Event::Cover(blacksad(1)));
        assert_eq!(s.asked().len(), 5, "{:?}", s.asked());
    }

    #[test]
    fn se_descarta_una_edicion_y_busca_otra() {
        let s = setup(false);
        s.ask.send(Ask::Enable(true)).unwrap();
        s.ask.send(Ask::Open(blacksad(1))).unwrap();
        s.until(&Event::Cover(blacksad(1)));
        s.ask.send(Ask::Reject(blacksad(1), 7)).unwrap();
        s.until(&Event::Issue(blacksad(1)));
        s.until(&Event::Issue(blacksad(1)));
        let (e, _) = s.searcher.issue(&blacksad(1)).unwrap().unwrap();
        assert_eq!(e.publisher, "Dargaud");
    }

    #[test]
    fn lo_desconocido_se_dice_una_vez_y_no_se_vuelve_a_preguntar() {
        let s = setup(false);
        let w = Wanted {
            series: "nada".into(),
            title: "Nada".into(),
            ..Wanted::default()
        };
        s.ask.send(Ask::Enable(true)).unwrap();
        s.ask.send(Ask::Open(w.clone())).unwrap();
        s.until(&Event::Done(w.clone()));
        let before = s.asked().len();
        s.ask.send(Ask::Open(w.clone())).unwrap();
        s.until(&Event::Done(w));
        assert_eq!(s.asked().len(), before);
    }

    /// Un archivo con el nombre mal puesto, y un modelo que sabe cuál es.
    #[test]
    fn el_modelo_pone_nombre_a_lo_que_no_aparece() {
        let s = setup(false);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let odd = |title: &str, num| Wanted {
            series: title.to_lowercase(),
            title: title.into(),
            num: Some(num),
            year: None,
        };
        let log = asked.clone();
        let guess: Guess = Arc::new(move |w| {
            log.lock().unwrap().push(w.title.clone());
            match w.title.as_str() {
                "Gato" | "Largo" => Some(vec!["No existe".into(), "Blacksad".into()]),
                "Raro" => Some(vec![]),
                _ => None,
            }
        });
        s.ask.send(Ask::Enable(true)).unwrap();
        // Sin modelo no se encuentra, y al ponerlo se vuelve a mirar.
        s.ask.send(Ask::Open(odd("Gato", 2))).unwrap();
        s.until(&Event::Done(odd("Gato", 2)));
        assert!(!s.has_cover(&odd("Gato", 2)));
        s.ask.send(Ask::Guess(Some(guess))).unwrap();
        s.ask.send(Ask::Open(odd("Gato", 2))).unwrap();
        s.until(&Event::Cover(odd("Gato", 2)));
        s.until(&Event::Done(odd("Gato", 2)));
        let (e, _) = s.searcher.issue(&odd("Gato", 2)).unwrap().unwrap();
        assert_eq!(e.name, "Blacksad");
        assert!(s.searcher.card("gato").unwrap().is_none(), "no se enseña");
        // Con lo que solo se ve, igual. Lo que no sabe no se pregunta otra vez, y no
        // vale una serie que no llega a ese número.
        let rest = [odd("Raro", 1), odd("Largo", 9), odd("Gato", 1)];
        s.show(rest.to_vec(), false);
        s.until(&Event::Cover(odd("Gato", 1)));
        for w in &rest[..2] {
            s.ask.send(Ask::Open(w.clone())).unwrap();
            s.until(&Event::Done(w.clone()));
        }
        assert!(s.searcher.issue(&odd("Largo", 9)).unwrap().is_none());
        let mut titles = asked.lock().unwrap().clone();
        titles.sort();
        assert_eq!(titles, ["Gato", "Largo", "Raro"]);
        // Si se descarta, no insiste.
        s.ask.send(Ask::Reject(odd("Gato", 2), 7)).unwrap();
        s.until(&Event::Done(odd("Gato", 2)));
        assert_eq!(asked.lock().unwrap().len(), 3);
    }

    #[test]
    fn si_no_responde_no_insiste() {
        let s = setup(true);
        s.ask.send(Ask::Enable(true)).unwrap();
        s.ask.send(Ask::Open(blacksad(1))).unwrap();
        s.show((1..20).map(blacksad).collect(), false);
        let event = s.events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(event, Event::Exhausted(_)), "{event:?}");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(s.asked().len(), 1, "{:?}", s.asked());
    }

    #[test]
    fn hojear_deja_consultas_para_lo_que_se_abra() {
        let s = setup(false);
        s.ask.send(Ask::Enable(true)).unwrap();
        let unknown = |i: u32| Wanted {
            series: format!("nada{i}"),
            title: format!("Nada {i}"),
            ..Wanted::default()
        };
        s.show((0..40).map(unknown).collect(), true);
        std::thread::sleep(Duration::from_millis(500));
        let spent = s.asked().len();
        assert!((10..=14).contains(&spent), "{spent}");
        s.ask.send(Ask::Open(blacksad(1))).unwrap();
        s.until(&Event::Cover(blacksad(1)));
    }

    #[test]
    fn de_una_serie_llegan_las_portadas_de_todo_lo_que_hay() {
        let s = setup(false);
        let mut store = Store::open(&s.dir.path().join("t.db")).unwrap();
        store.add_chat(1, "Cómics").unwrap();
        let file = |(i, name): (i64, &str)| Message {
            id: i,
            file: Some(FileInfo {
                name: name.into(),
                size: 1,
            }),
            ..Message::default()
        };
        let all = [
            (1, "Blacksad 01.cbr"),
            (2, "BLACKSAD 02.cbr"),
            (3, "Blacksad 09.cbr"),
        ];
        store.upsert(1, &all.map(file)).unwrap();
        s.ask.send(Ask::Enable(true)).unwrap();
        s.show(vec![blacksad(1)], true);
        s.until(&Event::Cover(blacksad(2)));
        assert!(s.has_cover(&blacksad(1)));
        let queries = s
            .asked()
            .iter()
            .filter(|a| a.contains("comics.org"))
            .count();
        assert_eq!(queries, 2, "{:?}", s.asked());
    }

    #[test]
    fn una_clave_caducada_no_lo_estropea() {
        let s = setup(false);
        s.ask.send(Ask::Token(Some("vieja".into()))).unwrap();
        s.ask.send(Ask::Enable(true)).unwrap();
        s.ask.send(Ask::Open(blacksad(2))).unwrap();
        s.until(&Event::BadToken);
        s.until(&Event::Cover(blacksad(2)));
    }

    #[test]
    fn las_consultas_se_reponen() {
        let mut b = Budget::new(false);
        b.left = 0.0;
        let wait = b.until(1.0).as_secs();
        assert!((120..140).contains(&wait), "{wait}");
        b.at = Instant::now()
            .checked_sub(Duration::from_secs(7200))
            .unwrap();
        assert!((b.left() - b.most).abs() < 0.01);
    }
}
