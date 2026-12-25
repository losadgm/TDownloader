//! Telegram de verdad, con `grammers`. Las peticiones se hacen a bajo nivel: las
//! funciones cómodas de la biblioteca se cierran de golpe ante respuestas raras.

use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use grammers_client::client::{ClientConfiguration, UpdateStream};
use grammers_client::sender::{
    AutoSleep, ConnectionParams, InvocationError, SenderPool, SenderPoolHandle,
    UpdatesConfiguration,
};
use grammers_client::{Client, SignInError, tl};
use grammers_session::Session as _;
use grammers_session::types::{PeerId, PeerInfo, PeerRef};
use grammers_session::updates::UpdatesLike;
use serde::{Deserialize, Serialize};
use tdl_core::{FileInfo, Link, Message, Picture};
use tl::enums::{InputPeer, MessageMedia};
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc};
use tokio::task::JoinHandle;

use crate::api::{
    ApiError, ApiResult, CHUNK, ChatInfo, ChatKind, Chunks, Counts, History, Matches, Page, Shelf,
    SignIn, Telegram, Update,
};
use crate::lock;
use crate::session::{Session, Vault};

/// Lo que tarda como mucho una respuesta. Pasado ese tiempo la conexión está
/// muerta, por ejemplo tras suspender el equipo, y se abre otra.
const PATIENCE: Duration = Duration::from_secs(45);
/// Trozos de una descarga que se piden a la vez.
const WINDOW: usize = 3;
const DIALOGS: i32 = 100;
/// Archivos que se piden al buscar unas palabras.
const FOUND: i32 = 100;

/// Las que da <https://my.telegram.org> a cada persona.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Credentials {
    pub id: i32,
    pub hash: String,
}

impl Credentials {
    /// Lo escrito a mano o pegado, si tiene la forma que debe.
    pub fn parse(id: &str, hash: &str) -> ApiResult<Self> {
        let said = |s: &str| ApiError::Rejected(s.to_owned());
        let id = id.trim().parse().ok().filter(|n| *n > 0);
        let id = id.ok_or_else(|| said("El api_id es un número, sin letras ni espacios."))?;
        let hash = hash.trim().to_lowercase();
        if hash.len() != 32 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(said(
                "El api_hash tiene 32 letras y números. Cópialo entero.",
            ));
        }
        Ok(Self { id, hash })
    }
}

/// Lo que devolvió Telegram al pedir el código.
#[derive(Clone)]
struct Asked {
    phone: String,
    hash: String,
    by_email: bool,
}

enum News {
    /// Aún sin empezar; lo recibido espera aquí.
    Waiting(mpsc::Receiver<UpdatesLike>),
    Flowing(Box<UpdateStream>),
    Closed,
}

struct Conn {
    client: Client,
    pool: SenderPoolHandle,
    session: Arc<Session>,
    news: AsyncMutex<News>,
    /// Otros centros de datos en los que ya vale la sesión.
    copied: AsyncMutex<HashSet<i32>>,
    /// Para que solo se lea una vez la lista de chats si hacen falta sus permisos.
    peers: AsyncMutex<()>,
    asked: Mutex<Option<Asked>>,
    expired: Notify,
    runner: JoinHandle<()>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.runner.abort();
    }
}

pub struct Real {
    keys: AsyncMutex<Option<Credentials>>,
    vault: Arc<Vault>,
    conn: AsyncMutex<Option<Arc<Conn>>>,
}

fn translate(e: InvocationError) -> ApiError {
    let rpc = match e {
        InvocationError::Rpc(rpc) => rpc,
        InvocationError::Session(e) => return ApiError::Rejected(e.to_string()),
        InvocationError::InvalidDc => {
            return ApiError::Rejected(InvocationError::InvalidDc.to_string());
        }
        other => return ApiError::Network(other.to_string()),
    };
    let said = |s: &str| ApiError::Rejected(s.to_owned());
    match (rpc.code, rpc.name.as_str()) {
        (420, _) => ApiError::Flood(Duration::from_secs(rpc.value.unwrap_or(30).max(1).into())),
        (401, "SESSION_PASSWORD_NEEDED") => {
            said("Falta la contraseña de la verificación en dos pasos.")
        }
        (401, _) | (406, "AUTH_KEY_DUPLICATED") => ApiError::Expired,
        (_, "PHONE_NUMBER_INVALID") => {
            said("El número no es válido. Escríbelo con el prefijo del país, por ejemplo +34.")
        }
        (_, "PHONE_NUMBER_BANNED") => said("Telegram ha bloqueado ese número."),
        (_, "PHONE_NUMBER_FLOOD" | "PHONE_PASSWORD_FLOOD") => {
            said("Demasiados intentos. Telegram no deja probar más por ahora.")
        }
        (_, "API_ID_INVALID" | "API_ID_PUBLISHED_FLOOD") => {
            said("Telegram no acepta el api_id y el api_hash. Cámbialos y vuelve a probar.")
        }
        (_, "PHONE_CODE_EXPIRED") => said("El código ha caducado. Pide otro."),
        (_, n)
            if n.starts_with("PHONE_CODE_")
                || n.starts_with("EMAIL_CODE_")
                || n == "CODE_INVALID" =>
        {
            said("El código no es correcto.")
        }
        // La referencia caduca a las horas: al volver a empezar se pide otra.
        (_, n) if n.starts_with("FILE_REFERENCE_") => ApiError::Network("el enlace caducó".into()),
        (
            _,
            "CHANNEL_PRIVATE"
            | "CHANNEL_INVALID"
            | "CHAT_ID_INVALID"
            | "PEER_ID_INVALID"
            | "MSG_ID_INVALID"
            | "CHAT_FORBIDDEN"
            | "USER_BANNED_IN_CHANNEL",
        ) => ApiError::Gone,
        (code, name) if !(0..500).contains(&code) || name == "Timeout" => {
            ApiError::Network(format!("Telegram no responde bien ({name})"))
        }
        (_, name) => ApiError::Rejected(format!("Telegram lo ha rechazado: {name}")),
    }
}

impl Conn {
    fn open(api_id: i32, session: Session) -> Self {
        let session = Arc::new(session);
        let params = ConnectionParams {
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            // Las esperas largas las lleva la aplicación, que además las cuenta.
            retry_policy: Box::new(AutoSleep {
                tries: NonZeroU32::MIN,
                threshold: Duration::from_secs(3),
                io_errors_as_flood_of: Some(Duration::from_secs(1)),
            }),
            ..Default::default()
        };
        let SenderPool {
            runner,
            handle,
            updates,
        } = SenderPool::with_configuration(session.clone(), api_id, params);
        let pool = handle.thin.clone();
        // Los permisos de los chats se guardan al listarlos; sin esto se
        // guardaría también a cada persona que escriba en un grupo.
        let client = Client::with_configuration(
            handle,
            ClientConfiguration {
                auto_cache_peers: false,
            },
        );
        Self {
            client,
            pool,
            session,
            news: AsyncMutex::new(News::Waiting(updates)),
            copied: AsyncMutex::default(),
            peers: AsyncMutex::default(),
            asked: Mutex::default(),
            expired: Notify::new(),
            runner: tokio::spawn(runner.run()),
        }
    }

