//! Un Telegram de mentira: chats, retardos, límites, cortes y novedades.
//! Sirve para las pruebas y para usar la aplicación en modo demostración.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use tdl_core::{FileInfo, Kind, Message, Picture};

use crate::api::{
    ApiError, ApiResult, CHUNK, ChatInfo, ChatKind, Chunks, Counts, History, Matches, Page, Shelf,
    SignIn, Telegram, Update, is_channel,
};
use crate::lock;
use crate::real::Credentials;

pub const CODE: &str = "12345";
pub const PASSWORD: &str = "demo";
const NAME: &str = "Cuenta de demostración";

#[derive(Debug, Clone)]
pub struct SimOptions {
    /// Retardo de cada petición.
    pub latency: Duration,
    /// Tiempo por trozo de descarga de 512 KiB.
    pub chunk_time: Duration,
    /// Cada cuántas peticiones falla una; 0, nunca.
    pub fail_every: u64,
    /// Cada cuánto llega un mensaje nuevo; cero, nunca.
    pub news_every: Duration,
    /// Archivo que recuerda la sesión; sin él, se entra directamente.
    pub session: Option<PathBuf>,
    /// Empieza sin `api_id` ni `api_hash`.
    pub keyless: bool,
    /// Los cómics se pueden abrir; si no, su contenido es el de [`content`].
    pub comics: bool,
}

impl SimOptions {
    /// Inmediato y sin fallos, para pruebas.
    pub fn instant() -> Self {
        Self {
            latency: Duration::ZERO,
            chunk_time: Duration::ZERO,
            fail_every: 0,
            news_every: Duration::ZERO,
            session: None,
            keyless: false,
            comics: false,
        }
    }
    /// Parecido a una conexión normal.
    pub fn demo(session: PathBuf) -> Self {
        Self {
            latency: Duration::from_millis(60),
            chunk_time: Duration::from_millis(120),
            fail_every: 40,
            news_every: Duration::from_secs(20),
            session: Some(session),
            keyless: false,
            comics: true,
        }
    }
}

struct Chat {
    info: ChatInfo,
    /// De más antiguo a más nuevo.
    messages: Vec<Message>,
}

pub struct Sim {
    options: SimOptions,
    chats: Mutex<Vec<Chat>>,
    /// Peticiones hechas; las pruebas lo consultan.
    pub calls: AtomicU64,
    pending: Mutex<Vec<Update>>,
    news: AtomicU64,
    expired: AtomicBool,
    keyless: AtomicBool,
}

/// Contenido previsible: cada byte depende del mensaje y de su posición.
pub fn content(msg: i64, offset: u64, len: usize) -> Vec<u8> {
    (offset..offset + len as u64)
        .map(|i| (i / 7 + i / 4096 + msg as u64) as u8)
        .collect()
}

impl Sim {
    pub fn new(options: SimOptions, chats: Vec<(ChatInfo, Vec<Message>)>) -> Self {
        let chats = chats
            .into_iter()
            .map(|(info, messages)| Chat { info, messages })
            .collect();
        Self {
            keyless: AtomicBool::new(options.keyless),
            options,
            chats: Mutex::new(chats),
            calls: AtomicU64::new(0),
            pending: Mutex::default(),
            news: AtomicU64::new(0),
            expired: AtomicBool::new(false),
        }
    }

    pub fn demo(options: SimOptions) -> Self {
        Self::new(options, demo_chats())
    }

    async fn request(&self) -> ApiResult<()> {
        tokio::time::sleep(self.options.latency).await;
        let n = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        match self.options.fail_every {
            0 => Ok(()),
            e if n.is_multiple_of(e * 3) => Err(ApiError::Flood(Duration::from_secs(3))),
            e if n.is_multiple_of(e) => Err(ApiError::Network("conexión interrumpida".into())),
            _ => Ok(()),
        }
    }

    /// Publica un mensaje como si lo enviara otra persona.
    pub fn post(&self, chat: i64, message: Message) {
        let mut chats = lock(&self.chats);
        let Some(c) = chats.iter_mut().find(|c| c.info.id == chat) else {
            return;
        };
        match c.messages.binary_search_by_key(&message.id, |m| m.id) {
            Ok(i) => c.messages[i] = message.clone(),
            Err(i) => c.messages.insert(i, message.clone()),
        }
        lock(&self.pending).push(Update::Message { chat, message });
    }

