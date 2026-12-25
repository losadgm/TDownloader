//! Lo que la aplicación necesita de Telegram, y nada más.

use std::future::Future;
use std::time::Duration;

use tdl_core::Message;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// Telegram pide esperar antes de seguir.
    Flood(Duration),
    /// Fallo pasajero: tiene sentido reintentar.
    Network(String),
    /// El mensaje o el chat ya no existe, o se perdió el acceso.
    Gone,
    /// Teléfono, código o contraseña no válidos. El texto se enseña tal cual.
    Rejected(String),
    /// La sesión ya no vale: se cerró desde otro dispositivo o caducó.
    Expired,
    /// Aún no se han puesto el `api_id` y el `api_hash`.
    NoKeys,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Flood(d) => write!(f, "Telegram pide esperar {} s", d.as_secs()),
            ApiError::Network(e) => write!(f, "fallo de red: {e}"),
            ApiError::Gone => write!(f, "ya no está disponible en Telegram"),
            ApiError::Rejected(e) => write!(f, "{e}"),
            ApiError::Expired => write!(f, "Telegram ha cerrado esta sesión; vuelve a entrar"),
            ApiError::NoKeys => write!(f, "faltan el api_id y el api_hash"),
        }
    }
}

impl std::error::Error for ApiError {}

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Channel,
    Group,
    Private,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatInfo {
    pub id: i64,
    pub title: String,
    pub kind: ChatKind,
}

/// Qué mensajes pedir: solo los que llevan un archivo, o todos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum History {
    Files,
    All,
}

/// Dónde pone Telegram cada archivo: los vídeos y la música que se reproducen van
/// aparte, y en los documentos queda todo lo demás.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf {
    Documents,
    Videos,
    Music,
}

/// Cuántos hay en un chat, aproximadamente.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub documents: u64,
    pub videos: u64,
    pub music: u64,
    pub photos: u64,
}

impl Counts {
    /// Sin las fotos.
    pub fn all(&self) -> u64 {
        self.documents + self.videos + self.music
    }
}

/// Lo que se encuentra con unas palabras: cada mensaje con su chat.
#[derive(Debug, Clone, Default)]
pub struct Matches {
    pub files: Vec<(i64, Message)>,
    /// Hay más de los que se han pedido.
    pub more: bool,
}

/// Mensajes de más nuevo a más antiguo.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub messages: Vec<Message>,
    /// Valor de `before` para la página siguiente; `None` si no hay más.
    pub next: Option<i64>,
    /// Mensajes de este tipo que hay en el chat, aproximadamente.
    pub total: u64,
}

#[derive(Debug, Clone)]
pub enum Update {
    /// Mensaje nuevo o editado.
    Message { chat: i64, message: Message },
    /// Fuera de los canales y supergrupos, Telegram no dice de qué chat eran:
    /// allí cada identificador es único en toda la cuenta.
    Deleted { chat: Option<i64>, ids: Vec<i64> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    /// Dentro, con el nombre de la cuenta.
    Done(String),
    /// Falta la contraseña de la verificación en dos pasos.
    PasswordNeeded { hint: String },
}

/// Si el identificador es de un canal o supergrupo, que numeran sus mensajes aparte.
pub fn is_channel(chat: i64) -> bool {
    chat < -1_000_000_000_000
}

pub trait Chunks: Send {
    /// El siguiente trozo, o `None` al terminar.
    fn next(&mut self) -> impl Future<Output = ApiResult<Option<Vec<u8>>>> + Send;
    /// Sigue desde otro sitio, múltiplo de [`CHUNK`], pidiendo solo lo justo.
    fn seek(&mut self, offset: u64);
}

/// Las descargas se reanudan siempre en un múltiplo de este tamaño.
pub const CHUNK: u64 = 512 * 1024;

pub trait Telegram: Send + Sync + 'static {
    type Download: Chunks;

    /// Pone el `api_id` y el `api_hash`, tal como se han escrito, y los recuerda.
    fn set_keys(&self, id: &str, hash: &str) -> impl Future<Output = ApiResult<()>> + Send;
    /// Nombre de la cuenta si la sesión guardada sigue valiendo.
    fn account(&self) -> impl Future<Output = ApiResult<Option<String>>> + Send;
    fn request_code(&self, phone: &str) -> impl Future<Output = ApiResult<()>> + Send;
    fn sign_in(&self, code: &str) -> impl Future<Output = ApiResult<SignIn>> + Send;
    fn check_password(&self, password: &str) -> impl Future<Output = ApiResult<String>> + Send;
    fn sign_out(&self) -> impl Future<Output = ApiResult<()>> + Send;

    fn chats(&self) -> impl Future<Output = ApiResult<Vec<ChatInfo>>> + Send;
    /// Mensajes con identificador menor que `before`, o los últimos.
    fn history(
        &self,
        chat: i64,
        kind: History,
        before: Option<i64>,
        limit: usize,
    ) -> impl Future<Output = ApiResult<Page>> + Send;
    fn counts(&self, chat: i64) -> impl Future<Output = ApiResult<Counts>> + Send;
    /// Los últimos archivos con esas palabras en un chat, o en todos los de la cuenta.
    fn find(
        &self,
        chat: Option<i64>,
        words: &str,
        shelf: Shelf,
    ) -> impl Future<Output = ApiResult<Matches>> + Send;
    /// Esos mensajes, los que aún existan. Solo en canales y supergrupos, donde cada
    /// chat numera los suyos.
    fn messages(
        &self,
        chat: i64,
        ids: &[i64],
    ) -> impl Future<Output = ApiResult<Vec<Message>>> + Send;
    /// Las imágenes que llevan esos mensajes, en tamaño de portada. Falta la de
    /// quien no tenga.
    fn pictures(
        &self,
        chat: i64,
        msgs: &[i64],
    ) -> impl Future<Output = ApiResult<Vec<(i64, Vec<u8>)>>> + Send;
    fn next_update(&self) -> impl Future<Output = ApiResult<Update>> + Send;
    /// Contenido del archivo de un mensaje desde `offset`, múltiplo de [`CHUNK`].
    fn download(
        &self,
        chat: i64,
        msg: i64,
        offset: u64,
    ) -> impl Future<Output = ApiResult<Self::Download>> + Send;
}

/// Espera creciente entre reintentos: 1, 2, 4… hasta 60 s.
pub fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(1 << attempt.min(6)).min(Duration::from_secs(60))
}

/// Repite la llamada mientras el fallo sea pasajero.
pub async fn patiently<T, F>(
    mut call: impl FnMut() -> F,
    mut waiting: impl FnMut(&ApiError),
) -> ApiResult<T>
where
    F: Future<Output = ApiResult<T>>,
{
    let mut attempt = 0;
    loop {
        match call().await {
            Err(e @ ApiError::Flood(d)) => {
                waiting(&e);
                tokio::time::sleep(d).await;
            }
            Err(e @ ApiError::Network(_)) => {
                waiting(&e);
                tokio::time::sleep(backoff(attempt)).await;
                attempt += 1;
            }
            other => return other,
        }
    }
}
