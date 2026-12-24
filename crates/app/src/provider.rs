//! Qué modelo de lenguaje se usa, si se usa alguno: cualquiera que hable como la
//! API de OpenAI, o el gratuito de Hermes. La elección y las claves van en un archivo propio que
//! solo puede leer el usuario.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use ureq::http::Uri;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Other,
    DeepSeek,
    OpenRouter,
    Free,
}

/// En el orden de las pestañas.
pub const KINDS: [Kind; 4] = [Kind::Other, Kind::DeepSeek, Kind::OpenRouter, Kind::Free];

/// A quién se pregunta.
#[derive(Clone, Default, PartialEq)]
pub enum Target {
    #[default]
    Nobody,
    Hermes,
    Api(Api),
}

impl Kind {
    pub fn url(self) -> &'static str {
        match self {
            Self::DeepSeek => "https://api.deepseek.com",
            Self::OpenRouter => "https://openrouter.ai/api/v1",
            Self::Free | Self::Other => "",
        }
    }

    pub fn model(self) -> &'static str {
        match self {
            Self::DeepSeek => "deepseek-flash",
            _ => "",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            Self::Free => {
                "Solar Mini 4.5, sin coste ni clave. Funciona a través de Hermes, con la sesión de Nous iniciada."
            }
            Self::DeepSeek => "La clave se crea en platform.deepseek.com, en «API keys».",
            Self::OpenRouter => {
                "La clave se crea en openrouter.ai/keys. Los modelos acabados en «:free» no cuestan nada."
            }
            Self::Other => {
                "Cualquiera compatible con OpenAI, en este equipo, en otro de tu red o en internet. Con Ollama suele ser http://IP:11434/v1. Deja la clave vacía si no la pide."
            }
        }
    }
}

/// Un servicio compatible con OpenAI. Sin `Debug`, para que la clave no acabe
/// en ningún mensaje.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Api {
    pub url: String,
    #[serde(default)]
    pub key: String,
    pub model: String,
}

impl Api {
    /// Nombre corto del modelo, para enseñarlo.
    pub fn name(&self) -> &str {
        self.model.rsplit('/').next().unwrap_or(&self.model)
    }

    pub fn host(&self) -> &str {
        host(&self.url).unwrap_or_default()
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Providers {
    pub active: Option<Kind>,
    deepseek: Option<Api>,
    openrouter: Option<Api>,
    other: Option<Api>,
}

impl Providers {
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let part = path.with_extension("part");
        // Los permisos se ponen al crearlo: lo que hubiera de antes no vale.
        match std::fs::remove_file(&part) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&part)?
            .write_all(&serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(part, path)
    }

    pub fn get(&self, kind: Kind) -> Option<&Api> {
        match kind {
            Kind::Free => None,
            Kind::DeepSeek => self.deepseek.as_ref(),
            Kind::OpenRouter => self.openrouter.as_ref(),
            Kind::Other => self.other.as_ref(),
        }
    }

    /// El que está en uso.
    pub fn target(&self) -> Target {
        match self.active {
            Some(Kind::Free) => Target::Hermes,
            Some(kind) => self.get(kind).cloned().map_or(Target::Nobody, Target::Api),
            None => Target::Nobody,
        }
    }

    pub fn set(&mut self, kind: Kind, target: Target) {
        self.active = Some(kind);
        if let Target::Api(api) = target {
            match kind {
                Kind::Free => {}
                Kind::DeepSeek => self.deepseek = Some(api),
                Kind::OpenRouter => self.openrouter = Some(api),
                Kind::Other => self.other = Some(api),
            }
        }
    }

    /// Lo escrito en el formulario. Sin clave nueva vale la guardada, pero solo
    /// para el mismo servidor: nunca se manda a otro.
    pub fn draft(&self, kind: Kind, url: &str, key: &str, model: &str) -> Result<Api, String> {
        let url = if kind == Kind::Other {
            normalize(url)?
        } else {
            kind.url().to_owned()
        };
        let mut key = key.trim().to_owned();
        if key.is_empty()
            && let Some(saved) = self.get(kind)
            && host(&saved.url) == host(&url)
        {
            key.clone_from(&saved.key);
        }
        if key.chars().any(|c| !c.is_ascii_graphic()) {
            return Err("La clave no puede llevar espacios ni tildes.".into());
        }
        if key.is_empty() && kind != Kind::Other {
            return Err("Falta la clave.".into());
        }
        Ok(Api {
            url,
            key,
            model: model.trim().to_owned(),
        })
    }
}

fn host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    rest.split('/').next()
}

