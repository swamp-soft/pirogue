//! Word-level RTL display for the primary terminal buffer.
//!
//! The PTY and clipboard stay in logical order. Only consecutive single-cell
//! letters are reversed. Whitespace, digits, path separators, shell syntax
//! and wide characters keep their positions. A program drawing its own
//! screen or handling mouse coordinates always gets the literal grid.
use alacritty_terminal::{
    index::Side,
    term::{
        TermMode,
        cell::{Cell, Flags},
    },
};
use pirogue::terminal::Display;

pub(super) fn literal(mode: TermMode) -> bool {
    mode.intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE)
}

fn letter(cell: &Cell) -> bool {
    matches!(cell.c, '\u{590}'..='\u{6ff}' | '\u{750}'..='\u{77f}' |
        '\u{870}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}')
        && cell.c.is_alphabetic()
        && !cell.flags.intersects(
            Flags::HIDDEN
                | Flags::WIDE_CHAR
                | Flags::WIDE_CHAR_SPACER
                | Flags::LEADING_WIDE_CHAR_SPACER,
        )
}

#[derive(Clone, Copy)]
struct Slot {
    source: usize,
    glyph: char,
}

/// No per-cell map is allocated on the ordinary Latin and TUI paths.
pub(super) struct VisualRow<'a> {
    cells: &'a [Cell],
    slots: Vec<Slot>,
}

impl<'a> VisualRow<'a> {
    pub fn new(cells: &'a [Cell], mode: TermMode) -> Self {
        let mut slots = Vec::new();
        if !literal(mode)
            && let Some(mut start) = cells.iter().position(letter)
        {
            slots = cells
                .iter()
                .enumerate()
                .map(|(source, cell)| Slot {
                    source,
                    glyph: cell.c,
                })
                .collect();
            while start < cells.len() {
                if !letter(&cells[start]) {
                    start += 1;
                    continue;
                }
                let mut end = start + 1;
                while end < cells.len() && letter(&cells[end]) {
                    end += 1;
                }
                if cells[start..end]
                    .iter()
                    .any(|cell| arabic::is_arabic_letter(cell.c))
                {
                    shape(&cells[start..end], &mut slots[start..end]);
                }
                slots[start..end].reverse();
                start = end;
            }
        }
        Self { cells, slots }
    }

    /// The source column selects the original attributes and combining
    /// marks. The outer iterator's index is the painted column.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &'a Cell, char)> + '_ {
        self.cells.iter().enumerate().map(|(i, cell)| {
            if let Some(slot) = self.slots.get(i) {
                (slot.source, &self.cells[slot.source], slot.glyph)
            } else {
                (i, cell, cell.c)
            }
        })
    }
}

fn shape(cells: &[Cell], slots: &mut [Slot]) {
    let mut start = 0;
    // ZWNJ belongs to the preceding cell. It stops joining without moving
    // the word boundary. Ligatures must never consume another grid column.
    for part in cells.split_inclusive(|cell| {
        cell.zerowidth()
            .is_some_and(|marks| marks.iter().take(12).any(|&c| c == arabic::ZWNJ))
    }) {
        let logical: String = part.iter().map(|cell| cell.c).collect();
        let shaped = arabic::reshape_with(
            &logical,
            arabic::Direction::Logical,
            arabic::Options {
                ligatures: false,
                ..Default::default()
            },
        );
        let end = start + part.len();
        if shaped.chars().count() == part.len() {
            for (slot, glyph) in slots[start..end].iter_mut().zip(shaped.chars()) {
                slot.glyph = glyph;
            }
        }
        start = end;
    }
}

/// Mirroring a word is its own inverse. Use the same transform for drawing
/// the caret and mapping a visual selection edge back to the original PTY.
pub(super) fn point(d: &Display, r: usize, c: usize, side: Side) -> (usize, Side) {
    let Some(row) = d.lines.get(r) else {
        return (c, side);
    };
    if literal(d.mode) || !row.get(c).is_some_and(letter) {
        return (c, side);
    }
    let before = row[..c]
        .iter()
        .rev()
        .take_while(|cell| letter(cell))
        .count();
    let after = row[c + 1..].iter().take_while(|cell| letter(cell)).count();
    let side = match side {
        Side::Left => Side::Right,
        Side::Right => Side::Left,
    };
    (c - before + after, side)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str) -> Vec<Cell> {
        text.chars()
            .map(|c| Cell {
                c,
                ..Cell::default()
            })
            .collect()
    }

    #[test]
    fn word_mirroring_keeps_arguments_and_selection_coordinates_intact() {
        let source = "ls שלום/אב-12 && echo mixed";
        let mut d = Display {
            lines: vec![row(source)],
            ..Default::default()
        };
        let visual = VisualRow::new(&d.lines[0], d.mode);
        let output: String = visual.iter().map(|(_, _, c)| c).collect();
        assert_eq!(output, "ls םולש/בא-12 && echo mixed");
        for (painted, (logical, cell, _)) in visual.iter().enumerate() {
            let (col, edge) = point(&d, 0, painted, Side::Left);
            assert_eq!(col, logical);
            assert_eq!(cell.c, d.lines[0][col].c);
            assert_eq!(point(&d, 0, col, edge), (painted, Side::Left));
        }
        assert_eq!(point(&d, 0, 3, Side::Left), (6, Side::Right));
        for mode in [TermMode::MOUSE_REPORT_CLICK, TermMode::ALT_SCREEN] {
            d.mode = mode;
            assert!(VisualRow::new(&d.lines[0], mode).slots.is_empty());
            assert_eq!(point(&d, 0, 3, Side::Left), (3, Side::Left));
        }
        assert_eq!(d.text().trim_end(), source);
    }

    #[test]
    fn arabic_context_respects_non_joiners_without_collapsing_cells() {
        let mut word = row("بب لا");
        let render = |word: &[Cell]| {
            VisualRow::new(word, TermMode::empty())
                .iter()
                .map(|(_, _, c)| c)
                .collect::<String>()
        };
        let joined = render(&word);
        assert_eq!(joined.chars().count(), word.len());
        assert!(joined.starts_with("\u{fe90}\u{fe91}"));
        word[0].push_zerowidth(arabic::ZWNJ);
        let separated = render(&word);
        assert!(separated.starts_with("\u{fe8f}\u{fe8f}"));
        assert_eq!(separated.chars().count(), word.len());
    }
}