    fn home(&self) -> ApiResult<i32> {
        self.session
            .home_dc_id()
            .map_err(|e| ApiError::Rejected(e.to_string()))
    }

    fn fail(&self, e: InvocationError) -> ApiError {
        let e = translate(e);
        if e == ApiError::Expired && self.session.name().is_some() {
            self.expired.notify_one();
        }
        e
    }

    async fn raw<R: tl::RemoteCall>(
        &self,
        dc: i32,
        request: &R,
    ) -> Result<R::Return, InvocationError> {
        match tokio::time::timeout(PATIENCE, self.client.invoke_in_dc(dc, request)).await {
            Ok(r) => r,
            Err(_) => {
                self.pool.disconnect_from_dc(dc);
                Err(InvocationError::Dropped("sin respuesta"))
            }
        }
    }

    async fn call<R: tl::RemoteCall>(&self, request: &R) -> ApiResult<R::Return> {
        self.raw(self.home()?, request)
            .await
            .map_err(|e| self.fail(e))
    }

    /// Los archivos están repartidos en varios centros de datos, y en cada uno
    /// hay que presentar la sesión una vez.
    async fn call_in<R: tl::RemoteCall>(&self, dc: i32, request: &R) -> ApiResult<R::Return> {
        if dc == self.home()? {
            return self.call(request).await;
        }
        match self.raw(dc, request).await {
            Err(e) if e.is("AUTH_KEY_UNREGISTERED") => {}
            other => return other.map_err(translate),
        }
        {
            let mut copied = self.copied.lock().await;
            if copied.insert(dc)
                && let Err(e) = self.introduce(dc).await
            {
                copied.remove(&dc);
                return Err(e);
            }
        }
        match self.raw(dc, request).await {
            Err(e) if e.is("AUTH_KEY_UNREGISTERED") => {
                self.copied.lock().await.remove(&dc);
                Err(ApiError::Network("no reconoce la sesión".into()))
            }
            other => other.map_err(translate),
        }
    }

    async fn introduce(&self, dc: i32) -> ApiResult<()> {
        let tl::enums::auth::ExportedAuthorization::Authorization(a) = self
            .call(&tl::functions::auth::ExportAuthorization { dc_id: dc })
            .await?;
        let import = tl::functions::auth::ImportAuthorization {
            id: a.id,
            bytes: a.bytes,
        };
        self.raw(dc, &import).await.map(drop).map_err(translate)
    }

    /// Lista los chats y se queda con el permiso que hace falta para leer cada uno.
    async fn dialogs(&self) -> ApiResult<Vec<ChatInfo>> {
        let mut request = tl::functions::messages::GetDialogs {
            exclude_pinned: false,
            folder_id: None,
            offset_date: 0,
            offset_id: 0,
            offset_peer: InputPeer::Empty,
            limit: DIALOGS,
            hash: 0,
        };
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        loop {
            use tl::enums::messages::Dialogs;
            let (dialogs, messages, chats, users, last) = match self.call(&request).await? {
                Dialogs::Dialogs(d) => (d.dialogs, d.messages, d.chats, d.users, true),
                Dialogs::Slice(d) => (d.dialogs, d.messages, d.chats, d.users, false),
                Dialogs::NotModified(_) => break,
            };
            let mut infos: HashMap<PeerId, ChatInfo> = HashMap::new();
            let mut peers: HashMap<PeerId, PeerInfo> = HashMap::new();
            for u in &users {
                let p = PeerInfo::from(u);
                infos.extend(user_info(u).map(|i| (p.id(), i)));
                peers.insert(p.id(), p);
            }
            for c in &chats {
                let p = PeerInfo::from(c);
                infos.extend(chat_info(c).map(|i| (p.id(), i)));
                peers.insert(p.id(), p);
            }
            let dates: HashMap<(PeerId, i32), i32> = messages.iter().filter_map(stamp).collect();

            let mut fresh = false;
            let mut next = None;
            let mut keep = Vec::new();
            for d in &dialogs {
                let tl::enums::Dialog::Dialog(d) = d else {
                    continue;
                };
                let id = PeerId::from(&d.peer);
                let Some(peer) = peers.get(&id) else { continue };
                if let (Some(date), Some(auth)) = (dates.get(&(id, d.top_message)), peer.auth()) {
                    next = Some((*date, d.top_message, PeerRef { id, auth }));
                }
                if !seen.insert(id) {
                    continue;
                }
                fresh = true;
                keep.push(peer.clone());
                found.extend(infos.remove(&id));
            }
            self.session
                .cache_peers(keep)
                .await
                .map_err(|e| ApiError::Rejected(e.to_string()))?;
            let Some((date, id, peer)) = next.filter(|_| fresh && !last) else {
                break;
            };
            request.exclude_pinned = true;
            request.offset_date = date;
            request.offset_id = id;
            request.offset_peer = InputPeer::from(peer);
        }
        Ok(found)
    }

    async fn peer(&self, chat: i64) -> ApiResult<PeerRef> {
        let id = PeerId::from_bot_api_dialog_id(chat).ok_or(ApiError::Gone)?;
        let known = async || {
            self.session
                .peer_ref(id)
                .await
                .map_err(|e| ApiError::Rejected(e.to_string()))
        };
        if let Some(p) = known().await? {
            return Ok(p);
        }
        // Recién entrado, puede que aún no se haya leído la lista.
        let _alone = self.peers.lock().await;
        if self.session.is_empty() {
            self.dialogs().await?;
        }
        known().await?.ok_or(ApiError::Gone)
    }

    async fn messages(&self, chat: i64, msgs: &[i64]) -> ApiResult<(PeerRef, Batch)> {
        let peer = self.peer(chat).await?;
        let id: Vec<_> = msgs
            .iter()
            .filter_map(|&m| i32::try_from(m).ok())
            .map(|id| tl::types::InputMessageId { id }.into())
            .collect();
        let answer = if crate::api::is_channel(chat) {
            let channel = peer.into();
            self.call(&tl::functions::channels::GetMessages { channel, id })
                .await?
        } else {
            self.call(&tl::functions::messages::GetMessages { id })
                .await?
        };
        Ok((peer, batch(answer)))
    }

    async fn message(&self, chat: i64, msg: i64) -> ApiResult<tl::types::Message> {
        let (peer, found) = self.messages(chat, &[msg]).await?;
        if found.protected.contains(&peer.id) {
            return Err(protected());
        }
        match found.messages.into_iter().next() {
            Some(tl::enums::Message::Message(m)) if m.noforwards => Err(protected()),
            Some(tl::enums::Message::Message(m)) => Ok(m),
            _ => Err(ApiError::Gone),
        }
    }

    async fn finish(&self, user: &tl::enums::User) -> ApiResult<String> {
        let name = user_name(user);
        let me = match PeerInfo::from(user) {
            PeerInfo::User { id, auth, bot, .. } => PeerInfo::User {
                id,
                auth,
                bot,
                is_self: Some(true),
            },
            other => other,
        };
        let saved = match self.session.cache_peer(me).await {
            Ok(()) => self.session.signed_in(&name),
            e => e,
        };
        saved.map_err(|e| ApiError::Rejected(e.to_string()))?;
        Ok(name)
    }
}

