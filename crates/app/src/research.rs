//! El hilo que busca en internet, con el modelo de IA, lo que el catálogo no sabe de un
//! cómic que se ha abierto. Cada uno se busca una vez y se guarda lo que salga.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use tdl_core::{Cards, Find, Wanted};
use tdl_metadata::{Net, covers, pages};

use crate::assistant::Trouble;
use crate::identify::{self, Readings};
use crate::provider::Api;
use crate::spend::Meter;

pub enum Ask {
    Look {
        wanted: Wanted,
        /// Cómo lo llama el catálogo, si lo conoce: edición, número, editorial y año.
        known: Vec<String>,
        api: Api,
    },
    /// No es ese. Con `again`, se podrá volver a buscar.
    Drop { wanted: Wanted, again: bool },
}

pub enum Told {
    /// Se ha buscado, haya algo o no.
    Done(Wanted),
    Failed(Wanted, Trouble),
}

pub struct Tools {
    pub folder: PathBuf,
    pub net: Arc<dyn Net>,
    pub meter: Arc<Meter>,
    pub readings: Arc<Readings>,
}

pub fn start(
    index: &Path,
    tools: Tools,
    tell: impl Fn(Told) + Send + 'static,
) -> tdl_core::Result<Sender<Ask>> {
    let cards = Cards::open(index)?;
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("internet".into())
        .spawn(move || run(&rx, &cards, &tools, &tell))
        .expect("no se pudo crear el hilo de las búsquedas en internet");
    Ok(tx)
}

fn run(rx: &Receiver<Ask>, cards: &Cards, tools: &Tools, tell: &dyn Fn(Told)) {
    // Lo que se ha descartado a mano en esta sesión, para no volver a proponerlo.
    let mut avoid: HashMap<Wanted, Vec<String>> = HashMap::new();
    while let Ok(ask) = rx.recv() {
        let done = match ask {
            Ask::Look { wanted, known, api } => {
                let not = avoid.get(&wanted).map_or(&[][..], Vec::as_slice);
                match look(cards, tools, &api, &wanted, &known, not) {
                    Ok(()) => Told::Done(wanted),
                    Err(e) => Told::Failed(wanted, e),
                }
            }
            Ask::Drop { wanted, again } => {
                tools.readings.forget(&wanted);
                match drop_find(cards, tools, &wanted, again) {
                    Ok(url) => {
                        if !again && !url.is_empty() {
                            avoid.entry(wanted.clone()).or_default().push(url);
                        }
                        Told::Done(wanted)
                    }
                    Err(e) => Told::Failed(wanted, local(e)),
                }
            }
        };
        tell(done);
    }
}

fn local(e: impl std::fmt::Display) -> Trouble {
    Trouble::Other(format!("no se pudo guardar, {e}"))
}

fn look(
    cards: &Cards,
    tools: &Tools,
    api: &Api,
    w: &Wanted,
    known: &[String],
    avoid: &[String],
) -> Result<(), Trouble> {
    let net = &*tools.net;
    let with = identify::Tools {
        api,
        meter: &tools.meter,
        net,
        readings: &tools.readings,
    };
    let lead = identify::search(&with, w, known, avoid)?;
    let mut find = lead.find;
    let to = covers::path(&tools.folder, w);
    // La que haya puede ser la del que se creía que era.
    let check = cards.check(w).map_err(local)?.unwrap_or_default();
    let better = !find.url.is_empty() && find.trust > check.trust;
    if (better || !to.exists())
        && let Some(bytes) = lead.covers.iter().find_map(|i| pages::cover(net, i))
    {
        std::fs::create_dir_all(&tools.folder)
            .and_then(|()| covers::write(&to, &bytes))
            .map_err(local)?;
        find.cover = true;
    }
    cards.save_find(w, &find).map_err(local)
}

/// Olvida lo encontrado y dice de qué página era.
fn drop_find(cards: &Cards, tools: &Tools, w: &Wanted, again: bool) -> tdl_core::Result<String> {
    let old = cards.find(w)?.unwrap_or_default();
    if old.cover {
        let _ = std::fs::remove_file(covers::path(&tools.folder, w));
    }
    if again {
        cards.forget_find(w)?;
    } else {
        cards.save_find(w, &Find::default())?;
    }
    Ok(old.url)
}
