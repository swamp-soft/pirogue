//! Bounded text fallback for Word 97–2003 and RTF. No embedded OLE, fields,
//! headers, markup, or external templates are resolved.
use crate::{
    files::{invalid, read_limited},
    job::Control,
};
use std::io::{self, Cursor};

const LIMIT: usize = 2 << 20;

pub(super) fn extract(data: &[u8], ctl: &Control) -> io::Result<String> {
    if data.starts_with(br"{\rtf") {
        return rtf(data, ctl);
    }
    if !data.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]) {
        return Err(invalid("Expected a Word 97–2003 or RTF document"));
    }
    let mut compound = cfb::CompoundFile::open_strict(Cursor::new(data))?;
    let word = read_limited(compound.open_stream("WordDocument")?, 24 << 20)?;
    if u16_at(&word, 0)? != 0xa5ec
        || u16_at(&word, 2)? < 0xc1
        || u16_at(&word, 0x20)? != 14
        || u16_at(&word, 0x3e)? != 22
        || u16_at(&word, 0x98)? < 34
    {
        return Err(invalid("Word document version is unsupported"));
    }
    let flags = u16_at(&word, 0xa)?;
    if flags & 0x8100 != 0 {
        return Err(invalid("Protected documents cannot be previewed"));
    }
    let table = read_limited(
        compound.open_stream(if flags & 0x0200 != 0 {
            "1Table"
        } else {
            "0Table"
        })?,
        16 << 20,
    )?;
    let count = u32_at(&word, 0x4c)?;
    if count == 0 || count > LIMIT {
        return Err(invalid("Word document body is empty or too long"));
    }
    let mut clx = slice(&table, u32_at(&word, 0x1a2)?, u32_at(&word, 0x1a6)?)?;
    while clx.first() == Some(&1) {
        ctl.check()?;
        clx = clx
            .get(3 + u16_at(clx, 1)? as usize..)
            .ok_or_else(malformed)?;
    }
    if clx.first() != Some(&2) {
        return Err(malformed());
    }
    let plc = slice(clx, 5, u32_at(clx, 1)?)?;
    pieces(&word, plc, count, ctl)
}
fn malformed() -> io::Error {
    invalid("Invalid Word document offsets")
}
fn slice(b: &[u8], at: usize, n: usize) -> io::Result<&[u8]> {
    b.get(at..at.checked_add(n).ok_or_else(malformed)?)
        .ok_or_else(malformed)
}
fn u16_at(b: &[u8], at: usize) -> io::Result<u16> {
    Ok(u16::from_le_bytes(
        slice(b, at, 2)?.try_into().map_err(|_| malformed())?,
    ))
}
fn u32_at(b: &[u8], at: usize) -> io::Result<usize> {
    Ok(u32::from_le_bytes(slice(b, at, 4)?.try_into().map_err(|_| malformed())?) as usize)
}

