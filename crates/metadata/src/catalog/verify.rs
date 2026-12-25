//! Comprueba que un archivo es el cómic que dice su nombre. El nombre solo propone:
//! deciden lo que lleva escrito dentro y su portada, comparada con las del catálogo.

use std::path::PathBuf;

use tdl_core::text::{fold, is_stopword, key};
use tdl_core::{Check, Edition, Trust, Wanted};

use super::{Catalog, Event, MODEL, MODEL_REST, Stop};
use crate::alike::Look;
use crate::inside::Label;
use crate::{covers, gcd, leaf, sources};

/// Ediciones con las que se compara una portada: cada una cuesta una consulta.
const TRIES: usize = 4;
/// Sin cuenta hay pocas.
const FEW: usize = 2;
/// Las que se dejan para lo siguiente que se abra.
const SPARE: f32 = 6.0;
/// Nombres del modelo que se prueban.
const NAMES: usize = 3;
/// Números que se comparan de una edición, si no se sabe cuál es.
const UNNUMBERED: usize = 3;

/// Lo que se tiene de un archivo, aparte de su nombre.
#[derive(Debug, Clone, Default)]
pub struct Proof {
    /// Imágenes que pueden ser su portada: la que lo acompaña y sus primeras páginas.
    pub covers: Vec<PathBuf>,
    /// La que encabeza varios archivos: vale para la serie, pero no para el número.
    pub shared: Option<PathBuf>,
    pub label: Option<Label>,
}

/// Lo que el modelo saca de la portada y del nombre.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Clue {
    /// Con qué títulos puede estar en el catálogo.
    pub names: Vec<String>,
    pub number: Option<u32>,
    pub year: Option<u32>,
    pub publisher: String,
}

/// Las imágenes de un archivo, listas para comparar.
struct Views {
    own: Vec<(PathBuf, Look)>,
    shared: Option<Look>,
}

impl Views {
    fn of(p: &Proof) -> Self {
        let read = |p: &PathBuf| Look::of(&std::fs::read(p).ok()?);
        let own = p.covers.iter().filter_map(|p| Some((p.clone(), read(p)?)));
        Self {
            own: own.collect(),
            shared: p.shared.as_ref().and_then(read),
        }
    }

    fn any(&self) -> bool {
        !self.own.is_empty() || self.shared.is_some()
    }

    /// Qué demuestra que esa portada se parezca, si se parece.
    fn compare(&self, bytes: &[u8]) -> Option<Trust> {
        let look = Look::of(bytes)?;
        if let Some((path, _)) = self.own.iter().find(|(_, own)| own.is_same(&look)) {
            // Delante podía haber otra cosa.
            let _ = leaf::choose(path);
            return Some(Trust::Cover);
        }
        let shared = self.shared.as_ref().is_some_and(|s| s.is_same(&look));
        Some(if shared { Trust::Title } else { Trust::Other })
    }
}

/// Con qué nombre se apunta que ya se le ha preguntado al modelo por un archivo.
pub(super) fn judged(w: &Wanted) -> String {
    let about = key(&w.subtitle);
    let mark = if about.is_empty() { "" } else { ":" };
    format!("{MODEL}:{:?}:{:?}{mark}{about}", w.num, w.year)
}

/// Con qué nombre se apunta que lo comprobado se quedó a medias.
fn unfinished(w: &Wanted) -> String {
    format!("a medias:{:?}:{:?}:{}", w.num, w.year, key(&w.subtitle))
}

/// Una edición elegida.
struct Pick {
    edition: Edition,
    issue: Option<i64>,
    trust: Trust,
    /// Ya se ha guardado su portada.
    cover: bool,
}