    pub fn delete(&self, chat: i64, ids: &[i64]) {
        if let Some(c) = lock(&self.chats).iter_mut().find(|c| c.info.id == chat) {
            c.messages.retain(|m| !ids.contains(&m.id));
        }
        lock(&self.pending).push(Update::Deleted {
            chat: is_channel(chat).then_some(chat),
            ids: ids.to_vec(),
        });
    }

    /// Como si se cerrara la sesión desde otro dispositivo.
    pub fn expire(&self) {
        self.expired.store(true, Ordering::Relaxed);
    }

    fn publish_news(&self) {
        let n = self.news.fetch_add(1, Ordering::Relaxed);
        let last = lock(&self.chats)
            .iter()
            .find(|c| c.info.id == DEMO_NEWS)
            .and_then(|c| c.messages.last())
            .map(|m| (m.id, m.date));
        if let Some((id, date)) = last {
            let name = format!("Novedades semanales {:03} [Español].cbr", n + 1);
            self.post(DEMO_NEWS, file(id + 1, date + 60, &name, 6_000_000));
        }
    }
}

pub struct SimDownload {
    msg: i64,
    offset: u64,
    size: u64,
    chunk_time: Duration,
    /// Trozos hasta que se corta la conexión.
    fails_in: Option<u64>,
    /// Si lo que se baja es un cómic que se puede abrir.
    comic: Option<Comic>,
}

/// Un cómic de mentira: un ZIP con tres páginas y relleno hasta el tamaño que dice tener.
struct Comic {
    head: Vec<u8>,
    tail: Vec<u8>,
    size: u64,
}

/// Los que llevan esto en el nombre tienen contraseña, y es esta otra.
const LOCKED: &str = "[Protegido]";
pub const SECRET: &str = "irreductibles";

/// El cifrado clásico de los ZIP.
fn encrypt(plain: &[u8]) -> Vec<u8> {
    let mut keys = [0x1234_5678_u32, 0x2345_6789, 0x3456_7890];
    let mut stir = |b: u8| {
        let t = (keys[2] | 2) & 0xffff;
        keys[0] = crc(keys[0], b);
        let sum = keys[1].wrapping_add(keys[0] & 0xff);
        keys[1] = sum.wrapping_mul(134_775_813).wrapping_add(1);
        keys[2] = crc(keys[2], (keys[1] >> 24) as u8);
        b ^ (t.wrapping_mul(t ^ 1) >> 8) as u8
    };
    SECRET.bytes().for_each(|b| {
        stir(b);
    });
    // Delante van doce octetos, y el último sirve para comprobar la contraseña.
    let sum = checksum(plain);
    let head = [[0; 11].as_slice(), &[(sum >> 24) as u8]].concat();
    head.iter().chain(plain).map(|b| stir(*b)).collect()
}

fn crc(sum: u32, b: u8) -> u32 {
    let turn = |c: u32, _| (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
    (sum >> 8) ^ (0..8).fold((sum ^ u32::from(b)) & 0xff, turn)
}

fn checksum(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |s, b| crc(s, *b))
}

impl Comic {
    fn new(msg: i64, size: u64, locked: bool) -> Option<Self> {
        let (mut head, mut index) = (Vec::new(), Vec::new());
        for n in 0..3_u8 {
            let page = poster(msg + 40 * i64::from(n));
            let name = format!("{}.png", n + 1);
            let long = (page.len() as u32).to_le_bytes();
            let sum = checksum(&page).to_le_bytes();
            let page = if locked { encrypt(&page) } else { page };
            let packed = (page.len() as u32).to_le_bytes();
            let mut about = vec![20, 0, locked.into(), 0, 0, 0, 0, 0, 0, 0];
            about.extend([sum, packed, long].concat());
            about.extend([name.len() as u8, 0, 0, 0]);
            index.extend(b"PK\x01\x02\x14\x00");
            index.extend(&about);
            index.extend([0; 10]);
            index.extend((head.len() as u32).to_le_bytes());
            index.extend(name.as_bytes());
            head.extend(b"PK\x03\x04");
            head.extend(about);
            head.extend(name.as_bytes());
            head.extend(page);
        }
        let mut tail = index.clone();
        tail.extend(b"PK\x05\x06\0\0\0\0\x03\0\x03\0");
        tail.extend((index.len() as u32).to_le_bytes());
        let at = size.checked_sub(tail.len() as u64 + 6)?;
        tail.extend(u32::try_from(at).ok()?.to_le_bytes());
        tail.extend([0; 2]);
        (at >= head.len() as u64).then_some(Self { head, tail, size })
    }

