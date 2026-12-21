//! Web links in terminal output, next to the file links in `links`.
//! Detection needs no disk access, so it runs on the paint thread. Text,
//! OSC 8 targets and their labels are untrusted: a program can label a link
//! with any text. Only http and https
//! targets open, the target is shown before opening, and opening is always
//! a deliberate gesture (Ctrl+click or the context menu).
use alacritty_terminal::term::cell::{Cell, Flags};
use pirogue::{
    files::unsafe_char,
    terminal::{
        Display,
        address::{self, MAX_URL},
    },
};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Link {
    pub url: String,
    /// Grid cells as (row, column) in logical order, one run per row.
    pub runs: Vec<(usize, std::ops::Range<usize>)>,
}

/// A target that the default browser may receive (see `terminal::address`).
pub(super) fn web(url: &str) -> Option<String> {
    address::web(url).map(str::to_owned)
}

// Test builds count the characters each scan visits, so a test can hold the
// work to a multiple of the screen instead of timing it. Every loop over the
// text has to call `visit`, or the test cannot see its cost.
#[cfg(test)]
thread_local!(static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

#[inline]
fn visit(n: usize) {
    #[cfg(test)]
    VISITS.with(|v| v.set(v.get() + n));
    #[cfg(not(test))]
    let _ = n;
}

fn wrapped(row: &[Cell]) -> bool {
    row.last()
        .is_some_and(|c| c.flags.contains(Flags::WRAPLINE))
}

fn spacer(cell: &Cell) -> bool {
    cell.flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
}

/// Characters that can continue a URL in plain text. Box drawing ends it:
/// agent interfaces draw borders right next to text.
fn url_char(c: char) -> bool {
    !(c.is_whitespace()
        || c.is_control()
        || unsafe_char(c)
        || matches!(c, '"' | '<' | '>' | '`' | '{' | '}' | '|' | '\\' | '^')
        || ('\u{2500}'..='\u{259f}').contains(&c))
}

/// Drop sentence punctuation and closing brackets that the URL did not open.
/// Linear in the length: bracket counts are kept up to date while trimming,
/// because a program can print a screenful of brackets.
fn trim(text: &[char]) -> usize {
    const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
    let mut opened = [0usize; 3];
    let mut closed = [0usize; 3];
    visit(text.len());
    for &c in text {
        for (i, (open, close)) in PAIRS.iter().enumerate() {
            opened[i] += usize::from(c == *open);
            closed[i] += usize::from(c == *close);
        }
    }
    let mut end = text.len();
    while let Some(&last) = text[..end].last() {
        visit(1);
        match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => end -= 1,
            _ => match PAIRS.iter().position(|(_, close)| *close == last) {
                Some(i) if closed[i] > opened[i] => {
                    closed[i] -= 1;
                    end -= 1;
                }
                _ => return end,
            },
        }
    }
    end
}

fn starts_url(text: &[char], i: usize) -> Option<usize> {
    // A word such as `xhttps://` is not an address. Scripts written without
    // spaces, such as Chinese or Japanese, can run straight into one.
    if i > 0 && (text[i - 1].is_ascii_alphanumeric() || text[i - 1] == '/') {
        return None;
    }
    ["https://", "http://"].into_iter().find_map(|scheme| {
        let n = scheme.len();
        (text.len() >= i + n
            && text[i..i + n]
                .iter()
                .zip(scheme.chars())
                .all(|(a, b)| a.to_ascii_lowercase() == b))
        .then_some(n)
    })
}

