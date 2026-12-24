//! Las filas de la lista. Se sabe cuántas hay antes de leerlas: las que faltan están
//! en blanco, así que la barra de desplazamiento mide desde el principio lo que debe
//! y se puede ir a cualquier parte sin pasar por lo de en medio.

use std::cell::RefCell;
use std::ops::Range;

use slint::{Model, ModelNotify, ModelTracker};

use crate::ui::Row;

/// Un tramo seguido de filas.
#[derive(Default)]
struct Part {
    /// Cuántas son, o cuántas se espera que sean si aún no se han leído.
    size: usize,
    rows: Option<Vec<Row>>,
}

#[derive(Default)]
struct Parts {
    all: Vec<Part>,
    /// Dónde empieza cada uno; al final, el total.
    starts: Vec<usize>,
}

impl Parts {
    fn new(all: Vec<Part>) -> Self {
        let mut p = Self {
            all,
            starts: Vec::new(),
        };
        p.count();
        p
    }

    fn count(&mut self) {
        let mut total = 0;
        self.starts.clear();
        self.starts.push(0);
        self.starts.extend(self.all.iter().map(|p| {
            total += p.size;
            total
        }));
    }

    fn total(&self) -> usize {
        self.starts.last().copied().unwrap_or(0)
    }

    /// En qué tramo está una fila.
    fn holding(&self, row: usize) -> usize {
        self.starts.partition_point(|s| *s <= row).saturating_sub(1)
    }

    fn loaded(&self) -> Vec<Range<usize>> {
        let parts = self.all.iter().zip(&self.starts);
        parts
            .filter_map(|(p, s)| Some(*s..*s + p.rows.as_ref()?.len()))
            .collect()
    }
}

#[derive(Default)]
pub struct Shelf {
    parts: RefCell<Parts>,
    notify: ModelNotify,
}

impl Shelf {
    /// Pone los tramos que haya, leídos o no.
    pub fn lay(&self, parts: Vec<(usize, Option<Vec<Row>>)>) {
        let parts = parts.into_iter().map(|(size, rows)| Part {
            size: rows.as_ref().map_or(size, Vec::len),
            rows,
        });
        let new = Parts::new(parts.collect());
        let (before, after) = (self.row_count(), new.total());
        let mut touched = self.loaded();
        touched.extend(new.loaded());
        *self.parts.borrow_mut() = new;
        if after > before {
            self.notify.row_added(before, after - before);
        } else if after < before {
            self.notify.row_removed(after, before - after);
        }
        for i in touched
            .into_iter()
            .flatten()
            .filter(|i| *i < before.min(after))
        {
            self.notify.row_changed(i);
        }
    }

    /// Llega un tramo. Si no es del tamaño que se esperaba, lo que se está viendo más
    /// abajo no se mueve.
    pub fn fill(&self, part: usize, rows: Vec<Row>) {
        let (start, before, after) = {
            let mut parts = self.parts.borrow_mut();
            let Some(p) = parts.all.get_mut(part) else {
                return;
            };
            let (before, after) = (p.size, rows.len());
            (p.size, p.rows) = (after, Some(rows));
            parts.count();
            (parts.starts[part], before, after)
        };
        if after > before {
            self.notify.row_added(start + before, after - before);
        } else if after < before {
            self.notify.row_removed(start + after, before - after);
        }
        for i in start..start + before.min(after) {
            self.notify.row_changed(i);
        }
    }

    /// Olvida las filas de un tramo que ya queda lejos, y dice cuántas eran: sigue
    /// ocupando lo mismo.
    pub fn empty(&self, part: usize) -> usize {
        let mut parts = self.parts.borrow_mut();
        parts.all.get_mut(part).map_or(0, |p| {
            p.rows = None;
            p.size
        })
    }

    /// Los tramos que tocan esas filas.
    pub fn around(&self, rows: Range<usize>) -> Range<usize> {
        let parts = self.parts.borrow();
        if parts.total() == 0 {
            return 0..0;
        }
        let last = rows.end.min(parts.total()).max(1) - 1;
        parts.holding(rows.start.min(last))..parts.holding(last) + 1
    }

    /// Las filas que se han leído.
    pub fn loaded(&self) -> Vec<Range<usize>> {
        self.parts.borrow().loaded()
    }
}

impl Model for Shelf {
    type Data = Row;

    fn row_count(&self) -> usize {
        self.parts.borrow().total()
    }

    fn row_data(&self, row: usize) -> Option<Row> {
        let parts = self.parts.borrow();
        if row >= parts.total() {
            return None;
        }
        let at = parts.holding(row);
        Some(match &parts.all[at].rows {
            Some(rows) => rows[row - parts.starts[at]].clone(),
            None => Row {
                head: true,
                loading: true,
                result: -1,
                ..Row::default()
            },
        })
    }

    fn set_row_data(&self, row: usize, data: Row) {
        {
            let parts = &mut *self.parts.borrow_mut();
            if row >= parts.total() {
                return;
            }
            let at = parts.holding(row);
            let start = parts.starts[at];
            let Some(rows) = &mut parts.all[at].rows else {
                return;
            };
            rows[row - start] = data;
        }
        self.notify.row_changed(row);
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(names: &[&str]) -> Vec<Row> {
        let row = |n: &&str| Row {
            title: (*n).into(),
            ..Row::default()
        };
        names.iter().map(row).collect()
    }

    fn seen(s: &Shelf) -> String {
        let name = |r: Row| {
            if r.loading {
                "·".into()
            } else {
                r.title.to_string()
            }
        };
        (0..s.row_count())
            .filter_map(|i| s.row_data(i))
            .map(name)
            .collect()
    }

    #[test]
    fn se_sabe_lo_que_mide_antes_de_leerlo() {
        let s = Shelf::default();
        assert_eq!((s.row_count(), s.around(0..9)), (0, 0..0));
        s.lay(vec![
            (2, Some(rows(&["a", "b"]))),
            (3, None),
            (0, None),
            (2, None),
        ]);
        assert_eq!(seen(&s), "ab·····");
        assert_eq!(s.around(0..1), 0..1);
        assert_eq!(s.around(1..3), 0..2);
        assert_eq!(s.around(5..900), 3..4);
        assert_eq!(s.around(900..901), 3..4);
        // Uno es más largo de lo previsto y otro, más corto.
        s.fill(3, rows(&["y"]));
        s.fill(1, rows(&["c", "d", "e", "f"]));
        assert_eq!(seen(&s), "abcdefy");
        assert_eq!(s.loaded(), [0..2, 2..6, 6..7]);
        s.set_row_data(6, rows(&["z"]).remove(0));
        assert_eq!(s.empty(1), 4);
        s.set_row_data(3, rows(&["no"]).remove(0));
        assert_eq!(seen(&s), "ab····z");
        s.fill(9, rows(&["no"]));
        s.lay(vec![(0, Some(rows(&["q"])))]);
        assert_eq!(seen(&s), "q");
        assert!(s.row_data(1).is_none());
    }
}
