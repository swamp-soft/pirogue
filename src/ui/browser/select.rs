//! Which entries are selected in Files. Entries are kept by name, so a sort, a filter or
//! Hidden keeps the same files selected rather than the same row numbers.
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
};

#[derive(Default)]
pub(super) struct Selection {
    names: BTreeSet<OsString>,
    /// Where a Shift range starts: the last entry clicked or toggled without Shift.
    anchor: Option<OsString>,
}

impl Selection {
    pub fn contains(&self, name: &OsStr) -> bool {
        self.names.contains(name)
    }
    pub fn len(&self) -> usize {
        self.names.len()
    }
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
    pub fn clear(&mut self) {
        self.names.clear();
        self.anchor = None;
    }
    /// A plain click or arrow key: only this entry, which also becomes the anchor.
    pub fn only(&mut self, name: &OsStr) {
        self.names.clear();
        self.names.insert(name.to_owned());
        self.anchor = Some(name.to_owned());
    }
    /// Ctrl+click: add or remove one entry. It becomes the anchor either way.
    pub fn toggle(&mut self, name: &OsStr) {
        if !self.names.remove(name) {
            self.names.insert(name.to_owned());
        }
        self.anchor = Some(name.to_owned());
    }
    /// Shift+click or Shift+arrow: every entry between the anchor and `to`, in display order.
    /// `add` keeps what was already selected (Ctrl+Shift+click).
    pub fn extend(&mut self, order: &[&OsStr], to: usize, add: bool) {
        let Some(&target) = order.get(to) else { return };
        let from = self
            .anchor
            .as_deref()
            .and_then(|a| order.iter().position(|&n| n == a));
        let Some(from) = from else {
            // No anchor shown (a filter hid it): start a range here, keeping a Ctrl selection.
            if add {
                self.names.insert(target.to_owned());
                self.anchor = Some(target.to_owned());
            } else {
                self.only(target);
            }
            return;
        };
        if !add {
            self.names.clear();
        }
        let (lo, hi) = (from.min(to), from.max(to));
        self.names
            .extend(order[lo..=hi].iter().map(|&n| n.to_owned()));
    }
    /// Ctrl+A: every entry shown.
    pub fn all(&mut self, order: &[&OsStr]) {
        self.names = order.iter().map(|&n| n.to_owned()).collect();
        if self.anchor.is_none() {
            self.anchor = order.first().map(|&n| n.to_owned());
        }
    }
    /// Forget entries that are no longer shown, so an action never reaches a hidden file.
    pub fn retain(&mut self, shown: &[&OsStr]) {
        let shown: BTreeSet<&OsStr> = shown.iter().copied().collect();
        self.names.retain(|n| shown.contains(n.as_os_str()));
        if self.anchor.as_deref().is_some_and(|a| !shown.contains(a)) {
            self.anchor = None;
        }
    }
    /// Selected entries in display order.
    #[cfg(test)]
    pub fn in_order<'a>(&self, order: &[&'a OsStr]) -> Vec<&'a OsStr> {
        order
            .iter()
            .copied()
            .filter(|n| self.names.contains(*n))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&'static str]) -> Vec<&'static OsStr> {
        v.iter().map(|&s| OsStr::new(s)).collect()
    }
    fn picked(s: &Selection, order: &[&OsStr]) -> Vec<String> {
        s.in_order(order)
            .iter()
            .map(|n| n.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn click_toggle_and_shift_ranges_follow_display_order() {
        let order = names(&["a", "b", "c", "d", "e"]);
        let mut s = Selection::default();
        s.only(order[1]);
        s.extend(&order, 3, false);
        assert_eq!(picked(&s, &order), ["b", "c", "d"]);
        // The anchor stays at b, so a second Shift+click re-ranges from it.
        s.extend(&order, 0, false);
        assert_eq!(picked(&s, &order), ["a", "b"]);
        s.toggle(order[4]);
        assert_eq!(picked(&s, &order), ["a", "b", "e"]);
        // Ctrl+Shift adds a range from the new anchor (e) without dropping a and b.
        s.extend(&order, 3, true);
        assert_eq!(picked(&s, &order), ["a", "b", "d", "e"]);
        s.toggle(order[0]);
        assert_eq!(picked(&s, &order), ["b", "d", "e"]);
        s.all(&order);
        assert_eq!(s.len(), 5);
        // Ctrl+Shift with the anchor filtered away adds the target and keeps the rest.
        let mut s = Selection::default();
        s.only(order[0]);
        s.toggle(order[2]);
        s.retain(&[order[0], order[1], order[3]]);
        s.extend(&[order[0], order[1], order[3]], 1, true);
        assert_eq!(picked(&s, &order), ["a", "b"]);
        s.clear();
        assert!(s.is_empty());
        // Without an anchor, Shift+click selects just the clicked entry.
        s.extend(&order, 2, false);
        assert_eq!(picked(&s, &order), ["c"]);
    }

    #[test]
    fn selection_survives_a_resort_and_drops_entries_a_filter_hides() {
        let order = names(&["a", "b", "c", "d"]);
        let mut s = Selection::default();
        s.only(order[1]);
        s.toggle(order[3]);
        let resorted = names(&["d", "c", "b", "a"]);
        s.retain(&resorted);
        assert_eq!(picked(&s, &resorted), ["d", "b"]);
        // The anchor (d) is still shown, so a range now runs in the new order.
        s.extend(&resorted, 2, false);
        assert_eq!(picked(&s, &resorted), ["d", "c", "b"]);
        let filtered = names(&["c", "a"]);
        s.retain(&filtered);
        assert_eq!(picked(&s, &filtered), ["c"]);
        assert!(!s.contains(OsStr::new("d")));
        // The anchor was filtered out, so Shift+click starts over at the clicked entry.
        s.extend(&filtered, 1, false);
        assert_eq!(picked(&s, &filtered), ["a"]);
    }
}