/// The link under a cell of the painted grid, if any.
pub(super) fn at(d: &Display, row: usize, col: usize) -> Option<Link> {
    let line = d.lines.get(row)?;
    let mut col = col.min(line.len().checked_sub(1)?);
    if line[col].flags.contains(Flags::WIDE_CHAR_SPACER) && col > 0 {
        col -= 1;
    }
    if let Some(target) = line[col].hyperlink() {
        let url = web(target.uri())?;
        let mut runs = Vec::new();
        for (r, cells) in d.lines.iter().enumerate() {
            let mut start = None;
            for c in 0..=cells.len() {
                let inside = cells
                    .get(c)
                    .is_some_and(|cell| cell.hyperlink().as_ref() == Some(&target));
                match (inside, start) {
                    (true, None) => start = Some(c),
                    (false, Some(s)) => {
                        runs.push((r, s..c));
                        start = None;
                    }
                    _ => (),
                }
            }
        }
        return Some(Link { url, runs });
    }
    // Join rows that the terminal wrapped, not rows a program broke itself.
    let mut first = row;
    while first > 0 && wrapped(&d.lines[first - 1]) {
        first -= 1;
    }
    let mut last = row;
    while last + 1 < d.lines.len() && wrapped(&d.lines[last]) {
        last += 1;
    }
    // The text goes on below the screen, so an address reaching the end is cut.
    let cut = wrapped(&d.lines[last]);
    let mut text = Vec::new();
    let mut place = Vec::new();
    for (r, cells) in d.lines[first..=last].iter().enumerate() {
        visit(cells.len());
        for (c, cell) in cells.iter().enumerate().filter(|(_, cell)| !spacer(cell)) {
            text.push(cell.c);
            place.push((first + r, c));
        }
    }
    let hit = place.iter().position(|&p| p == (row, col))?;
    let mut i = 0;
    while i < text.len() {
        visit(1);
        let Some(scheme) = starts_url(&text, i) else {
            i += 1;
            continue;
        };
        let mut end = i + scheme;
        while end < text.len() && url_char(text[end]) {
            visit(1);
            end += 1;
        }
        // Far too long to open. Skip it whole rather than trim it.
        if end - i > MAX_URL {
            if (i..end).contains(&hit) {
                return None;
            }
            i = end;
            continue;
        }
        let whole = !(cut && end == text.len());
        let end = i + trim(&text[i..end]);
        if (i..end).contains(&hit) {
            if !whole {
                return None;
            }
            let url = web(&text[i..end].iter().collect::<String>())?;
            let mut runs: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
            for &(r, c) in &place[i..end] {
                // A wide character covers its spacer cell too.
                let width = if d.lines[r][c].flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                };
                match runs.last_mut() {
                    Some((lr, range)) if *lr == r => range.end = c + width,
                    _ => runs.push((r, c..c + width)),
                }
            }
            return Some(Link { url, runs });
        }
        i = end.max(i + 1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        Term, event::VoidListener, grid::Dimensions, index::Line, term::Config,
        vte::ansi::Processor,
    };
    use pirogue::terminal::Size;

    fn display(cols: u16, bytes: &[u8]) -> Display {
        tall(cols, 4, bytes)
    }

    fn tall(cols: u16, rows: u16, bytes: &[u8]) -> Display {
        let mut term = Term::new(
            Config::default(),
            &Size::new(cols, rows, 8, 16),
            VoidListener,
        );
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut term, bytes);
        Display {
            lines: (0..term.screen_lines())
                .map(|r| term.grid()[Line(r as i32)][..].to_vec())
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn plain_urls_trim_prose_and_follow_soft_wraps() {
        let d = display(40, b"see (https://example.com/a_(b)/c?x=1). next");
        let link = at(&d, 0, 10).unwrap();
        assert_eq!(link.url, "https://example.com/a_(b)/c?x=1");
        assert_eq!(link.runs, vec![(0, 5..36)]);
        assert!(at(&d, 0, 2).is_none());
        assert!(at(&d, 0, 38).is_none());
        // Wrapped by the terminal at 20 columns: one link across two rows.
        let d = display(20, b"go https://example.org/long/path/x");
        let link = at(&d, 1, 3).unwrap();
        assert_eq!(link.url, "https://example.org/long/path/x");
        assert_eq!(link.runs, vec![(0, 3..20), (1, 0..14)]);
        // The same link when only its first row is on screen: never half of it.
        let mut top = d;
        top.lines.truncate(1);
        assert!(at(&top, 0, 5).is_none());
    }

    #[test]
    fn a_screenful_of_brackets_takes_work_in_proportion_to_the_screen() {
        // A whole 640 by 256 screen, and a run just short of the length limit.
        // A scan that went back over the text for each bracket would visit
        // millions of characters, far past a few per cell.
        let cells = 640 * 256;
        for count in [640 * 255, MAX_URL - 40] {
            let mut bytes = b"https://a.example/".to_vec();
            bytes.extend(std::iter::repeat_n(b')', count));
            let d = tall(640, 256, &bytes);
            for col in [0, 300] {
                VISITS.with(|v| v.set(0));
                let _ = at(&d, 0, col);
                let visits = VISITS.with(std::cell::Cell::get);
                assert!(visits <= 6 * cells, "{count} at {col}: {visits}");
            }
        }
        // A plain address with one unmatched bracket still trims it.
        let d = display(40, b"(see https://a.example/x))");
        assert_eq!(at(&d, 0, 8).unwrap().url, "https://a.example/x");
    }

    #[test]
    fn wide_characters_are_underlined_whole() {
        let d = display(40, "https://a.jp/\u{4f8b} x".as_bytes());
        let link = at(&d, 0, 14).unwrap();
        assert_eq!(link.url, "https://a.jp/\u{4f8b}");
        assert_eq!(link.runs, vec![(0, 0..15)]);
        // Text without spaces can run into an address; a word cannot.
        let d = display(
            40,
            "\u{898b}\u{3066}https://a.jp/x yhttps://b.example".as_bytes(),
        );
        let link = at(&d, 0, 6).unwrap();
        assert_eq!(link.url, "https://a.jp/x");
        assert_eq!(link.runs, vec![(0, 4..18)]);
        assert!(at(&d, 0, 22).is_none());
    }

    #[test]
    fn borders_quotes_and_other_schemes_end_or_reject_links() {
        let d = display(
            60,
            "│ https://a.example/x│ 'http://b.example/y' file:///C:/x".as_bytes(),
        );
        assert_eq!(at(&d, 0, 4).unwrap().url, "https://a.example/x");
        assert_eq!(at(&d, 0, 26).unwrap().url, "http://b.example/y");
        assert!(at(&d, 0, 50).is_none());
    }

    #[test]
    fn osc8_targets_are_checked_and_shown_not_their_labels() {
        let d = display(
            60,
            b"\x1b]8;;https://real.example/\x1b\\docs\x1b]8;;\x1b\\ \x1b]8;;file:///etc/passwd\x1b\\x\x1b]8;;\x1b\\",
        );
        let link = at(&d, 0, 1).unwrap();
        assert_eq!(link.url, "https://real.example/");
        assert_eq!(link.runs, vec![(0, 0..4)]);
        assert!(at(&d, 0, 5).is_none());
    }

    #[test]
    fn web_accepts_only_plain_http_targets() {
        assert!(web("HTTPS://Example.com/x").is_some());
        for bad in [
            "javascript:alert(1)",
            "https://",
            "https:///path",
            "https://a.example/\"x",
            "https://a.example/ x",
            "https://a.example/\u{202e}x",
            "ftp://a.example/",
            "https://user@/x",
            "https://user@",
            "https://:80/x",
        ] {
            assert!(web(bad).is_none(), "{bad}");
        }
        assert!(web("https://user@a.example/").is_some());
        assert!(web(&format!("https://a.example/{}", "x".repeat(MAX_URL))).is_none());
    }
}