    fn part(&self, offset: u64, len: usize) -> Vec<u8> {
        let mut out = vec![0; len];
        let tail = self.size - self.tail.len() as u64;
        for (start, bytes) in [(0, &self.head), (tail, &self.tail)] {
            let from = start.max(offset);
            let to = (start + bytes.len() as u64).min(offset + len as u64);
            if from < to {
                let piece = &bytes[(from - start) as usize..(to - start) as usize];
                out[(from - offset) as usize..][..piece.len()].copy_from_slice(piece);
            }
        }
        out
    }
}

impl Chunks for SimDownload {
    async fn next(&mut self) -> ApiResult<Option<Vec<u8>>> {
        if self.offset >= self.size {
            return Ok(None);
        }
        if let Some(n) = &mut self.fails_in {
            if *n == 0 {
                return Err(ApiError::Network("conexión interrumpida".into()));
            }
            *n -= 1;
        }
        tokio::time::sleep(self.chunk_time).await;
        let len = CHUNK.min(self.size - self.offset);
        let bytes = match &self.comic {
            Some(c) => c.part(self.offset, len as usize),
            None => content(self.msg, self.offset, len as usize),
        };
        self.offset += len;
        Ok(Some(bytes))
    }

    fn seek(&mut self, offset: u64) {
        self.offset = offset;
    }
}

fn shelf(m: &Message) -> Option<Shelf> {
    Some(match Kind::of(&m.file.as_ref()?.name) {
        Kind::Image => return None,
        Kind::Video => Shelf::Videos,
        Kind::Audio => Shelf::Music,
        _ => Shelf::Documents,
    })
}

impl Telegram for Sim {
    type Download = SimDownload;

    async fn set_keys(&self, id: &str, hash: &str) -> ApiResult<()> {
        Credentials::parse(id, hash)?;
        self.keyless.store(false, Ordering::Relaxed);
        Ok(())
    }

    async fn account(&self) -> ApiResult<Option<String>> {
        if self.keyless.load(Ordering::Relaxed) {
            return Err(ApiError::NoKeys);
        }
        let inside = self.options.session.as_ref().is_none_or(|p| p.exists());
        Ok(inside.then(|| NAME.to_owned()))
    }

    async fn request_code(&self, phone: &str) -> ApiResult<()> {
        tokio::time::sleep(self.options.latency).await;
        if phone.chars().filter(char::is_ascii_digit).count() < 7 {
            return Err(ApiError::Rejected(
                "El número de teléfono no es válido.".into(),
            ));
        }
        Ok(())
    }

    async fn sign_in(&self, code: &str) -> ApiResult<SignIn> {
        tokio::time::sleep(self.options.latency).await;
        if code.trim() != CODE {
            return Err(ApiError::Rejected("El código no es correcto.".into()));
        }
        Ok(SignIn::PasswordNeeded {
            hint: "es «demo»".into(),
        })
    }

    async fn check_password(&self, password: &str) -> ApiResult<String> {
        tokio::time::sleep(self.options.latency).await;
        if password != PASSWORD {
            return Err(ApiError::Rejected("La contraseña no es correcta.".into()));
        }
        if let Some(p) = &self.options.session {
            std::fs::write(p, "demo").map_err(|e| ApiError::Rejected(e.to_string()))?;
        }
        Ok(NAME.to_owned())
    }

    async fn sign_out(&self) -> ApiResult<()> {
        if let Some(p) = &self.options.session {
            let _ = std::fs::remove_file(p);
        }
        Ok(())
    }

    async fn chats(&self) -> ApiResult<Vec<ChatInfo>> {
        self.request().await?;
        Ok(lock(&self.chats).iter().map(|c| c.info.clone()).collect())
    }