fn is_near(host: &str) -> bool {
    use std::net::IpAddr;
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    // Un nombre sin puntos solo existe en la red de casa.
    (!host.contains(['.', ':']) && !host.is_empty())
        || [
            ".local",
            ".lan",
            ".home",
            ".internal",
            ".home.arpa",
            ".ts.net",
        ]
        .iter()
        .any(|end| host.ends_with(end))
        || host.parse::<IpAddr>().is_ok_and(|ip| match ip {
            IpAddr::V4(ip) => {
                // 100.64.0.0/10 es la red de Tailscale, que ya va cifrada.
                let [a, b, ..] = ip.octets();
                ip.is_loopback() || ip.is_private() || (a == 100 && (64..128).contains(&b))
            }
            IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
        })
}

/// Acepta lo que se suele copiar de una documentación y lo deja en la base.
fn normalize(url: &str) -> Result<String, String> {
    let bad = || "Esa dirección no se entiende.".to_owned();
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix("/chat/completions").unwrap_or(url);
    if url.is_empty() {
        return Err("Falta la dirección del servicio.".into());
    }
    if url.ends_with(':') {
        return Err(bad());
    }
    let url = if url.contains("://") {
        url.to_owned()
    } else {
        let near = url.split(['/', ':']).next().is_some_and(is_near);
        format!("{}://{url}", if near { "http" } else { "https" })
    };
    let uri: Uri = url.parse().map_err(|_| bad())?;
    let host = uri.host().filter(|h| !h.is_empty()).ok_or_else(bad)?;
    if uri.query().is_some() || uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err(bad());
    }
    match uri.scheme_str() {
        Some("https") => Ok(url),
        Some("http") if is_near(host) => Ok(url),
        Some("http") => {
            Err("Fuera de tu red tiene que ser https: si no, la clave viajaría a la vista.".into())
        }
        _ => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direcciones() {
        for (from, to) in [
            ("https://api.openai.com/v1/", "https://api.openai.com/v1"),
            ("api.groq.com/openai/v1", "https://api.groq.com/openai/v1"),
            ("https://x.com/v1/chat/completions", "https://x.com/v1"),
            ("localhost:11434/v1", "http://localhost:11434/v1"),
            ("http://192.168.1.5:8080/v1", "http://192.168.1.5:8080/v1"),
            ("http://[::1]:8080/v1", "http://[::1]:8080/v1"),
            ("http://minipc:11434/v1", "http://minipc:11434/v1"),
            ("minipc.local:1234/v1", "http://minipc.local:1234/v1"),
            ("http://100.101.102.103/v1", "http://100.101.102.103/v1"),
        ] {
            assert_eq!(normalize(from).as_deref(), Ok(to));
        }
        for bad in [
            "",
            "http://api.openai.com/v1",
            "http://localhost.evil.com/v1",
            "http://100.10.1.1/v1",
            "http://8.8.8.8/v1",
            "ftp://localhost/v1",
            "https://user:clave@x.com/v1",
            "https://",
            "hola mundo",
        ] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn la_clave_no_cambia_de_servidor() {
        let mut p = Providers::default();
        let api = p.draft(Kind::Other, "https://a.com/v1", " k1 ", "m");
        p.set(Kind::Other, api.map_or(Target::Nobody, Target::Api));
        let same = p.draft(Kind::Other, "https://a.com/v2", "", "m");
        assert!(same.is_ok_and(|a| a.key == "k1"));
        let moved = p.draft(Kind::Other, "https://b.com/v1", "", "m");
        assert!(moved.is_ok_and(|a| a.key.is_empty()));
        assert!(p.draft(Kind::DeepSeek, "", "", "m").is_err());
    }

    #[test]
    fn ida_y_vuelta() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("modelo.json");
        let mut p = Providers::default();
        assert!(p.target() == Target::Nobody, "no hay ninguno de serie");
        let api = p.draft(Kind::DeepSeek, "", "secreta", "deepseek-flash");
        p.set(Kind::DeepSeek, api.map_or(Target::Nobody, Target::Api));
        assert!(matches!(p.target(), Target::Api(a) if a.key == "secreta"));
        // Cambiar a otro no olvida la clave.
        p.set(Kind::Free, Target::Hermes);
        p.save(&path).unwrap();
        p.save(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let again = Providers::load(&path);
        assert!(again.target() == Target::Hermes);
        assert!(
            again
                .get(Kind::DeepSeek)
                .is_some_and(|a| a.key == "secreta")
        );
        std::fs::write(&path, "{roto").unwrap();
        assert!(Providers::load(&path).target() == Target::Nobody);
    }
}
