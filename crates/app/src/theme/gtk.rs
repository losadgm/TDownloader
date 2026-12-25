//! Puente con la configuración GTK del escritorio, el mismo de YT-MPV.
//!
//! Lee el tema GTK activo (xfconf, GSettings, settings.ini o `GTK_THEME`),
//! interpreta sus colores `@define-color` del CSS del tema, la fuente, la
//! preferencia clara/oscura, el color de acento y el tema de iconos, y vigila
//! los cambios para aplicarlos en caliente.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedValue, Value};

use super::{Rgba, ThemeData, adwaita, readable_accent};

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(default))
}

fn config_home() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}

fn data_home() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share")
}

// ---------------------------------------------------------------------------
// Portal XDG de ajustes
// ---------------------------------------------------------------------------

const DEST: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";

fn settings_proxy(conn: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(conn, DEST, PATH, "org.freedesktop.portal.Settings")
}

fn unwrap_variant(v: OwnedValue) -> OwnedValue {
    // `Read` (v1) devuelve el valor envuelto en una variante extra.
    match &*v {
        Value::Value(inner) => inner.try_to_owned().unwrap_or(v),
        _ => v,
    }
}

struct Portal {
    conn: Connection,
}

impl Portal {
    fn connect() -> Option<Self> {
        Connection::session().ok().map(|conn| Self { conn })
    }

    fn read(&self, namespace: &str, key: &str) -> Option<OwnedValue> {
        let proxy = settings_proxy(&self.conn).ok()?;
        if let Ok(v) = proxy.call::<_, _, OwnedValue>("ReadOne", &(namespace, key)) {
            return Some(unwrap_variant(v));
        }
        proxy
            .call::<_, _, OwnedValue>("Read", &(namespace, key))
            .ok()
            .map(unwrap_variant)
    }

    /// 0 = sin preferencia, 1 = oscuro, 2 = claro.
    fn color_scheme(&self) -> Option<u32> {
        self.read("org.freedesktop.appearance", "color-scheme")
            .and_then(|v| v.downcast_ref::<u32>().ok())
    }

    fn accent_color(&self) -> Option<(f64, f64, f64)> {
        let v = self.read("org.freedesktop.appearance", "accent-color")?;
        let (r, g, b) = v.downcast_ref::<(f64, f64, f64)>().ok()?;
        ((0.0..=1.0).contains(&r) && (0.0..=1.0).contains(&g) && (0.0..=1.0).contains(&b))
            .then_some((r, g, b))
    }
}