// MS-DOC 2.8.35 PlcPcd (CP array followed by Pcd array). Only the main story.
fn pieces(word: &[u8], plc: &[u8], count: usize, ctl: &Control) -> io::Result<String> {
    if plc.len() % 12 != 4 || u32_at(plc, 0)? != 0 {
        return Err(malformed());
    }
    let n = plc.len() / 12;
    if n > 131_072 {
        return Err(invalid("Word document has too many fragments"));
    }
    let mut units = Vec::with_capacity(count);
    for i in 0..n {
        ctl.check()?;
        let end = u32_at(plc, 4 * (i + 1))?.min(count);
        let len = end.checked_sub(units.len()).ok_or_else(malformed)?;
        let fc = u32_at(plc, 4 * (n + 1) + 8 * i + 2)?;
        if fc & 0x8000_0000 != 0 {
            return Err(malformed());
        }
        if fc & 0x4000_0000 != 0 {
            let src = slice(word, (fc & 0x3fff_ffff) / 2, len)?;
            units.extend(src.iter().copied().map(ansi));
        } else {
            let src = slice(word, fc, 2 * len)?;
            units.extend(
                src.as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes),
            );
        }
        if units.len() == count {
            break;
        }
    }
    if units.len() != count {
        return Err(malformed());
    }
    let mut fields = Vec::new();
    let mut hidden = 0usize;
    units.retain_mut(|u| match *u {
        0x13 => {
            fields.push(true);
            hidden += 1;
            false
        }
        0x14 => {
            if let Some(last) = fields.last_mut()
                && *last
            {
                *last = false;
                hidden -= 1;
            }
            false
        }
        0x15 => {
            if fields.pop() == Some(true) {
                hidden -= 1;
            }
            false
        }
        _ if hidden != 0 => false,
        7 => {
            *u = 9;
            true
        }
        11..=13 => {
            *u = 10;
            true
        }
        _ => true,
    });
    Ok(String::from_utf16_lossy(&units))
}
fn ansi(byte: u8) -> u16 {
    const SPECIAL: [u16; 32] = [
        0x20ac, 0xfffd, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160,
        0x2039, 0x152, 0xfffd, 0x17d, 0xfffd, 0xfffd, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022,
        0x2013, 0x2014, 0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0xfffd, 0x17e, 0x178,
    ];
    if (128..160).contains(&byte) {
        SPECIAL[(byte - 128) as usize]
    } else {
        u16::from(byte)
    }
}

#[derive(Copy, Clone)]
struct Group {
    skip: bool,
    fallback: usize,
}