impl Catalog {
    /// Comprueba de qué edición es, y lo apunta. `named`: la que sale por el nombre.
    pub(super) fn verify(&mut self, w: &Wanted, named: Option<Edition>) -> Result<(), Stop> {
        let (judged, unfinished) = (judged(w), unfinished(w));
        let old = self.cards.check(w)?.map(|c| c.trust);
        let new = self.guess.is_some() && !self.cards.asked(&w.series, &judged)?;
        let half = self.cards.asked(&w.series, &unfinished)?;
        if old.is_some_and(|t| t >= Trust::Title || !(new || half)) {
            return Ok(());
        }
        let proof = match &self.witness {
            Some(ask) => match ask(w) {
                Some(p) => p,
                // Ya se está viendo otro.
                None => return Ok(()),
            },
            None => Proof::default(),
        };
        let views = Views::of(&proof);
        // Sigue faltando lo que faltaba.
        if old.is_some() && !new && (!views.any() || self.budget.left() <= SPARE) {
            return Ok(());
        }
        self.cut = !views.any();
        self.prove(w, named, &judged, new, (&proof, &views))?;
        if self.cut {
            self.cards.save(&w.series, &unfinished, &[])?;
        } else if half {
            self.cards.ask_again(&w.series, &unfinished)?;
        }
        Ok(())
    }

    /// `new`: aún no se le ha preguntado al modelo.
    fn prove(
        &mut self,
        w: &Wanted,
        named: Option<Edition>,
        judged: &str,
        new: bool,
        (proof, views): (&Proof, &Views),
    ) -> Result<(), Stop> {
        let was = named.as_ref().map(|e| e.id);
        let mut trust = Trust::Name;
        let mut pick = None;
        if let Some(l) = &proof.label {
            let real = labelled(w, l);
            let found = self.seek(w, &real, &l.publisher, views)?;
            pick = found.map(|p| Pick {
                trust: Trust::Label,
                ..p
            });
        }
        if pick.is_none() && views.any() {
            (pick, trust) = self.same_cover(w, named.as_ref(), views)?;
        }
        if pick.is_none() && self.same_volume(w, views)? {
            let check = Check {
                trust: Trust::Cover,
                ..Check::default()
            };
            return self.note(w, &check);
        }
        if pick.is_none() && new && self.may_ask(w, named.is_some(), views)? {
            let Some(clue) = self.guess.as_ref().and_then(|ask| ask(w)) else {
                self.guess_at = std::time::Instant::now() + MODEL_REST;
                return self.settle(w, was, named, trust);
            };
            self.follow(w, was, named, (&clue, trust), views)?;
            return Ok(self.cards.save(&w.series, judged, &[])?);
        }
        match pick {
            Some(p) => self.conclude(w, was, &p),
            None => self.settle(w, was, named, trust),
        }
    }

    /// Lo que dice el modelo se busca en el catálogo: él solo propone.
    fn follow(
        &mut self,
        w: &Wanted,
        was: Option<i64>,
        named: Option<Edition>,
        (clue, trust): (&Clue, Trust),
        views: &Views,
    ) -> Result<(), Stop> {
        let seen = if views.any() {
            Trust::Title
        } else {
            Trust::Name
        };
        let mut fallback = None;
        for name in clue.names.iter().take(NAMES) {
            let real = Wanted {
                series: key(name),
                title: name.clone(),
                // El de la portada de otro no dice cuál es este.
                num: clue.number.filter(|_| !views.own.is_empty()).or(w.num),
                year: clue.year.or(w.year),
                ..Wanted::default()
            };
            // Con ese nombre ya se ha buscado.
            if !views.any() && real.series == w.series {
                continue;
            }
            let Some(p) = self.seek(w, &real, &clue.publisher, views)? else {
                continue;
            };
            if p.trust >= Trust::Cover {
                return self.conclude(w, was, &p);
            }
            fallback = fallback.or(Some(Pick { trust: seen, ..p }));
        }
        let agrees = |e: &Edition| clue.names.iter().any(|n| key(n) == key(&e.name));
        // Si no ha sabido decir nada, no desmiente nada.
        let akin = |e: &Edition| clue.names.iter().any(|n| related(n, &e.name));
        match (named, fallback) {
            (Some(edition), None) if agrees(&edition) => {
                let issue = None;
                let trust = seen;
                self.conclude(
                    w,
                    was,
                    &Pick {
                        edition,
                        issue,
                        trust,
                        cover: false,
                    },
                )
            }
            (_, Some(p)) => self.conclude(w, was, &p),
            // Se llama parecido: puede ser una traducción.
            (Some(e), None) if akin(&e) || clue.names.is_empty() || !views.any() => {
                self.settle(w, was, Some(e), trust)
            }
            // En la portada pone otra cosa.
            (_, None) => {
                self.drop_cover(w, was)?;
                self.note(w, &Check::default())
            }
        }
    }

