//! The emulator state of one terminal, captured by a Pirogue that is handing
//! its sessions to a newer Pirogue and rebuilt there. It moves the screens,
//! scrollback, cursors, cursor style, modes and the colours a program set. The
//! program keeps running throughout. It is never replayed or restarted: its
//! output continues on the same PTY.
//!
//! Rows travel as plain cells and are written into a fresh emulator through
//! its public API, so no private emulator state is ever taken from the
//! message. Not captured: the scrolling region, the display position in the
//! scrollback, an escape sequence split exactly at the handoff, output held
//! back inside a synchronized update, and input the event loop had queued but
//! not yet written. Programs that draw their own screen set the first ones
//! again on their next redraw.
use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::{Cursor, Dimensions, Grid},
    index::{Column, Line, Point},
    term::{TermMode, cell::Cell, color::COUNT},
    vte::ansi::{
        CharsetIndex, Color, CursorShape, CursorStyle, Handler, Mode, NamedMode, NamedPrivateMode,
        PrivateMode, Rgb, StandardCharset,
    },
};
use serde::{Deserialize, Serialize};
use std::io;

/// Bump when the layout changes. A newer Pirogue refuses snapshots it does
/// not understand rather than guessing.
pub const VERSION: u16 = 3;

/// Cells are serialized with the emulator's own serde layout, which is not
/// self-describing and can change with any release. Snapshots move only
/// between builds on the same version. A test keeps this in step with
/// Cargo.lock.
pub const ENGINE: &str = "alacritty_terminal 0.26.0";

/// Upper bounds that a valid snapshot never exceeds.
const MAX_COLUMNS: usize = 4_096;
const MAX_LINES: usize = 1_024;
/// Pirogue keeps 6,000 lines of scrollback.
const MAX_HISTORY: usize = 10_000;

const SHAPES: [CursorShape; 5] = [
    CursorShape::Block,
    CursorShape::Underline,
    CursorShape::Beam,
    CursorShape::HollowBlock,
    CursorShape::Hidden,
];