fn protected() -> ApiError {
    ApiError::Rejected("Quien lleva el chat no permite guardar sus archivos.".into())
}

fn user_name(user: &tl::enums::User) -> String {
    let tl::enums::User::User(u) = user else {
        return "Sin nombre".into();
    };
    let parts = [&u.first_name, &u.last_name];
    let name: Vec<&str> = parts.into_iter().flatten().map(|s| s.trim()).collect();
    let name = name.join(" ").trim().to_owned();
    match (&u.username, name.is_empty()) {
        (Some(n), true) => format!("@{n}"),
        (None, true) => "Sin nombre".into(),
        _ => name,
    }
}

fn user_info(user: &tl::enums::User) -> Option<ChatInfo> {
    let tl::enums::User::User(u) = user else {
        return None;
    };
    (!u.deleted).then(|| ChatInfo {
        id: PeerInfo::from(u).id().bot_api_dialog_id_unchecked(),
        title: if u.is_self {
            "Mensajes guardados".into()
        } else {
            user_name(user)
        },
        kind: ChatKind::Private,
    })
}

fn chat_info(chat: &tl::enums::Chat) -> Option<ChatInfo> {
    let (title, kind) = match chat {
        tl::enums::Chat::Chat(c) if !c.left && !c.deactivated => (&c.title, ChatKind::Group),
        tl::enums::Chat::Channel(c) if !c.left => (
            &c.title,
            if c.broadcast {
                ChatKind::Channel
            } else {
                ChatKind::Group
            },
        ),
        _ => return None,
    };
    Some(ChatInfo {
        id: PeerInfo::from(chat).id().bot_api_dialog_id_unchecked(),
        title: title.clone(),
        kind,
    })
}

fn filter(shelf: Shelf) -> tl::enums::MessagesFilter {
    use tl::enums::MessagesFilter::{
        InputMessagesFilterDocument, InputMessagesFilterMusic, InputMessagesFilterVideo,
    };
    match shelf {
        Shelf::Documents => InputMessagesFilterDocument,
        Shelf::Videos => InputMessagesFilterVideo,
        Shelf::Music => InputMessagesFilterMusic,
    }
}

fn search(
    peer: InputPeer,
    words: &str,
    filter: tl::enums::MessagesFilter,
    offset_id: i32,
    limit: i32,
) -> tl::functions::messages::Search {
    tl::functions::messages::Search {
        peer,
        q: words.to_owned(),
        from_id: None,
        saved_peer_id: None,
        saved_reaction: None,
        top_msg_id: None,
        filter,
        min_date: 0,
        max_date: 0,
        offset_id,
        add_offset: 0,
        limit,
        max_id: 0,
        min_id: 0,
        hash: 0,
    }
}

fn stamp(m: &tl::enums::Message) -> Option<((PeerId, i32), i32)> {
    match m {
        tl::enums::Message::Message(m) => Some(((PeerId::from(&m.peer_id), m.id), m.date)),
        tl::enums::Message::Service(m) => Some(((PeerId::from(&m.peer_id), m.id), m.date)),
        tl::enums::Message::Empty(_) => None,
    }
}

struct Batch {
    messages: Vec<tl::enums::Message>,
    /// Cuántos hay en total, y si estos son todos.
    total: usize,
    whole: bool,
    /// Chats que no dejan guardar su contenido.
    protected: Vec<PeerId>,
}

fn batch(answer: tl::enums::messages::Messages) -> Batch {
    use tl::enums::messages::Messages;
    let (messages, total, whole, chats) = match answer {
        Messages::Messages(m) => {
            let n = m.messages.len();
            (m.messages, n, true, m.chats)
        }
        Messages::Slice(m) => (m.messages, m.count as usize, false, m.chats),
        Messages::ChannelMessages(m) => (m.messages, m.count as usize, false, m.chats),
        Messages::NotModified(_) => (Vec::new(), 0, true, Vec::new()),
    };
    let closed = |c: &&tl::enums::Chat| match c {
        tl::enums::Chat::Chat(c) => c.noforwards,
        tl::enums::Chat::Channel(c) => c.noforwards,
        _ => false,
    };
    let protected = chats.iter().filter(closed);
    Batch {
        messages,
        total,
        whole,
        protected: protected.map(|c| PeerInfo::from(c).id()).collect(),
    }
}

fn page(b: Batch) -> Page {
    let oldest = b.messages.iter().map(|m| i64::from(m.id())).min();
    Page {
        // Una página corta no es la última: solo lo es la vacía.
        next: oldest.filter(|&id| !b.whole && id > 1),
        total: b.total as u64,
        messages: b.messages.into_iter().map(convert).collect(),
    }
}

/// Los avisos del chat y los mensajes borrados quedan en blanco: no se indexan,
/// pero cuentan para saber hasta dónde se ha leído.
fn convert(m: tl::enums::Message) -> Message {
    let blank = |id: i32, date: i32| Message {
        id: id.into(),
        date: date.into(),
        album: None,
        text: String::new(),
        file: None,
        links: Vec::new(),
        picture: None,
    };
    match m {
        tl::enums::Message::Empty(m) => blank(m.id, 0),
        tl::enums::Message::Service(m) => blank(m.id, m.date),
        tl::enums::Message::Message(m) => {
            let file = m.media.as_ref().and_then(|media| file_of(media, &m));
            // La miniatura de una pegatina o de un GIF no es la imagen de nada.
            let shown = m
                .media
                .as_ref()
                .filter(|m| file.is_some() || document(m).is_none());
            Message {
                album: m.grouped_id,
                file,
                links: links(&m),
                picture: shown.and_then(picture).map(|p| p.kind),
                text: m.message,
                ..blank(m.id, m.date)
            }
        }
    }
}

/// Dónde está la imagen de un mensaje.
struct Shot {
    kind: Picture,
    location: tl::enums::InputFileLocation,
    dc: i32,
}

fn picture(media: &MessageMedia) -> Option<Shot> {
    let of_photo = |photo: &tl::enums::Photo, kind| {
        let tl::enums::Photo::Photo(p) = photo else {
            return None;
        };
        let location = tl::types::InputPhotoFileLocation {
            id: p.id,
            access_hash: p.access_hash,
            file_reference: p.file_reference.clone(),
            thumb_size: fitting(&p.sizes)?,
        };
        Some(Shot {
            kind,
            location: location.into(),
            dc: p.dc_id,
        })
    };
    match media {
        MessageMedia::Photo(m) => of_photo(m.photo.as_ref()?, Picture::Photo),
        MessageMedia::WebPage(m) => match &m.webpage {
            tl::enums::WebPage::Page(p) => of_photo(p.photo.as_ref()?, Picture::Preview),
            _ => None,
        },
        _ => {
            let d = document(media)?;
            let location = tl::types::InputDocumentFileLocation {
                id: d.id,
                access_hash: d.access_hash,
                file_reference: d.file_reference.clone(),
                thumb_size: fitting(d.thumbs.as_deref()?)?,
            };
            Some(Shot {
                kind: Picture::Preview,
                location: location.into(),
                dc: d.dc_id,
            })
        }
    }
}