    /// Se queda con la del nombre, si la hay, aunque no se haya podido comprobar.
    fn settle(
        &mut self,
        w: &Wanted,
        was: Option<i64>,
        named: Option<Edition>,
        trust: Trust,
    ) -> Result<(), Stop> {
        let Some(edition) = named else {
            return Ok(());
        };
        let issue = None;
        self.conclude(
            w,
            was,
            &Pick {
                edition,
                issue,
                trust,
                cover: false,
            },
        )
    }

    fn conclude(&mut self, w: &Wanted, was: Option<i64>, p: &Pick) -> Result<(), Stop> {
        if was != Some(p.edition.id) {
            self.drop_cover(w, was.filter(|_| !p.cover))?;
            self.cards.save_edition(w, &p.edition)?;
        }
        let check = Check {
            edition: Some(p.edition.id),
            issue: p.issue,
            trust: p.trust,
        };
        self.nothing.remove(w);
        self.note(w, &check)
    }

    fn note(&self, w: &Wanted, check: &Check) -> Result<(), Stop> {
        self.cards.save_check(w, check)?;
        (self.tell)(Event::Issue(w.clone()));
        Ok(())
    }

    /// Si es la portada que tiene ese tomo en el catálogo de manga.
    fn same_volume(&mut self, w: &Wanted, views: &Views) -> Result<bool, Stop> {
        if !views.any() || !self.manga_cover(w)? {
            return Ok(false);
        }
        let cover = std::fs::read(covers::path(&self.folder, w)).unwrap_or_default();
        Ok(views.compare(&cover) == Some(Trust::Cover))
    }

    /// Quita la portada de la edición que ha resultado no ser.
    fn drop_cover(&self, w: &Wanted, was: Option<i64>) -> Result<(), Stop> {
        if was.is_some() && self.cards.find(w)?.is_none_or(|f| !f.cover) {
            let _ = std::fs::remove_file(covers::path(&self.folder, w));
            (self.tell)(Event::Cover(w.clone()));
        }
        Ok(())
    }

    /// Si merece la pena preguntar al modelo: cuesta dinero.
    fn may_ask(&self, w: &Wanted, named: bool, views: &Views) -> Result<bool, Stop> {
        if self.guess.is_none() || self.guess_at > std::time::Instant::now() {
            return Ok(false);
        }
        if views.any() {
            return Ok(true);
        }
        // Solo con el nombre no hay más que deducir si ya se ha encontrado, si se ha
        // descartado, si es un número suelto o si al manga ya se le ha puesto nombre.
        Ok(!named
            && !w.is_bare()
            && self.cards.rejected_editions(w)?.is_empty()
            && self.cards.url(&w.series, sources::MANGADEX)?.is_none())
    }

    /// Busca la misma portada en lo que se llama igual. Si no aparece, dice qué se sabe
    /// de la edición propuesta por el nombre.
    fn same_cover(
        &mut self,
        w: &Wanted,
        named: Option<&Edition>,
        views: &Views,
    ) -> Result<(Option<Pick>, Trust), Stop> {
        let Some(named) = named else {
            return Ok((None, Trust::Name));
        };
        let first = self.compare(named, (w, w), views, true)?;
        let known = match first {
            Some((issue, trust @ (Trust::Cover | Trust::Title))) => {
                let edition = named.clone();
                let issue = Some(issue);
                return Ok((
                    Some(Pick {
                        edition,
                        issue,
                        trust,
                        cover: true,
                    }),
                    trust,
                ));
            }
            Some((_, trust)) => trust,
            None => Trust::Name,
        };
        // Con el mismo nombre hay series de otras editoriales.
        if self.budget.left() <= SPARE {
            self.cut = true;
        } else if !w.is_bare() {
            let mut all = self.editions(&w.title, "&language=es", 0.0)?;
            all.extend(self.editions(&w.title, "", 0.0)?);
            let mut rejected = self.cards.rejected_editions(w)?;
            rejected.push(named.id);
            let ranked = gcd::ranked(&all, w, &rejected);
            let others: Vec<Edition> = ranked
                .into_iter()
                .filter(|c| super::fits(c, w))
                .map(|c| c.edition.clone())
                .collect();
            if let Some(p) = self.matching(others, w, w, views)? {
                return Ok((Some(p), Trust::Cover));
            }
        }
        // Sin la suya propia no se puede decir que sea otra.
        let certain = known != Trust::Other || !views.own.is_empty();
        Ok((None, if certain { known } else { Trust::Name }))
    }

