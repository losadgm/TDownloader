//! El hilo que busca en internet, con el modelo de IA, lo que el catálogo no sabe de un
//! cómic que se ha abierto. Cada uno se busca una vez y se guarda lo que salga.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use tdl_core::{Cards, Find, Wanted};
use tdl_metadata::{Net, covers, pages};

use crate::assistant::{self, Trouble};
use crate::provider::Api;
use crate::spend::Meter;

pub enum Ask {
    Look {
        wanted: Wanted,
        /// Cómo lo llama el catálogo, si lo conoce.
        known: String,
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
    while let Ok(ask) = rx.recv() {
        let done = match ask {
            Ask::Look { wanted, known, api } => match look(cards, tools, &api, &wanted, &known) {
                Ok(()) => Told::Done(wanted),
                Err(e) => Told::Failed(wanted, e),
            },
            Ask::Drop { wanted, again } => match drop_find(cards, tools, &wanted, again) {
                Ok(()) => Told::Done(wanted),
                Err(e) => Told::Failed(wanted, local(e)),
            },
        };
        tell(done);
    }
}

fn local(e: impl std::fmt::Display) -> Trouble {
    Trouble::Other(format!("no se pudo guardar, {e}"))
}

fn look(cards: &Cards, tools: &Tools, api: &Api, w: &Wanted, known: &str) -> Result<(), Trouble> {
    let lead = assistant::search(api, &tools.meter, w, known)?;
    let mut find = Find::default();
    if let Some(lead) = lead {
        find = lead.find;
        let to = covers::path(&tools.folder, w);
        if !to.exists() {
            let net = &*tools.net;
            let bytes = lead.pages.iter().find_map(|p| pages::cover(net, p));
            if let Some(bytes) = bytes {
                let saved =
                    std::fs::create_dir_all(&tools.folder).and_then(|()| covers::save(&to, &bytes));
                find.cover = saved.map_err(local)?;
            }
        }
    }
    cards.save_find(w, &find).map_err(local)
}

fn drop_find(cards: &Cards, tools: &Tools, w: &Wanted, again: bool) -> tdl_core::Result<()> {
    if cards.find(w)?.is_some_and(|f| f.cover) {
        let _ = std::fs::remove_file(covers::path(&tools.folder, w));
    }
    if again {
        cards.forget_find(w)
    } else {
        cards.save_find(w, &Find::default())
    }
}