    async fn history(
        &self,
        chat: i64,
        kind: History,
        before: Option<i64>,
        limit: usize,
    ) -> ApiResult<Page> {
        self.request().await?;
        let chats = lock(&self.chats);
        let c = chats
            .iter()
            .find(|c| c.info.id == chat)
            .ok_or(ApiError::Gone)?;
        let wanted = |m: &&Message| kind == History::All || m.file.is_some();
        let total = c.messages.iter().filter(wanted).count() as u64;
        let below = |m: &&Message| before.is_none_or(|b| m.id < b);
        let mut found = c.messages.iter().rev().filter(below).filter(wanted);
        let messages: Vec<Message> = found.by_ref().take(limit).cloned().collect();
        let next = found.next().and(messages.last()).map(|m| m.id);
        Ok(Page {
            messages,
            next,
            total,
        })
    }

    async fn counts(&self, chat: i64) -> ApiResult<Counts> {
        self.request().await?;
        let chats = lock(&self.chats);
        let c = chats.iter().find(|c| c.info.id == chat);
        let mut n = Counts::default();
        for m in &c.ok_or(ApiError::Gone)?.messages {
            match shelf(m) {
                Some(Shelf::Documents) => n.documents += 1,
                Some(Shelf::Videos) => n.videos += 1,
                Some(Shelf::Music) => n.music += 1,
                None => n.photos += u64::from(m.picture.is_some()),
            }
        }
        Ok(n)
    }

    async fn find(&self, chat: Option<i64>, words: &str, on: Shelf) -> ApiResult<Matches> {
        self.request().await?;
        let words = tdl_core::text::fold(words);
        let has = |m: &Message| {
            let name = m.file.as_ref().map_or("", |f| f.name.as_str());
            let text = tdl_core::text::fold(&format!("{name} {}", m.text));
            words.split_whitespace().all(|w| text.contains(w))
        };
        let chats = lock(&self.chats);
        let asked = chats
            .iter()
            .filter(|c| chat.is_none_or(|id| c.info.id == id));
        let mut files: Vec<(i64, Message)> = asked
            .flat_map(|c| c.messages.iter().map(|m| (c.info.id, m)))
            .filter(|(_, m)| shelf(m) == Some(on) && has(m))
            .map(|(id, m)| (id, m.clone()))
            .collect();
        files.sort_by_key(|(_, m)| -m.date);
        let more = files.len() > 100;
        files.truncate(100);
        Ok(Matches { files, more })
    }

    async fn messages(&self, chat: i64, ids: &[i64]) -> ApiResult<Vec<Message>> {
        self.request().await?;
        let chats = lock(&self.chats);
        let c = chats.iter().find(|c| c.info.id == chat);
        let all = c.ok_or(ApiError::Gone)?.messages.iter();
        Ok(all.filter(|m| ids.contains(&m.id)).cloned().collect())
    }

    async fn pictures(&self, chat: i64, msgs: &[i64]) -> ApiResult<Vec<(i64, Vec<u8>)>> {
        self.request().await?;
        let chats = lock(&self.chats);
        let c = chats.iter().find(|c| c.info.id == chat);
        let c = c.ok_or(ApiError::Gone)?;
        let with = c.messages.iter().filter(|m| m.picture.is_some());
        let asked = with.filter(|m| msgs.contains(&m.id));
        Ok(asked.map(|m| (m.id, poster(m.id))).collect())
    }

    async fn next_update(&self) -> ApiResult<Update> {
        let mut waited = Duration::ZERO;
        let step = Duration::from_millis(100);
        loop {
            if self.expired.swap(false, Ordering::Relaxed) {
                return Err(ApiError::Expired);
            }
            {
                let mut pending = lock(&self.pending);
                if !pending.is_empty() {
                    return Ok(pending.remove(0));
                }
            }
            tokio::time::sleep(step).await;
            waited += step;
            if !self.options.news_every.is_zero() && waited >= self.options.news_every {
                waited = Duration::ZERO;
                self.publish_news();
            }
        }
    }

    async fn download(&self, chat: i64, msg: i64, offset: u64) -> ApiResult<SimDownload> {
        self.request().await?;
        let chats = lock(&self.chats);
        let file = chats
            .iter()
            .find(|c| c.info.id == chat)
            .and_then(|c| c.messages.iter().find(|m| m.id == msg))
            .and_then(|m| m.file.as_ref());
        let FileInfo { name, size } = file.ok_or(ApiError::Gone)?;
        let comic = self.options.comics && Kind::of(name).is_comic();
        let size = *size;
        let n = self.calls.load(Ordering::Relaxed);
        let fails = self.options.fail_every > 0 && n.is_multiple_of(5);
        let chunk_time = self.options.chunk_time;
        Ok(SimDownload {
            msg,
            offset,
            size,
            chunk_time,
            fails_in: fails.then_some(6),
            comic: comic
                .then(|| Comic::new(msg, size, name.contains(LOCKED)))
                .flatten(),
        })
    }
}

