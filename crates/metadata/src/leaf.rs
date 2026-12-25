//! Lo que se ha visto dentro de los cómics abiertos, guardado para no volver a leerlo.

use std::io::{Error, Result};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::covers;
use crate::inside::{Inside, Label};

/// Lo que mide de ancho y de alto una página, por lo menos: menos es una miniatura.
const LEAST: u32 = 200;
/// Se tiene que poder leer la letra pequeña de los créditos.
const SIZE: (u32, u32) = (1000, 1500);

/// Si un archivo tiene contraseña.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Lock {
    #[default]
    None,
    /// La suya es esta.
    Open(String),
    /// Ninguna de estas lo abre.
    Shut(Vec<String>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Leaf {
    /// Sus primeras páginas, con la portada delante. Vacío si no se puede abrir.
    pub pages: Vec<PathBuf>,
    pub label: Option<Label>,
    pub lock: Lock,
}

fn name(folder: &Path, chat: i64, msg: i64) -> PathBuf {
    folder.join(format!("i{chat}_{msg}.json"))
}

fn page(about: &Path, n: u64) -> PathBuf {
    let stem = about.file_stem().unwrap_or_default().to_string_lossy();
    about.with_file_name(format!("{stem}_{n}.jpg"))
}

pub fn save(folder: &Path, chat: i64, msg: i64, inside: &Inside) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let about = name(folder, chat, msg);
    let mut pages = 0;
    for bytes in &inside.pages {
        let Some(mut image) = covers::decode(bytes) else {
            continue;
        };
        // Una portada desplegada lleva la de delante a la derecha.
        let (w, h) = (image.width(), image.height());
        if w.min(h) < LEAST {
            continue;
        }
        if pages == 0 && w * 10 > h * 11 {
            image = image.crop_imm(w / 2, 0, w - w / 2, h);
        }
        if let Some(jpeg) = covers::reduce(image, SIZE) {
            covers::write(&page(&about, pages), &jpeg)?;
            pages += 1;
        }
    }
    let label = inside.label.as_ref().map(|l| {
        json!({"series": l.series, "number": l.number, "year": l.year, "publisher": l.publisher})
    });
    let v = json!({"pages": pages, "front": 0, "label": label, "password": inside.password});
    covers::write(&about, v.to_string().as_bytes())
}

/// Tiene contraseña, y no es ninguna de esas.
pub fn shut(folder: &Path, chat: i64, msg: i64, tried: &[String]) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let v = json!({"pages": 0, "front": 0, "tried": tried});
    covers::write(&name(folder, chat, msg), v.to_string().as_bytes())
}

/// `None` si no se ha mirado todavía, o se ha borrado para hacer sitio.
pub fn load(folder: &Path, chat: i64, msg: i64) -> Option<Leaf> {
    let about = name(folder, chat, msg);
    let v: Value = serde_json::from_slice(&std::fs::read(&about).ok()?).ok()?;
    let mut pages: Vec<PathBuf> = (0..v["pages"].as_u64()?).map(|n| page(&about, n)).collect();
    if pages.iter().any(|p| !p.exists()) {
        return None;
    }
    let front = usize::try_from(v["front"].as_u64()?).ok()?;
    if front < pages.len() {
        let front = pages.remove(front);
        pages.insert(0, front);
    }
    let l = &v["label"];
    let number = |v: &Value| v.as_u64().and_then(|n| n.try_into().ok());
    let label = l["series"].as_str().map(|series| Label {
        series: series.into(),
        number: number(&l["number"]),
        year: number(&l["year"]),
        publisher: l["publisher"].as_str().unwrap_or_default().into(),
    });
    let lock = match (&v["password"], &v["tried"]) {
        (Value::String(key), _) => Lock::Open(key.clone()),
        (_, Value::Array(all)) => {
            let all = all.iter().filter_map(Value::as_str);
            Lock::Shut(all.map(str::to_owned).collect())
        }
        _ => Lock::None,
    };
    Some(Leaf { pages, label, lock })
}

/// Si esa imagen es una página guardada, y no la que acompaña a un archivo.
pub fn is_page(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().starts_with('i')
}

/// La portada es esa página: delante había otra cosa, como el aviso de quien lo escaneó.
/// No hace nada con una imagen que no sea una página guardada.
pub fn choose(page: &Path) -> Result<()> {
    let stem = page.file_stem().unwrap_or_default().to_string_lossy();
    let Some((stem, n)) = stem.rsplit_once('_').filter(|_| is_page(page)) else {
        return Ok(());
    };
    let Ok(n) = n.parse::<u64>() else {
        return Ok(());
    };
    let about = page.with_file_name(format!("{stem}.json"));
    let mut v: Value = serde_json::from_slice(&std::fs::read(&about)?).map_err(Error::other)?;
    if v["front"].as_u64() != Some(n) {
        v["front"] = n.into();
        covers::write(&about, v.to_string().as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        // La mitad derecha es blanca.
        let image = image::RgbImage::from_fn(w, h, |x, _| image::Rgb([(x > w / 2) as u8 * 255; 3]));
        let encoder = image::codecs::jpeg::JpegEncoder::new(&mut out);
        image.write_with_encoder(encoder).unwrap();
        out
    }

    #[test]
    fn guarda_las_paginas_y_cual_es_la_portada() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("portadas");
        assert_eq!(load(&folder, -5, 7), None);
        let label = Label {
            series: "Saga".into(),
            number: Some(3),
            ..Label::default()
        };
        let inside = Inside {
            pages: vec![
                image(80, 120),
                image(3000, 2000),
                b"rota".to_vec(),
                image(400, 600),
            ],
            label: Some(label.clone()),
            password: Some("clave".into()),
        };
        save(&folder, -5, 7, &inside).unwrap();
        let leaf = load(&folder, -5, 7).unwrap();
        assert_eq!((leaf.pages.len(), leaf.label), (2, Some(label)));
        assert_eq!(leaf.lock, Lock::Open("clave".into()));
        let front = covers::load(&leaf.pages[0], None).unwrap();
        assert_eq!((front.width, front.height), (1000, 1333));
        assert!(front.rgb[3 * 500] > 200, "se ha quedado la de detrás");
        choose(&leaf.pages[1]).unwrap();
        let again = load(&folder, -5, 7).unwrap();
        assert_eq!(again.pages, [leaf.pages[1].clone(), leaf.pages[0].clone()]);
        // La del chat no es una página.
        choose(&covers::posted(&folder, -5, 7)).unwrap();
        // Lo que no se puede abrir también se apunta.
        save(&folder, -5, 8, &Inside::default()).unwrap();
        assert_eq!(load(&folder, -5, 8), Some(Leaf::default()));
        let tried = vec!["una".to_owned(), "otra".to_owned()];
        shut(&folder, -5, 9, &tried).unwrap();
        assert_eq!(load(&folder, -5, 9).unwrap().lock, Lock::Shut(tried));
        std::fs::remove_file(&leaf.pages[1]).unwrap();
        assert_eq!(load(&folder, -5, 7), None);
    }
}
