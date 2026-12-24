use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tdl_telegram::api::CHUNK;
use tdl_telegram::sim::{self, SimOptions};
use tdl_telegram::{
    ChatInfo, ChatKind, DownloadState as S, DownloadView, Downloads, NewDownload, Sim, State,
};
use tokio::sync::watch;

const CHAT: i64 = 1;
const SIZE: u64 = CHUNK * 5 + 123;

struct Rig {
    downloads: Downloads,
    views: watch::Receiver<Vec<DownloadView>>,
    /// Máximo de descargas vistas en marcha a la vez.
    peak: Arc<Mutex<usize>>,
}

fn sim(options: SimOptions, files: i64) -> Arc<Sim> {
    let info = ChatInfo {
        id: CHAT,
        title: "c".into(),
        kind: ChatKind::Channel,
    };
    let messages = (1..=files)
        .map(|n| sim::file(n, n, &format!("f{n}.cbr"), SIZE))
        .collect();
    Arc::new(Sim::new(options, vec![(info, messages)]))
}

fn start(sim: &Arc<Sim>, dir: &Path, parallel: usize) -> Rig {
    let state = Arc::new(Mutex::new(State::open(&dir.join("estado.db")).unwrap()));
    let (tx, views) = watch::channel(Vec::new());
    let peak = Arc::new(Mutex::new(0));
    let p = peak.clone();
    let downloads = Downloads::start(sim.clone(), state, parallel, move |v: Vec<DownloadView>| {
        let n = v.iter().filter(|v| v.state == S::Running).count();
        let mut p = p.lock().unwrap();
        *p = n.max(*p);
        tx.send_replace(v);
    })
    .unwrap();
    Rig {
        downloads,
        views,
        peak,
    }
}

fn wanted(n: i64) -> NewDownload {
    NewDownload {
        chat: CHAT,
        msg: n,
        name: format!("f{n}.cbr"),
        size: SIZE,
    }
}

impl Rig {
    async fn until(
        &mut self,
        what: &str,
        ok: impl Fn(&[DownloadView]) -> bool,
    ) -> Vec<DownloadView> {
        let mut views = self.views.clone();
        let wait = views.wait_for(|v| ok(v));
        match tokio::time::timeout(Duration::from_secs(600), wait).await {
            Ok(v) => v.unwrap().clone(),
            Err(_) => panic!("no se llegó a: {what}; estado: {:#?}", self.views.borrow()),
        }
    }
    async fn all_done(&mut self, n: usize) -> Vec<DownloadView> {
        self.until("todo descargado", |v| {
            v.len() == n && v.iter().all(|v| v.state == S::Done)
        })
        .await
    }
}

fn slow() -> SimOptions {
    SimOptions {
        chunk_time: Duration::from_millis(400),
        ..SimOptions::instant()
    }
}

fn check(v: &DownloadView) {
    let got = std::fs::read(&v.path).unwrap();
    assert!(
        got == sim::content(v.msg, 0, SIZE as usize),
        "contenido distinto en {}",
        v.name
    );
}

fn parts(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|e| e == "part")
        })
        .count()
}

#[tokio::test(start_paused = true)]
async fn descarga_varias_a_la_vez_sin_pasar_del_limite() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(&sim(slow(), 7), dir.path(), 3);
    r.downloads
        .add((1..=7).map(wanted).collect(), dir.path().join("d"));
    let v = r.all_done(7).await;
    v.iter().for_each(check);
    assert_eq!(*r.peak.lock().unwrap(), 3);
    assert_eq!(parts(&dir.path().join("d")), 0);
}

#[tokio::test(start_paused = true)]
async fn pausa_y_sigue_donde_estaba() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(&sim(slow(), 1), dir.path(), 1);
    r.downloads.add(vec![wanted(1)], dir.path().into());
    let v = r
        .until("a medias", |v| {
            v.first().is_some_and(|v| v.done >= CHUNK * 2)
        })
        .await;
    r.downloads.pause(Some(v[0].id));
    let at = r.until("en pausa", |v| v[0].state == S::Paused).await[0].done;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(
        r.views.borrow()[0].done <= at + CHUNK,
        "sigue bajando en pausa"
    );
    r.downloads.resume(Some(v[0].id));
    // Pausar y reanudar de golpe no debe dejarla atascada.
    r.downloads.pause(None);
    r.downloads.resume(None);
    check(&r.all_done(1).await[0]);
}