    /// La primera de esas ediciones que tenga la misma portada.
    fn matching(
        &mut self,
        all: Vec<Edition>,
        w: &Wanted,
        real: &Wanted,
        views: &Views,
    ) -> Result<Option<Pick>, Stop> {
        let most = if self.net.has_token() { TRIES } else { FEW };
        for edition in all.into_iter().take(most) {
            if self.budget.left() <= SPARE {
                self.cut = true;
                break;
            }
            if let Some((issue, trust @ (Trust::Cover | Trust::Title))) =
                self.compare(&edition, (w, real), views, false)?
            {
                let issue = Some(issue);
                return Ok(Some(Pick {
                    edition,
                    issue,
                    trust,
                    cover: true,
                }));
            }
        }
        Ok(None)
    }

    /// La edición que mejor encaja con ese nombre, mejor si tiene la misma portada.
    fn seek(
        &mut self,
        w: &Wanted,
        real: &Wanted,
        publisher: &str,
        v: &Views,
    ) -> Result<Option<Pick>, Stop> {
        let mut all = self.editions(&real.title, "&language=es", 0.0)?;
        all.extend(self.editions(&real.title, "", 0.0)?);
        let rejected = self.cards.rejected_editions(w)?;
        let mut ranked = gcd::ranked(&all, real, &rejected);
        ranked.retain(|c| super::fits(c, real));
        if !publisher.is_empty() {
            ranked.sort_by_key(|c| !gcd::same_publisher(&c.edition.publisher, publisher));
        }
        let all: Vec<Edition> = ranked.into_iter().map(|c| c.edition.clone()).collect();
        let Some(edition) = all.first().cloned() else {
            return Ok(None);
        };
        if v.any()
            && let Some(p) = self.matching(all, w, real, v)?
        {
            return Ok(Some(p));
        }
        let issue = self.numbered(&edition, real)?;
        let trust = Trust::Name;
        Ok(Some(Pick {
            edition,
            issue,
            trust,
            cover: false,
        }))
    }

    /// El número de esa edición, que puede no ser el que dice el nombre del archivo.
    fn numbered(&mut self, e: &Edition, real: &Wanted) -> Result<Option<i64>, Stop> {
        if self.cards.issue(e, real)?.is_none() {
            self.list(e, real, 0.0, false)?;
        }
        Ok(self.cards.issue(e, real)?.map(|i| i.id))
    }

    /// Compara la portada del número que tocaría, `real`, y si es la misma la guarda.
    /// `None` si no hay con qué.
    fn compare(
        &mut self,
        e: &Edition,
        (w, real): (&Wanted, &Wanted),
        views: &Views,
        own: bool,
    ) -> Result<Option<(i64, Trust)>, Stop> {
        let list = self.list(e, real, 0.0, own)?;
        let known = self.cards.issue(e, real)?.map(|i| i.id);
        let mut entries: Vec<_> = list
            .iter()
            .filter(|(i, url)| known.is_none_or(|k| k == i.id) && !url.is_empty())
            .collect();
        if known.is_none() && real.num.is_some() {
            return Ok(None);
        }
        entries.truncate(UNNUMBERED);
        let mut last = None;
        for (issue, url) in entries {
            if !url.starts_with("https://") {
                continue;
            }
            let Ok(bytes) = self.net.image(url) else {
                continue;
            };
            let Some(trust) = views.compare(&bytes) else {
                continue;
            };
            if trust >= Trust::Title {
                if covers::save(&covers::path(&self.folder, w), &bytes).unwrap_or_default() {
                    (self.tell)(Event::Cover(w.clone()));
                }
                return Ok(Some((issue.id, trust)));
            }
            last = Some((issue.id, trust));
        }
        // Sin saber el número, que no sea una de las primeras no dice nada.
        Ok(last.filter(|_| known.is_some()))
    }
}

