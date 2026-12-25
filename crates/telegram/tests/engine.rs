use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tdl_core::{Filter, Kind, Kinds, Picture, Searcher};
use tdl_telegram::api::{ApiError, CHUNK};
use tdl_telegram::engine::index_path;
use tdl_telegram::sim::{self, SimOptions};
use tdl_telegram::{
    ChatInfo, ChatKind, ChatRow, Engine, Event, Hit, Login, Query, Sim, SyncStatus, Taste,
};
use tokio::sync::mpsc;

struct Rig {
    engine: Engine<Sim>,
    events: mpsc::UnboundedReceiver<Event>,
}

fn start(sim: Sim, dir: &Path) -> Rig {
    let (tx, events) = mpsc::unbounded_channel();
    let engine = Engine::start(sim, dir, &dir.join("descargas"), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    Rig { engine, events }
}

impl Rig {
    async fn until<T>(&mut self, what: &str, mut pick: impl FnMut(Event) -> Option<T>) -> T {
        let wait = async {
            loop {
                let e = self.events.recv().await.expect("el motor terminó");
                if let Some(t) = pick(e) {
                    return t;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(3600), wait)
            .await
            .unwrap_or_else(|_| panic!("no se llegó a: {what}"))
    }
    async fn chats(&mut self) -> Vec<ChatRow> {
        self.until("chats analizados", |e| match e {
            Event::Chats {
                rows,
                analysing: false,
            } => Some(rows),
            _ => None,
        })
        .await
    }
    /// Lo que acaba encontrando esa búsqueda.
    async fn hunted(&mut self, turn: u64) -> HashMap<i64, Hit> {
        self.until("búsqueda en los chats", |e| match e {
            Event::Hunt(h) if h.turn == turn && !h.busy => Some(h.hits),
            _ => None,
        })
        .await
    }
    /// Espera a que no quede nada por recoger y devuelve cuánto hay indexado.
    async fn synced(&mut self, at_least: u64) -> u64 {
        self.until("sincronizado", |e| match e {
            Event::Sync(SyncStatus { chat, indexed, .. })
                if chat.is_empty() && indexed >= at_least =>
            {
                Some(indexed)
            }
            _ => None,
        })
        .await
    }
}

fn first(dir: &Path, q: &str) -> Option<String> {
    let s = Searcher::open(&index_path(dir)).unwrap();
    let o = s.search(q, &Filter::default()).unwrap();
    o.results
        .first()
        .map(|r| r.sources[0].parts[0].name.clone())
}

fn small(options: SimOptions, files: i64) -> Sim {
    let info = ChatInfo {
        id: -5,
        title: "Cómics".into(),
        kind: ChatKind::Channel,
    };
    Sim::new(
        options,
        vec![(
            info,
            (1..=files)
                .map(|n| sim::file(n, n, &format!("Saga {n:03}.cbz"), 10))
                .collect(),
        )],
    )
}

#[tokio::test(start_paused = true)]
async fn recomienda_solo_los_de_comics() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(Sim::demo(SimOptions::instant()), dir.path());
    let rows = r.chats().await;
    let good = |t: Taste| {
        let good = rows.iter().filter(|c| c.recommended(t));
        let mut good: Vec<&str> = good.map(|c| c.info.title.as_str()).collect();
        good.sort();
        good
    };
    assert_eq!(good(Taste::Books), ["Libros técnicos"]);
    assert_eq!(good(Taste::Videos), ["Cine clásico"]);
    assert_eq!(good(Taste::Music), ["Música libre"]);
    assert_eq!(good(Taste::Any).len(), 7);
    assert_eq!(
        good(Taste::Comics),
        [
            "Cómics DC en español",
            "La biblioteca de Obélix",
            "Manga y anime",
            "Marvel Scans"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn busca_en_que_chats_hay_algo() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(Sim::demo(SimOptions::instant()), dir.path());
    let rows = r.chats().await;
    let id = |t: &str| rows.iter().find(|c| c.info.title == t).unwrap().info.id;
    let (dc, films) = (id("Cómics DC en español"), id("Cine clásico"));

    r.engine.hunt(Query::parse("naruto"), Taste::Comics);
    let turn = r.engine.hunt(Query::parse("batman"), Taste::Comics);
    let hits = r.hunted(turn).await;
    // La película se llama igual, pero no es un cómic.
    assert!(hits.contains_key(&dc) && !hits.contains_key(&films));
    let all = hits[&dc];
    assert!(all.files > 20);

    let turn = r.engine.hunt(Query::parse("batman"), Taste::Videos);
    let hits = r.hunted(turn).await;
    let one = Hit {
        files: 1,
        more: false,
    };
    assert_eq!(hits.into_iter().collect::<Vec<_>>(), [(films, one)]);

    let turn = r
        .engine
        .hunt(Query::parse("batman -español"), Taste::Comics);
    let hits = r.hunted(turn).await;
    assert!(hits.get(&dc).is_none_or(|h| h.files < all.files));
}

#[tokio::test(start_paused = true)]
async fn recoge_busca_y_olvida() {
    let dir = tempfile::tempdir().unwrap();
    // Con cortes y límites por medio: no debe perderse nada.
    let mut r = start(
        Sim::demo(SimOptions {
            fail_every: 4,
            ..SimOptions::instant()
        }),
        dir.path(),
    );
    r.chats().await;
    r.engine.select_chat(-1001, true);
    let dc = r.synced(300).await;
    assert_eq!(dc, 358);
    assert_eq!(
        first(dir.path(), "batman 5").as_deref(),
        Some("Batman 005 (2011) [Español].cbr")
    );
    // Esto solo lo dice la sinopsis.
    let red_son = "Superman - Hijo Rojo 01-03 (Completo) [Español].cbr";
    assert_eq!(
        first(dir.path(), "unión soviética").as_deref(),
        Some(red_son)
    );

    r.engine.select_chat(-1003, true);
    assert_eq!(r.synced(dc + 1).await, dc + 41);
    r.engine.select_chat(-1001, false);
    r.until("olvidado", |e| {
        matches!(e, Event::Sync(s) if s.chat.is_empty() && s.indexed == 41).then_some(())
    })
    .await;
    assert_eq!(first(dir.path(), "watchmen"), None);
}

#[tokio::test(start_paused = true)]
async fn se_pueden_elegir_chats_mientras_se_leen_otros() {
    let dir = tempfile::tempdir().unwrap();
    let options = SimOptions {
        latency: Duration::from_millis(60),
        ..SimOptions::instant()
    };
    let mut r = start(Sim::demo(options), dir.path());
    r.chats().await;
    for id in [-1001, -1002, -1003, -1004] {
        r.engine.select_chat(id, true);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Puede quedar al día un momento, antes de empezar con los últimos elegidos.
    let total = 358 + 382 + 41 + 218;
    assert_eq!(r.synced(total).await, total);
}

#[tokio::test(start_paused = true)]
async fn al_reabrir_pide_solo_lo_nuevo() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut r = start(small(SimOptions::instant(), 1000), dir.path());
        r.chats().await;
        r.engine.select_chat(-5, true);
        r.synced(1000).await;
        r.engine.sign_out();
        r.until("fuera", |e| {
            matches!(e, Event::Login(Login::Phone)).then_some(())
        })
        .await;
    }
    // Entretanto se publicaron 250.
    let sim = small(SimOptions::instant(), 1250);
    let mut r = start(sim, dir.path());
    assert_eq!(r.synced(1250).await, 1250);
}

#[tokio::test(start_paused = true)]
async fn lo_que_falla_se_avisa_y_se_reintenta() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(small(SimOptions::instant(), 300), dir.path());
    r.chats().await;
    // Como si no quedara sitio en el disco.
    let db = rusqlite::Connection::open(index_path(dir.path())).unwrap();
    db.execute_batch(
        "CREATE TRIGGER lleno BEFORE INSERT ON items BEGIN SELECT RAISE(ABORT, 'lleno'); END;",
    )
    .unwrap();
    r.engine.select_chat(-5, true);
    let failed = r.until("aviso", |e| match e {
        Event::Sync(s) if !s.failed.is_empty() => Some(s.failed),
        _ => None,
    });
    assert_eq!(failed.await, ["Cómics"]);
    db.execute_batch("DROP TRIGGER lleno").unwrap();
    assert_eq!(r.synced(300).await, 300);
}

#[tokio::test(start_paused = true)]
async fn las_novedades_llegan_solas() {
    let dir = tempfile::tempdir().unwrap();
    let options = SimOptions {
        news_every: Duration::from_secs(5),
        ..SimOptions::instant()
    };
    let mut r = start(Sim::demo(options), dir.path());
    r.chats().await;
    r.engine.select_chat(-1001, true);
    r.synced(300).await;
    let mut n = 0;
    r.until("dos novedades", |e| {
        n += usize::from(matches!(e, Event::Changed));
        (n >= 4).then_some(())
    })
    .await;
    assert!(first(dir.path(), "novedades semanales 1").is_some());
}

#[tokio::test(start_paused = true)]
async fn acceso_completo_y_con_errores() {
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("sesion");
    let options = SimOptions {
        session: Some(session.clone()),
        keyless: true,
        ..SimOptions::instant()
    };
    let mut r = start(Sim::demo(options), dir.path());
    let login = |e| match e {
        Event::Login(l) => Some(Ok(l)),
        Event::LoginError(e) => Some(Err(e)),
        _ => None,
    };
    assert_eq!(r.until("claves", login).await, Ok(Login::Keys));
    r.engine.set_keys("12".into(), "corta".into());
    assert!(r.until("rechazo", login).await.is_err());
    r.engine.set_keys("12".into(), "0f".repeat(16));
    assert_eq!(r.until("teléfono", login).await, Ok(Login::Phone));
    r.engine.request_code("12".into());
    assert!(r.until("rechazo", login).await.is_err());
    r.engine.request_code("+34 600 000 000".into());
    assert_eq!(r.until("código", login).await, Ok(Login::Code));
    r.engine.sign_in("00000".into());
    assert!(r.until("rechazo", login).await.is_err());
    r.engine.sign_in(sim::CODE.into());
    assert!(matches!(
        r.until("contraseña", login).await,
        Ok(Login::Password { .. })
    ));
    r.engine.check_password(sim::PASSWORD.into());
    assert!(matches!(
        r.until("dentro", login).await,
        Ok(Login::Ready(_))
    ));
    assert!(session.exists());
}

/// Marcar y desmarcar deprisa: vale lo último, en el orden que sea.
#[tokio::test(flavor = "multi_thread")]
async fn cambiar_de_idea_deprisa() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(small(SimOptions::instant(), 400), dir.path());
    r.chats().await;
    for _ in 0..50 {
        r.engine.select_chat(-5, true);
        r.engine.select_chat(-5, false);
    }
    r.engine.select_chat(-5, true);
    // Con el equipo ocupado puede tardar; después, no debe cambiar.
    r.synced(400).await;
    let quiet = Duration::from_millis(500);
    let mut last = SyncStatus {
        indexed: 400,
        ..SyncStatus::default()
    };
    while let Ok(Some(e)) = tokio::time::timeout(quiet, r.events.recv()).await {
        if let Event::Sync(s) = e {
            last = s;
        }
    }
    assert_eq!((last.chat.as_str(), last.indexed), ("", 400));
}

/// Un chat quitado y vuelto a poner mientras llegaba una página empieza de cero.
#[tokio::test(start_paused = true)]
async fn lo_quitado_a_medias_se_vuelve_a_leer() {
    let step = Duration::from_millis(10);
    let options = SimOptions {
        latency: step,
        ..SimOptions::instant()
    };
    for turns in 0..16 {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(
            tdl_core::Store::open(&index_path(dir.path())).unwrap(),
        ));
        let state = Arc::new(Mutex::new(
            tdl_telegram::State::open(&dir.path().join("e.db")).unwrap(),
        ));
        let info = ChatInfo {
            id: -5,
            title: "Cómics".into(),
            kind: ChatKind::Group,
        };
        let choose = || {
            store.lock().unwrap().add_chat(-5, "Cómics").unwrap();
            state.lock().unwrap().select(&info).unwrap();
        };
        choose();
        let sync = tdl_telegram::sync::Sync {
            client: Arc::new(small(options.clone(), 400)),
            store: store.clone(),
            state: state.clone(),
            wake: Default::default(),
            notify: Box::new(|_| {}),
            live: Default::default(),
        };
        let change = async {
            tokio::time::sleep(step * turns + step / 2).await;
            state.lock().unwrap().unselect(-5).unwrap();
            sync.live.lock().unwrap().remove(&-5);
            store.lock().unwrap().remove_chat(-5).unwrap();
            choose();
        };
        tokio::join!(sync.pass(), change);
        assert!(sync.pass().await);
        let left = store.lock().unwrap().item_count().unwrap();
        assert_eq!(left, 400, "quitado tras {turns} peticiones");
    }
}

