//! Text-only document model. No URL fetches, scripts, fields, embedded files,
//! macros, active HTML or extraction to disk.
#[cfg(not(target_arch = "wasm32"))]
mod legacy;
use crate::{
    files::{invalid, read_limited, unsafe_text_char},
    job::Control,
};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::io::{self, Cursor};

const DOC_BYTES: usize = 4 * 1024 * 1024;
const MAX_BLOCKS: usize = 32_768;
const MAX_RUNS: usize = 131_072;

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub enum Style {
    #[default]
    Body,
    Heading(u8),
    Quote,
    Pre,
    Bullet,
    Rule,
    Table,
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub link: bool,
    pub strike: bool,
}
#[derive(Debug)]
pub struct Span {
    pub text: String,
    pub format: Format,
}
#[derive(Default, Debug)]
pub struct Block {
    pub style: Style,
    pub content: Vec<Span>,
    pub cells: Vec<String>,
    pub table_header: bool,
}
#[derive(Default, Debug)]
pub struct Document {
    pub blocks: Vec<Block>,
}
#[derive(Default)]
struct Builder {
    doc: Document,
    row: Block,
    style: Format,
    bytes: usize,
    runs: usize,
    row_bytes: usize,
}
impl Builder {
    fn text(&mut self, mut s: &str) -> io::Result<()> {
        // One pathological paragraph would otherwise make the UI shape
        // millions of glyphs even when only one line is visible.
        const CHUNK: usize = 12 << 10;
        if self.row.style == Style::Table && self.row_bytes + s.len() > CHUNK {
            return Err(invalid("Table row exceeds 12 KiB"));
        }
        while !s.is_empty() {
            let n = s.floor_char_boundary((CHUNK - self.row_bytes).min(s.len()));
            if n > 0 {
                self.span(&s[..n])?;
                self.row_bytes += n;
                s = &s[n..];
            }
            if !s.is_empty() {
                let style = self.row.style.clone();
                self.flush()?;
                self.row.style = style;
            }
        }
        Ok(())
    }
    fn span(&mut self, s: &str) -> io::Result<()> {
        if s.is_empty() {
            return Ok(());
        }
        self.bytes = self.bytes.saturating_add(s.len());
        if self.bytes > DOC_BYTES || self.runs >= MAX_RUNS {
            return Err(invalid("Document exceeds text preview limits"));
        }
        if !self
            .row
            .content
            .last()
            .is_some_and(|run| run.format == self.style)
        {
            self.row.content.push(Span {
                text: String::new(),
                format: self.style,
            });
            self.runs += 1;
        }
        let run = self.row.content.last_mut().expect("active span");
        run.text.extend(
            s.chars()
                .filter(|&c| !unsafe_text_char(c) || matches!(c, '\t' | '\n')),
        );
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.row_bytes = 0;
        if !self.row.content.is_empty()
            || !self.row.cells.is_empty()
            || self.row.style == Style::Rule
        {
            if self.doc.blocks.len() >= MAX_BLOCKS {
                return Err(invalid("Too many document paragraphs"));
            }
            self.doc.blocks.push(std::mem::take(&mut self.row));
        }
        self.row.style = Style::Body;
        Ok(())
    }
    fn done(mut self) -> io::Result<Document> {
        self.flush()?;
        if self.doc.blocks.is_empty() {
            return Err(invalid("No previewable document text"));
        }
        Ok(self.doc)
    }
}

pub fn parse(kind: &str, data: &[u8], ctl: &Control) -> io::Result<Document> {
    ctl.check()?;
    match kind {
        "md" | "mdown" | "markdown" => markdown(super::utf8(data)?, ctl),
        #[cfg(not(target_arch = "wasm32"))]
        "docx" | "docm" | "odt" => office(data, kind == "odt", ctl),
        #[cfg(not(target_arch = "wasm32"))]
        "rtf" | "doc" => {
            let s = legacy::extract(data, ctl)?;
            let mut doc = Builder::default();
            for line in s.lines() {
                doc.text(line)?;
                doc.flush()?;
            }
            doc.done()
        }
        _ => Err(invalid("Unknown document type")),
    }
}