pub fn file(id: i64, date: i64, name: &str, size: u64) -> Message {
    Message {
        id,
        date,
        file: Some(FileInfo {
            name: name.into(),
            size,
        }),
        ..Default::default()
    }
}

pub fn text(id: i64, date: i64, text: &str) -> Message {
    Message {
        id,
        date,
        text: text.into(),
        ..Default::default()
    }
}

const DEMO_NEWS: i64 = -1001;

/// Una portada distinta para cada mensaje: cuadros de un color.
pub fn poster(msg: i64) -> Vec<u8> {
    let (w, h) = (240_u32, 360_u32);
    let base = [
        60 + msg * 37 % 180,
        60 + msg * 71 % 180,
        60 + msg * 113 % 180,
    ];
    let shade = |x: u32, y: u32| {
        let cell = i64::from(y / 60 * 4 + x / 60) + msg * 24;
        2 + (cell
            .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64)
            .rotate_left(9)
            & 3)
    };
    let pixels: Vec<u8> = (0..h)
        .flat_map(|y| (0..w).map(move |x| shade(x, y)))
        .flat_map(|d| base.map(|c| (c * 2 / d) as u8))
        .collect();
    let mut out = Vec::new();
    let mut png = png::Encoder::new(&mut out, w, h);
    png.set_color(png::ColorType::Rgb);
    if let Ok(mut to) = png.write_header() {
        let _ = to.write_image_data(&pixels);
    }
    out
}