/// Tras los archivos, de un canal solo se piden los mensajes que faltan.
#[tokio::test(start_paused = true)]
async fn el_texto_se_pide_sin_volver_a_leer_los_archivos() {
    const CHANNEL: i64 = -1_000_000_000_005;
    let dir = tempfile::tempdir().unwrap();
    let info = ChatInfo {
        id: CHANNEL,
        title: "Cómics".into(),
        kind: ChatKind::Channel,
    };
    // Una sinopsis cada diez, y las treinta primeras también son texto.
    let message = |n: i64| {
        let mut m = sim::file(n, n, &format!("Saga {n:04}.cbz"), 10);
        if n % 10 == 0 || n <= 30 {
            m.file = None;
            m.text = format!("Sinopsis número {n}, con palabras");
        }
        m
    };
    let chats = vec![(info.clone(), (1..=3000).map(message).collect())];
    let client = Arc::new(Sim::new(SimOptions::instant(), chats));
    let path = index_path(dir.path());
    let store = Arc::new(Mutex::new(tdl_core::Store::open(&path).unwrap()));
    let state = tdl_telegram::State::open(&dir.path().join("e.db")).unwrap();
    store.lock().unwrap().add_chat(CHANNEL, "Cómics").unwrap();
    state.select(&info).unwrap();
    let sync = tdl_telegram::sync::Sync {
        client: client.clone(),
        store: store.clone(),
        state: Arc::new(Mutex::new(state)),
        wake: Default::default(),
        notify: Box::new(|_| {}),
        live: Default::default(),
    };
    assert!(sync.pass().await);
    // 1 para empezar, 27 de archivos, 1 para saber cuántos hay y 4 de lo que falta.
    let calls = client.calls.load(Ordering::Relaxed);
    assert!(
        calls <= 34,
        "{calls} peticiones; leyéndolo entero serían 58"
    );
    drop(store);
    let texts = Searcher::open(&path).unwrap();
    for n in [1, 30, 40, 1500, 2990] {
        let found = first(dir.path(), &format!("sinopsis {n}"));
        assert!(found.is_some(), "falta el texto {n}");
    }
    drop(texts);
    let conn = tdl_core::Store::open(&path).unwrap();
    assert_eq!(conn.gaps(CHANNEL, 45, 5).unwrap(), [40, 30, 29, 28, 27]);
    assert_eq!(conn.gap_count(CHANNEL, 45).unwrap(), 31);
}

