//! Colores, letra e iconos de la interfaz. En Linux salen del tema GTK del
//! escritorio, como en YT-MPV; en los demás sistemas, de la paleta de Adwaita.

// Mezclar y aclarar colores solo hace falta al interpretar un tema GTK.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

#[cfg(target_os = "linux")]
mod gtk;

#[cfg(target_os = "linux")]
use std::{
    sync::atomic::{AtomicU64, Ordering},
    sync::{Arc, Mutex},
    time::Duration,
};

use slint::ComponentHandle;

#[cfg(target_os = "linux")]
use crate::ui::Icons;
use crate::ui::{App, Theme};

#[derive(Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl std::fmt::Debug for Rgba {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        write!(
            f,
            "#{:02x}{:02x}{:02x}{:02x}",
            c(self.r),
            c(self.g),
            c(self.b),
            c(self.a)
        )
    }
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f64 / 255.0,
            g: g as f64 / 255.0,
            b: b as f64 / 255.0,
            a: 1.0,
        }
    }
    pub fn with_alpha(self, a: f64) -> Self {
        Self { a, ..self }
    }
    pub fn luminance(&self) -> f64 {
        let lin = |c: f64| {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }
    pub fn contrast(&self, other: &Rgba) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    pub fn mix(self, other: Rgba, t: f64) -> Rgba {
        Rgba {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }
    /// Equivalente a `shade()` de GTK (escala luminosidad y saturación en HLS).
    pub fn shade(self, factor: f64) -> Rgba {
        let (h, mut l, mut s) = rgb_to_hls(self.r, self.g, self.b);
        l = (l * factor).clamp(0.0, 1.0);
        s = (s * factor).clamp(0.0, 1.0);
        let (r, g, b) = hls_to_rgb(h, l, s);
        Rgba { r, g, b, a: self.a }
    }
    /// Compone este color (posiblemente translúcido) sobre un fondo opaco.
    pub fn over(self, bg: Rgba) -> Rgba {
        Rgba {
            r: self.r * self.a + bg.r * (1.0 - self.a),
            g: self.g * self.a + bg.g * (1.0 - self.a),
            b: self.b * self.a + bg.b * (1.0 - self.a),
            a: 1.0,
        }
    }
    pub fn to_slint(self) -> slint::Color {
        slint::Color::from_argb_f32(self.a as f32, self.r as f32, self.g as f32, self.b as f32)
    }
}

fn rgb_to_hls(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < f64::EPSILON {
        return (0.0, l, 0.0);
    }
    let d = max - min;
    let s = if l <= 0.5 {
        d / (max + min)
    } else {
        d / (2.0 - max - min)
    };
    let h = if r == max {
        (g - b) / d
    } else if g == max {
        2.0 + (b - r) / d
    } else {
        4.0 + (r - g) / d
    } * 60.0;
    (if h < 0.0 { h + 360.0 } else { h }, l, s)
}

fn hls_to_rgb(h: f64, l: f64, s: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        return (l, l, l);
    }
    let m2 = if l <= 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let m1 = 2.0 * l - m2;
    let v = |mut hue: f64| {
        hue = hue.rem_euclid(360.0);
        if hue < 60.0 {
            m1 + (m2 - m1) * hue / 60.0
        } else if hue < 180.0 {
            m2
        } else if hue < 240.0 {
            m1 + (m2 - m1) * (240.0 - hue) / 60.0
        } else {
            m1
        }
    };
    (v(h + 120.0), v(h), v(h - 120.0))
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThemeData {
    pub dark: bool,
    pub window_bg: Rgba,
    pub window_fg: Rgba,
    pub view_bg: Rgba,
    pub headerbar_bg: Rgba,
    pub accent_bg: Rgba,
    pub accent_fg: Rgba,
    /// Acento apto para texto e iconos sobre el fondo de la ventana.
    pub accent: Rgba,
    pub border: Rgba,
    pub error: Rgba,
    pub warning: Rgba,
    pub success: Rgba,
    pub font_family: Option<String>,
    pub font_size_pt: Option<f64>,
    pub icon_theme: Option<String>,
}

pub fn adwaita(dark: bool, accent: Option<Rgba>) -> ThemeData {
    let accent_bg = accent.unwrap_or(Rgba::rgb(0x35, 0x84, 0xe4));
    let (wbg, wfg, vbg, hbg) = if dark {
        (
            Rgba::rgb(0x22, 0x22, 0x26),
            Rgba::rgb(255, 255, 255),
            Rgba::rgb(0x1d, 0x1d, 0x20),
            Rgba::rgb(0x2e, 0x2e, 0x32),
        )
    } else {
        (
            Rgba::rgb(0xfa, 0xfa, 0xfb),
            Rgba::rgb(0x32, 0x32, 0x37),
            Rgba::rgb(255, 255, 255),
            Rgba::rgb(255, 255, 255),
        )
    };
    ThemeData {
        dark,
        window_bg: wbg,
        window_fg: wfg,
        view_bg: vbg,
        headerbar_bg: hbg,
        accent_bg,
        accent_fg: Rgba::rgb(255, 255, 255),
        accent: readable_accent(accent_bg, wbg),
        border: if dark {
            Rgba::rgb(255, 255, 255).with_alpha(0.15)
        } else {
            Rgba::rgb(0, 0, 6).with_alpha(0.15)
        },
        error: if dark {
            Rgba::rgb(0xff, 0x93, 0x8c)
        } else {
            Rgba::rgb(0xc3, 0x00, 0x00)
        },
        warning: if dark {
            Rgba::rgb(0xff, 0xc2, 0x52)
        } else {
            Rgba::rgb(0x90, 0x5c, 0x00)
        },
        success: if dark {
            Rgba::rgb(0x78, 0xe9, 0xab)
        } else {
            Rgba::rgb(0x00, 0x7c, 0x3d)
        },
        font_family: None,
        font_size_pt: None,
        icon_theme: None,
    }
}

/// Ajusta el acento hasta que tenga contraste suficiente para texto.
fn readable_accent(accent: Rgba, bg: Rgba) -> Rgba {
    let mut c = accent;
    let dark_bg = bg.luminance() < 0.5;
    for _ in 0..12 {
        if c.contrast(&bg) >= 3.2 {
            break;
        }
        c = if dark_bg {
            c.mix(Rgba::rgb(255, 255, 255), 0.15)
        } else {
            c.mix(Rgba::rgb(0, 0, 0), 0.15)
        };
    }
    c
}

impl ThemeData {
    pub fn apply(&self, app: &App) {
        let th = app.global::<Theme>();
        th.set_dark(self.dark);
        th.set_window_bg(self.window_bg.to_slint());
        th.set_window_fg(self.window_fg.to_slint());
        th.set_view_bg(self.view_bg.to_slint());
        th.set_headerbar_bg(self.headerbar_bg.to_slint());
        th.set_accent_bg(self.accent_bg.to_slint());
        th.set_accent_fg(self.accent_fg.to_slint());
        th.set_accent(self.accent.to_slint());
        th.set_border(self.border.to_slint());
        th.set_error(self.error.to_slint());
        th.set_warning(self.warning.to_slint());
        th.set_success(self.success.to_slint());
        th.set_font_family(self.font_family.clone().unwrap_or_default().into());
        let pt = self.font_size_pt.unwrap_or(11.0);
        th.set_font_size((pt * 96.0 / 72.0) as f32);
    }
}

/// Lee el tema en otro hilo mientras se crea la ventana y lo mantiene al día.
#[cfg(target_os = "linux")]
pub struct Loader(std::thread::JoinHandle<ThemeData>);

#[cfg(target_os = "linux")]
impl Loader {
    pub fn start() -> Self {
        Self(std::thread::spawn(gtk::load))
    }

    pub fn finish(self, app: &App) {
        let data = self.0.join().unwrap_or_else(|_| adwaita(true, None));
        data.apply(app);
        load_icons(app.as_weak(), data.icon_theme.clone());

        // Los avisos llegan a ráfagas: solo se relee el tema tras el último.
        let latest = Arc::new(AtomicU64::new(0));
        let current = Arc::new(Mutex::new(data));
        let app = app.as_weak();
        gtk::watch(move || {
            let n = latest.fetch_add(1, Ordering::SeqCst) + 1;
            let (latest, current, app) = (latest.clone(), current.clone(), app.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(400));
                if latest.load(Ordering::SeqCst) != n {
                    return;
                }
                let new = gtk::load();
                let mut current = current.lock().unwrap_or_else(|e| e.into_inner());
                if *current == new {
                    return;
                }
                if current.icon_theme != new.icon_theme {
                    load_icons(app.clone(), new.icon_theme.clone());
                }
                *current = new.clone();
                let _ = app.upgrade_in_event_loop(move |app| new.apply(&app));
            });
        });
    }
}