/// Dónde está el contenido de un mensaje, y cuánto ocupa.
fn whole(media: &MessageMedia) -> Option<(tl::enums::InputFileLocation, i32, u64)> {
    if let MessageMedia::Photo(m) = media {
        let tl::enums::Photo::Photo(p) = m.photo.as_ref()? else {
            return None;
        };
        let (thumb_size, size) = largest(&p.sizes)?;
        let location = tl::types::InputPhotoFileLocation {
            id: p.id,
            access_hash: p.access_hash,
            file_reference: p.file_reference.clone(),
            thumb_size,
        };
        return Some((location.into(), p.dc_id, size));
    }
    let d = document(media)?;
    let location = tl::types::InputDocumentFileLocation {
        id: d.id,
        access_hash: d.access_hash,
        file_reference: d.file_reference.clone(),
        thumb_size: String::new(),
    };
    Some((location.into(), d.dc_id, d.size.max(0) as u64))
}

/// El menor tamaño que llena la ficha o, si ninguno llega, el mayor.
fn fitting(sizes: &[tl::enums::PhotoSize]) -> Option<String> {
    use tl::enums::PhotoSize as P;
    let real = sizes.iter().filter_map(|s| match s {
        P::Size(s) => Some((s.h, &s.r#type)),
        P::Progressive(s) => Some((s.h, &s.r#type)),
        _ => None,
    });
    let best = real.min_by_key(|(h, _)| if *h >= 400 { (0, *h) } else { (1, -h) });
    best.map(|(_, kind)| kind.clone())
}

fn document(media: &MessageMedia) -> Option<&tl::types::Document> {
    match media {
        MessageMedia::Document(m) => match m.document.as_ref()? {
            tl::enums::Document::Document(d) => Some(d),
            tl::enums::Document::Empty(_) => None,
        },
        _ => None,
    }
}

/// El archivo de un mensaje. Las fotos y muchos vídeos no tienen nombre: se les pone el
/// de su pie, que es lo que se buscaría.
fn file_of(media: &MessageMedia, m: &tl::types::Message) -> Option<FileInfo> {
    let titled = |what: &str, ext: &str| {
        let first = m.message.lines().map(str::trim).find(|l| !l.is_empty());
        let caption = first.filter(|l| l.contains(char::is_alphanumeric));
        let short = caption.map(|l| l.chars().take(80).collect::<String>());
        let short = short.unwrap_or_else(|| format!("{what} {}", m.id));
        format!("{}.{ext}", short.trim_end_matches(['.', ' ']))
    };
    if let MessageMedia::Photo(p) = media {
        let tl::enums::Photo::Photo(p) = p.photo.as_ref()? else {
            return None;
        };
        return Some(FileInfo {
            name: titled("Foto", "jpg"),
            size: largest(&p.sizes)?.1,
        });
    }
    let d = document(media)?;
    file_info(d).or_else(|| {
        let ext = match d.mime_type.as_str() {
            "video/mp4" => "mp4",
            "video/quicktime" => "mov",
            "video/webm" => "webm",
            "video/x-matroska" => "mkv",
            _ => return None,
        };
        use tl::enums::DocumentAttribute as A;
        // Los redondos son mensajes hablados, y los que no suenan, GIF.
        let film = |a: &A| matches!(a, A::Video(v) if !v.round_message);
        let gif = |a: &A| matches!(a, A::Animated | A::Sticker(_) | A::CustomEmoji(_));
        (d.attributes.iter().any(film) && !d.attributes.iter().any(gif)).then(|| FileInfo {
            name: titled("Vídeo", ext),
            size: d.size.max(0) as u64,
        })
    })
}

/// El mayor tamaño de una foto y lo que ocupa.
fn largest(sizes: &[tl::enums::PhotoSize]) -> Option<(String, u64)> {
    use tl::enums::PhotoSize as P;
    let real = sizes.iter().filter_map(|s| match s {
        P::Size(s) => Some((s.w * s.h, &s.r#type, s.size)),
        P::Progressive(s) => Some((s.w * s.h, &s.r#type, s.sizes.iter().copied().max()?)),
        _ => None,
    });
    let best = real.max_by_key(|(area, ..)| *area);
    best.map(|(_, kind, size)| (kind.clone(), size.max(0) as u64))
}

/// Sin nombre no es un archivo para nadie: notas de voz, GIF y pegatinas.
fn file_info(d: &tl::types::Document) -> Option<FileInfo> {
    use tl::enums::DocumentAttribute as A;
    let mut name = None;
    for a in &d.attributes {
        match a {
            A::Filename(f) => name = Some(f.file_name.trim().to_owned()),
            A::Sticker(_) | A::CustomEmoji(_) | A::Animated => return None,
            _ => {}
        }
    }
    Some(FileInfo {
        name: name.filter(|n| !n.is_empty())?,
        size: d.size.max(0) as u64,
    })
}

/// Enlaces que no se ven en el texto: palabras enlazadas y botones.
fn links(m: &tl::types::Message) -> Vec<Link> {
    let mut found = Vec::new();
    let mut units = None;
    for e in m.entities.iter().flatten() {
        if let tl::enums::MessageEntity::TextUrl(e) = e {
            // Telegram cuenta en unidades de UTF-16.
            let units = units.get_or_insert_with(|| m.message.encode_utf16().collect::<Vec<_>>());
            let from = e.offset.max(0) as usize;
            let to = from.saturating_add(e.length.max(0) as usize);
            found.push(Link {
                label: units
                    .get(from..to)
                    .map(String::from_utf16_lossy)
                    .unwrap_or_default(),
                url: e.url.clone(),
            });
        }
    }
    if let Some(tl::enums::ReplyMarkup::ReplyInlineMarkup(k)) = &m.reply_markup {
        for tl::enums::KeyboardInlineButtonRow::Row(row) in &k.rows {
            for tl::enums::KeyboardInlineButton::Button(b) in &row.buttons {
                if let tl::enums::InlineButtonType::Url(u) = &b.r#type {
                    found.push(Link {
                        label: b.text.clone(),
                        url: u.url.clone(),
                    });
                }
            }
        }
    }
    found
}

fn news(u: tl::enums::Update) -> Option<Update> {
    use tl::enums::Update as U;
    let m = match u {
        U::NewMessage(u) => u.message,
        U::NewChannelMessage(u) => u.message,
        U::EditMessage(u) => u.message,
        U::EditChannelMessage(u) => u.message,
        U::DeleteMessages(u) => {
            return Some(Update::Deleted {
                chat: None,
                ids: u.messages.into_iter().map(i64::from).collect(),
            });
        }
        U::DeleteChannelMessages(u) => {
            return Some(Update::Deleted {
                chat: Some(PeerId::channel(u.channel_id)?.bot_api_dialog_id()?),
                ids: u.messages.into_iter().map(i64::from).collect(),
            });
        }
        _ => return None,
    };
    let ((peer, _), _) = stamp(&m)?;
    Some(Update::Message {
        chat: peer.bot_api_dialog_id()?,
        message: convert(m),
    })
}

impl Real {
    /// No toca la red ni el llavero hasta que haga falta.
    pub fn new(dir: &Path) -> Self {
        Self::with_vault(Vault::new(dir, true))
    }

    fn with_vault(vault: Vault) -> Self {
        Self {
            keys: AsyncMutex::default(),
            vault: Arc::new(vault),
            conn: AsyncMutex::default(),
        }
    }

    /// Trabajo con el disco y el llavero, que puede hacer esperar.
    async fn stored<R: Send + 'static>(
        &self,
        work: impl FnOnce(Arc<Vault>) -> Result<R, String> + Send + 'static,
    ) -> ApiResult<R> {
        let vault = self.vault.clone();
        tokio::task::spawn_blocking(move || work(vault))
            .await
            .map_err(|e| ApiError::Rejected(e.to_string()))?
            .map_err(ApiError::Rejected)
    }

    async fn keys(&self) -> ApiResult<Credentials> {
        let mut slot = self.keys.lock().await;
        if slot.is_none() {
            let read = |v: Arc<Vault>| {
                v.keys()
                    .map_err(|e| format!("No se pudieron leer el api_id y el api_hash: {e}."))
            };
            *slot = self.stored(read).await?;
        }
        slot.clone().ok_or(ApiError::NoKeys)
    }

    async fn conn(&self) -> ApiResult<Arc<Conn>> {
        let keys = self.keys().await?;
        let mut slot = self.conn.lock().await;
        if let Some(c) = &*slot {
            return Ok(c.clone());
        }
        let open =
            |v| Session::open(v).map_err(|e| format!("No se pudo recuperar la sesión: {e}."));
        let session = self.stored(open).await?;
        Ok(slot.insert(Arc::new(Conn::open(keys.id, session))).clone())
    }

    /// Para entrar vale una sesión nueva aunque la guardada no se pueda abrir.
    async fn conn_to_enter(&self) -> ApiResult<Arc<Conn>> {
        // Si lo que falla son las claves, la sesión no tiene la culpa.
        self.keys().await?;
        match self.conn().await {
            Err(ApiError::Rejected(_)) => {
                self.forget().await?;
                self.conn().await
            }
            other => other,
        }
    }

    async fn forget(&self) -> ApiResult<()> {
        let old = self.conn.lock().await.take();
        if let Some(c) = old {
            c.pool.quit();
        }
        self.vault
            .clear()
            .map_err(|e| ApiError::Rejected(format!("no se pudo borrar la sesión: {e}")))
    }
}

impl Telegram for Real {
    type Download = RealDownload;

    async fn set_keys(&self, id: &str, hash: &str) -> ApiResult<()> {
        let new = Credentials::parse(id, hash)?;
        let old = self.keys().await.ok();
        if old.as_ref() == Some(&new) {
            return Ok(());
        }
        let keep = new.clone();
        let save = move |v: Arc<Vault>| {
            v.set_keys(&keep)
                .map_err(|e| format!("No se pudieron guardar: {e}."))
        };
        self.stored(save).await?;
        *self.keys.lock().await = Some(new);
        // La sesión se abrió con las de antes.
        if old.is_some() {
            self.forget().await?;
        }
        Ok(())
    }

    /// Sin preguntar a Telegram: así se puede buscar sin conexión. Si la sesión
    /// ya no valiera, lo dirá la primera petición.
    async fn account(&self) -> ApiResult<Option<String>> {
        Ok(self.conn().await?.session.name())
    }

    async fn request_code(&self, phone: &str) -> ApiResult<()> {
        use tl::enums::auth::{SentCode, SentCodeType};
        let conn = self.conn_to_enter().await?;
        let keys = self.keys().await?;
        let phone: String = phone
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '+')
            .collect();
        let request = tl::functions::auth::SendCode {
            phone_number: phone.clone(),
            api_id: keys.id,
            api_hash: keys.hash,
            settings: tl::types::CodeSettings {
                allow_flashcall: false,
                current_number: false,
                allow_app_hash: false,
                allow_missed_call: false,
                allow_firebase: false,
                unknown_number: false,
                logout_tokens: None,
                token: None,
                app_sandbox: None,
            }
            .into(),
        };
        let home = conn.home()?;
        let sent = match conn.raw(home, &request).await {
            // La cuenta está en otro centro de datos.
            Err(InvocationError::Rpc(e)) if e.code == 303 && e.value.is_some() => {
                conn.pool.disconnect_from_dc(home);
                let new = e.value.unwrap_or_default() as i32;
                conn.session
                    .set_home_dc_id(new)
                    .await
                    .map_err(|e| ApiError::Rejected(e.to_string()))?;
                conn.raw(new, &request).await
            }
            other => other,
        };
        let sent = match sent.map_err(translate)? {
            SentCode::Code(c) => c,
            SentCode::Success(_) | SentCode::PaymentRequired(_) => {
                return Err(ApiError::Rejected(
                    "Telegram no envía el código a esta aplicación. Entra primero en Telegram \
                     con ese número en otro dispositivo y vuelve a probar."
                        .into(),
                ));
            }
        };
        if let SentCodeType::SetUpEmailRequired(_) = sent.r#type {
            return Err(ApiError::Rejected(
                "Telegram pide antes un correo para esta cuenta. Ponlo desde la aplicación \
                 oficial y vuelve a probar."
                    .into(),
            ));
        }
        *lock(&conn.asked) = Some(Asked {
            phone,
            hash: sent.phone_code_hash,
            by_email: matches!(sent.r#type, SentCodeType::EmailCode(_)),
        });
        Ok(())
    }

    async fn sign_in(&self, code: &str) -> ApiResult<SignIn> {
        let conn = self.conn().await?;
        let asked = lock(&conn.asked).clone();
        let asked = asked.ok_or_else(|| ApiError::Rejected("Pide antes un código.".into()))?;
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        let email = asked.by_email.then(|| {
            tl::enums::EmailVerification::Code(tl::types::EmailVerificationCode {
                code: code.clone(),
            })
        });
        let request = tl::functions::auth::SignIn {
            phone_number: asked.phone,
            phone_code_hash: asked.hash,
            phone_code: email.is_none().then_some(code),
            email_verification: email,
        };
        match conn.raw(conn.home()?, &request).await {
            Ok(tl::enums::auth::Authorization::Authorization(a)) => {
                conn.finish(&a.user).await.map(SignIn::Done)
            }
            Ok(tl::enums::auth::Authorization::SignUpRequired(_)) => Err(ApiError::Rejected(
                "Ese número no tiene cuenta de Telegram.".into(),
            )),
            Err(e) if e.is("SESSION_PASSWORD_NEEDED") => {
                let tl::enums::account::Password::Password(p) =
                    conn.call(&tl::functions::account::GetPassword {}).await?;
                Ok(SignIn::PasswordNeeded {
                    hint: p.hint.unwrap_or_default(),
                })
            }
            Err(e) => Err(translate(e)),
        }
    }

    async fn check_password(&self, password: &str) -> ApiResult<String> {
        let conn = self.conn().await?;
        // Cada intento necesita sus propios parámetros.
        let tl::enums::account::Password::Password(p) =
            conn.call(&tl::functions::account::GetPassword {}).await?;
        if p.current_algo.is_none() || p.srp_b.is_none() || p.srp_id.is_none() {
            return Err(ApiError::Rejected(
                "La cuenta ya no pide contraseña. Pide otro código.".into(),
            ));
        }
        let token = grammers_client::client::PasswordToken::new(p);
        match conn.client.check_password(token, password).await {
            Ok(user) => conn.finish(&user.raw).await,
            Err(SignInError::InvalidPassword(_)) => {
                Err(ApiError::Rejected("La contraseña no es correcta.".into()))
            }
            Err(SignInError::Other(e)) => Err(translate(e)),
            Err(e) => Err(ApiError::Rejected(e.to_string())),
        }
    }

    /// En este equipo se olvida siempre, aunque Telegram no conteste.
    async fn sign_out(&self) -> ApiResult<()> {
        let told = match self.conn().await {
            Ok(c) => c.call(&tl::functions::auth::LogOut {}).await.map(drop),
            Err(e) => Err(e),
        };
        self.forget().await?;
        match told {
            Err(ApiError::Expired) => Ok(()),
            other => other,
        }
    }

    async fn chats(&self) -> ApiResult<Vec<ChatInfo>> {
        self.conn().await?.dialogs().await
    }

    async fn counts(&self, chat: i64) -> ApiResult<Counts> {
        use tl::enums::MessagesFilter::InputMessagesFilterPhotos as Photos;
        let conn = self.conn().await?;
        let shelves = [Shelf::Documents, Shelf::Videos, Shelf::Music];
        let mut filters = shelves.map(filter).to_vec();
        filters.push(Photos);
        let answer = conn
            .call(&tl::functions::messages::GetSearchCounters {
                peer: conn.peer(chat).await?.into(),
                saved_peer_id: None,
                top_msg_id: None,
                filters,
            })
            .await?;
        let of = |f: &tl::enums::MessagesFilter| {
            let mut all = answer.iter().map(|c| {
                let tl::enums::messages::SearchCounter::Counter(c) = c;
                c
            });
            let one = all.find(|c| c.filter == *f);
            one.map_or(0, |c| u64::try_from(c.count).unwrap_or(0))
        };
        Ok(Counts {
            documents: of(&filter(Shelf::Documents)),
            videos: of(&filter(Shelf::Videos)),
            music: of(&filter(Shelf::Music)),
            photos: of(&Photos),
        })
    }

    async fn find(&self, chat: Option<i64>, words: &str, shelf: Shelf) -> ApiResult<Matches> {
        let conn = self.conn().await?;
        let answer = match chat {
            Some(chat) => {
                let peer = conn.peer(chat).await?.into();
                conn.call(&search(peer, words, filter(shelf), 0, FOUND))
                    .await?
            }
            None => {
                conn.call(&tl::functions::messages::SearchGlobal {
                    broadcasts_only: false,
                    groups_only: false,
                    users_only: false,
                    folder_id: None,
                    community: None,
                    q: words.to_owned(),
                    filter: filter(shelf),
                    min_date: 0,
                    max_date: 0,
                    offset_rate: 0,
                    offset_peer: InputPeer::Empty,
                    offset_id: 0,
                    limit: FOUND,
                })
                .await?
            }
        };
        let found = batch(answer);
        let more = !found.whole && found.total > found.messages.len();
        let place = |m: &tl::enums::Message| stamp(m).map(|((peer, _), _)| peer);
        let files = found.messages.into_iter().filter_map(|m| {
            let chat = place(&m)?.bot_api_dialog_id()?;
            Some((chat, convert(m))).filter(|(_, m)| m.file.is_some())
        });
        Ok(Matches {
            files: files.collect(),
            more,
        })
    }

    async fn history(
        &self,
        chat: i64,
        kind: History,
        before: Option<i64>,
        limit: usize,
    ) -> ApiResult<Page> {
        let conn = self.conn().await?;
        let peer = InputPeer::from(conn.peer(chat).await?);
        let offset_id = before.map_or(0, |b| i32::try_from(b).unwrap_or(i32::MAX));
        // Antes del primer mensaje no hay nada, y para Telegram el 0 es «el último».
        if before.is_some_and(|b| b <= 1) {
            return Ok(Page::default());
        }
        let limit = limit.min(100) as i32;
        let answer = match kind {
            History::All => {
                conn.call(&tl::functions::messages::GetHistory {
                    peer,
                    offset_id,
                    offset_date: 0,
                    add_offset: 0,
                    limit,
                    max_id: 0,
                    min_id: 0,
                    hash: 0,
                })
                .await?
            }
            History::Files => {
                conn.call(&search(
                    peer,
                    "",
                    filter(Shelf::Documents),
                    offset_id,
                    limit,
                ))
                .await?
            }
        };
        Ok(page(batch(answer)))
    }

    async fn messages(&self, chat: i64, ids: &[i64]) -> ApiResult<Vec<Message>> {
        let (_, found) = self.conn().await?.messages(chat, ids).await?;
        let there = found.messages.into_iter();
        let there = there.filter(|m| !matches!(m, tl::enums::Message::Empty(_)));
        Ok(there.map(convert).collect())
    }

    async fn pictures(&self, chat: i64, msgs: &[i64]) -> ApiResult<Vec<(i64, Vec<u8>)>> {
        let conn = self.conn().await?;
        let (_, found) = conn.messages(chat, msgs).await?;
        let mut coming = Vec::new();
        for m in found.messages {
            let tl::enums::Message::Message(m) = m else {
                continue;
            };
            if let Some(shot) = m.media.as_ref().and_then(picture) {
                let get = RealDownload::part(conn.clone(), shot.dc, shot.location, 0);
                coming.push((i64::from(m.id), tokio::spawn(get)));
            }
        }
        let mut out = Vec::new();
        for (id, get) in coming {
            match get.await {
                Ok(Ok(bytes)) => out.push((id, bytes)),
                // Una que falle no estropea las demás; esperar sí vale para todas.
                Ok(Err(e @ (ApiError::Flood(_) | ApiError::Network(_) | ApiError::Expired))) => {
                    return Err(e);
                }
                Ok(Err(_)) | Err(_) => {}
            }
        }
        Ok(out)
    }

    async fn next_update(&self) -> ApiResult<Update> {
        let conn = self.conn().await?;
        let mut news_ = conn.news.lock().await;
        if let News::Waiting(_) = *news_ {
            let News::Waiting(updates) = std::mem::replace(&mut *news_, News::Closed) else {
                unreachable!()
            };
            let quiet = UpdatesConfiguration { catch_up: false };
            let stream = conn.client.stream_updates(updates, quiet).await;
            let stream = stream.map_err(|e| ApiError::Rejected(e.to_string()))?;
            *news_ = News::Flowing(Box::new(stream));
        }
        let News::Flowing(stream) = &mut *news_ else {
            return Err(ApiError::Rejected("no se reciben novedades".into()));
        };
        let end = loop {
            let got = tokio::select! {
                () = conn.expired.notified() => break ApiError::Expired,
                got = stream.next_raw() => got,
            };
            match got {
                Ok((update, ..)) => {
                    if let Some(u) = news(update) {
                        return Ok(u);
                    }
                }
                Err(e) => break translate(e),
            }
        };
        drop(news_);
        if end == ApiError::Expired
            && let Err(e) = self.forget().await
        {
            eprintln!("{e}");
        }
        Err(end)
    }

    async fn download(&self, chat: i64, msg: i64, offset: u64) -> ApiResult<RealDownload> {
        let conn = self.conn().await?;
        let m = conn.message(chat, msg).await?;
        let media = m.media.as_ref().ok_or(ApiError::Gone)?;
        let (location, dc, size) = whole(media).ok_or(ApiError::Gone)?;
        Ok(RealDownload {
            conn: conn.clone(),
            location,
            dc,
            size,
            at: offset,
            coming: VecDeque::new(),
            ahead: WINDOW,
        })
    }
}

pub struct RealDownload {
    conn: Arc<Conn>,
    location: tl::enums::InputFileLocation,
    dc: i32,
    size: u64,
    /// El siguiente trozo que pedir.
    at: u64,
    /// Pedidos y aún sin entregar, en orden.
    coming: VecDeque<JoinHandle<ApiResult<Vec<u8>>>>,
    /// Cuántos se piden a la vez.
    ahead: usize,
}

impl RealDownload {
    fn ask(&self, offset: u64) -> JoinHandle<ApiResult<Vec<u8>>> {
        tokio::spawn(Self::part(
            self.conn.clone(),
            self.dc,
            self.location.clone(),
            offset,
        ))
    }

    async fn part(
        conn: Arc<Conn>,
        dc: i32,
        location: tl::enums::InputFileLocation,
        offset: u64,
    ) -> ApiResult<Vec<u8>> {
        let request = tl::functions::upload::GetFile {
            precise: false,
            cdn_supported: false,
            location,
            offset: offset as i64,
            limit: CHUNK as i32,
        };
        match conn.call_in(dc, &request).await? {
            tl::enums::upload::File::File(f) => Ok(f.bytes),
            tl::enums::upload::File::CdnRedirect(_) => Err(ApiError::Rejected(
                "Telegram lo sirve desde otra red que no se admite.".into(),
            )),
        }
    }
}

impl Chunks for RealDownload {
    async fn next(&mut self) -> ApiResult<Option<Vec<u8>>> {
        while self.coming.len() < self.ahead && self.at < self.size {
            self.coming.push_back(self.ask(self.at));
            self.at += CHUNK;
        }
        self.ahead = (self.ahead + 1).min(WINDOW);
        let Some(first) = self.coming.front_mut() else {
            return Ok(None);
        };
        let got = first.await.map_err(|e| ApiError::Network(e.to_string()))?;
        self.coming.pop_front();
        Ok(Some(got?).filter(|b| !b.is_empty()))
    }

    fn seek(&mut self, offset: u64) {
        for c in self.coming.drain(..) {
            c.abort();
        }
        self.at = offset;
        self.ahead = 1;
    }
}

impl Drop for RealDownload {
    fn drop(&mut self) {
        for c in &self.coming {
            c.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(id: i32, message: &str) -> tl::types::Message {
        let tl::enums::Message::Message(m) = empty_message() else {
            unreachable!()
        };
        tl::types::Message {
            id,
            message: message.into(),
            ..m
        }
    }

    /// Todo a cero: así no hay que nombrar los cuarenta campos del mensaje.
    fn empty_message() -> tl::enums::Message {
        use tl::{Deserializable, Identifiable};
        let mut bytes = tl::types::Message::CONSTRUCTOR_ID.to_le_bytes().to_vec();
        // Marcas, marcas y número; de un canal, con su fecha y el texto vacío.
        for n in [0, 0, 1] {
            bytes.extend(i32::to_le_bytes(n));
        }
        bytes.extend(tl::types::PeerChannel::CONSTRUCTOR_ID.to_le_bytes());
        bytes.extend(i64::to_le_bytes(55));
        bytes.extend(i32::to_le_bytes(1_700_000_000));
        bytes.extend([0; 4]);
        tl::enums::Message::from_bytes(&bytes).unwrap()
    }

    fn with_file(id: i32, attributes: Vec<tl::enums::DocumentAttribute>) -> tl::types::Message {
        let document = tl::types::Document {
            id: 1,
            access_hash: 2,
            file_reference: vec![3],
            date: 0,
            mime_type: String::new(),
            size: 9_000,
            thumbs: None,
            video_thumbs: None,
            dc_id: 4,
            attributes,
        };
        let media = tl::types::MessageMediaDocument {
            nopremium: false,
            spoiler: false,
            video: false,
            round: false,
            voice: false,
            document: Some(document.into()),
            alt_documents: None,
            video_cover: None,
            video_timestamp: None,
            ttl_seconds: None,
        };
        tl::types::Message {
            media: Some(media.into()),
            ..text(id, "")
        }
    }

    fn named(name: &str) -> tl::enums::DocumentAttribute {
        tl::types::DocumentAttributeFilename {
            file_name: name.into(),
        }
        .into()
    }

    #[test]
    fn mensajes() {
        let m = convert(with_file(8, vec![named("Blacksad 02.cbr")]).into());
        assert_eq!((m.id, m.date), (8, 1_700_000_000));
        let f = m.file.unwrap();
        assert_eq!((f.name.as_str(), f.size), ("Blacksad 02.cbr", 9_000));
        // Una nota de voz no tiene nombre y un GIF no es un archivo.
        assert_eq!(convert(with_file(8, vec![]).into()).file, None);
        let gif = vec![named("gif.mp4"), tl::enums::DocumentAttribute::Animated];
        assert_eq!(convert(with_file(8, gif).into()).file, None);
    }

    #[test]
    fn enlaces_tras_un_emoji() {
        let mut m = text(1, "📚 Bajar aquí");
        // El emoji ocupa dos unidades.
        let link = tl::types::MessageEntityTextUrl {
            offset: 9,
            length: 4,
            url: "https://example.org/a".into(),
        };
        m.entities = Some(vec![link.into()]);
        let l = &convert(m.clone().into()).links[0];
        assert_eq!(
            (l.label.as_str(), l.url.as_str()),
            ("aquí", "https://example.org/a")
        );
        // Fuera del texto no se rompe nada.
        if let Some(tl::enums::MessageEntity::TextUrl(e)) = m.entities.as_mut().unwrap().first_mut()
        {
            e.length = 400;
        }
        assert_eq!(convert(m.into()).links[0].label, "");
    }

    #[test]
    fn imagenes() {
        let size = |kind: &str, h| {
            let size = tl::types::PhotoSize {
                r#type: kind.into(),
                w: h * 2 / 3,
                h,
                size: 1,
            };
            tl::enums::PhotoSize::from(size)
        };
        let all = [
            size("s", 90),
            size("m", 320),
            size("x", 800),
            size("y", 1280),
        ];
        assert_eq!(fitting(&all).as_deref(), Some("x"));
        assert_eq!(fitting(&all[..2]).as_deref(), Some("m"));
        assert_eq!(fitting(&[]), None);
        let photo = tl::types::Photo {
            has_stickers: false,
            id: 1,
            access_hash: 2,
            file_reference: vec![3],
            date: 0,
            sizes: all.to_vec(),
            video_sizes: None,
            dc_id: 2,
        };
        let media = tl::types::MessageMediaPhoto {
            spoiler: false,
            live_photo: false,
            photo: Some(photo.into()),
            ttl_seconds: None,
            video: None,
        };
        let m = tl::types::Message {
            media: Some(media.into()),
            ..text(4, "Blacksad")
        };
        let m = convert(m.into());
        assert_eq!(m.picture, Some(Picture::Photo));
        let file = m.file.unwrap();
        assert_eq!((file.name.as_str(), file.size), ("Blacksad.jpg", 1));
        assert_eq!(convert(text(4, "Blacksad").into()).picture, None);
    }

    #[test]
    fn paginas() {
        let some = |ids: &[i32], whole| Batch {
            messages: ids.iter().map(|&i| text(i, "a").into()).collect(),
            total: 40,
            whole,
            protected: Vec::new(),
        };
        assert_eq!(page(some(&[9, 7, 5], false)).next, Some(5));
        assert_eq!(page(some(&[9, 7, 5], true)).next, None);
        assert_eq!(page(some(&[2, 1], false)).next, None);
        assert_eq!(page(some(&[], false)).next, None);
    }

    #[test]
    fn novedades() {
        let new = tl::types::UpdateNewChannelMessage {
            message: text(6, "hola").into(),
            pts: 1,
            pts_count: 1,
        };
        let Some(Update::Message { chat, message }) = news(new.into()) else {
            panic!("no es un mensaje")
        };
        assert_eq!((chat, message.id), (-1_000_000_000_055, 6));
        assert!(crate::api::is_channel(chat));
        let gone = tl::types::UpdateDeleteMessages {
            messages: vec![3],
            pts: 1,
            pts_count: 1,
        };
        let Some(Update::Deleted { chat: None, ids }) = news(gone.into()) else {
            panic!("no es un borrado")
        };
        assert_eq!(ids, [3]);
    }

    #[test]
    fn fallos() {
        let e = |code: i32, message: &str| {
            translate(InvocationError::Rpc(
                tl::types::RpcError {
                    error_code: code,
                    error_message: message.into(),
                }
                .into(),
            ))
        };
        assert_eq!(
            e(420, "FLOOD_WAIT_31"),
            ApiError::Flood(Duration::from_secs(31))
        );
        assert_eq!(e(401, "SESSION_REVOKED"), ApiError::Expired);
        assert_eq!(e(400, "CHANNEL_PRIVATE"), ApiError::Gone);
        assert!(matches!(
            e(400, "FILE_REFERENCE_EXPIRED"),
            ApiError::Network(_)
        ));
        assert!(matches!(e(-503, "Timeout"), ApiError::Network(_)));
        assert!(matches!(
            e(400, "PHONE_CODE_INVALID"),
            ApiError::Rejected(_)
        ));
    }

    /// Las de cada persona se recuerdan; cambiarlas cierra la sesión, y ponerlas por
    /// primera vez no.
    #[tokio::test]
    async fn claves_de_cada_persona() {
        let hash = "0123456789abcdef0123456789abcdef";
        let dir = tempfile::tempdir().unwrap();
        let vault = || Vault::new(dir.path(), false);
        let real = Real::with_vault(vault());
        for (id, hash) in [
            ("", hash),
            ("x1", hash),
            ("-4", hash),
            ("12", "abc"),
            ("12", ""),
        ] {
            let refused = real.set_keys(id, hash).await;
            assert!(matches!(refused, Err(ApiError::Rejected(_))), "{id} {hash}");
        }
        assert_eq!(real.account().await, Err(ApiError::NoKeys));
        assert_eq!(real.request_code("+34").await, Err(ApiError::NoKeys));
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());

        let session = Session::open(Arc::new(vault())).unwrap();
        session.signed_in("Persona").unwrap();
        let pasted = format!(" {}\n", hash.to_uppercase());
        real.set_keys(" 1234567 ", &pasted).await.unwrap();
        assert_eq!(real.account().await, Ok(Some("Persona".into())));
        let sealed = std::fs::read(dir.path().join("telegram.app")).unwrap();
        assert!(!sealed.windows(8).any(|w| w == b"01234567"));

        let again = Real::with_vault(vault());
        assert_eq!(again.account().await, Ok(Some("Persona".into())));
        again.set_keys("1234567", hash).await.unwrap();
        assert_eq!(again.account().await, Ok(Some("Persona".into())));
        again.set_keys("7654321", hash).await.unwrap();
        assert_eq!(again.account().await, Ok(None));
    }

    /// Habla con Telegram sin entrar en ninguna cuenta: comprueba la conexión, el
    /// cifrado y que una respuesta de verdad se entiende.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "usa la red"]
    async fn conecta() {
        let dir = tempfile::tempdir().unwrap();
        let real = Real::with_vault(Vault::new(dir.path(), false));
        assert_eq!(real.account().await, Err(ApiError::NoKeys));
        real.set_keys("1", &"0".repeat(32)).await.unwrap();
        assert_eq!(real.account().await, Ok(None));
        let conn = real.conn().await.unwrap();
        let dc = conn
            .call(&tl::functions::help::GetNearestDc {})
            .await
            .unwrap();
        let tl::enums::NearestDc::Dc(dc) = dc;
        assert!((1..=5).contains(&dc.nearest_dc));
        // Otro centro de datos, y sin sesión: el fallo se reconoce.
        let other = if conn.home().unwrap() == 4 { 2 } else { 4 };
        let config = conn.raw(other, &tl::functions::help::GetConfig {}).await;
        assert!(config.is_ok(), "{config:?}");
        assert_eq!(real.chats().await, Err(ApiError::Expired));
        // No es el teléfono de nadie: Telegram lo rechaza con una explicación.
        let refused = real.request_code("+34").await;
        assert!(matches!(refused, Err(ApiError::Rejected(_))), "{refused:?}");
        eprintln!("{refused:?}");
        assert!(!dir.path().join("telegram.sesion").exists());
    }

    /// La clave en el llavero de este equipo.
    #[test]
    #[ignore = "usa el llavero del sistema"]
    fn llavero() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Session::open(Arc::new(Vault::new(dir.path(), true))).unwrap();
        open().signed_in("Persona").unwrap();
        assert_eq!(open().name().as_deref(), Some("Persona"));
        let first = std::fs::read(dir.path().join("telegram.sesion")).unwrap()[0];
        assert_eq!(first, b'L', "la clave acabó en un archivo");
    }
}
