//! Which rows are selected, with the rules of File Explorer.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    chosen: Vec<bool>,
    /// Where a range starts.
    anchor: usize,
    /// The row the keyboard is at.
    cursor: usize,
}

impl Selection {
    /// Starts again for `rows` rows. The keyboard goes to the first selected one.
    pub fn new(rows: usize, is_chosen: impl Fn(usize) -> bool) -> Self {
        let chosen: Vec<bool> = (0..rows).map(is_chosen).collect();
        let cursor = chosen.iter().position(|chosen| *chosen).unwrap_or(0);
        Self {
            chosen,
            anchor: cursor,
            cursor,
        }
    }

    pub fn chosen(&self) -> &[bool] {
        &self.chosen
    }

    pub fn indices(&self) -> impl Iterator<Item = usize> {
        let rows = self.chosen.iter().enumerate();
        rows.filter(|(_, chosen)| **chosen).map(|(index, _)| index)
    }

    pub fn count(&self) -> usize {
        self.indices().count()
    }

    pub fn is_chosen(&self, row: usize) -> bool {
        self.chosen.get(row) == Some(&true)
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// A click. Ctrl adds or removes one row, and Shift selects from the last clicked row to this one.
    pub fn click(&mut self, row: usize, ctrl: bool, shift: bool) {
        if row >= self.chosen.len() {
            return;
        }
        self.cursor = row;
        if shift {
            self.select_range(ctrl);
            return;
        }
        if ctrl {
            self.chosen[row] = !self.chosen[row];
        } else {
            self.only(row);
        }
        self.anchor = row;
    }

    /// A right click keeps the selection if it hits a part of it.
    pub fn click_for_menu(&mut self, row: usize) {
        if self.is_chosen(row) {
            self.cursor = row;
        } else {
            self.click(row, false, false);
        }
    }

    /// Moves the keyboard. With Ctrl, only the keyboard moves.
    pub fn step(&mut self, by: i32, ctrl: bool, shift: bool) {
        let Some(last) = self.chosen.len().checked_sub(1) else {
            return;
        };
        // The first key press selects the row the keyboard is at.
        let is_first = self.count() == 0 && !ctrl && !shift && by.abs() == 1;
        if !is_first {
            let target = self.cursor as i64 + i64::from(by);
            self.cursor = target.clamp(0, last as i64) as usize;
        }
        if shift {
            self.select_range(ctrl);
        } else if !ctrl {
            self.only(self.cursor);
            self.anchor = self.cursor;
        }
    }

    pub fn set_all(&mut self, chosen: bool) {
        self.chosen.fill(chosen);
    }

    fn only(&mut self, row: usize) {
        self.set_all(false);
        self.chosen[row] = true;
    }

    fn select_range(&mut self, keep_others: bool) {
        if !keep_others {
            self.set_all(false);
        }
        let (from, to) = (self.anchor.min(self.cursor), self.anchor.max(self.cursor));
        self.chosen[from..=to].fill(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(selection: &Selection) -> Vec<usize> {
        selection.indices().collect()
    }

    #[test]
    fn clicks_follow_file_explorer() {
        let mut selection = Selection::new(10, |_| false);
        selection.click(2, false, false);
        selection.click(5, false, true);
        assert_eq!(rows(&selection), [2, 3, 4, 5]);
        // The start of the range stays.
        selection.click(1, false, true);
        assert_eq!(rows(&selection), [1, 2]);
        selection.click(8, true, false);
        assert_eq!(rows(&selection), [1, 2, 8]);
        selection.click(1, true, false);
        assert_eq!(rows(&selection), [2, 8]);
        selection.click(3, true, true);
        assert_eq!(rows(&selection), [1, 2, 3, 8]);
        selection.click(4, false, false);
        assert_eq!(rows(&selection), [4]);
        selection.click(99, false, false);
        assert_eq!(rows(&selection), [4]);
    }

    #[test]
    fn a_right_click_keeps_or_replaces_the_selection() {
        let mut selection = Selection::new(5, |row| row < 2);
        selection.click_for_menu(1);
        assert_eq!(rows(&selection), [0, 1]);
        selection.click_for_menu(4);
        assert_eq!(rows(&selection), [4]);
    }

    #[test]
    fn keys_move_extend_and_only_look() {
        let mut selection = Selection::new(6, |_| false);
        selection.step(1, false, false);
        assert_eq!(rows(&selection), [0]);
        selection.step(1, false, false);
        selection.step(2, false, true);
        assert_eq!((rows(&selection), selection.cursor()), (vec![1, 2, 3], 3));
        selection.step(-3, false, true);
        assert_eq!(rows(&selection), [0, 1]);
        selection.step(i32::MAX, true, false);
        assert_eq!((rows(&selection), selection.cursor()), (vec![0, 1], 5));
        selection.click(5, true, false);
        assert_eq!(rows(&selection), [0, 1, 5]);
        selection.step(i32::MIN, false, false);
        assert_eq!(rows(&selection), [0]);

        let mut empty = Selection::new(0, |_| true);
        empty.step(1, false, true);
        empty.click(0, false, false);
        assert_eq!((rows(&empty), empty.cursor()), (vec![], 0));
    }

    #[test]
    fn a_new_list_puts_the_keyboard_at_the_selection() {
        let selection = Selection::new(5, |row| row == 3);
        assert_eq!((rows(&selection), selection.cursor()), (vec![3], 3));
    }
}
