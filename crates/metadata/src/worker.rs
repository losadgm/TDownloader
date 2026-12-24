//! El hilo que va completando fichas, una serie cada vez y sin molestar.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use tdl_core::{Card, Cards, Series};

use crate::net::{Failure, Net};
use crate::sources;

/// Nombres con los que se apunta a quién se ha preguntado.
pub(crate) const GENERAL: &str = "general";
const WIKIPEDIA: &str = "wikipedia";
/// En qué idiomas se le pregunta.
const LANGS: [&str; 2] = ["es", "en"];
/// Lo que se deja en paz a una fuente que falla: se dobla cada vez.
const REST: Duration = Duration::from_secs(60);
const LONGEST_REST: Duration = Duration::from_secs(3600);
const BATCH: usize = 100;
/// Recorrer el índice cuesta: mientras se llena no hay que hacerlo sin parar.
const SCAN: Duration = Duration::from_secs(5);

pub enum Ask {
    /// Puede haber series nuevas.
    Look,
    /// Buscar fichas, o dejar de hacerlo.
    Enable(bool),
    /// La ficha de esa fuente no es de esa serie.
    Reject { series: String, source: String },
}

/// Empieza parado, hasta que se le diga [`Ask::Enable`]. Llama a `changed` con la
/// clave de cada serie cuya ficha cambia.
pub fn start(
    index: &Path,
    net: Arc<dyn Net>,
    changed: impl Fn(&str) + Send + 'static,
) -> tdl_core::Result<Sender<Ask>> {
    let cards = Cards::open(index)?;
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("fichas".into())
        .spawn(move || {
            let mut w = Worker {
                cards,
                net,
                changed: Box::new(changed),
                resting: HashMap::new(),
                queue: VecDeque::new(),
                begun: VecDeque::new(),
                later: HashSet::new(),
                look: true,
                scan_at: Instant::now(),
            };
            if let Err(e) = w.run(&rx) {
                eprintln!("TDownloader: se dejan de completar las fichas: {e}");
            }
        })
        .expect("no se pudo crear el hilo de las fichas");
    Ok(tx)
}

struct Begun {
    series: Series,
    page: Option<sources::Page>,
    /// Hasta ahora han contestado todos.
    whole: bool,
}

struct Worker {
    cards: Cards,
    net: Arc<dyn Net>,
    changed: Box<dyn Fn(&str) + Send>,
    /// Fuentes que han fallado: hasta cuándo, y cuánto la próxima vez.
    resting: HashMap<&'static str, (Instant, Duration)>,
    /// Lo siguiente, para no recorrer el índice con cada serie.
    queue: VecDeque<Series>,
    /// Series por las que ya se ha preguntado a Wikipedia, de varias en varias.
    begun: VecDeque<Begun>,
    /// Series que se quedaron a medias por un fallo.
    later: HashSet<String>,
    /// Puede haber series que no se han visto.
    look: bool,
    /// Cuándo se puede volver a mirar qué series faltan.
    scan_at: Instant,
}