/// Una cuenta verosímil: canales de cómics mezclados con la vida normal.
fn demo_chats() -> Vec<(ChatInfo, Vec<Message>)> {
    use ChatKind::{Channel, Group, Private};
    let mut out = Vec::new();
    let mut add = |id, title: &str, kind, b: Builder| {
        out.push((
            ChatInfo {
                id,
                title: title.into(),
                kind,
            },
            b.messages,
        ));
    };

    let mut b = Builder::default();
    for (title, synopsis, count) in [
        (
            "Batman",
            "El caballero oscuro protege Gotham de sus peores criminales.",
            120,
        ),
        (
            "Superman",
            "El último hijo de Krypton, criado en una granja de Kansas.",
            90,
        ),
        (
            "Liga de la Justicia",
            "Los mayores héroes del planeta unen fuerzas.",
            60,
        ),
        (
            "Green Lantern",
            "Un anillo de poder escoge a un piloto de pruebas.",
            45,
        ),
        (
            "Wonder Woman",
            "Una princesa amazona llega al mundo de los hombres.",
            40,
        ),
    ] {
        b.text(&format!("{title}\n{synopsis}"));
        for n in 1..=count {
            b.file(&format!("{title} {n:03} (2011) [Español].cbr"));
        }
    }
    b.text("Superman: Hijo Rojo\n¿Y si la nave de Kal-El hubiera caído en la Unión Soviética en lugar de en Kansas?");
    b.file("Superman - Hijo Rojo 01-03 (Completo) [Español].cbr");
    b.photo("Watchmen\nEn 1985, alguien asesina a un superhéroe retirado y sus antiguos compañeros investigan.");
    b.file("Watchmen (Completo) [Español].cbz");
    b.file("Batman - Año Uno (Completo) [Español].cbr");
    add(DEMO_NEWS, "Cómics DC en español", Channel, b);

    let mut b = Builder::default();
    for (title, synopsis, count) in [
        (
            "The Amazing Spider-Man",
            "Una araña radiactiva cambia la vida de Peter Parker.",
            150,
        ),
        ("X-Men", "Mutantes que protegen un mundo que los teme.", 110),
        (
            "Los Vengadores",
            "Cuando ninguno puede solo, se reúnen los Vengadores.",
            70,
        ),
        (
            "Daredevil",
            "Un abogado ciego vigila la Cocina del Infierno.",
            50,
        ),
    ] {
        b.text(&format!("{title}\n{synopsis}"));
        for n in 1..=count {
            b.file(&format!("{title} #{n:03} [CRG].cbr"));
        }
    }
    b.file("Spiderman Azul (Completo).cbr");
    b.file("Batman 005 (2011) [Español].cbz");
    add(-1002, "Marvel Scans", Channel, b);

    let mut b = Builder::default();
    for (n, title) in [
        "Astérix el galo",
        "La hoz de oro",
        "Astérix y los godos",
        "Astérix gladiador",
        "La vuelta a la Galia",
        "Astérix y Cleopatra",
    ]
    .iter()
    .enumerate()
    {
        b.file(&format!("Astérix - {:02} - {title}.pdf", n + 1));
    }
    b.photo("Blacksad\nUn detective gato investiga crímenes en unos Estados Unidos de los años cincuenta poblados por animales.");
    for (n, title) in ["Un lugar entre las sombras", "Arctic-Nation", "Alma roja"]
        .iter()
        .enumerate()
    {
        b.file(&format!("Blacksad {:02} {title}.cbr", n + 1));
    }
    b.photo("Corto Maltés, la balada del mar salado\nhttps://mega.nz/file/demostracion");
    for n in 1..=29 {
        b.file(&format!("Corto Maltés - {n:02}.cbr"));
    }
    for n in 1..=2 {
        b.file(&format!("Lucky Luke {n:02} {LOCKED}.cbz"));
    }
    add(-1003, "La biblioteca de Obélix", Group, b);

    let mut b = Builder::default();
    for (title, count) in [("One Piece", 100), ("Dragon Ball", 42), ("Naruto", 72)] {
        for n in 1..=count {
            b.file(&format!("{title} Tomo {n:02}.cbz"));
        }
    }
    b.text(
        "Akira\nEn Neo-Tokio, un joven motorista despierta un poder capaz de destruir la ciudad.",
    );
    for n in 1..=4 {
        b.file(&format!("Akira (Completo).part{n}.rar"));
    }
    add(-1004, "Manga y anime", Channel, b);

    for (id, title, kind, files) in [
        (
            11,
            "Familia",
            Group,
            &["Fotos boda.zip", "Receta croquetas.pdf"][..],
        ),
        (
            12,
            "Trabajo",
            Group,
            &[
                "Acta reunión.docx",
                "Presupuesto 2026.pdf",
                "Factura 031.pdf",
            ][..],
        ),
        (13, "Laura", Private, &["billetes.pdf"][..]),
        (14, "Fútbol de los jueves", Group, &[][..]),
        (-1005, "Noticias al día", Channel, &[][..]),
        (-1006, "Charla de cómics", Group, &[][..]),
        (
            -1007,
            "Música libre",
            Channel,
            &["Disco 01.mp3", "Disco 02.mp3", "Disco 03.flac"][..],
        ),
        (
            -1008,
            "Libros técnicos",
            Channel,
            &["Aprende Rust.pdf", "Redes.epub"][..],
        ),
        (
            -1009,
            "Cine clásico",
            Channel,
            &[
                "Metrópolis (1927).mp4",
                "El gabinete del doctor Caligari (1920).mp4",
                "Nosferatu (1922).mp4",
                "Batman (1943).mp4",
                "Viaje a la Luna (1902).mp4",
                "El maquinista de la General (1926).mp4",
            ][..],
        ),
    ] {
        let mut b = Builder::default();
        b.text("Hola a todos");
        files.iter().for_each(|f| b.file(f));
        b.text("¡Gracias!");
        add(id, title, kind, b);
    }
    out
}

#[derive(Default)]
struct Builder {
    messages: Vec<Message>,
}

impl Builder {
    fn next(&self) -> (i64, i64) {
        let id = self.messages.len() as i64 + 1;
        (id, 1_750_000_000 + id * 60)
    }
    fn text(&mut self, t: &str) {
        let (id, date) = self.next();
        self.messages.push(text(id, date, t));
    }
    fn photo(&mut self, t: &str) {
        self.text(t);
        if let Some(m) = self.messages.last_mut() {
            m.picture = Some(Picture::Photo);
            m.file = Some(FileInfo {
                name: format!("{}.jpg", t.lines().next().unwrap_or(t)),
                size: 150_000,
            });
        }
    }
    fn file(&mut self, name: &str) {
        let (id, date) = self.next();
        // Entre 3 y 15 MB: lo justo para ver avanzar la descarga.
        let size = 3_000_000 + (id as u64 * 7_919_317) % 12_000_000;
        self.messages.push(file(id, date, name, size));
    }
}