#[tokio::test(start_paused = true)]
async fn no_repite_peticiones_de_mas() {
    let dir = tempfile::tempdir().unwrap();
    let sim = small(SimOptions::instant(), 1000);
    let client = Arc::new(sim);
    let store = Arc::new(Mutex::new(
        tdl_core::Store::open(&index_path(dir.path())).unwrap(),
    ));
    let state = Arc::new(Mutex::new(
        tdl_telegram::State::open(&dir.path().join("e.db")).unwrap(),
    ));
    let info = ChatInfo {
        id: -5,
        title: "Cómics".into(),
        kind: ChatKind::Channel,
    };
    store.lock().unwrap().add_chat(-5, "Cómics").unwrap();
    state.lock().unwrap().select(&info).unwrap();
    let new = || tdl_telegram::sync::Sync {
        client: client.clone(),
        store: store.clone(),
        state: state.clone(),
        wake: Default::default(),
        notify: Box::new(|_| {}),
        live: Default::default(),
    };
    new().pass().await;
    // 1 para saber dónde empieza, 10 de archivos y 10 de todo.
    assert_eq!(client.calls.swap(0, Ordering::Relaxed), 21);
    new().pass().await;
    assert_eq!(
        client.calls.load(Ordering::Relaxed),
        1,
        "al día: basta con mirar lo último"
    );
}

