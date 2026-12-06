//! Which rows of the result list are selected.
//!
//! The rules are the ones of every file manager: a click selects one row,
//! a click with Ctrl (Command on a Mac) adds or removes one, a click with
//! Shift selects everything from where the last plain click was. The arrow
//! keys move as a click would, and with Shift held as a click with Shift.
//!
//! There is always at most one *main* row: the one the preview shows and
//! from which the keyboard moves on.

use std::collections::BTreeSet;

/// How a row was clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Just this row.
    Only,
    /// This row as well, or no longer (Ctrl).
    Toggle,
    /// From where the range began up to this row (Shift).
    Range,
    /// The range in addition to what is selected (Ctrl and Shift).
    AddRange,
    /// The row a menu was asked for: it acts on the selection if the row
    /// is part of it, and on the row alone if not.
    Menu,
}

impl Pick {
    /// What a click means with these keys held. `command` is Ctrl, or
    /// Command on a Mac.
    pub fn of_click(command: bool, shift: bool) -> Pick {
        match (command, shift) {
            (false, false) => Pick::Only,
            (true, false) => Pick::Toggle,
            (false, true) => Pick::Range,
            (true, true) => Pick::AddRange,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    rows: BTreeSet<usize>,
    /// The row the keyboard moves on from.
    cursor: Option<usize>,
    /// Where a range begins.
    anchor: Option<usize>,
}

impl Selection {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn contains(&self, row: usize) -> bool {
        self.rows.contains(&row)
    }

    /// The selected rows, from the top.
    pub fn rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().copied()
    }

    /// The main row: where the keyboard is if that row is selected, and
    /// the topmost selected row otherwise.
    pub fn main(&self) -> Option<usize> {
        self.cursor
            .filter(|row| self.rows.contains(row))
            .or_else(|| self.rows.first().copied())
    }

    /// Select one row and nothing else; `None` selects nothing.
    pub fn set(&mut self, row: Option<usize>) {
        self.rows.clear();
        self.rows.extend(row);
        self.cursor = row;
        self.anchor = row;
    }

    /// A click on `row`.
    pub fn pick(&mut self, row: usize, pick: Pick) {
        match pick {
            Pick::Only => self.set(Some(row)),
            Pick::Toggle => {
                if !self.rows.remove(&row) {
                    self.rows.insert(row);
                }
                self.cursor = Some(row);
                self.anchor = Some(row);
            }
            Pick::Range | Pick::AddRange => {
                // With nothing to begin from, the range is the row.
                let anchor = self.anchor.unwrap_or(row);
                if pick == Pick::Range {
                    self.rows.clear();
                }
                self.rows.extend(anchor.min(row)..=anchor.max(row));
                self.cursor = Some(row);
                self.anchor = Some(anchor);
            }
            Pick::Menu => {
                if !self.rows.contains(&row) {
                    self.set(Some(row));
                }
            }
        }
    }

    /// All `len` rows.
    pub fn select_all(&mut self, len: usize) {
        self.rows = (0..len).collect();
        if len == 0 {
            self.cursor = None;
            self.anchor = None;
        } else {
            self.cursor = Some(self.cursor.unwrap_or(0).min(len - 1));
            self.anchor = Some(0);
        }
    }

    /// The row that the keyboard gets to by moving `delta` rows in a list
    /// of `len`. Moving down from nowhere starts at the top.
    pub fn step(&self, delta: isize, len: usize) -> Option<usize> {
        if len == 0 {
            return None;
        }
        Some(match self.cursor.or(self.main()) {
            None if delta >= 0 => 0,
            None => len - 1,
            Some(current) => {
                (current.min(len - 1) as isize + delta).clamp(0, len as isize - 1) as usize
            }
        })
    }

    /// The same selection in a list whose rows moved: `new_row` says where
    /// a row is now, if it is still there.
    pub fn moved(&self, new_row: impl Fn(usize) -> Option<usize>) -> Selection {
        Selection {
            rows: self.rows.iter().filter_map(|&row| new_row(row)).collect(),
            cursor: self.cursor.and_then(&new_row),
            anchor: self.anchor.and_then(&new_row),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(selection: &Selection) -> Vec<usize> {
        selection.rows().collect()
    }

    #[test]
    fn a_click_selects_one_row() {
        let mut s = Selection::default();
        assert!(s.is_empty());
        assert_eq!(s.main(), None);
        s.pick(4, Pick::Only);
        assert_eq!(rows(&s), [4]);
        assert_eq!(s.main(), Some(4));
        s.pick(2, Pick::Only);
        assert_eq!(rows(&s), [2]);
        s.set(None);
        assert!(s.is_empty());
        assert_eq!(s.main(), None);
    }

    #[test]
    fn ctrl_adds_and_removes_single_rows() {
        let mut s = Selection::default();
        s.pick(4, Pick::Only);
        s.pick(7, Pick::Toggle);
        s.pick(1, Pick::Toggle);
        assert_eq!(rows(&s), [1, 4, 7]);
        assert_eq!(s.main(), Some(1));
        // Taking the main row out leaves the topmost of the others.
        s.pick(1, Pick::Toggle);
        assert_eq!(rows(&s), [4, 7]);
        assert_eq!(s.main(), Some(4));
        s.pick(4, Pick::Toggle);
        s.pick(7, Pick::Toggle);
        assert!(s.is_empty());
        assert_eq!(s.main(), None);
    }

    #[test]
    fn shift_selects_from_the_last_plain_click() {
        let mut s = Selection::default();
        s.pick(5, Pick::Only);
        s.pick(8, Pick::Range);
        assert_eq!(rows(&s), [5, 6, 7, 8]);
        assert_eq!(s.main(), Some(8));
        // The range swings around where it began.
        s.pick(3, Pick::Range);
        assert_eq!(rows(&s), [3, 4, 5]);
        assert_eq!(s.main(), Some(3));
        s.pick(5, Pick::Range);
        assert_eq!(rows(&s), [5]);
        // Without a beginning the range is the row itself.
        let mut s = Selection::default();
        s.pick(6, Pick::Range);
        assert_eq!(rows(&s), [6]);
        s.pick(4, Pick::Range);
        assert_eq!(rows(&s), [4, 5, 6]);
    }

    #[test]
    fn ctrl_and_shift_add_a_range() {
        let mut s = Selection::default();
        s.pick(1, Pick::Only);
        s.pick(5, Pick::Toggle);
        s.pick(7, Pick::AddRange);
        assert_eq!(rows(&s), [1, 5, 6, 7]);
        // A range begins where the last row was toggled, on or off.
        s.pick(10, Pick::Toggle);
        s.pick(10, Pick::Toggle);
        s.pick(12, Pick::AddRange);
        assert_eq!(rows(&s), [1, 5, 6, 7, 10, 11, 12]);
    }

    #[test]
    fn a_menu_keeps_the_selection_it_was_asked_for_in() {
        let mut s = Selection::default();
        s.pick(2, Pick::Only);
        s.pick(4, Pick::Range);
        s.pick(3, Pick::Menu);
        assert_eq!(rows(&s), [2, 3, 4]);
        // Asked for elsewhere, it is about that row.
        s.pick(9, Pick::Menu);
        assert_eq!(rows(&s), [9]);
        assert_eq!(s.main(), Some(9));
    }

    #[test]
    fn clicks_are_told_by_their_keys() {
        assert_eq!(Pick::of_click(false, false), Pick::Only);
        assert_eq!(Pick::of_click(true, false), Pick::Toggle);
        assert_eq!(Pick::of_click(false, true), Pick::Range);
        assert_eq!(Pick::of_click(true, true), Pick::AddRange);
    }

    #[test]
    fn the_keyboard_moves_from_the_main_row() {
        let mut s = Selection::default();
        assert_eq!(s.step(1, 0), None);
        assert_eq!(s.step(1, 10), Some(0));
        assert_eq!(s.step(-1, 10), Some(9));
        s.pick(3, Pick::Only);
        assert_eq!(s.step(1, 10), Some(4));
        assert_eq!(s.step(-1, 10), Some(2));
        assert_eq!(s.step(-12, 10), Some(0));
        assert_eq!(s.step(12, 10), Some(9));
        // Shift and the arrows: the range grows and shrinks at its end.
        let next = s.step(1, 10).unwrap();
        s.pick(next, Pick::Range);
        let next = s.step(1, 10).unwrap();
        s.pick(next, Pick::Range);
        assert_eq!(rows(&s), [3, 4, 5]);
        let next = s.step(-1, 10).unwrap();
        s.pick(next, Pick::Range);
        assert_eq!(rows(&s), [3, 4]);
        // A row that was taken out again is still where the keyboard is.
        s.pick(7, Pick::Toggle);
        s.pick(7, Pick::Toggle);
        assert_eq!(s.step(1, 10), Some(8));
        // In a list that became shorter.
        assert_eq!(s.step(1, 5), Some(4));
    }

    #[test]
    fn everything_can_be_selected() {
        let mut s = Selection::default();
        s.select_all(4);
        assert_eq!(rows(&s), [0, 1, 2, 3]);
        assert_eq!(s.main(), Some(0));
        s.pick(2, Pick::Only);
        s.select_all(4);
        assert_eq!(s.main(), Some(2));
        // A range from here begins at the top.
        s.pick(1, Pick::Range);
        assert_eq!(rows(&s), [0, 1]);
        s.select_all(0);
        assert!(s.is_empty());
        assert_eq!(s.main(), None);
    }

    #[test]
    fn a_selection_follows_rows_that_move() {
        let mut s = Selection::default();
        s.pick(1, Pick::Only);
        s.pick(3, Pick::Range);
        // Row 2 is gone; the others moved down by ten.
        let moved = s.moved(|row| (row != 2).then_some(row + 10));
        assert_eq!(rows(&moved), [11, 13]);
        assert_eq!(moved.main(), Some(13));
        // The beginning of the range moved along.
        let mut again = moved.clone();
        again.pick(12, Pick::Range);
        assert_eq!(rows(&again), [11, 12]);
        // Everything gone.
        let none = s.moved(|_| None);
        assert!(none.is_empty());
        assert_eq!(none.main(), None);
        assert_eq!(none.step(1, 5), Some(0));
    }
}
