//! Peticiones, sin prisa: cada servicio marca su ritmo.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// No responde, o pide que se espere.
    Later,
    /// No tiene lo que se pide.
    Missing,
}

pub trait Net: Send + Sync + std::fmt::Debug {
    /// Pide una dirección; con `body`, enviándolo.
    fn fetch(&self, url: &str, body: Option<&Value>) -> Result<Value, Failure>;
}

/// Si piden esperar más, se deja para otro momento.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// Internet de verdad.
#[derive(Debug)]
pub struct Web {
    agent: ureq::Agent,
    /// Cuándo se puede volver a preguntar a cada servicio.
    next: Mutex<HashMap<String, Instant>>,
}

impl Default for Web {
    fn default() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .user_agent("comic-catalog-client/0.1")
            .build();
        Self {
            agent: config.into(),
            next: Mutex::default(),
        }
    }
}

pub(crate) fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

/// Por debajo de lo que admite cada uno. Wikipedia permite diez peticiones por
/// minuto a quien no deja un contacto, y aquí no se da ninguno.
fn pace(host: &str) -> Duration {
    Duration::from_millis(match host {
        "api.mangadex.org" => 350,
        "api.mangaupdates.com" => 1000,
        "openlibrary.org" => 1500,
        h if h.ends_with(".wikipedia.org") => 6500,
        _ => 400,
    })
}

impl Net for Web {
    fn fetch(&self, url: &str, body: Option<&Value>) -> Result<Value, Failure> {
        match self.send(url, body)? {
            Reply::Done(v) => Ok(v),
            Reply::Wait(time) => {
                self.hold(host(url), time);
                match self.send(url, body)? {
                    Reply::Done(v) => Ok(v),
                    Reply::Wait(_) => Err(Failure::Later),
                }
            }
        }
    }
}

enum Reply {
    Done(Value),
    /// Pide que se repita pasado este tiempo.
    Wait(Duration),
}

/// Los idiomas de Wikipedia comparten el límite.
fn service(host: &str) -> &str {
    host.split_once(".wikipedia.").map_or(host, |_| "wikipedia")
}

impl Web {
    fn hold(&self, host: &str, time: Duration) {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        next.insert(service(host).to_owned(), Instant::now() + time);
    }

    fn send(&self, url: &str, body: Option<&Value>) -> Result<Reply, Failure> {
        let host = host(url);
        let now = Instant::now();
        let at = {
            let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
            let at = next.get(service(host)).copied().map_or(now, |t| t.max(now));
            next.insert(service(host).to_owned(), at + pace(host));
            at
        };
        std::thread::sleep(at.saturating_duration_since(now));
        let sent = match body {
            Some(b) => self.agent.post(url).send_json(b),
            None => self.agent.get(url).call(),
        };
        let mut response = sent.map_err(|_| Failure::Later)?;
        match response.status().as_u16() {
            200 => {
                let read = response.body_mut().read_json();
                read.map(Reply::Done).map_err(|_| Failure::Later)
            }
            429 | 503 => {
                let after = response.headers().get("retry-after");
                let after = after.and_then(|v| v.to_str().ok()?.parse().ok());
                match after.map(Duration::from_secs) {
                    Some(t) if t <= LONGEST_WAIT => Ok(Reply::Wait(t.max(pace(host)))),
                    _ => Err(Failure::Later),
                }
            }
            400 | 404 | 422 => Err(Failure::Missing),
            _ => Err(Failure::Later),
        }
    }
}
