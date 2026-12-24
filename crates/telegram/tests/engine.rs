use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tdl_core::{Filter, Searcher};
use tdl_telegram::engine::index_path;
use tdl_telegram::sim::{self, SimOptions};
use tdl_telegram::{ChatInfo, ChatKind, ChatRow, Engine, Event, Login, Sim, SyncStatus};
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
    let mut good: Vec<String> = r
        .chats()
        .await
        .into_iter()
        .filter(|c| c.recommended())
        .map(|c| c.info.title)
        .collect();
    good.sort();
    assert_eq!(
        good,
        [
            "Cómics DC en español",
            "La biblioteca de Obélix",
            "Manga y anime",
            "Marvel Scans"
        ]
    );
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
    assert_eq!(r.synced(dc + 1).await, dc + 39);
    r.engine.select_chat(-1001, false);
    r.until("olvidado", |e| {
        matches!(e, Event::Sync(s) if s.chat.is_empty() && s.indexed == 39).then_some(())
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
    let total = 358 + 382 + 39 + 218;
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
