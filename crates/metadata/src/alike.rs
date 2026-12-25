//! Si dos imágenes son la misma portada, aunque una sea un escaneo torcido y la otra una
//! foto de tienda. Se hace en el equipo: no cuesta nada ni sale nada.

use image::DynamicImage;
use image::imageops::FilterType;

/// Tamaño al que se comparan. Más detalle solo añade ruido de escaneo.
const W: usize = 32;
const H: usize = 48;
/// Lo que se puede haber recortado de cada borde, en partes por ciento.
const TRIMS: [u32; 4] = [0, 3, 6, 10];
/// Puntos que se puede haber movido.
const SHIFT: isize = 2;
/// Desde aquí es la misma. Medido con dos mil portadas: véase `mide_las_guardadas`.
const SAME: f32 = 0.5;

/// Lo que se guarda de una imagen para compararla con otras.
pub struct Look(Vec<Vec<f32>>);

impl Look {
    pub fn of(bytes: &[u8]) -> Option<Self> {
        Some(Self::of_image(&crate::covers::decode(bytes)?))
    }

    fn of_image(image: &DynamicImage) -> Self {
        // Primero pequeña: recortar y reducir la entera cuatro veces es lento.
        let small = image
            .thumbnail_exact(4 * W as u32, 4 * H as u32)
            .to_luma32f();
        let (w, h) = small.dimensions();
        let crop = |t: u32| {
            let (x, y) = (w * t / 100, h * t / 100);
            let part = image::imageops::crop_imm(&small, x, y, w - 2 * x, h - 2 * y).to_image();
            let part = image::imageops::resize(&part, W as u32, H as u32, FilterType::Triangle);
            relief(part.as_raw())
        };
        Self(TRIMS.into_iter().map(crop).collect())
    }

    /// De -1 a 1: cuánto coinciden los dibujos.
    pub fn alike(&self, other: &Self) -> f32 {
        let one = self.0.iter().map(|a| (a, &other.0[0]));
        let two = other.0.iter().skip(1).map(|b| (&self.0[0], b));
        one.chain(two).map(|(a, b)| near(a, b)).fold(-1.0, f32::max)
    }

    pub fn is_same(&self, other: &Self) -> bool {
        self.alike(other) >= SAME
    }
}

/// Deja los contornos: dos portadas oscuras por los bordes no son la misma.
fn relief(luma: &[f32]) -> Vec<f32> {
    const R: isize = 3;
    let at = |x: isize, y: isize| luma[y as usize * W + x as usize];
    let mut out = Vec::with_capacity(W * H);
    for y in 0..H as isize {
        for x in 0..W as isize {
            let (mut sum, mut squares, mut n) = (0.0, 0.0, 0.0);
            for j in (y - R).max(0)..=(y + R).min(H as isize - 1) {
                for i in (x - R).max(0)..=(x + R).min(W as isize - 1) {
                    let v = at(i, j);
                    sum += v;
                    squares += v * v;
                    n += 1.0;
                }
            }
            let mean = sum / n;
            let spread = (squares / n - mean * mean).max(0.0).sqrt();
            out.push((at(x, y) - mean) / (spread + 0.04));
        }
    }
    out
}

/// La mejor coincidencia moviendo una sobre otra.
fn near(a: &[f32], b: &[f32]) -> f32 {
    let mut best = -1.0_f32;
    for dy in -SHIFT..=SHIFT {
        for dx in -SHIFT..=SHIFT {
            let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
            for y in dy.max(0)..(H as isize + dy.min(0)) {
                for x in dx.max(0)..(W as isize + dx.min(0)) {
                    let p = a[y as usize * W + x as usize];
                    let q = b[(y - dy) as usize * W + (x - dx) as usize];
                    ab += p * q;
                    aa += p * p;
                    bb += q * q;
                }
            }
            let both = (aa * bb).sqrt();
            if both > 1.0 {
                best = best.max(ab / both);
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cuánto se parecen entre sí las portadas de una carpeta. Solo da números:
    /// `COVERS=carpeta`.
    #[test]
    #[ignore = "necesita portadas"]
    fn mide_las_guardadas() {
        let folder = std::env::var_os("COVERS").expect("falta COVERS");
        let mut files: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        files.sort();
        let chat =
            |p: &std::path::PathBuf| p.file_name().unwrap().to_string_lossy().starts_with('t');
        let (posted, known): (Vec<_>, Vec<_>) = files.into_iter().partition(chat);
        let read = |p: &std::path::PathBuf| crate::covers::decode(&std::fs::read(p).ok()?);
        let known: Vec<DynamicImage> = known.iter().step_by(3).filter_map(read).collect();
        let looks: Vec<Look> = known.iter().map(Look::of_image).collect();
        let mut other = Vec::new();
        for (i, a) in looks.iter().enumerate() {
            other.extend(looks[i + 1..].iter().step_by(5).map(|b| a.alike(b)));
        }
        show("distintas (alguna estará repetida)", other);
        // Estropeadas como lo están los escaneos.
        let spoil = |i: &DynamicImage, side: [u32; 4], tone: f32| {
            let (w, h) = (i.width(), i.height());
            let [l, t, r, b] = side.map(|s| w * s / 100);
            let cut = i.crop_imm(l, t, w - l - r, h - t - b);
            Look::of_image(&cut.adjust_contrast(tone).blur(1.0))
        };
        for (name, side, tone) in [
            ("recorte pequeño", [2, 1, 0, 3], -20.0),
            ("recorte grande", [7, 6, 5, 8], 30.0),
            ("un lado", [9, 0, 0, 0], 0.0),
        ] {
            let all = known.iter().zip(&looks).step_by(4);
            show(
                name,
                all.map(|(i, l)| l.alike(&spoil(i, side, tone))).collect(),
            );
        }
        let own: Vec<Look> = posted
            .iter()
            .filter_map(read)
            .map(|i| Look::of_image(&i))
            .collect();
        let best = own
            .iter()
            .map(|a| looks.iter().map(|b| a.alike(b)).fold(-1.0, f32::max));
        show("la más parecida a cada una del chat", best.collect());
    }

    fn show(name: &str, mut all: Vec<f32>) {
        all.sort_by(f32::total_cmp);
        let at = |p: f32| all[((all.len() - 1) as f32 * p) as usize];
        let points = [0.0, 0.01, 0.05, 0.25, 0.5, 0.75, 0.95, 0.99, 0.999, 1.0]
            .map(|p| format!("{:.2}", at(p)));
        println!("{name}: {} → {}", all.len(), points.join(" "));
    }
}