fn rtf(data: &[u8], ctl: &Control) -> io::Result<String> {
    let mut stack = Vec::new();
    let mut state = Group {
        skip: false,
        fallback: 1,
    };
    let mut i = 0;
    let mut fallback = 0;
    let mut units = Vec::new();
    let bad = || invalid("Malformed RTF document or excessive nesting");
    while i < data.len() {
        ctl.check()?;
        if units.len() >= LIMIT {
            return Err(invalid("RTF text preview is too large"));
        }
        let ch = data[i];
        i += 1;
        let unit = match ch {
            b'{' => {
                if stack.len() >= 128 {
                    return Err(bad());
                }
                stack.push(state);
                fallback = 0;
                continue;
            }
            b'}' => {
                state = stack.pop().ok_or_else(bad)?;
                fallback = 0;
                if stack.is_empty() {
                    break;
                }
                continue;
            }
            b'\r' | b'\n' => continue,
            b'\\' => {
                let code = *data.get(i).ok_or_else(bad)?;
                i += 1;
                match code {
                    b'\\' | b'{' | b'}' => u16::from(code),
                    b'*' => {
                        state.skip = true;
                        continue;
                    }
                    b'~' => 0xa0,
                    b'\'' => {
                        let hex = std::str::from_utf8(slice(data, i, 2)?).map_err(|_| bad())?;
                        i += 2;
                        ansi(u8::from_str_radix(hex, 16).map_err(|_| bad())?)
                    }
                    c if c.is_ascii_alphabetic() => {
                        let start = i - 1;
                        while data.get(i).is_some_and(u8::is_ascii_alphabetic) {
                            i += 1
                        }
                        let key = &data[start..i];
                        let start = i;
                        if data.get(i) == Some(&b'-') {
                            i += 1;
                        }
                        while data.get(i).is_some_and(u8::is_ascii_digit) {
                            i += 1;
                        }
                        let n = if start == i {
                            None
                        } else {
                            Some(
                                std::str::from_utf8(&data[start..i])
                                    .ok()
                                    .and_then(|s| s.parse::<i32>().ok())
                                    .ok_or_else(bad)?,
                            )
                        };
                        if data.get(i) == Some(&b' ') {
                            i += 1;
                        }
                        match key {
                            b"fonttbl" | b"colortbl" | b"stylesheet" | b"info" | b"pict"
                            | b"object" | b"header" | b"footer" | b"fldinst" | b"annotation"
                            | b"xmlopen" | b"datastore" | b"listtable" | b"filetbl"
                            | b"generator" => {
                                state.skip = true;
                                continue;
                            }
                            b"bin" => {
                                let len = usize::try_from(n.ok_or_else(bad)?).map_err(|_| bad())?;
                                i = i
                                    .checked_add(len)
                                    .filter(|&x| x <= data.len())
                                    .ok_or_else(bad)?;
                                continue;
                            }
                            b"uc" => {
                                state.fallback =
                                    n.filter(|v| (0..=32).contains(v)).ok_or_else(bad)? as usize;
                                continue;
                            }
                            b"u" => {
                                if !state.skip {
                                    units.push(
                                        n.filter(|v| (-32768..=65535).contains(v))
                                            .ok_or_else(bad)?
                                            as u16,
                                    );
                                    fallback = state.fallback;
                                }
                                continue;
                            }
                            b"par" | b"line" | b"row" => 10,
                            b"tab" | b"cell" => 9,
                            b"lquote" => 0x2018,
                            b"rquote" => 0x2019,
                            b"ldblquote" => 0x201c,
                            b"rdblquote" => 0x201d,
                            b"emdash" => 0x2014,
                            b"endash" => 0x2013,
                            b"bullet" => 0x2022,
                            _ => continue,
                        }
                    }
                    _ => continue,
                }
            }
            b => ansi(b),
        };
        if fallback > 0 {
            fallback -= 1
        } else if !state.skip {
            units.push(unit)
        }
    }
    if !stack.is_empty() {
        return Err(bad());
    }
    Ok(String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn rich_text_skips_objects_and_field_instructions() {
        let raw=br"{\rtf1{\fonttbl skip}{\*\data hidden}{\pict\bin4 {}ab}Hello \u945?\par \{Test\} \'80 {\field{\*\fldinst SECRET}{\fldrslt result}}}";
        assert_eq!(
            extract(raw, &Control::default()).unwrap(),
            "Hello α\n{Test} € result"
        );
        for bad in [
            br"{\rtf1\bin2147483647 x}".as_slice(),
            br"{\rtf1\bin-2}",
            br"{\rtf1{\pict}",
            br"{\rtf1\'xq}",
        ] {
            assert!(extract(bad, &Control::default()).is_err())
        }
    }
    #[test]
    fn reads_word97_ansi_and_wide_pieces_without_fields() {
        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        let mut word = vec![0u8; 0x400];
        let a = b"Part \x13SECRET\x14one\x15\r";
        let b = "Two!"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let count = (a.len() + b.len() / 2) as u32;
        for (i, n) in [
            (0, 0xa5ecu16),
            (2, 0xc1),
            (0x20, 14),
            (0x3e, 22),
            (0x98, 93),
        ] {
            word[i..i + 2].copy_from_slice(&n.to_le_bytes());
        }
        word[0x4c..0x50].copy_from_slice(&count.to_le_bytes());
        word[0x1a6..0x1aa].copy_from_slice(&33u32.to_le_bytes());
        word.extend(a);
        word.extend(&b);
        file.create_stream("WordDocument")
            .unwrap()
            .write_all(&word)
            .unwrap();
        let mut table = vec![2, 28, 0, 0, 0];
        for cp in [0, a.len() as u32, count] {
            table.extend(cp.to_le_bytes());
        }
        for fc in [0x4000_0800, 0x400 + a.len() as u32] {
            table.extend([0; 2]);
            table.extend(fc.to_le_bytes());
            table.extend([0; 2]);
        }
        file.create_stream("0Table")
            .unwrap()
            .write_all(&table)
            .unwrap();
        let data = file.into_inner().into_inner();
        assert_eq!(
            extract(&data, &Control::default()).unwrap(),
            "Part one\nTwo!"
        );
        assert!(pieces(&[], &table[5..], count as usize, &Control::default()).is_err());
    }
}
