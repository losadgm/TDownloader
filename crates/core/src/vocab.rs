//! Palabras del índice en memoria, para corregir erratas y unir o separar
//! compuestas sin tocar el disco.

use rusqlite::Connection;

#[derive(Default)]
pub struct Vocab {
    /// Todas las palabras seguidas; ahorra una reserva de memoria por palabra.
    text: String,
    /// Fin de cada palabra en `text` y número de elementos que la contienen.
    ends: Vec<(u32, u32)>,
}

impl Vocab {
    pub fn load(conn: &Connection) -> rusqlite::Result<Self> {
        let mut v = Self::default();
        let mut q = conn.prepare("SELECT term, doc FROM vocab")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            v.text.push_str(r.get_ref(0)?.as_str()?);
            v.ends.push((v.text.len() as u32, r.get(1)?));
        }
        v.text.shrink_to_fit();
        v.ends.shrink_to_fit();
        Ok(v)
    }

    fn term(&self, i: usize) -> &str {
        let start = if i == 0 {
            0
        } else {
            self.ends[i - 1].0 as usize
        };
        &self.text[start..self.ends[i].0 as usize]
    }

    /// Primera posición con palabra >= `w`. FTS5 las entrega ordenadas.
    fn lower_bound(&self, w: &str) -> usize {
        let (mut lo, mut hi) = (0, self.ends.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.term(mid) < w {
                lo = mid + 1
            } else {
                hi = mid
            }
        }
        lo
    }

    /// Cuántos elementos contienen la palabra.
    pub fn count(&self, w: &str) -> u32 {
        let i = self.lower_bound(w);
        if i < self.ends.len() && self.term(i) == w {
            self.ends[i].1
        } else {
            0
        }
    }

    pub fn has_prefix(&self, w: &str) -> bool {
        let i = self.lower_bound(w);
        i < self.ends.len() && self.term(i).starts_with(w)
    }

    /// Las palabras más parecidas a una mal escrita, de mejor a peor.
    pub fn similar(&self, w: &str) -> Vec<String> {
        let n = w.chars().count();
        let max = match n {
            0..=3 => return Vec::new(),
            4..=7 => 1,
            _ => 2,
        };
        if w.bytes().any(|b| b.is_ascii_digit()) {
            return Vec::new();
        }
        let target: Vec<char> = w.chars().collect();
        let mut found: Vec<(usize, u32, usize)> = Vec::new();
        for i in 0..self.ends.len() {
            let t = self.term(i);
            if t.len().abs_diff(w.len()) <= max * 2
                && let Some(d) = distance(&target, t, max)
            {
                found.push((d, u32::MAX - self.ends[i].1, i));
            }
        }
        found.sort_unstable();
        let best = found.first().map_or(0, |f| f.0);
        found
            .iter()
            .take_while(|f| f.0 == best)
            .take(5)
            .map(|f| self.term(f.2).to_owned())
            .collect()
    }
}

/// Distancia de edición con transposiciones, o `None` si supera `max`.
fn distance(a: &[char], b: &str, max: usize) -> Option<usize> {
    const N: usize = 40;
    let mut bc = ['\0'; N];
    let mut m = 0;
    for c in b.chars() {
        if m == N {
            return None;
        }
        bc[m] = c;
        m += 1;
    }
    if a.len() >= N || a.len().abs_diff(m) > max {
        return None;
    }
    let mut prev2 = [0usize; N + 1];
    let mut prev: [usize; N + 1] = std::array::from_fn(|j| j);
    for i in 1..=a.len() {
        let mut cur = [0usize; N + 1];
        cur[0] = i;
        let mut low = i;
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != bc[j - 1]);
            let mut d = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == bc[j - 2] && a[i - 2] == bc[j - 1] {
                d = d.min(prev2[j - 2] + 1);
            }
            cur[j] = d;
            low = low.min(d);
        }
        if low > max {
            return None;
        }
        prev2 = prev;
        prev = cur;
    }
    (prev[m] <= max).then_some(prev[m])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(a: &str, b: &str) -> Option<usize> {
        distance(&a.chars().collect::<Vec<_>>(), b, 2)
    }

    #[test]
    fn distancias() {
        assert_eq!(d("watchmen", "watchmen"), Some(0));
        assert_eq!(d("wathcmen", "watchmen"), Some(1));
        assert_eq!(d("wachmen", "watchmen"), Some(1));
        assert_eq!(d("batman", "superman"), None);
    }
}