#[tokio::test(start_paused = true)]
async fn retoma_la_cola_al_volver_a_abrir() {
    let dir = tempfile::tempdir().unwrap();
    let sim = sim(slow(), 2);
    // Lo que deja un cierre brusco: cola guardada y un archivo a medias, con
    // el último trozo incompleto y corrupto.
    let mut half = sim::content(1, 0, CHUNK as usize * 2);
    half.extend([0xEE; 1000]);
    {
        let mut r = start(&sim, dir.path(), 1);
        r.downloads
            .add(vec![wanted(1), wanted(2)], dir.path().into());
        r.until("en cola", |v| v.len() == 2).await;
        r.downloads.pause(None);
        r.until("en pausa", |v| v.iter().all(|v| v.state == S::Paused))
            .await;
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    std::fs::write(dir.path().join("f1.cbr.part"), &half).unwrap();
    let mut r = start(&sim, dir.path(), 2);
    let v = r.until("lista recuperada", |v| v.len() == 2).await;
    assert_eq!(v[0].done, half.len() as u64);
    r.downloads.resume(None);
    r.all_done(2).await.iter().for_each(check);
}

#[tokio::test(start_paused = true)]
async fn aguanta_cortes_y_limites() {
    let dir = tempfile::tempdir().unwrap();
    let options = SimOptions {
        fail_every: 2,
        ..SimOptions::instant()
    };
    let mut r = start(&sim(options, 6), dir.path(), 3);
    r.downloads
        .add((1..=6).map(wanted).collect(), dir.path().into());
    r.all_done(6).await.iter().for_each(check);
}

#[tokio::test(start_paused = true)]
async fn explica_por_que_falla() {
    let dir = tempfile::tempdir().unwrap();
    let sim = sim(SimOptions::instant(), 1);
    let mut r = start(&sim, dir.path(), 1);
    r.downloads.add(vec![wanted(99)], dir.path().into());
    let v = r
        .until("fallida", |v| {
            v.first().is_some_and(|v| v.state == S::Failed)
        })
        .await;
    assert!(v[0].error.contains("ya no está"), "{}", v[0].error);

    // Una carpeta imposible de crear: hay un archivo con ese nombre.
    std::fs::write(dir.path().join("ocupado"), "x").unwrap();
    r.downloads.add(vec![wanted(1)], dir.path().join("ocupado"));
    let v = r
        .until("fallida", |v| v.len() == 2 && v[1].state == S::Failed)
        .await;
    assert!(!v[1].error.is_empty());
}

#[tokio::test(start_paused = true)]
async fn quitar_borra_lo_incompleto_y_respeta_lo_terminado() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(&sim(slow(), 2), dir.path(), 1);
    r.downloads.add(vec![wanted(1)], dir.path().into());
    let done = r.all_done(1).await.remove(0);
    r.downloads.add(vec![wanted(2)], dir.path().into());
    let v = r
        .until("a medias", |v| v.len() == 2 && v[1].done >= CHUNK)
        .await;
    r.downloads.remove(v[1].id);
    r.until("quitada", |v| v.len() == 1).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(parts(dir.path()), 0);
    r.downloads.clear_done();
    r.until("vacía", |v| v.is_empty()).await;
    check(&done);
}

#[tokio::test(start_paused = true)]
async fn no_pisa_archivos_ni_repite_descargas() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("f1.cbr"), "mío").unwrap();
    let mut r = start(&sim(SimOptions::instant(), 2), dir.path(), 2);
    let mut same_name = wanted(2);
    same_name.name = "f1.cbr".into();
    r.downloads
        .add(vec![wanted(1), same_name, wanted(1)], dir.path().into());
    let v = r.all_done(2).await;
    v.iter().for_each(check);
    let names: Vec<_> = v
        .iter()
        .map(|v| v.path.file_name().unwrap().to_str().unwrap())
        .collect();
    assert_eq!(names, ["f1 (2).cbr", "f1 (3).cbr"]);
    assert_eq!(
        std::fs::read(dir.path().join("f1.cbr")).unwrap(),
        "mío".as_bytes()
    );
}
