//! Qué modelo de lenguaje se usa, si se usa alguno: cualquiera que hable como la
//! API de OpenAI. Va en un archivo propio que solo puede leer el usuario, porque
//! lleva la clave.

use std::path::Path;

use serde::{Deserialize, Serialize};
use ureq::http::Uri;

use crate::spend::{self, Price};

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

/// Cómo busca en internet un servicio: no hay una forma común de pedírselo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Deepseek,
    Openrouter,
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
    /// Lo que cobra, si el servicio lo dice.
    #[serde(default)]
    pub price: Option<Price>,
    /// Si busca como otro, por estar delante de él. Se pone a mano en el archivo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
}

/// Lo que se supone que cobra uno del que no se sabe: como los más caros.
const DEAR: Price = Price {
    input: 5.0,
    output: 25.0,
};

impl Api {
    /// Nombre corto del modelo, para enseñarlo.
    pub fn name(&self) -> &str {
        self.model.rsplit('/').next().unwrap_or(&self.model)
    }

    pub fn host(&self) -> &str {
        host(&self.url).unwrap_or_default()
    }

    /// Con qué puede buscar en internet, si puede.
    pub fn engine(&self) -> Option<Engine> {
        self.engine.or(match self.host() {
            "api.deepseek.com" => Some(Engine::Deepseek),
            "openrouter.ai" => Some(Engine::Openrouter),
            _ => None,
        })
    }

    /// El que se usa para buscar, con la misma cuenta. En DeepSeek solo sabe uno.
    pub fn searcher(&self) -> Self {
        let mut api = self.clone();
        if self.host() == "api.deepseek.com" && !self.model.contains("flash") {
            api.model = "deepseek-flash".into();
            api.price = None;
        }
        api
    }

    /// Está en este equipo o en la red de casa.
    fn is_near(&self) -> bool {
        let uri: Option<Uri> = self.url.parse().ok();
        uri.is_some_and(|u| u.host().is_some_and(is_near))
    }

    /// Lo que cobra, o `None` si no se sabe.
    pub fn known_price(&self) -> Option<Price> {
        if self.price.is_some() {
            return self.price;
        }
        if self.is_near() || self.model.ends_with(":free") {
            return Some(Price::default());
        }
        // DeepSeek no lo dice al preguntarle. Son los de hora punta, los más altos:
        // https://api-docs.deepseek.com/quick_start/pricing (diciembre de 2026).
        let (input, output) = match (self.host(), self.model.as_str()) {
            ("api.deepseek.com", m) if m.contains("flash") => (0.3, 1.2),
            ("api.deepseek.com", _) => (1.32, 3.96),
            _ => return None,
        };
        Some(Price { input, output })
    }

    pub fn price(&self) -> Price {
        self.known_price().unwrap_or(DEAR)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Chosen {
    /// Se está usando. Dejar de hacerlo no olvida lo escrito.
    pub active: bool,
    pub api: Option<Api>,
    /// Lo que se puede gastar al mes, en dólares.
    pub limit: f64,
}

impl Default for Chosen {
    fn default() -> Self {
        Self {
            active: false,
            api: None,
            limit: spend::LIMIT,
        }
    }
}

impl Chosen {
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        tdl_core::write_private(path, &serde_json::to_vec_pretty(self)?)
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
        let saved = self.api.as_ref();
        let saved = saved.filter(|s| host(&s.url) == host(&url));
        if key.is_empty()
            && let Some(saved) = saved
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
            price: None,
            engine: saved.and_then(|s| s.engine),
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
    fn precios() {
        let price = |url: &str, model: &str| {
            let api = Api {
                url: url.into(),
                model: model.into(),
                ..Api::default()
            };
            api.known_price().map(|p| (p.input, p.output))
        };
        let deepseek = "https://api.deepseek.com";
        assert_eq!(price(deepseek, "deepseek-flash"), Some((0.3, 1.2)));
        assert_eq!(price(deepseek, "deepseek-v4-pro"), Some((1.32, 3.96)));
        assert_eq!(price("http://localhost:11434/v1", "x"), Some((0.0, 0.0)));
        assert_eq!(price("http://[::1]:8080/v1", "x"), Some((0.0, 0.0)));
        assert_eq!(price("https://a.com/v1", "solar:free"), Some((0.0, 0.0)));
        assert_eq!(price("https://a.com/v1", "caro"), None);
    }

    #[test]
    fn quien_busca_en_internet() {
        let api = |url: &str, model: &str| Api {
            url: url.into(),
            model: model.into(),
            ..Api::default()
        };
        let pro = api("https://api.deepseek.com", "deepseek-v4-pro");
        assert_eq!(pro.engine(), Some(Engine::Deepseek));
        assert_eq!(pro.searcher().model, "deepseek-flash");
        let other = api("https://openrouter.ai/api/v1", "a/b:free");
        assert_eq!(other.engine(), Some(Engine::Openrouter));
        assert_eq!(other.searcher().model, "a/b:free");
        assert_eq!(api("http://localhost:11434/v1", "x").engine(), None);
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
        // Lo guardado antes de que hubiera límite.
        std::fs::write(&path, r#"{"active":false,"api":null}"#).unwrap();
        assert_eq!(Chosen::load(&path).limit, spend::LIMIT);
        p.limit = 2.0;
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
        assert_eq!(again.limit, 2.0);
        assert!(
            again
                .api
                .is_some_and(|a| a.key == "secreta" && a.effort == Effort::High)
        );
        std::fs::write(&path, "{roto").unwrap();
        assert!(Chosen::load(&path).current().is_none());
    }
}