/// Fuera de Linux solo se sigue el modo claro u oscuro, que avisa la ventana.
#[cfg(not(target_os = "linux"))]
pub struct Loader;

#[cfg(not(target_os = "linux"))]
impl Loader {
    pub fn start() -> Self {
        Self
    }

    pub fn finish(self, app: &App) {
        let weak = app.as_weak();
        app.on_system_dark_changed(move |dark| {
            if let Some(app) = weak.upgrade() {
                adwaita(dark, None).apply(&app);
            }
        });
        app.set_follow_system(true);
        adwaita(app.get_system_dark(), None).apply(app);
    }
}

/// Propiedad de `Icons` en Slint → nombre del icono simbólico en los temas.
#[cfg(target_os = "linux")]
macro_rules! icons {
    ($($set:ident => $name:literal,)*) => {
        const ICON_NAMES: &[&str] = &[$($name),*];
        fn set_icons(icons: &Icons, image: impl Fn(&str) -> Option<slint::Image>) {
            $(if let Some(img) = image($name) { icons.$set(img); })*
        }
    };
}

#[cfg(target_os = "linux")]
icons! {
    set_play => "media-playback-start",
    set_pause => "media-playback-pause",
    set_download => "folder-download",
    set_folder => "folder",
    set_folder_open => "folder-open",
    set_menu => "open-menu",
    set_stop => "process-stop",
    set_close => "window-close",
    set_trash => "user-trash",
    set_check => "object-select",
    set_error => "dialog-error",
    set_warning => "dialog-warning",
    set_info => "dialog-information",
    set_open => "document-open",
    set_refresh => "view-refresh",
    set_expand => "pan-down",
    set_search => "system-search",
    set_avatar => "avatar-default",
    set_plus => "list-add",
    set_minus => "list-remove",
    set_sidebar => "sidebar-show",
    set_comic => "accessories-dictionary",
    set_chat => "chat-message-new",
    set_link => "web-browser",
}

/// Busca los iconos en el tema (en otro hilo) y los aplica; el que falte se
/// queda con el de Adwaita que va dentro del programa.
#[cfg(target_os = "linux")]
fn load_icons(app: slint::Weak<App>, theme: Option<String>) {
    std::thread::spawn(move || {
        let found = gtk::find_icons(theme.as_deref(), ICON_NAMES);
        let _ = app.upgrade_in_event_loop(move |app| {
            set_icons(&app.global::<Icons>(), |name| {
                slint::Image::load_from_path(found.get(name)?).ok()
            });
        });
    });
}