/// Elegir mientras aún se analizan los chats: ningún aviso posterior puede
/// volver a dar por no elegido lo que ya lo está.
#[tokio::test(start_paused = true)]
async fn elegir_varios_no_se_desdice() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(Sim::demo(SimOptions::instant()), dir.path());
    let rows = r
        .until("primeros chats", |e| match e {
            Event::Chats { rows, .. } => Some(rows),
            _ => None,
        })
        .await;
    let ids: Vec<i64> = rows.iter().map(|c| c.info.id).collect();
    // Lo anunciado hasta aquí es de antes de elegir.
    while r.events.try_recv().is_ok() {}
    r.engine.select_chats(ids[1..].to_vec(), true);
    loop {
        let (rows, analysing) = r
            .until("más chats", |e| match e {
                Event::Chats { rows, analysing } => Some((rows, analysing)),
                _ => None,
            })
            .await;
        let on: Vec<bool> = rows.iter().map(|c| c.selected).collect();
        assert!(!on[0] && on[1..].iter().all(|s| *s), "{on:?}");
        if !analysing {
            break;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn lo_de_otros_chats_no_cuenta() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(small(SimOptions::instant(), 3), dir.path());
    r.chats().await;
    let sim = r.engine.client();
    // El chat aún no está elegido.
    sim.post(-5, sim::file(4, 4, "Saga 004.cbz", 10));
    sim.delete(-5, &[1]);
    tokio::time::sleep(Duration::from_secs(2)).await;
    while let Ok(e) = r.events.try_recv() {
        assert!(!matches!(e, Event::Changed), "avisó de un chat sin elegir");
    }
    r.engine.select_chat(-5, true);
    assert_eq!(r.synced(3).await, 3);
    let second = Some("Saga 002.cbz".to_owned());
    assert_eq!(first(dir.path(), "saga 2"), second);
    // Borrado sin que Telegram diga de qué chat era.
    r.engine.client().delete(-5, &[2]);
    r.until("borrado", |e| matches!(e, Event::Changed).then_some(()))
        .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_ne!(first(dir.path(), "saga 2"), second);
}

#[tokio::test(start_paused = true)]
async fn sesion_cerrada_desde_fuera() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(small(SimOptions::instant(), 3), dir.path());
    r.chats().await;
    r.engine.select_chat(-5, true);
    r.synced(3).await;
    r.engine.client().expire();
    r.until("pide entrar", |e| {
        matches!(e, Event::Login(Login::Phone)).then_some(())
    })
    .await;
    let why = r
        .until("dice por qué", |e| match e {
            Event::LoginError(e) => Some(e),
            _ => None,
        })
        .await;
    assert!(why.contains("cerrado"), "{why}");
    // Lo indexado sigue ahí.
    assert!(first(dir.path(), "saga 2").is_some());
}