/// Llama a `on_change` (desde un hilo propio) cada vez que cambia un ajuste
/// de apariencia o de interfaz del escritorio.
fn watch_portal(on_change: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let Ok(conn) = Connection::session() else {
            return;
        };
        let Ok(proxy) = settings_proxy(&conn) else {
            return;
        };
        let Ok(signals) = proxy.receive_signal("SettingChanged") else {
            return;
        };
        for msg in signals {
            let Ok((ns, _key, _v)) = msg.body().deserialize::<(String, String, OwnedValue)>()
            else {
                continue;
            };
            if ns.starts_with("org.freedesktop.appearance") || ns.contains("interface") {
                on_change();
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Lectura de ajustes del escritorio
// ---------------------------------------------------------------------------

#[derive(Default, Debug)]
struct DesktopPrefs {
    theme: Option<String>,
    icon_theme: Option<String>,
    font: Option<String>,
    prefer_dark: Option<bool>,
    accent: Option<Rgba>,
}

fn desktop() -> String {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_lowercase()
}

fn non_empty(s: String) -> Option<String> {
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
        .and_then(non_empty)
}

fn gsettings(schema: &str, key: &str) -> Option<String> {
    let v = run("gsettings", &["get", schema, key])?;
    non_empty(v.trim().trim_matches('\'').to_string())
}

fn xfconf(prop: &str) -> Option<String> {
    run("xfconf-query", &["-c", "xsettings", "-p", prop])
}

fn settings_ini(key: &str) -> Option<String> {
    for v in ["gtk-4.0", "gtk-3.0"] {
        let Ok(text) = std::fs::read_to_string(config_home().join(v).join("settings.ini")) else {
            continue;
        };
        for line in text.lines() {
            if let Some((k, val)) = line.split_once('=')
                && k.trim() == key
            {
                return non_empty(val.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

fn read_prefs() -> DesktopPrefs {
    let de = desktop();
    let mut p = DesktopPrefs::default();
    let gnome = "org.gnome.desktop.interface";

    if de.contains("xfce") {
        p.theme = xfconf("/Net/ThemeName");
        p.icon_theme = xfconf("/Net/IconThemeName");
        p.font = xfconf("/Gtk/FontName");
    } else if de.contains("cinnamon") {
        let s = "org.cinnamon.desktop.interface";
        p.theme = gsettings(s, "gtk-theme");
        p.icon_theme = gsettings(s, "icon-theme");
        p.font = gsettings(s, "font-name");
    } else if de.contains("mate") {
        let s = "org.mate.interface";
        p.theme = gsettings(s, "gtk-theme");
        p.icon_theme = gsettings(s, "icon-theme");
        p.font = gsettings(s, "font-name");
    } else if de.contains("kde") || de.contains("lxqt") {
        p.theme = settings_ini("gtk-theme-name");
        p.icon_theme = settings_ini("gtk-icon-theme-name");
        p.font = settings_ini("gtk-font-name");
    }
    p.theme = p
        .theme
        .or_else(|| gsettings(gnome, "gtk-theme"))
        .or_else(|| settings_ini("gtk-theme-name"));
    p.icon_theme = p
        .icon_theme
        .or_else(|| gsettings(gnome, "icon-theme"))
        .or_else(|| settings_ini("gtk-icon-theme-name"));
    p.font = p
        .font
        .or_else(|| gsettings(gnome, "font-name"))
        .or_else(|| settings_ini("gtk-font-name"));

    let portal = Portal::connect();
    p.prefer_dark = portal
        .as_ref()
        .and_then(|s| s.color_scheme())
        .and_then(|c| match c {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        })
        .or_else(|| {
            gsettings(gnome, "color-scheme")
                .map(|v| v == "prefer-dark")
                .filter(|d| *d)
        })
        .or_else(|| {
            settings_ini("gtk-application-prefer-dark-theme").map(|v| v == "1" || v == "true")
        });
    p.accent = portal
        .as_ref()
        .and_then(|s| s.accent_color())
        .map(|(r, g, b)| Rgba { r, g, b, a: 1.0 })
        .or_else(|| gsettings(gnome, "accent-color").and_then(|n| adwaita_accent(&n)));
    p
}

fn adwaita_accent(name: &str) -> Option<Rgba> {
    Some(match name {
        "blue" => Rgba::rgb(0x35, 0x84, 0xe4),
        "teal" => Rgba::rgb(0x21, 0x90, 0xa4),
        "green" => Rgba::rgb(0x3a, 0x94, 0x4a),
        "yellow" => Rgba::rgb(0xc8, 0x88, 0x00),
        "orange" => Rgba::rgb(0xed, 0x5b, 0x00),
        "red" => Rgba::rgb(0xe6, 0x2d, 0x42),
        "pink" => Rgba::rgb(0xd5, 0x61, 0x99),
        "purple" => Rgba::rgb(0x91, 0x41, 0xac),
        "slate" => Rgba::rgb(0x6f, 0x83, 0x96),
        _ => return None,
    })
}

/// "Inter Semi-Bold 10" -> ("Inter", 10.0)
pub fn parse_font(desc: &str) -> (Option<String>, Option<f64>) {
    let mut words: Vec<&str> = desc.split_whitespace().collect();
    let size = words
        .last()
        .and_then(|w| w.trim_end_matches("px").parse::<f64>().ok());
    if size.is_some() {
        words.pop();
    }
    const STYLE: &[&str] = &[
        "bold",
        "italic",
        "oblique",
        "light",
        "medium",
        "regular",
        "thin",
        "book",
        "heavy",
        "black",
        "semi-bold",
        "semibold",
        "demi-bold",
        "extra-bold",
        "ultra-bold",
        "extra-light",
        "ultra-light",
        "condensed",
        "normal",
        "semi-light",
    ];
    while words
        .last()
        .is_some_and(|w| STYLE.contains(&w.to_lowercase().as_str()))
    {
        words.pop();
    }
    let family = words.join(" ");
    let family = family.split(',').next().unwrap_or("").trim().to_string();
    (
        (!family.is_empty()).then_some(family),
        size.filter(|s| *s > 3.0 && *s < 72.0),
    )
}

// ---------------------------------------------------------------------------
// CSS del tema
// ---------------------------------------------------------------------------

fn data_dirs() -> Vec<PathBuf> {
    let mut v = vec![data_home()];
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let sys = if sys.is_empty() {
        "/usr/local/share:/usr/share".to_string()
    } else {
        sys
    };
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    v
}

fn theme_css(name: &str, dark: bool) -> Option<PathBuf> {
    let home = home();
    let mut bases: Vec<PathBuf> = vec![data_dirs()[0].join("themes"), home.join(".themes")];
    bases.extend(data_dirs().into_iter().skip(1).map(|d| d.join("themes")));
    for base in bases {
        let dir = base.join(name);
        for sub in ["gtk-3.0", "gtk-4.0"] {
            let d = dir.join(sub);
            if dark && d.join("gtk-dark.css").is_file() {
                return Some(d.join("gtk-dark.css"));
            }
            if d.join("gtk.css").is_file() {
                return Some(d.join("gtk.css"));
            }
        }
    }
    None
}

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("*/") {
            Some(j) => rest = &rest[i + 2 + j + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn collect_defines(
    path: &Path,
    depth: u32,
    defs: &mut HashMap<String, String>,
    seen: &mut HashSet<PathBuf>,
) {
    if depth > 6 || !seen.insert(path.to_path_buf()) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let text = strip_comments(&text);
    let dir = path.parent().unwrap_or(Path::new("/"));
    for stmt in text.split(';') {
        let stmt = stmt.trim();
        // El bloque puede venir precedido de reglas anteriores en la misma "frase".
        let stmt = match stmt.rfind('}') {
            Some(i) => stmt[i + 1..].trim(),
            None => stmt,
        };
        if let Some(rest) = stmt.strip_prefix("@define-color") {
            let rest = rest.trim();
            if let Some((name, value)) = rest.split_once(char::is_whitespace) {
                defs.insert(name.trim().to_string(), value.trim().to_string());
            }
        } else if let Some(rest) = stmt.strip_prefix("@import") {
            let rest = rest.trim();
            let inner = rest
                .strip_prefix("url(")
                .and_then(|r| r.strip_suffix(')'))
                .unwrap_or(rest);
            let file = inner.trim().trim_matches(|c| c == '"' || c == '\'');
            if file.starts_with("resource:") {
                continue;
            }
            let file = file.strip_prefix("file://").unwrap_or(file);
            let p = if Path::new(file).is_absolute() {
                PathBuf::from(file)
            } else {
                dir.join(file)
            };
            collect_defines(&p, depth + 1, defs, seen);
        }
    }
}

struct ColorParser<'a> {
    defs: &'a HashMap<String, String>,
    resolving: HashSet<String>,
}

impl<'a> ColorParser<'a> {
    fn named(&mut self, name: &str) -> Option<Rgba> {
        if !self.resolving.insert(name.to_string()) {
            return None;
        }
        let r = self.defs.get(name).and_then(|v| self.parse(v));
        self.resolving.remove(name);
        r
    }

    fn parse(&mut self, s: &str) -> Option<Rgba> {
        let s = s.trim();
        if let Some(n) = s.strip_prefix('@') {
            return self.named(n.trim());
        }
        if let Some(h) = s.strip_prefix('#') {
            return parse_hex(h);
        }
        let (fname, args) = match s.find('(') {
            Some(i) if s.ends_with(')') => (s[..i].trim().to_lowercase(), &s[i + 1..s.len() - 1]),
            _ => return named_color(&s.to_lowercase()),
        };
        let args = split_args(args);
        let num = |x: &str| -> Option<f64> {
            let x = x.trim();
            if let Some(p) = x.strip_suffix('%') {
                p.trim().parse::<f64>().ok().map(|v| v / 100.0)
            } else {
                x.parse::<f64>().ok()
            }
        };
        let channel = |x: &str| -> Option<f64> {
            let x = x.trim();
            if let Some(p) = x.strip_suffix('%') {
                p.trim().parse::<f64>().ok().map(|v| v / 100.0)
            } else {
                x.parse::<f64>().ok().map(|v| v / 255.0)
            }
        };
        match (fname.as_str(), args.len()) {
            ("rgb", 3) => Some(Rgba {
                r: channel(&args[0])?,
                g: channel(&args[1])?,
                b: channel(&args[2])?,
                a: 1.0,
            }),
            ("rgba", 4) => Some(Rgba {
                r: channel(&args[0])?,
                g: channel(&args[1])?,
                b: channel(&args[2])?,
                a: num(&args[3])?,
            }),
            ("shade", 2) => Some(self.parse(&args[0])?.shade(num(&args[1])?)),
            ("lighter", 1) => Some(self.parse(&args[0])?.shade(1.3)),
            ("darker", 1) => Some(self.parse(&args[0])?.shade(0.7)),
            ("alpha", 2) => {
                let c = self.parse(&args[0])?;
                Some(c.with_alpha((c.a * num(&args[1])?).clamp(0.0, 1.0)))
            }
            ("mix", 3) => {
                let a = self.parse(&args[0])?;
                let b = self.parse(&args[1])?;
                Some(a.mix(b, num(&args[2])?.clamp(0.0, 1.0)))
            }
            _ => None,
        }
    }
}

fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c)
            }
            ')' => {
                depth -= 1;
                cur.push(c)
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn parse_hex(h: &str) -> Option<Rgba> {
    let h = h.trim();
    let d = |s: &str| u8::from_str_radix(s, 16).ok();
    let (r, g, b, a) = match h.len() {
        3 | 4 => {
            let c: Vec<u8> = h
                .chars()
                .map(|c| d(&format!("{c}{c}")))
                .collect::<Option<_>>()?;
            (c[0], c[1], c[2], c.get(3).copied().unwrap_or(255))
        }
        6 => (d(&h[0..2])?, d(&h[2..4])?, d(&h[4..6])?, 255),
        8 => (d(&h[0..2])?, d(&h[2..4])?, d(&h[4..6])?, d(&h[6..8])?),
        _ => return None,
    };
    Some(Rgba::rgb(r, g, b).with_alpha(a as f64 / 255.0))
}

fn named_color(n: &str) -> Option<Rgba> {
    Some(match n {
        "white" => Rgba::rgb(255, 255, 255),
        "black" => Rgba::rgb(0, 0, 0),
        "transparent" => Rgba::rgb(0, 0, 0).with_alpha(0.0),
        "red" => Rgba::rgb(255, 0, 0),
        "green" => Rgba::rgb(0, 128, 0),
        "blue" => Rgba::rgb(0, 0, 255),
        "gray" | "grey" => Rgba::rgb(128, 128, 128),
        "silver" => Rgba::rgb(192, 192, 192),
        "orange" => Rgba::rgb(255, 165, 0),
        "yellow" => Rgba::rgb(255, 255, 0),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Construcción de la paleta
// ---------------------------------------------------------------------------

/// `force`: claro u oscuro, diga lo que diga el escritorio.
pub fn load(force: Option<bool>) -> ThemeData {
    let prefs = read_prefs();
    let env_theme = std::env::var("GTK_THEME").ok().and_then(non_empty);
    let (theme_name, forced_dark) = match &env_theme {
        Some(t) => {
            let (n, variant) = t.split_once(':').unwrap_or((t.as_str(), ""));
            (
                n.to_string(),
                variant.eq_ignore_ascii_case("dark").then_some(true),
            )
        }
        None => (
            prefs.theme.clone().unwrap_or_else(|| "Adwaita".into()),
            None,
        ),
    };
    let name_dark = theme_name.to_lowercase().contains("dark");
    let want_dark = force
        .or(forced_dark)
        .or(prefs.prefer_dark)
        .unwrap_or(name_dark);

    let builtin = matches!(
        theme_name.as_str(),
        "Adwaita" | "Adwaita-dark" | "Default" | "HighContrast"
    );
    let read = |name: &str| {
        let path = theme_css(name, want_dark)?;
        let mut defs = HashMap::new();
        collect_defines(&path, 0, &mut defs, &mut HashSet::new());
        let data = from_defines(&defs, want_dark, prefs.accent)?;
        force.is_none_or(|f| f == data.dark).then_some(data)
    };
    let mut data = if builtin { None } else { read(&theme_name) };
    if data.is_none() && force.is_some() && !builtin {
        // El mismo tema, en su otra versión.
        data = siblings(&theme_name, want_dark)
            .iter()
            .find_map(|n| read(n));
    }
    let mut data = data.unwrap_or_else(|| {
        let dark = want_dark || (force.is_none() && theme_name == "Adwaita-dark");
        adwaita(dark, prefs.accent)
    });

    if let Some(font) = &prefs.font {
        let (fam, size) = parse_font(font);
        data.font_family = fam;
        data.font_size_pt = size;
    }
    data.icon_theme = prefs.icon_theme;
    data
}

/// Cómo se puede llamar la versión oscura, o la clara, de un tema.
fn siblings(name: &str, dark: bool) -> Vec<String> {
    let ends = ["-darker", "-Darker", "-dark", "-Dark", "-light", "-Light"];
    let base = ends.iter().find_map(|e| name.strip_suffix(e));
    let base = base.unwrap_or(name);
    let ends = if dark {
        ["-dark", "-Dark"]
    } else {
        ["-light", "-Light"]
    };
    let mut all = vec![base.to_owned()];
    all.extend(ends.iter().map(|e| format!("{base}{e}")));
    all.retain(|n| n != name);
    all
}

fn from_defines(
    defs: &HashMap<String, String>,
    want_dark: bool,
    sys_accent: Option<Rgba>,
) -> Option<ThemeData> {
    let mut p = ColorParser {
        defs,
        resolving: HashSet::new(),
    };
    let mut look = |names: &[&str]| names.iter().find_map(|n| p.named(n));

    let window_bg = look(&["window_bg_color", "theme_bg_color", "bg_color"])?;
    let window_fg = look(&["window_fg_color", "theme_fg_color", "fg_color"])?;
    let window_bg = window_bg.over(if want_dark {
        Rgba::rgb(0, 0, 0)
    } else {
        Rgba::rgb(255, 255, 255)
    });
    let dark = window_bg.luminance() < 0.4;
    let base = adwaita(dark, sys_accent);

    let view_bg = look(&["view_bg_color", "theme_base_color", "base_color"])
        .unwrap_or(window_bg)
        .over(window_bg);
    let accent_bg = look(&[
        "accent_bg_color",
        "theme_selected_bg_color",
        "selected_bg_color",
    ])
    .map(|c| c.over(window_bg))
    .unwrap_or(base.accent_bg);
    let accent_fg = look(&[
        "accent_fg_color",
        "theme_selected_fg_color",
        "selected_fg_color",
    ])
    .unwrap_or(base.accent_fg);
    let accent = look(&["accent_color"]).unwrap_or(accent_bg);
    let headerbar_bg = look(&["headerbar_bg_color"])
        .map(|c| c.over(window_bg))
        .unwrap_or_else(|| window_bg.shade(if dark { 1.12 } else { 0.97 }));
    let border = look(&["borders", "border_color", "unfocused_borders"]).unwrap_or(base.border);
    let error = look(&["error_color", "error_fg_color", "destructive_color"]).unwrap_or(base.error);
    let warning = look(&["warning_color", "warning_fg_color"]).unwrap_or(base.warning);
    let success = look(&["success_color", "success_fg_color"]).unwrap_or(base.success);

    Some(ThemeData {
        dark,
        window_bg,
        window_fg,
        view_bg,
        headerbar_bg,
        accent_bg,
        accent_fg,
        accent: readable_accent(accent, window_bg),
        border,
        error,
        warning,
        success,
        font_family: None,
        font_size_pt: None,
        icon_theme: None,
    })
}

// ---------------------------------------------------------------------------
// Tema de iconos
// ---------------------------------------------------------------------------

fn icon_theme_dirs(theme: &str) -> Vec<PathBuf> {
    let home = home();
    let mut bases = vec![data_dirs()[0].join("icons"), home.join(".icons")];
    bases.extend(data_dirs().into_iter().skip(1).map(|d| d.join("icons")));
    bases
        .into_iter()
        .map(|b| b.join(theme))
        .filter(|d| d.is_dir())
        .collect()
}

fn inherits(theme: &str) -> Vec<String> {
    for dir in icon_theme_dirs(theme) {
        if let Ok(text) = std::fs::read_to_string(dir.join("index.theme")) {
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("Inherits=") {
                    return v
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
            }
        }
    }
    Vec::new()
}

fn walk(
    dir: &Path,
    depth: u32,
    wanted: &HashSet<String>,
    found: &mut HashMap<String, (i32, PathBuf)>,
) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(stem) = name.strip_suffix(".svg") {
            if wanted.contains(stem) {
                let p = path.to_string_lossy();
                let score = if p.contains("symbolic") {
                    3
                } else if p.contains("scalable") {
                    2
                } else if p.contains("/16") {
                    1
                } else {
                    0
                };
                let better = found.get(stem).is_none_or(|(s, _)| score > *s);
                if better && path.is_file() {
                    found.insert(stem.to_string(), (score, path));
                }
            }
        } else if !name.contains('.')
            && entry
                .file_type()
                .map(|t| t.is_dir() || t.is_symlink())
                .unwrap_or(false)
            && path.is_dir()
        {
            walk(&path, depth + 1, wanted, found);
        }
    }
}

/// Busca en el tema de iconos (y los que hereda) las variantes simbólicas.
/// `names` son nombres sin el sufijo `-symbolic`.
pub fn find_icons(theme: Option<&str>, names: &[&str]) -> HashMap<String, PathBuf> {
    let mut chain: Vec<String> = Vec::new();
    let mut queue: Vec<String> = theme.map(|t| vec![t.to_string()]).unwrap_or_default();
    while let Some(t) = queue.pop() {
        if chain.contains(&t) || chain.len() > 6 {
            continue;
        }
        let parents = inherits(&t);
        chain.push(t);
        queue.extend(parents.into_iter().rev());
    }
    let mut result = HashMap::new();
    let mut pending: HashSet<String> = names.iter().map(|n| format!("{n}-symbolic")).collect();
    for t in chain.iter().filter(|t| t.as_str() != "hicolor") {
        if pending.is_empty() {
            break;
        }
        let mut found = HashMap::new();
        for dir in icon_theme_dirs(t) {
            walk(&dir, 0, &pending, &mut found);
        }
        for (stem, (_, path)) in found {
            pending.remove(&stem);
            result.insert(stem.trim_end_matches("-symbolic").to_string(), path);
        }
    }
    result
}

// ---------------------------------------------------------------------------
// Vigilancia de cambios
// ---------------------------------------------------------------------------

fn spawn_monitor(cmd: &str, args: &[&str], on_change: std::sync::Arc<dyn Fn() + Send + Sync>) {
    let mut c = Command::new(cmd);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let Ok(mut child) = c.spawn() else { return };
    let Some(out) = child.stdout.take() else {
        return;
    };
    std::thread::spawn(move || {
        for _ in BufReader::new(out).lines().map_while(Result::ok) {
            on_change();
        }
        let _ = child.wait();
    });
}

/// Llama a `on_change` (desde otros hilos) cuando cambia algo del tema.
pub fn watch(on_change: impl Fn() + Send + Sync + 'static) {
    let cb: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(on_change);
    let c = cb.clone();
    watch_portal(move || c());
    let de = desktop();
    if de.contains("xfce") {
        spawn_monitor("xfconf-query", &["-c", "xsettings", "-m"], cb.clone());
    }
    let schema = if de.contains("cinnamon") {
        "org.cinnamon.desktop.interface"
    } else {
        "org.mate.interface"
    };
    if de.contains("cinnamon") || de.contains("mate") {
        spawn_monitor("gsettings", &["monitor", schema], cb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts() {
        assert_eq!(parse_font("Inter 10"), (Some("Inter".into()), Some(10.0)));
        assert_eq!(
            parse_font("Cantarell Bold 11.5"),
            (Some("Cantarell".into()), Some(11.5))
        );
        assert_eq!(parse_font("Noto Sans"), (Some("Noto Sans".into()), None));
    }

    #[test]
    fn colors() {
        let mut defs = HashMap::new();
        defs.insert("bg".to_string(), "#1A1E21".to_string());
        defs.insert("wm".to_string(), "shade(@bg, 1.2)".to_string());
        defs.insert("b".to_string(), "rgba(12, 14, 21, 0.8)".to_string());
        defs.insert("s".to_string(), "alpha(black, 0.35)".to_string());
        defs.insert("m".to_string(), "mix(@bg, white, 0.5)".to_string());
        let mut p = ColorParser {
            defs: &defs,
            resolving: HashSet::new(),
        };
        assert_eq!(p.named("bg"), Some(Rgba::rgb(0x1a, 0x1e, 0x21)));
        assert!(p.named("wm").unwrap().luminance() > p.named("bg").unwrap().luminance());
        assert!((p.named("b").unwrap().a - 0.8).abs() < 1e-9);
        assert!((p.named("s").unwrap().a - 0.35).abs() < 1e-9);
        assert!(p.named("m").unwrap().r > 0.5);
    }
}