fn markdown(text: &str, ctl: &Control) -> io::Result<Document> {
    if text.len() > DOC_BYTES {
        return Err(invalid("Markdown exceeds 4 MiB"));
    }
    let mut doc = Builder::default();
    let parser = Parser::new_ext(
        text,
        Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TABLES
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_GFM,
    );
    let mut quote = 0usize;
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut inline = Vec::new();
    for event in parser {
        ctl.check()?;
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    doc.flush()?;
                    doc.row.style = Style::Heading(level as u8);
                }
                Tag::BlockQuote(_) => {
                    doc.flush()?;
                    quote += 1;
                    doc.row.style = Style::Quote;
                }
                Tag::CodeBlock(_) => {
                    doc.flush()?;
                    doc.row.style = Style::Pre;
                }
                Tag::Paragraph if quote > 0 => doc.row.style = Style::Quote,
                Tag::List(start) => {
                    doc.flush()?;
                    lists.push(start);
                }
                Tag::Item => {
                    doc.flush()?;
                    doc.row.style = Style::Bullet;
                    doc.text(&"  ".repeat(lists.len().saturating_sub(1).min(10)))?;
                    if let Some(Some(n)) = lists.last_mut() {
                        doc.text(&format!("{n}.  "))?;
                        *n = n.saturating_add(1);
                    } else {
                        doc.text("•  ")?;
                    }
                }
                Tag::TableHead | Tag::TableRow => {
                    doc.flush()?;
                    doc.row.style = Style::Table;
                    doc.row.table_header = matches!(tag, Tag::TableHead);
                }

                Tag::Strong
                | Tag::Emphasis
                | Tag::Link { .. }
                | Tag::Image { .. }
                | Tag::Strikethrough => {
                    if inline.len() > 128 {
                        return Err(invalid("Excessive Markdown nesting"));
                    }
                    inline.push(doc.style);
                    match tag {
                        Tag::Strong => doc.style.bold = true,
                        Tag::Emphasis => doc.style.italic = true,
                        Tag::Strikethrough => doc.style.strike = true,
                        Tag::Image { .. } => {
                            doc.style.link = true;
                            doc.text("Image · ")?;
                        }
                        _ => doc.style.link = true,
                    }
                }
                _ => (),
            },
            Event::End(end) => match end {
                TagEnd::BlockQuote(_) => {
                    doc.flush()?;
                    quote = quote.saturating_sub(1);
                }
                TagEnd::TableCell => {
                    if doc.row.cells.len() >= 32 || doc.runs >= MAX_RUNS {
                        return Err(invalid("Too many table cells"));
                    }
                    doc.runs += 1;
                    doc.row
                        .cells
                        .push(doc.row.content.drain(..).map(|s| s.text).collect());
                }
                TagEnd::Heading(_)
                | TagEnd::Paragraph
                | TagEnd::Item
                | TagEnd::CodeBlock
                | TagEnd::TableHead
                | TagEnd::TableRow => doc.flush()?,
                TagEnd::List(_) => {
                    doc.flush()?;
                    lists.pop();
                }
                TagEnd::Strong
                | TagEnd::Emphasis
                | TagEnd::Strikethrough
                | TagEnd::Image
                | TagEnd::Link => doc.style = inline.pop().unwrap_or_default(),
                _ => (),
            },
            Event::Text(s) | Event::InlineMath(s) | Event::DisplayMath(s) => doc.text(&s)?,
            Event::Code(s) => {
                let prev = doc.style;
                doc.style.code = true;
                doc.text(&s)?;
                doc.style = prev;
            }
            Event::HardBreak => doc.text("\n")?,
            Event::SoftBreak => doc.text(" ")?,
            Event::TaskListMarker(checked) => doc.text(if checked { "[x]  " } else { "[ ]  " })?,
            Event::Rule => {
                doc.flush()?;
                doc.row.style = Style::Rule;
                doc.flush()?;
            }
            Event::FootnoteReference(s) => doc.text(&s)?,
            Event::Html(_) | Event::InlineHtml(_) => (),
        }
    }
    doc.done()
}

