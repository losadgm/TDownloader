//! Qué modelo de lenguaje se usa, si se usa alguno: cualquiera que hable como la
//! API de OpenAI. Va en un archivo propio que solo puede leer el usuario, porque
//! lleva la clave.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use ureq::http::Uri;

/// Cuánto razona el modelo antes de contestar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    /// Lo que tenga por costumbre: no se le dice nada.
    Auto,
    None,
    /// Con Solar Mini, de aquí a «medio» no mejora y de «nada» a aquí, mucho.
    #[default]
    Low,
    Medium,
    High,
}

impl Effort {
    pub const ALL: [Self; 5] = [Self::Auto, Self::None, Self::Low, Self::Medium, Self::High];

    pub fn id(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::None => Some("none"),
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Auto => "Automático",
            Self::None => "Nada",
            Self::Low => "Poco",
            Self::Medium => "Medio",
            Self::High => "Mucho",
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
    #[serde(default)]
    pub effort: Effort,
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
pub struct Chosen {
    /// Se está usando. Dejar de hacerlo no olvida lo escrito.
    pub active: bool,
    pub api: Option<Api>,
}

impl Chosen {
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

    /// El que está en uso.
    pub fn current(&self) -> Option<&Api> {
        self.api.as_ref().filter(|_| self.active)
    }

    pub fn set(&mut self, api: Api) {
        self.active = true;
        self.api = Some(api);
    }

    /// Lo escrito en el formulario. Sin clave nueva vale la guardada, pero solo
    /// para el mismo servidor: nunca se manda a otro.
    pub fn draft(&self, url: &str, key: &str, model: &str) -> Result<Api, String> {
        let url = normalize(url)?;
        let mut key = key.trim().to_owned();
        if key.is_empty()
            && let Some(saved) = &self.api
            && host(&saved.url) == host(&url)
        {
            key.clone_from(&saved.key);
        }
        if key.chars().any(|c| !c.is_ascii_graphic()) {
            return Err("La clave no puede llevar espacios ni tildes.".into());
        }
        Ok(Api {
            url,
            key,
            model: model.trim().to_owned(),
            effort: Effort::default(),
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
        let mut p = Chosen::default();
        let api = p.draft("https://a.com/v1", " k1 ", "m");
        p.set(api.unwrap_or_default());
        let same = p.draft("https://a.com/v2", "", "m");
        assert!(same.is_ok_and(|a| a.key == "k1"));
        let moved = p.draft("https://b.com/v1", "", "m");
        assert!(moved.is_ok_and(|a| a.key.is_empty()));
    }

    #[test]
    fn ida_y_vuelta() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("modelo.json");
        let mut p = Chosen::default();
        assert!(p.current().is_none(), "no hay ninguno de serie");
        let api = p.draft("https://a.com/v1", "secreta", "deepseek-flash");
        let mut api = api.unwrap_or_default();
        api.effort = Effort::High;
        p.set(api);
        assert!(p.current().is_some_and(|a| a.key == "secreta"));
        // Dejar de usarlo no olvida la clave.
        p.active = false;
        p.save(&path).unwrap();
        p.save(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let again = Chosen::load(&path);
        assert!(again.current().is_none());
        assert!(
            again
                .api
                .is_some_and(|a| a.key == "secreta" && a.effort == Effort::High)
        );
        std::fs::write(&path, "{roto").unwrap();
        assert!(Chosen::load(&path).current().is_none());
    }
}