impl Worker {
    fn run(&mut self, rx: &Receiver<Ask>) -> tdl_core::Result<()> {
        let mut on = false;
        loop {
            // `None`: no hay nada que hacer hasta que avisen.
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
                    Ask::Look => self.look = true,
                    Ask::Enable(yes) => on = yes,
                    Ask::Reject { series, source } => {
                        self.cards.reject(&series, &source)?;
                        (self.changed)(&series);
                    }
                }
            }
        }
    }

    /// Completa una serie y dice cuánto esperar hasta la siguiente.
    fn step(&mut self) -> tdl_core::Result<Option<Duration>> {
        let now = Instant::now();
        if let Some(b) = self.begun.pop_front() {
            let series = b.series.clone();
            let (found, whole) = self.finish(b);
            if whole || !found.is_empty() {
                self.save(&series, GENERAL, &found)?;
            } else {
                self.later.insert(series.key);
            }
            return Ok(Some(Duration::ZERO));
        }
        // Con muchas a medias algo va mal: se espera en vez de seguir probando.
        if self.later.len() < BATCH {
            if self.queue.is_empty() && self.look {
                if self.scan_at > now {
                    return Ok(Some(self.scan_at - now));
                }
                let limit = BATCH + self.later.len();
                let mut new = self.cards.pending(GENERAL, limit)?;
                self.look = new.len() == limit;
                self.scan_at = now + SCAN;
                new.retain(|s| !self.later.contains(&s.key));
                self.queue = new.into();
            }
            if !self.queue.is_empty() {
                self.begin();
                return Ok(Some(Duration::ZERO));
            }
        }
        if !self.later.is_empty() {
            let rested = self.resting.values().map(|(t, _)| *t).min();
            let left = rested.map_or(Duration::ZERO, |t| t.saturating_duration_since(now));
            if left.is_zero() {
                self.later.clear();
                self.look = true;
            }
            return Ok(Some(left));
        }
        Ok(None)
    }

    fn save(&mut self, s: &Series, source: &str, found: &[Card]) -> tdl_core::Result<()> {
        self.cards.save(&s.key, source, found)?;
        if !found.is_empty() {
            (self.changed)(&s.key);
        }
        Ok(())
    }

    /// Pregunta a una fuente, salvo que esté descansando de un fallo.
    fn ask<T>(
        &mut self,
        source: &'static str,
        f: impl FnOnce(&dyn Net) -> Result<Option<T>, Failure>,
    ) -> Result<Option<T>, Failure> {
        let now = Instant::now();
        let rest = match self.resting.get(source) {
            Some((until, _)) if *until > now => return Err(Failure::Later),
            Some((_, rest)) => *rest,
            None => REST,
        };
        match f(&*self.net) {
            Err(Failure::Later | Failure::Busy(_) | Failure::Denied) => {
                let next = (rest * 2).min(LONGEST_REST);
                self.resting.insert(source, (Instant::now() + rest, next));
                Err(Failure::Later)
            }
            Err(Failure::Missing) => Ok(None),
            Ok(found) => {
                self.resting.remove(source);
                Ok(found)
            }
        }
    }

    /// Pregunta de una vez a Wikipedia por varias series.
    fn begin(&mut self) {
        let some = self.queue.len().min(sources::AT_ONCE);
        let new = self.queue.drain(..some).map(|series| Begun {
            series,
            page: None,
            whole: true,
        });
        let mut new: Vec<Begun> = new.collect();
        for lang in LANGS {
            let left: Vec<&mut Begun> = new.iter_mut().filter(|b| b.page.is_none()).collect();
            if left.is_empty() {
                break;
            }
            let titles: Vec<&str> = left.iter().map(|b| b.series.title.as_str()).collect();
            let found = self.ask(WIKIPEDIA, |net| {
                sources::wikipedia(net, lang, &titles).map(Some)
            });
            match found {
                Ok(pages) => {
                    for (b, page) in left.into_iter().zip(pages.unwrap_or_default()) {
                        b.page = page;
                    }
                }
                Err(_) => left.into_iter().for_each(|b| b.whole = false),
            }
        }
        self.begun.extend(new);
    }

    /// Pregunta a las demás fuentes. Devuelve lo que se ha encontrado, y si han
    /// contestado todas.
    fn finish(&mut self, b: Begun) -> (Vec<Card>, bool) {
        let title = b.series.title.as_str();
        let mut whole = b.whole;
        let mut page = b.page;
        for lang in LANGS {
            if page.is_some() {
                break;
            }
            let search = |net: &dyn Net| sources::wikipedia_search(net, lang, title);
            match self.ask(WIKIPEDIA, search) {
                Ok(p) => page = p,
                Err(_) => whole = false,
            }
        }
        let manga = page.as_ref().is_none_or(|p| p.manga);
        let mut found: Vec<Card> = page.into_iter().map(|p| p.card).collect();
        type Source = fn(&dyn Net, &str) -> Result<Option<Card>, Failure>;
        let mangas: [(_, Source); 2] = [
            (sources::MANGADEX, sources::mangadex),
            ("mangaupdates", sources::mangaupdates),
        ];
        for (source, f) in mangas.into_iter().filter(|_| manga) {
            match self.ask(source, |net| f(net, title)) {
                Ok(Some(c)) => {
                    found.push(c);
                    break;
                }
                Ok(None) => {}
                Err(_) => whole = false,
            }
        }
        if found.is_empty() {
            match self.ask("openlibrary", |net| sources::open_library(net, title)) {
                Ok(c) => found.extend(c),
                Err(_) => whole = false,
            }
        }
        (found, whole)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use tdl_core::{FileInfo, Filter, Message, Searcher, Store};

    /// Contesta según lo que contenga la dirección, y apunta lo que se le pide.
    #[derive(Debug)]
    struct Fake {
        replies: Vec<(&'static str, Result<Value, Failure>)>,
        asked: Mutex<Vec<String>>,
    }

    impl Net for Fake {
        fn page(&self, _: &str) -> Result<String, Failure> {
            Err(Failure::Missing)
        }
        fn fetch(&self, url: &str, body: Option<&Value>) -> Result<Value, Failure> {
            let all = format!("{url} {}", body.unwrap_or(&Value::Null));
            self.asked.lock().unwrap().push(all.clone());
            let reply = self.replies.iter().find(|(part, _)| all.contains(part));
            reply.map_or(Ok(json!({})), |(_, r)| r.clone())
        }
        fn image(&self, _: &str) -> Result<Vec<u8>, Failure> {
            Err(Failure::Missing)
        }
        fn set_token(&self, _: Option<String>) {}
        fn has_token(&self) -> bool {
            false
        }
    }

    struct Setup {
        _dir: tempfile::TempDir,
        net: Arc<Fake>,
        ask: Sender<Ask>,
        changed: Receiver<String>,
        searcher: Searcher,
    }

    fn setup(names: &[&str], replies: Vec<(&'static str, Result<Value, Failure>)>) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let mut store = Store::open(&path).unwrap();
        store.add_chat(1, "Grupo secreto").unwrap();
        let file = |(i, name): (usize, &&str)| Message {
            id: i as i64 + 1,
            text: "mensaje privado".into(),
            file: Some(FileInfo {
                name: (*name).into(),
                size: 1,
            }),
            ..Default::default()
        };
        let messages: Vec<Message> = names.iter().enumerate().map(file).collect();
        store.upsert(1, &messages).unwrap();
        let net = Arc::new(Fake {
            replies,
            asked: Mutex::default(),
        });
        let (tx, changed) = channel();
        let ask = start(&path, net.clone(), move |s| {
            let _ = tx.send(s.to_owned());
        });
        Setup {
            ask: ask.unwrap(),
            net,
            changed,
            searcher: Searcher::open(&path).unwrap(),
            _dir: dir,
        }
    }

    impl Setup {
        fn wait(&self) -> Option<String> {
            self.changed.recv_timeout(Duration::from_secs(5)).ok()
        }
        fn asked(&self) -> Vec<String> {
            self.net.asked.lock().unwrap().clone()
        }
    }

    fn article(title: &str, about: &str, redirects: &[&str]) -> Value {
        let redirects: Vec<Value> = redirects.iter().map(|r| json!({"title": r})).collect();
        json!({"title": title, "description": about, "extract": "Sinopsis.",
               "redirects": redirects, "langlinks": [{"lang": "en", "title": "Red Son"}]})
    }

    fn pages(all: &[Value]) -> Result<Value, Failure> {
        Ok(json!({"query": {"pages": all}}))
    }

    #[test]
    fn completa_y_solo_envia_el_titulo() {
        let film = article("Hijo Rojo (película)", "película basada en un cómic", &[]);
        let comic = article("Superman: Red Son", "serie de cómics", &["Hijo Rojo"]);
        let s = setup(
            &["Hijo Rojo 01 [grupo].cbr"],
            vec![("es.wikipedia", pages(&[film, comic]))],
        );
        s.ask.send(Ask::Look).unwrap();
        assert!(s.changed.recv_timeout(Duration::from_millis(150)).is_err());
        assert!(s.asked().is_empty(), "pregunta sin permiso");
        s.ask.send(Ask::Enable(true)).unwrap();
        assert_eq!(s.wait().as_deref(), Some("hijorojo"));
        // Sirve para encontrarlo, no para enseñarlo.
        assert_eq!(s.searcher.card("hijorojo").unwrap(), None);
        let found = || s.searcher.search("red son", &Filter::default()).unwrap();
        assert_eq!(found().results.len(), 1);
        let asked = s.asked();
        assert_eq!(asked.len(), 1, "{asked:?}");
        for private in ["grupo", "secreto", "mensaje", "privado", "cbr", "01"] {
            assert!(!asked[0].contains(private), "{private}: {asked:?}");
        }
        let (series, source) = ("hijorojo".to_owned(), "Wikipedia".to_owned());
        s.ask.send(Ask::Reject { series, source }).unwrap();
        assert!(s.wait().is_some());
        assert!(found().results.is_empty());
    }

    #[test]
    fn lo_que_no_es_ese_comic_no_vale() {
        let s = setup(
            &["Saga 01.cbr"],
            vec![(
                "wikipedia",
                pages(&[
                    article("Saga", "relato nórdico", &[]),
                    json!({"title": "Saga (cómic)", "extract": "Saga, en el cómic, puede referirse a:"}),
                    article("Saga (banda)", "grupo canadiense", &[]),
                    article("La saga de los cómics", "serie de cómics", &[]),
                ]),
            )],
        );
        s.ask.send(Ask::Enable(true)).unwrap();
        assert!(s.changed.recv_timeout(Duration::from_millis(400)).is_err());
        // Se ha seguido preguntando a los demás, hasta el último.
        assert!(s.asked().last().unwrap().contains("openlibrary.org"));
    }

    #[test]
    fn si_una_fuente_falla_siguen_las_demas() {
        let manga = json!({"data": [{"id": "x", "attributes": {
            "title": {"ja-ro": "Akira"}, "altTitles": [{"ja": "アキラ"}, {"es": "Akira a color"}],
            "description": {"en": "Neo-Tokyo."}, "year": 1982, "tags": []},
            "relationships": [{"type": "author", "attributes": {"name": "Otomo"}}]}]});
        let s = setup(
            &["Akira 01.cbz", "Nadie lo conoce 01.cbz"],
            vec![("wikipedia", Err(Failure::Later)), ("mangadex", Ok(manga))],
        );
        s.ask.send(Ask::Enable(true)).unwrap();
        assert_eq!(s.wait().as_deref(), Some("akira"));
        let card = s.searcher.card("akira").unwrap().unwrap();
        assert_eq!((card.year, card.aliases.len()), (Some(1982), 1));
        // A la que falla se la deja en paz: no se le pregunta por cada serie.
        std::thread::sleep(Duration::from_millis(300));
        let asked = s.asked();
        let times = asked.iter().filter(|a| a.contains("wikipedia")).count();
        assert_eq!(times, 1, "{asked:?}");
        assert!(asked.len() < 12, "insiste sin parar: {}", asked.len());
    }
}