#[cfg(not(target_arch = "wasm32"))]
fn office(data: &[u8], odt: bool, ctl: &Control) -> io::Result<Document> {
    // Refuse very large central directories before the ZIP reader builds
    // its index. ZIP64 and multi-volume documents are outside preview scope.
    let end = memchr::memmem::rfind(data, b"PK\x05\x06")
        .ok_or_else(|| invalid("Missing ZIP directory"))?;
    let tail = data
        .get(end..)
        .filter(|s| s.len() >= 22)
        .ok_or_else(|| invalid("Truncated ZIP directory"))?;
    let count = u16::from_le_bytes([tail[10], tail[11]]);
    if count > 4096
        || tail[4..8] != [0; 4]
        || tail[8..10] != tail[10..12]
        || end >= 20 && &data[end - 20..end - 16] == b"PK\x06\x07"
    {
        return Err(invalid(
            "Document archive has too many entries or uses ZIP64",
        ));
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(data))?;
    let file = zip.by_name(if odt {
        "content.xml"
    } else {
        "word/document.xml"
    })?;
    if file.size() > 16 << 20 || !file.is_file() {
        return Err(invalid("Document XML exceeds 16 MiB"));
    }
    let xml = read_limited(file, 16 << 20)?;
    parse_xml(super::utf8(&xml)?, odt, ctl)
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_xml(xml: &str, odt: bool, ctl: &Control) -> io::Result<Document> {
    use quick_xml::{Reader, events::Event as Xml};
    let mut doc = Builder::default();
    let mut reader = Reader::from_str(xml);
    let (mut depth, mut paragraph, mut in_text) = (0usize, false, false);
    loop {
        ctl.check()?;
        match reader
            .read_event()
            .map_err(|_| invalid("Malformed document XML"))?
        {
            Xml::Start(e) => {
                depth += 1;
                if depth > 256 {
                    return Err(invalid("XML nesting limit exceeded"));
                }
                match e.local_name().as_ref() {
                    "p" | "h" => {
                        doc.flush()?;
                        paragraph = true;
                        if e.local_name().as_ref() == "h" {
                            doc.row.style = Style::Heading(2);
                        }
                    }
                    "t" if !odt => in_text = true,
                    "r" if !odt => doc.style = Format::default(),
                    _ => (),
                }
            }
            Xml::Empty(e) if paragraph => match e.local_name().as_ref() {
                "pStyle" => {
                    if let Ok(Some(attr)) = e.try_get_attribute("w:val") {
                        let s = attr.value.to_lowercase();
                        if let Some(h) = s.strip_prefix("heading") {
                            doc.row.style =
                                Style::Heading(h.trim().parse::<u8>().unwrap_or(2).clamp(1, 6));
                        } else if s == "title" {
                            doc.row.style = Style::Heading(1);
                        }
                    }
                }
                "tab" => doc.text("\t")?,
                "s" if odt => doc.text(" ")?,
                "br" | "cr" | "line-break" => doc.text("\n")?,
                "b" => doc.style.bold = true,
                "i" => doc.style.italic = true,
                "strike" => doc.style.strike = true,
                _ => (),
            },
            Xml::End(e) => {
                depth = depth.saturating_sub(1);
                match e.local_name().as_ref() {
                    "p" | "h" => {
                        doc.flush()?;
                        paragraph = false;
                    }
                    "r" => doc.style = Format::default(),
                    "t" => in_text = false,
                    _ => (),
                }
            }
            Xml::Text(t) if paragraph && (odt || in_text) => doc.text(&t)?,
            Xml::CData(t) if paragraph && (odt || in_text) => doc.text(&t)?,
            Xml::GeneralRef(e) if paragraph && (odt || in_text) => {
                let ch = match e.as_ref() {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "apos" => '\'',
                    "quot" => '"',
                    _ => e
                        .resolve_char_ref()
                        .ok()
                        .flatten()
                        .ok_or_else(|| invalid("Unsupported XML entity"))?,
                };
                doc.text(ch.encode_utf8(&mut [0; 4]))?;
            }
            Xml::DocType(_) => return Err(invalid("Document type declarations are disabled")),
            Xml::Eof => break,
            _ => (),
        }
    }
    if depth != 0 {
        return Err(invalid("Incomplete document XML"));
    }
    doc.done()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn table_cells_and_long_paragraphs() {
        let d = markdown("|A|B|C|\n|---|---|---|\n|**a**||z|", &Control::default()).unwrap();
        assert_eq!(d.blocks[0].cells, ["A", "B", "C"]);
        assert!(d.blocks[0].table_header);
        assert_eq!(d.blocks[1].cells, ["a", "", "z"]);
        assert!(!d.blocks[1].table_header);
        let mut b = Builder::default();
        let data = "a".to_owned() + &"€".repeat(32_768);
        b.text(&data).unwrap();
        let d = b.done().unwrap();
        assert!(d.blocks.len() >= 8);
        assert_eq!(
            d.blocks
                .iter()
                .flat_map(|b| &b.content)
                .map(|s| s.text.as_str())
                .collect::<String>(),
            data
        );
    }

    #[test]
    fn markdown_styles_are_inert() {
        let d=markdown("# Title\n\nA **strong** [link](https://example.org/) with _notes_.\n\n<script>bad()</script>\n\n- [x] done",&Control::default()).unwrap();
        assert_eq!(d.blocks[0].style, Style::Heading(1));
        assert!(d.blocks[1].content.iter().any(|s| s.format.bold));
        let text = format!("{d:?}");
        assert!(!text.contains("https:") && !text.contains("bad()"));
    }
    #[test]
    fn office_text_only_with_entity_limits() {
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        z.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        z.write_all(br#"<w:document><w:p><w:pStyle w:val="Heading1"/><w:r><w:b/><w:t>Test &amp; result</w:t></w:r></w:p></w:document>"#).unwrap();
        let data = z.finish().unwrap().into_inner();
        let c = Control::default();
        let d = office(&data, false, &c).unwrap();
        assert_eq!(d.blocks[0].style, Style::Heading(1));
        assert_eq!(d.blocks[0].content[0].text, "Test & result");
        assert!(d.blocks[0].content[0].format.bold);
        assert!(
            parse_xml(
                "<!DOCTYPE doc [ <!ENTITY a SYSTEM 'file:secret'> ]><doc/>",
                true,
                &c
            )
            .is_err()
        );
        assert!(office(&data[..data.len() - 10], false, &c).is_err());
        let d = parse_xml(
            "<office><text:h>Title</text:h><text:p>123</text:p></office>",
            true,
            &c,
        )
        .unwrap();
        assert_eq!(d.blocks.len(), 2);
    }
}
