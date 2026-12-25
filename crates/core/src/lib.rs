//! Núcleo de TDownloader: interpreta nombres de archivo, mantiene el índice
//! local y busca en él. No usa la red ni sabe nada de Telegram.

pub mod cards;
mod files;
mod finds;
mod issues;
mod kinds;
pub mod links;
pub mod parser;
pub mod search;
mod secrets;
pub mod store;
pub mod text;
mod trust;
mod vocab;

pub use cards::{Card, Cards, Series};
pub use files::write_private;
pub use finds::Find;
pub use issues::{Edition, Issue, Wanted};
pub use kinds::{Kind, Kinds};
pub use parser::{ParsedName, Range};
pub use search::{Filter, Ideas, Outcome, Part, ResultGroup, Searcher, Source, Stretch, Tier};
pub use secrets::Secrets;
pub use store::{FileInfo, Link, Message, Picture, Shot, Store};
pub use trust::{Check, Trust};

#[derive(Debug)]
pub enum Error {
    Db(rusqlite::Error),
    /// La base de datos la creó una versión posterior del programa.
    NewerSchema(i64),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Db(e) => write!(f, "error de la base de datos: {e}"),
            Error::NewerSchema(v) => {
                write!(
                    f,
                    "la base de datos es de una versión más nueva del programa (esquema {v})"
                )
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