fn damaged() -> io::Error {
    io::Error::other("Damaged terminal snapshot")
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct CursorState {
    point: Point,
    template: Cell,
    wrap: bool,
    /// G0 to G3: true for DEC special graphics.
    graphics: [bool; 4],
}

const CHARSETS: [CharsetIndex; 4] = [
    CharsetIndex::G0,
    CharsetIndex::G1,
    CharsetIndex::G2,
    CharsetIndex::G3,
];

impl CursorState {
    fn of(cursor: &Cursor<Cell>) -> Self {
        Self {
            point: cursor.point,
            template: cursor.template.clone(),
            wrap: cursor.input_needs_wrap,
            graphics: CHARSETS
                .map(|i| cursor.charsets[i] == StandardCharset::SpecialCharacterAndLineDrawing),
        }
    }
    fn apply(&self, cursor: &mut Cursor<Cell>) {
        cursor.point = self.point;
        cursor.template = self.template.clone();
        cursor.input_needs_wrap = self.wrap;
        for (i, graphics) in CHARSETS.into_iter().zip(self.graphics) {
            cursor.charsets[i] = if graphics {
                StandardCharset::SpecialCharacterAndLineDrawing
            } else {
                StandardCharset::Ascii
            };
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Screen {
    columns: usize,
    lines: usize,
    /// Every row, oldest scrollback first. The last `lines` rows are the
    /// screen.
    rows: Vec<Vec<Cell>>,
    cursor: CursorState,
    saved: CursorState,
}

impl Screen {
    fn of(grid: &Grid<Cell>) -> Self {
        let lines = grid.screen_lines();
        Self {
            columns: grid.columns(),
            lines,
            rows: (-(grid.history_size() as i32)..lines as i32)
                .map(|l| grid[Line(l)][..].to_vec())
                .collect(),
            cursor: CursorState::of(&grid.cursor),
            saved: CursorState::of(&grid.saved_cursor),
        }
    }

    fn check(&self, history: usize) -> io::Result<()> {
        let fits = |c: &CursorState| {
            c.point.column.0 < self.columns
                && c.point.line.0 >= 0
                && (c.point.line.0 as usize) < self.lines
        };
        let valid = (1..=MAX_COLUMNS).contains(&self.columns)
            && (1..=MAX_LINES).contains(&self.lines)
            && self.rows.len() >= self.lines
            && self.rows.len() - self.lines <= history
            && self.rows.iter().all(|row| row.len() == self.columns)
            && fits(&self.cursor)
            && fits(&self.saved);
        if valid { Ok(()) } else { Err(damaged()) }
    }

    /// Write the rows into `grid`, a fresh grid of the same size, the way
    /// output would: each row past the screen scrolls the screen up by one.
    /// Rows beyond the grid's scrollback limit scroll out as they would.
    fn fill(&self, grid: &mut Grid<Cell>) {
        let lines = grid.screen_lines();
        let screen = Line(0)..Line(lines as i32);
        for (i, row) in self.rows.iter().enumerate() {
            if i >= lines {
                grid.scroll_up::<Color>(&screen, 1);
            }
            let line = Line(i.min(lines - 1) as i32);
            for (column, cell) in row.iter().enumerate() {
                grid[line][Column(column)] = cell.clone();
            }
        }
        self.cursor.apply(&mut grid.cursor);
        self.saved.apply(&mut grid.saved_cursor);
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Snapshot {
    version: u16,
    engine: String,
    primary: Screen,
    alternate: Option<Screen>,
    mode: u32,
    /// The cursor shape as an index into `SHAPES`, and whether it blinks.
    cursor_style: (u8, bool),
    /// The palette entries a program changed, by index.
    colors: Vec<(u16, Rgb)>,
}

impl Snapshot {
    /// Capture `term`. When the alternate screen is active, reading the
    /// primary screen requires swapping buffers. `term` is left as it was,
    /// apart from the primary screen's DECSC cursor, which Windows Terminal
    /// and xterm also reset on entering the alternate screen.
    pub fn take<T: EventListener>(term: &mut Term<T>) -> Self {
        let mode = term.mode().bits();
        let style = term.cursor_style();
        let shape = SHAPES.iter().position(|s| *s == style.shape).unwrap_or(0) as u8;
        let colors = term.colors();
        let colors = (0..COUNT)
            .filter_map(|i| colors[i].map(|rgb| (i as u16, rgb)))
            .collect();
        let (primary, alternate) = if term.mode().contains(TermMode::ALT_SCREEN) {
            let alternate = term.grid().clone();
            term.swap_alt();
            let primary = Screen::of(term.grid());
            term.swap_alt();
            *term.grid_mut() = alternate.clone();
            (primary, Some(Screen::of(&alternate)))
        } else {
            (Screen::of(term.grid()), None)
        };
        Self {
            version: VERSION,
            engine: ENGINE.into(),
            primary,
            alternate,
            mode,
            cursor_style: (shape, style.blinking),
            colors,
        }
    }

    /// Columns and screen lines of the captured terminal.
    pub fn size(&self) -> (usize, usize) {
        (self.primary.columns, self.primary.lines)
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        postcard::to_stdvec(self).map_err(io::Error::other)
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        // Check the version and engine before the cells, whose layout they name.
        let (version, engine): (u16, String) = postcard::take_from_bytes(bytes)
            .map(|(head, _)| head)
            .map_err(|_| damaged())?;
        if version != VERSION || engine != ENGINE {
            return Err(io::Error::other(
                "This terminal snapshot comes from an incompatible Pirogue",
            ));
        }
        let snapshot: Self = postcard::from_bytes(bytes).map_err(|_| damaged())?;
        snapshot.primary.check(MAX_HISTORY)?;
        if let Some(alt) = &snapshot.alternate {
            alt.check(0)?;
            if (alt.columns, alt.lines) != snapshot.size() {
                return Err(damaged());
            }
        }
        if usize::from(snapshot.cursor_style.0) >= SHAPES.len()
            || snapshot.colors.len() > COUNT
            || snapshot
                .colors
                .iter()
                .any(|(i, _)| usize::from(*i) >= COUNT)
        {
            return Err(damaged());
        }
        Ok(snapshot)
    }

    /// Rebuild the state into `term`, a fresh emulator created with `size()`.
    pub fn restore<T: EventListener>(self, term: &mut Term<T>) {
        let mode = TermMode::from_bits_truncate(self.mode);
        apply_modes(term, mode);
        self.primary.fill(term.grid_mut());
        if let Some(alt) = &self.alternate {
            term.swap_alt();
            alt.fill(term.grid_mut());
        }
        let style = CursorStyle {
            shape: SHAPES[usize::from(self.cursor_style.0)],
            blinking: self.cursor_style.1,
        };
        if style != term.cursor_style() {
            term.set_cursor_style(Some(style));
        }
        for (index, rgb) in self.colors {
            term.set_color(usize::from(index), rgb);
        }
    }
}

/// Set every captured mode through the same handler calls an escape
/// sequence would make, so Alacritty keeps its own bookkeeping consistent.
fn apply_modes<T: EventListener>(term: &mut Term<T>, mode: TermMode) {
    let private = [
        (TermMode::SHOW_CURSOR, NamedPrivateMode::ShowCursor),
        (TermMode::APP_CURSOR, NamedPrivateMode::CursorKeys),
        (TermMode::LINE_WRAP, NamedPrivateMode::LineWrap),
        (TermMode::ORIGIN, NamedPrivateMode::Origin),
        (
            TermMode::MOUSE_REPORT_CLICK,
            NamedPrivateMode::ReportMouseClicks,
        ),
        (
            TermMode::MOUSE_DRAG,
            NamedPrivateMode::ReportCellMouseMotion,
        ),
        (
            TermMode::MOUSE_MOTION,
            NamedPrivateMode::ReportAllMouseMotion,
        ),
        (TermMode::FOCUS_IN_OUT, NamedPrivateMode::ReportFocusInOut),
        (TermMode::UTF8_MOUSE, NamedPrivateMode::Utf8Mouse),
        (TermMode::SGR_MOUSE, NamedPrivateMode::SgrMouse),
        (
            TermMode::ALTERNATE_SCROLL,
            NamedPrivateMode::AlternateScroll,
        ),
        (TermMode::URGENCY_HINTS, NamedPrivateMode::UrgencyHints),
        (TermMode::BRACKETED_PASTE, NamedPrivateMode::BracketedPaste),
    ];
    for (flag, named) in private {
        if mode.contains(flag) {
            term.set_private_mode(PrivateMode::Named(named));
        } else {
            term.unset_private_mode(PrivateMode::Named(named));
        }
    }
    for (flag, named) in [
        (TermMode::INSERT, NamedMode::Insert),
        (TermMode::LINE_FEED_NEW_LINE, NamedMode::LineFeedNewLine),
    ] {
        if mode.contains(flag) {
            term.set_mode(Mode::Named(named));
        } else {
            term.unset_mode(Mode::Named(named));
        }
    }
    if mode.contains(TermMode::APP_KEYPAD) {
        term.set_keypad_application_mode();
    } else {
        term.unset_keypad_application_mode();
    }
    // Kitty keyboard modes are not restored: Pirogue runs Alacritty with the
    // Kitty keyboard protocol off, so a program never has any set.
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        event::VoidListener,
        index::{Column, Line},
        term::Config,
        vte::ansi::Processor,
    };

    fn term(cols: u16, rows: u16, bytes: &[u8]) -> Term<VoidListener> {
        let config = Config {
            scrolling_history: 100,
            ..Config::default()
        };
        let mut t = Term::new(
            config,
            &crate::terminal::Size::new(cols, rows, 8, 16),
            VoidListener,
        );
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut t, bytes);
        t
    }

    fn text(t: &Term<VoidListener>) -> Vec<String> {
        let g = t.grid();
        (-(g.history_size() as i32)..g.screen_lines() as i32)
            .map(|l| {
                g[Line(l)][..]
                    .iter()
                    .map(|c| c.c)
                    .collect::<String>()
                    .trim_end()
                    .into()
            })
            .collect()
    }

    fn round_trip(source: &mut Term<VoidListener>) -> Term<VoidListener> {
        let bytes = Snapshot::take(source).encode().unwrap();
        let snapshot = Snapshot::decode(&bytes).unwrap();
        let (cols, rows) = snapshot.size();
        let mut target = term(cols as u16, rows as u16, b"");
        snapshot.restore(&mut target);
        target
    }

    #[test]
    fn scrollback_colors_wide_text_links_and_cursor_survive() {
        let mut bytes = Vec::new();
        for i in 0..12 {
            bytes.extend(format!("line {i}\r\n").as_bytes());
        }
        bytes.extend(
            "\x1b[31;1mred\x1b[0m 漢字 \x1b]8;;https://example.com/\x1b\\link\x1b]8;;\x1b\\"
                .as_bytes(),
        );
        bytes.extend(b"\x1b[?2004h\x1b[?1h\x1b[3;5H");
        let mut source = term(30, 6, &bytes);
        let target = round_trip(&mut source);
        assert_eq!(text(&target), text(&source));
        assert!(target.grid().history_size() > 0);
        assert_eq!(target.grid().cursor.point, Point::new(Line(2), Column(4)));
        assert!(
            target
                .mode()
                .contains(TermMode::BRACKETED_PASTE | TermMode::APP_CURSOR)
        );
        let red = &target.grid()[Line(5)][Column(0)];
        assert_eq!(red, &source.grid()[Line(5)][Column(0)]);
        let link = target.grid()[Line(5)][..]
            .iter()
            .find_map(|c| c.hyperlink())
            .unwrap();
        assert_eq!(link.uri(), "https://example.com/");
    }

    #[test]
    fn a_full_screen_program_keeps_both_screens() {
        let mut source = term(
            20,
            4,
            b"shell prompt\r\n$ vim\x1b[?1049h\x1b[?1000h\x1b[Hediting",
        );
        let before = text(&source);
        let target = round_trip(&mut source);
        assert!(
            target
                .mode()
                .contains(TermMode::ALT_SCREEN | TermMode::MOUSE_REPORT_CLICK)
        );
        assert_eq!(text(&target), before, "alternate screen content");
        assert_eq!(
            text(&source),
            before,
            "taking a snapshot leaves the source intact"
        );
        // Leaving the alternate screen reveals the primary screen.
        let mut target = target;
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(&mut target, b"\x1b[?1049l");
        assert_eq!(text(&target)[0], "shell prompt");
    }

    #[test]
    fn the_engine_matches_the_locked_emulator() {
        // A Windows checkout may have CRLF line endings.
        let lock = include_str!("../../Cargo.lock").replace("\r\n", "\n");
        let version = lock
            .split("\n[[package]]\n")
            .find_map(|p| {
                p.strip_prefix("name = \"alacritty_terminal\"\nversion = \"")?
                    .split('"')
                    .next()
            })
            .expect("alacritty_terminal is locked");
        assert_eq!(
            ENGINE,
            format!("alacritty_terminal {version}"),
            "a new emulator version may serialize grids differently: check the snapshot \
             format, then update ENGINE and VERSION"
        );
    }

    #[test]
    fn damaged_or_foreign_snapshots_are_refused() {
        let mut source = term(10, 3, b"x");
        let mut bytes = Snapshot::take(&mut source).encode().unwrap();
        assert!(Snapshot::decode(&bytes[..bytes.len() / 2]).is_err());
        bytes[0] = bytes[0].wrapping_add(1);
        assert!(Snapshot::decode(&bytes).is_err());
        let mut other = Snapshot::take(&mut source);
        other.engine = "alacritty_terminal 0.27.0".into();
        assert!(Snapshot::decode(&other.encode().unwrap()).is_err());
        // Well-formed messages that describe an impossible screen.
        let mut refused = |change: &dyn Fn(&mut Snapshot)| {
            let mut snapshot = Snapshot::take(&mut source);
            change(&mut snapshot);
            Snapshot::decode(&snapshot.encode().unwrap()).is_err()
        };
        assert!(refused(&|s| s.primary.rows[1].pop().map(drop).unwrap()));
        assert!(refused(&|s| s.primary.rows.truncate(2)));
        assert!(refused(&|s| {
            let row = s.primary.rows[0].clone();
            s.primary
                .rows
                .extend(std::iter::repeat_n(row, MAX_HISTORY + 4));
        }));
        assert!(refused(&|s| s.primary.cursor.point.column = Column(10)));
        assert!(refused(&|s| s.primary.columns = 11));
        assert!(refused(&|s| s.cursor_style.0 = 5));
        assert!(refused(&|s| s.colors.push((COUNT as u16, Rgb::default()))));
        assert!(!refused(&|_| ()));
    }

    #[test]
    fn cursor_style_colors_and_long_history_carry_over() {
        let mut bytes = Vec::new();
        for i in 0..150 {
            bytes.extend(format!("line {i}\r\n").as_bytes());
        }
        // A blinking bar cursor and a program-chosen colour 1.
        bytes.extend(b"\x1b[5 q\x1b]4;1;rgb:12/34/56\x1b\\");
        let mut source = term(20, 4, &bytes);
        let target = round_trip(&mut source);
        let style = target.cursor_style();
        assert_eq!(style.shape, CursorShape::Beam);
        assert!(style.blinking);
        assert_eq!(
            target.colors()[1],
            Some(Rgb {
                r: 0x12,
                g: 0x34,
                b: 0x56
            })
        );
        // The source keeps 100 lines of scrollback, and so does the target.
        assert_eq!(text(&target), text(&source));
        assert_eq!(target.grid().history_size(), 100);
    }
}