/// Al pedir otro tipo de archivo se busca en lo que ya estaba leído.
#[tokio::test(start_paused = true)]
async fn los_tipos_nuevos_se_buscan_en_lo_ya_leido() {
    let dir = tempfile::tempdir().unwrap();
    let info = ChatInfo {
        id: -1_000_000_000_009,
        title: "Cómics".into(),
        kind: ChatKind::Channel,
    };
    let message = |n: i64| match n % 10 {
        0 => sim::file(n, n, &format!("Vídeo {n}.mp4"), 10),
        5 => tdl_core::Message {
            picture: Some(Picture::Photo),
            ..sim::file(n, n, &format!("Foto {n}.jpg"), 10)
        },
        _ => sim::file(n, n, &format!("Saga {n:04}.cbz"), 10),
    };
    let chats = vec![(info.clone(), (1..=500).map(message).collect())];
    let mut rig = start(Sim::new(SimOptions::instant(), chats), dir.path());
    rig.chats().await;
    rig.engine.select_chat(info.id, true);
    assert_eq!(rig.synced(400).await, 400);
    let with = |k| Kinds::default().toggled(k);
    rig.engine.need_kinds(with(Kind::Video));
    assert_eq!(rig.synced(450).await, 450);
    // Dejar de verlos no los olvida, y pedir otro suma.
    rig.engine.need_kinds(Kinds::default());
    rig.engine.need_kinds(with(Kind::Image));
    assert_eq!(rig.synced(500).await, 500);
}

/// Un archivo se lee a saltos, y un fallo no impide seguir.
#[tokio::test(flavor = "multi_thread")]
async fn se_leen_trozos_sueltos() {
    let dir = tempfile::tempdir().unwrap();
    let info = ChatInfo {
        id: -5,
        title: "Cómics".into(),
        kind: ChatKind::Channel,
    };
    let size = 3 * CHUNK + 100;
    let chats = vec![(info, vec![sim::file(7, 7, "Saga 1.cbz", size)])];
    let rig = start(Sim::new(SimOptions::instant(), chats), dir.path());
    let mut file = rig.engine.reader(-5, 7);
    let mut lost = rig.engine.reader(-5, 8);
    let read = tokio::task::spawn_blocking(move || {
        assert_eq!(lost.chunk(0), Err(ApiError::Gone));
        for n in [0, 3, 1, 2, 2] {
            let len = if n == 3 { 100 } else { CHUNK as usize };
            assert!(
                file.chunk(n).unwrap() == sim::content(7, n * CHUNK, len),
                "{n}"
            );
        }
        assert_eq!(file.chunk(4), Err(ApiError::Gone));
        file.chunk(1).unwrap().len()
    });
    assert_eq!(read.await.unwrap() as u64, CHUNK);
}
