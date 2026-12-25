//! Lee lo que pone en una portada, sin que la imagen salga del equipo.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use image::imageops::FilterType;
use ocrs::{ImageSource, OcrEngine, OcrEngineParams, TextItem};
use sha2::{Digest, Sha256};

use crate::Net;

/// Los dos modelos, 12 MB en total: dónde se guardan, cómo se llaman donde se publicaron
/// y su suma SHA-256.
const MODELS: [(&str, &str, &str); 2] = [
    (
        "portadas-deteccion.onnx",
        "text-detection.onnx",
        "a917b23dbd9524b465df7e922641b3ff2981623df4ded5a0234004ef2fee7cfe",
    ),
    (
        "portadas-lectura.onnx",
        "text-recognition.onnx",
        "86c145c2edb96c8caed5b1ebb8f44d706408922211451c309c625157dd6061c5",
    ),
];
const OURS: &str = "https://raw.githubusercontent.com/losadgm/TDownloader/main/modelos/";
const THEIRS: &str = "https://ocrs-models.s3-accelerate.amazonaws.com/";
/// Si no se pueden bajar, cuánto se tarda en volver a probar.
const REST: Duration = Duration::from_secs(600);
/// Altos a los que se lee: con uno se ven los rótulos y con otro la letra pequeña. Son
/// múltiplos del de las miniaturas de Telegram, que así se amplían mejor.
const HEIGHTS: [u32; 2] = [640, 960];
const LINES: usize = 14;
const LONGEST: usize = 80;

#[derive(Debug)]
pub struct Reader {
    folder: PathBuf,
    net: Arc<dyn Net>,
    /// Cuándo se puede volver a intentar. De uno en uno: ocupa todos los núcleos.
    next: Mutex<Instant>,
}

impl Reader {
    /// `folder`: donde se guardan los modelos.
    pub fn new(folder: PathBuf, net: Arc<dyn Net>) -> Self {
        Self {
            folder,
            net,
            next: Mutex::new(Instant::now()),
        }
    }

    /// Las líneas de una portada, de la letra más grande a la más pequeña. Ninguna si no
    /// se entiende nada, o si no se puede leer.
    pub fn read(&self, image: &Path) -> Vec<String> {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        if *next > Instant::now() {
            return Vec::new();
        }
        // El motor se suelta al acabar: se carga en milisegundos y ocupa mucho.
        let engine = match self.engine() {
            Ok(e) => e,
            Err(e) => {
                eprintln!("TDownloader: no se pueden leer las portadas: {e}");
                *next = Instant::now() + REST;
                return Vec::new();
            }
        };
        std::fs::read(image)
            .ok()
            .and_then(|b| crate::covers::decode(&b))
            .map(|i| lines(&engine, &i))
            .unwrap_or_default()
    }

    fn engine(&self) -> Result<OcrEngine, Box<dyn std::error::Error>> {
        let [detection, recognition] = MODELS.map(|m| self.model(m));
        Ok(OcrEngine::new(OcrEngineParams {
            detection_model: Some(rten::Model::load(detection?)?),
            recognition_model: Some(rten::Model::load(recognition?)?),
            ..OcrEngineParams::default()
        })?)
    }

    fn model(&self, (name, original, sum): (&str, &str, &str)) -> Result<Vec<u8>, String> {
        let right = |b: &Vec<u8>| {
            let found = Sha256::digest(b);
            found.iter().map(|b| format!("{b:02x}")).collect::<String>() == sum
        };
        let path = self.folder.join(name);
        if let Some(known) = std::fs::read(&path).ok().filter(right) {
            return Ok(known);
        }
        let from = [format!("{OURS}{name}"), format!("{THEIRS}{original}")];
        let new = from
            .iter()
            .filter_map(|u| self.net.file(u).ok())
            .find(right);
        let new = new.ok_or("no se han podido bajar los modelos")?;
        let part = path.with_extension("part");
        std::fs::create_dir_all(&self.folder)
            .and_then(|()| std::fs::write(&part, &new))
            .and_then(|()| std::fs::rename(&part, &path))
            .map_err(|e| e.to_string())?;
        Ok(new)
    }
}

fn lines(engine: &OcrEngine, image: &image::DynamicImage) -> Vec<String> {
    let (w, h) = (image.width(), image.height());
    // Lo muy alargado no es una portada.
    if w < 60 || h < 60 || w > h * 3 || h > w * 3 {
        return Vec::new();
    }
    let mut all: Vec<(f32, String)> = Vec::new();
    for height in HEIGHTS {
        let scaled = image.resize(w * 3 * height / h, height, FilterType::CatmullRom);
        let scaled = scaled.into_rgb8();
        for (size, text) in at(engine, &scaled).unwrap_or_default() {
            all.push((size / scaled.height() as f32, text));
        }
    }
    best(all)
}

fn at(
    engine: &OcrEngine,
    image: &image::RgbImage,
) -> Result<Vec<(f32, String)>, Box<dyn std::error::Error>> {
    let source = ImageSource::from_bytes(image.as_raw(), image.dimensions())?;
    let input = engine.prepare_input(source)?;
    let words = engine.detect_words(&input)?;
    let lines = engine.find_text_lines(&input, &words);
    let read = engine.recognize_text(&input, &lines)?;
    let read = read.into_iter().flatten();
    Ok(read
        .map(|l| (l.bounding_rect().height() as f32, l.to_string()))
        .collect())
}

/// Quita lo que no son palabras y lo repetido.
fn best(mut all: Vec<(f32, String)>) -> Vec<String> {
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for (_, text) in all {
        let mut words = text.split(|c: char| !c.is_alphanumeric());
        if !words.any(|w| w.chars().filter(|c| c.is_alphabetic()).count() >= 3) {
            continue;
        }
        let key: String = tdl_core::text::fold(&text)
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        out.push(text.chars().take(LONGEST).collect());
        if out.len() == LINES {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quedan_las_palabras() {
        let all = [
            (0.02, "Jeff Lemire"),
            (0.09, "1["),
            (0.06, "DESCEN DER"),
            (0.05, "Descender"),
            (0.03, "  COMPENDIUM  "),
            (0.01, "N.79"),
        ];
        let all = all.map(|(h, t)| (h, t.to_owned())).to_vec();
        assert_eq!(best(all), ["DESCEN DER", "COMPENDIUM", "Jeff Lemire"]);
    }

    /// Portadas de verdad: `PORTADAS=carpeta`, y los modelos de `modelos/`.
    #[test]
    #[ignore = "necesita portadas"]
    fn lee_portadas_reales() {
        let folder = std::env::var_os("PORTADAS").expect("falta PORTADAS");
        let models = concat!(env!("CARGO_MANIFEST_DIR"), "/../../modelos");
        let reader = Reader::new(models.into(), Arc::new(crate::Web::default()));
        for f in std::fs::read_dir(folder).unwrap() {
            let t = Instant::now();
            let read = reader.read(&f.unwrap().path());
            println!("{:.1} s {read:?}", t.elapsed().as_secs_f32());
        }
    }
}
