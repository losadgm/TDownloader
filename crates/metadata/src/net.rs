//! Peticiones, sin prisa: cada servicio marca su ritmo.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// No responde, o pide que se espere.
    Later,
    /// No admite más preguntas hasta que pase este tiempo.
    Busy(Duration),
    /// No tiene lo que se pide.
    Missing,
    /// No acepta la clave.
    Denied,
}

pub trait Net: Send + Sync + std::fmt::Debug {
    /// Pide una dirección; con `body`, enviándolo.
    fn fetch(&self, url: &str, body: Option<&Value>) -> Result<Value, Failure>;
    /// Baja una imagen.
    fn image(&self, url: &str) -> Result<Vec<u8>, Failure>;
    /// Baja un archivo grande.
    fn file(&self, url: &str) -> Result<Vec<u8>, Failure> {
        self.image(url)
    }
    /// Lee una página, o su principio si es muy larga.
    fn page(&self, url: &str) -> Result<String, Failure>;
    /// Clave de la cuenta en el catálogo. Solo se le envía a él.
    fn set_token(&self, token: Option<String>);
    fn has_token(&self) -> bool;
}

/// Si piden esperar más, se deja para otro momento.
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const JSON: &str = "application/json";
const LARGEST_IMAGE: u64 = 12 << 20;
/// Se leen varias a la vez, y si una tarda se sigue sin ella.
const PAGE_WAIT: Duration = Duration::from_secs(10);
const IMAGE_WAIT: Duration = Duration::from_secs(20);
const FILE_WAIT: Duration = Duration::from_secs(180);
const LARGEST_PAGE: u64 = 1 << 20;

/// Internet de verdad.
pub struct Web {
    agent: ureq::Agent,
    token: Mutex<Option<String>>,
    /// Cuándo se puede volver a preguntar a cada servicio.
    next: Mutex<HashMap<String, Instant>>,
}

/// Sin la clave, que no debe acabar en ningún registro.
impl std::fmt::Debug for Web {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Web").finish_non_exhaustive()
    }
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
            token: Mutex::default(),
            next: Mutex::default(),
        }
    }
}

/// El servidor de una dirección.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

/// Por debajo de lo que admite cada uno. Wikipedia permite diez peticiones por
/// minuto a quien no deja un contacto, y aquí no se da ninguno.
fn pace(host: &str) -> Duration {
    Duration::from_millis(match host {
        "api.mangadex.org" => 350,
        "api.mangaupdates.com" => 1000,
        "openlibrary.org" | "archive.org" => 1500,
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
                    Reply::Wait(t) => Err(Failure::Busy(t)),
                }
            }
        }
    }

    fn image(&self, url: &str) -> Result<Vec<u8>, Failure> {
        self.download(url, IMAGE_WAIT)
    }

    fn file(&self, url: &str) -> Result<Vec<u8>, Failure> {
        self.download(url, FILE_WAIT)
    }

    fn page(&self, url: &str) -> Result<String, Failure> {
        use std::io::Read;
        self.turn(host(url));
        let ask = self.agent.get(url).config().https_only(true);
        let ask = ask.timeout_global(Some(PAGE_WAIT)).build();
        let mut response = ask.header("Accept", "text/html").call();
        let response = response.as_mut().map_err(|_| Failure::Later)?;
        if response.status().as_u16() != 200 {
            return Err(Failure::Missing);
        }
        let mut bytes = Vec::new();
        let body = response.body_mut().as_reader().take(LARGEST_PAGE);
        // Lo que haya llegado vale: lo que se busca va al principio.
        let _ = { body }.read_to_end(&mut bytes);
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn set_token(&self, token: Option<String>) {
        *self.token.lock().unwrap_or_else(PoisonError::into_inner) = token;
    }

    fn has_token(&self) -> bool {
        self.token().is_some()
    }
}

impl Web {
    fn download(&self, url: &str, wait: Duration) -> Result<Vec<u8>, Failure> {
        self.turn(host(url));
        let ask = self.agent.get(url).config();
        let ask = ask.timeout_global(Some(wait)).build();
        let mut response = ask.call().map_err(|_| Failure::Later)?;
        match response.status().as_u16() {
            200 => {
                let body = response.body_mut().with_config().limit(LARGEST_IMAGE);
                body.read_to_vec().map_err(|_| Failure::Later)
            }
            404 | 410 => Err(Failure::Missing),
            _ => Err(Failure::Later),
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
    fn token(&self) -> Option<String> {
        let token = self.token.lock().unwrap_or_else(PoisonError::into_inner);
        token.clone()
    }

    fn hold(&self, host: &str, time: Duration) {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        next.insert(service(host).to_owned(), Instant::now() + time);
    }

    /// Espera a que le toque a ese servicio.
    fn turn(&self, host: &str) {
        let now = Instant::now();
        let at = {
            let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
            let at = next.get(service(host)).copied().map_or(now, |t| t.max(now));
            next.insert(service(host).to_owned(), at + pace(host));
            at
        };
        std::thread::sleep(at.saturating_duration_since(now));
    }

    fn send(&self, url: &str, body: Option<&Value>) -> Result<Reply, Failure> {
        let host = host(url);
        self.turn(host);
        let token = self.token().filter(|_| host == crate::gcd::HOST);
        let sent = match (body, token) {
            // Con cuerpo solo se le pide la propia clave.
            (Some(b), _) => self.agent.post(url).send_json(b),
            (None, Some(t)) => {
                let ask = self.agent.get(url);
                // Con la clave no se sigue a otro sitio.
                let ask = ask.config().max_redirects(0).build().header("Accept", JSON);
                ask.header("Authorization", format!("Token {t}")).call()
            }
            // Sin decirlo, el catálogo responde con una página.
            (None, None) => self.agent.get(url).header("Accept", JSON).call(),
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
                    Some(t) => Err(Failure::Busy(t)),
                    None => Err(Failure::Later),
                }
            }
            401 | 403 => Err(Failure::Denied),
            400 | 404 | 422 => Err(Failure::Missing),
            _ => Err(Failure::Later),
        }
    }
}
