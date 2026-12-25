//! Todo lo que habla con Telegram: acceso, ingesta de chats y descargas.
//! El cliente es un trait, así que el resto se prueba sin cuenta ni red.

pub mod api;
pub mod client;
pub mod downloads;
pub mod engine;
pub mod real;
pub mod recommend;
mod session;
pub mod sim;
pub mod state;
pub mod sync;

pub use api::{ApiError, ChatInfo, ChatKind, Telegram};
pub use client::Client;
pub use downloads::{DownloadState, DownloadView, Downloads, NewDownload};
pub use engine::{ChatRow, Engine, Event, Hit, Hunt, Login, Reader};
pub use real::{Credentials, Real};
pub use recommend::{Query, Taste};
pub use sim::Sim;
pub use state::{Settings, State};
pub use sync::SyncStatus;

/// Un `Mutex` envenenado solo indica que otro hilo falló; los datos viven en
/// SQLite y siguen siendo válidos.
pub(crate) fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