/// Lo que se busca, con lo que el archivo dice de sí mismo.
fn labelled(w: &Wanted, l: &Label) -> Wanted {
    Wanted {
        series: key(&l.series),
        title: l.series.clone(),
        num: l.number.or(w.num),
        year: l.year.or(w.year),
        ..Wanted::default()
    }
}

/// Si dos títulos comparten alguna palabra que diga algo.
fn related(a: &str, b: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        let s = fold(s);
        let all = s.split(|c: char| !c.is_alphanumeric());
        let all = all.filter(|w| w.chars().count() > 2 && !is_stopword(w));
        all.map(str::to_owned).collect()
    };
    let b = words(b);
    words(a).iter().any(|w| b.contains(w))
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::{Value, json};
    use tdl_core::{Searcher, Store};

    use super::super::{Ask, Guess, start};
    use super::*;
    use crate::net::{Failure, Net};

    /// Una portada distinta para cada `seed`: cuadros de varios grises.
    fn drawing(seed: u32) -> Vec<u8> {
        let mut n = seed.wrapping_mul(2_654_435_761) | 1;
        let mut next = || {
            n ^= n << 13;
            n ^= n >> 17;
            n ^= n << 5;
            n as u8
        };
        let cells: Vec<u8> = (0..96).map(|_| next()).collect();
        let image = image::RgbImage::from_fn(160, 240, |x, y| {
            image::Rgb([cells[(y / 20 * 8 + x / 20) as usize]; 3])
        });
        let mut out = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new(&mut out);
        image.write_with_encoder(encoder).unwrap();
        out
    }

    /// Un catálogo con tres series; la portada del número 5 de la 40 es el dibujo 405.
    #[derive(Debug, Default)]
    struct Shelf(Mutex<Vec<String>>);

    const SERIES: [(i64, &str, &str, u32); 4] = [
        (40, "Superman", "Zinco", 1987),
        (90, "Superman", "ECC Ediciones", 2012),
        (20, "Batman", "Zinco", 1987),
        (30, "Blacksad", "Norma", 2005),
    ];

    impl Net for Shelf {
        fn page(&self, _: &str) -> Result<String, Failure> {
            Err(Failure::Missing)
        }
        fn fetch(&self, url: &str, _: Option<&Value>) -> Result<Value, Failure> {
            self.0.lock().unwrap().push(url.to_owned());
            let results: Vec<Value> = if url.contains("/series/?") {
                let name = url.split("name=").nth(1).unwrap().split('&').next();
                let same = |s: &&(i64, &str, &str, u32)| key(name.unwrap()) == key(s.1);
                let read = |(id, name, publisher, year): &(i64, &str, &str, u32)| {
                    json!({"id": id, "name": name, "year_began": year, "issue_count": 50,
                           "language": "es", "country": "es", "publisher": {"name": publisher}})
                };
                SERIES.iter().filter(same).map(read).collect()
            } else if let Some(id) = url.split("series=").nth(1) {
                let id: i64 = id.split('&').next().unwrap().parse().unwrap();
                let read = |n: i64| {
                    let cover = format!("https://x/{}", id * 10 + n);
                    json!({"id": id * 100 + n, "number": n.to_string(), "cover_url": cover})
                };
                (1..=50).map(read).collect()
            } else {
                return Err(Failure::Missing);
            };
            Ok(json!({"results": results}))
        }
        fn image(&self, url: &str) -> Result<Vec<u8>, Failure> {
            Ok(drawing(url.rsplit('/').next().unwrap().parse().unwrap()))
        }
        fn set_token(&self, _: Option<String>) {}
        fn has_token(&self) -> bool {
            true
        }
    }

    struct Bench {
        dir: tempfile::TempDir,
        net: Arc<Shelf>,
        ask: Sender<Ask>,
        events: Receiver<Event>,
        searcher: Searcher,
        asked: Arc<Mutex<u32>>,
    }

    /// Lo que enseña la ficha: editorial, número y cuánto se cree.
    type Card = Option<(String, String, Trust)>;

    impl Bench {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("t.db");
            drop(Store::open(&path).unwrap());
            let net = Arc::new(Shelf::default());
            let (tx, events) = channel();
            let folder = dir.path().join("portadas");
            let ask = start(&path, folder, net.clone(), move |e| {
                let _ = tx.send(e);
            });
            let ask = ask.unwrap();
            ask.send(Ask::Enable(true)).unwrap();
            Self {
                net,
                ask,
                events,
                searcher: Searcher::open(&path).unwrap(),
                asked: Arc::default(),
                dir,
            }
        }

        /// Las páginas del archivo que se abra a partir de ahora.
        fn pages(&self, seeds: &[u32], label: Option<Label>) {
            let covers = seeds.iter().map(|n| {
                let path = self.dir.path().join(format!("{n}.jpg"));
                std::fs::write(&path, drawing(*n)).unwrap();
                path
            });
            let proof = Proof {
                covers: covers.collect(),
                shared: None,
                label,
            };
            self.prove(proof);
        }

        fn prove(&self, p: Proof) {
            self.ask
                .send(Ask::Witness(Arc::new(move |_| Some(p.clone()))))
                .unwrap();
        }

        fn model(&self, names: &[&str], number: Option<u32>) {
            let clue = Clue {
                names: names.iter().map(|n| (*n).to_owned()).collect(),
                number,
                ..Clue::default()
            };
            let asked = self.asked.clone();
            let guess: Guess = Arc::new(move |_| {
                *asked.lock().unwrap() += 1;
                Some(clue.clone())
            });
            self.ask.send(Ask::Guess(Some(guess))).unwrap();
        }

        fn open(&self, w: &Wanted) -> Card {
            self.ask.send(Ask::Open(w.clone())).unwrap();
            let done = Event::Done(w.clone());
            while self.events.recv_timeout(Duration::from_secs(20)).unwrap() != done {}
            let (e, i) = self.searcher.issue(w).unwrap()?;
            let trust = self.searcher.check(w).unwrap().unwrap().trust;
            let number = i.map(|i| i.number).unwrap_or_default();
            Some((e.publisher, number, trust))
        }

        fn cover(&self, w: &Wanted) -> Vec<u8> {
            let path = covers::path(&self.dir.path().join("portadas"), w);
            std::fs::read(path).unwrap_or_default()
        }

        fn is_cover(&self, w: &Wanted, seed: u32) -> bool {
            let look = |b: &[u8]| Look::of(b).unwrap();
            look(&self.cover(w)).is_same(&look(&drawing(seed)))
        }
    }

    fn file(title: &str, num: u32) -> Wanted {
        Wanted {
            series: key(title),
            title: title.into(),
            num: Some(num),
            ..Wanted::default()
        }
    }

    fn card(publisher: &str, number: &str, trust: Trust) -> Card {
        Some((publisher.into(), number.into(), trust))
    }

    #[test]
    fn la_portada_elige_entre_los_que_se_llaman_igual() {
        let b = Bench::new();
        let five = file("Superman", 5);
        // Sin nada con que comparar, solo se sabe el nombre.
        assert_eq!(b.open(&five), card("Zinco", "5", Trust::Name));
        // La primera página es de quien lo escaneó; la segunda, la portada.
        b.pages(&[7, 906], None);
        let six = file("Superman", 6);
        assert_eq!(b.open(&six), card("ECC Ediciones", "6", Trust::Cover));
        assert!(b.is_cover(&six, 906));
        // Y los demás de la serie se suponen de esa, pero se comprueban.
        b.pages(&[907], None);
        let before = b.net.0.lock().unwrap().len();
        assert_eq!(
            b.open(&file("Superman", 7)),
            card("ECC Ediciones", "7", Trust::Cover)
        );
        let spent = b.net.0.lock().unwrap().len() - before;
        assert!(spent <= 1, "{spent} consultas: solo la del detalle");
        b.pages(&[408], None);
        assert_eq!(
            b.open(&file("Superman", 8)),
            card("Zinco", "8", Trust::Cover)
        );
        assert_eq!(b.open(&six), card("ECC Ediciones", "6", Trust::Cover));
    }

    /// Si no se vio, o no quedaban consultas, se vuelve a mirar cuando se pueda.
    #[test]
    fn lo_que_quedo_a_medias_se_repite() {
        let b = Bench::new();
        let w = file("Superman", 5);
        assert_eq!(b.open(&w), card("Zinco", "5", Trust::Name));
        b.pages(&[905], None);
        assert_eq!(b.open(&w), card("ECC Ediciones", "5", Trust::Cover));
        // Lo que se miró entero, no.
        b.pages(&[1], None);
        let six = file("Superman", 6);
        let other = b.open(&six);
        assert_eq!(other.as_ref().map(|c| c.2), Some(Trust::Other));
        let before = b.net.0.lock().unwrap().len();
        b.pages(&[406], None);
        assert_eq!(b.open(&six), other);
        assert_eq!(b.net.0.lock().unwrap().len(), before);
        // Con otro subtítulo es otro archivo.
        let same = Wanted {
            subtitle: "La caída".into(),
            ..six
        };
        assert_eq!(b.open(&same), card("Zinco", "6", Trust::Cover));
    }

    #[test]
    fn si_es_otra_portada_se_avisa() {
        let b = Bench::new();
        b.pages(&[1, 2, 3], None);
        let w = file("Superman", 5);
        assert_eq!(b.open(&w), card("Zinco", "5", Trust::Other));
        // Con un modelo se vuelve a mirar, una sola vez.
        b.model(&["Batman"], Some(9));
        b.pages(&[1, 209], None);
        assert_eq!(b.open(&w), card("Zinco", "9", Trust::Cover));
        assert!(b.is_cover(&w, 209));
        b.open(&w);
        assert_eq!(*b.asked.lock().unwrap(), 1);
    }

    #[test]
    fn lo_que_lee_el_modelo_en_la_portada() {
        let b = Bench::new();
        b.pages(&[1], None);
        // El mismo título, aunque el escaneo no se parezca.
        b.model(&["Superman"], None);
        assert_eq!(
            b.open(&file("Superman", 5)),
            card("Zinco", "5", Trust::Title)
        );
        // Otro que el catálogo no tiene: no se enseña el del nombre.
        b.model(&["Vacaciones en la nieve"], None);
        let w = file("Superman", 6);
        assert_eq!(b.open(&w), None);
        assert!(b.cover(&w).is_empty());
        let before = b.net.0.lock().unwrap().len();
        assert_eq!(b.open(&w), None);
        assert_eq!(b.net.0.lock().unwrap().len(), before);
        // Si no reconoce nada, no desmiente nada.
        b.model(&[], None);
        assert_eq!(
            b.open(&file("Superman", 7)),
            card("Zinco", "7", Trust::Other)
        );
    }

    #[test]
    fn manda_lo_que_lleva_escrito_dentro() {
        let b = Bench::new();
        let label = Label {
            series: "Blacksad".into(),
            number: Some(3),
            publisher: "NORMA Editorial".into(),
            ..Label::default()
        };
        b.pages(&[1], Some(label));
        let w = file("Superman", 5);
        assert_eq!(b.open(&w), card("Norma", "3", Trust::Label));
        assert!(b.is_cover(&w, 303));
        assert_eq!(*b.asked.lock().unwrap(), 0);
        // Pero si se dice que no es ese, no es ese.
        b.ask.send(Ask::Reject(w.clone(), 30)).unwrap();
        let now = b.open(&w);
        assert_ne!(now.map(|c| c.0).as_deref(), Some("Norma"));
    }

    #[test]
    fn la_de_varios_archivos_no_dice_el_numero() {
        let b = Bench::new();
        let path = b.dir.path().join("tanda.jpg");
        std::fs::write(&path, drawing(401)).unwrap();
        b.prove(Proof {
            shared: Some(path),
            ..Proof::default()
        });
        assert_eq!(
            b.open(&file("Superman", 1)),
            card("Zinco", "1", Trust::Title)
        );
        // La del 1 no es la del 5, y no por eso es otro cómic.
        assert_eq!(
            b.open(&file("Superman", 5)),
            card("Zinco", "5", Trust::Name)
        );
    }

    #[test]
    fn si_ya_se_ve_otro_no_se_decide_nada() {
        let b = Bench::new();
        b.ask.send(Ask::Witness(Arc::new(|_| None))).unwrap();
        let w = file("Superman", 5);
        b.ask.send(Ask::Open(w.clone())).unwrap();
        while b.events.recv_timeout(Duration::from_secs(20)).unwrap() != Event::Done(w.clone()) {}
        assert_eq!(b.searcher.check(&w).unwrap(), None);
    }
}
