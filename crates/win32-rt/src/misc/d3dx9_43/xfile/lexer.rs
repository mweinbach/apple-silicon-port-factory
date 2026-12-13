// SPDX-License-Identifier: LGPL-2.1-or-later
// XOF token numbers and file header adapted from Wine 12.0-rc2
// dlls/d3dxof/parsing.c. Copyright 2008 Christian Costa.
// See LICENSE-LGPL-2.1.
//! Text and binary token streams. Binary numeric lists are consumed
//! incrementally. Their declared length never controls an allocation.

use super::{
    guid, Guid, Hr, BAD_FILE_TYPE, BAD_FLOAT_SIZE, BAD_VERSION, E_OUTOFMEMORY, MAX_BYTES, MAX_NAME,
    PARSE_ERROR,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Token<'a> {
    Word(&'a [u8]),
    String(&'a [u8]),
    Guid(Guid),
    Integer(i64),
    Float(f64),
    Punct(u8),
    Eof,
}

pub(super) struct Tokens<'a> {
    rest: &'a [u8],
    next: Option<Token<'a>>,
    binary: bool,
    double: bool,
    list_len: usize,
    float_list: bool,
}

fn identifier(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name
            .iter()
            .all(|&c| c >= 0x80 || c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'$'))
}

// Header and chunk framing follow Wine's d3dxof parse_header. Each
// compressed frame is a complete MSZIP block (MS-MCI section 2). Its
// history extends across frames but never includes the XOF header.
fn decompress(bytes: &[u8]) -> Hr<Vec<u8>> {
    use crate::misc::cabinet::{mszip_decompress_block_exact, CB_MAX_CHUNK, FDIERROR_ALLOC_FAIL};
    const MAX_CHUNKS: usize = MAX_BYTES / CB_MAX_CHUNK * 2;

    let (size, mut frames) = bytes.split_at_checked(4).ok_or(BAD_FILE_TYPE)?;
    let total = u32::from_le_bytes(size.try_into().map_err(|_| BAD_FILE_TYPE)?) as usize;
    if !(16..=MAX_BYTES).contains(&total) {
        return Err(BAD_FILE_TYPE);
    }
    let mut out = Vec::new();
    let mut remaining = total - 16;
    let mut count = 0;
    while !frames.is_empty() {
        let (sizes, data) = frames.split_at_checked(4).ok_or(BAD_FILE_TYPE)?;
        let raw = u16::from_le_bytes([sizes[0], sizes[1]]) as usize;
        let packed = u16::from_le_bytes([sizes[2], sizes[3]]) as usize;
        count += 1;
        if count > MAX_CHUNKS
            || raw > CB_MAX_CHUNK
            || raw > remaining
            || !(4..=CB_MAX_CHUNK + 12).contains(&packed)
        {
            return Err(BAD_FILE_TYPE);
        }
        let (payload, next) = data.split_at_checked(packed).ok_or(BAD_FILE_TYPE)?;
        let block = mszip_decompress_block_exact(payload, raw, &out).map_err(|code| {
            if code == FDIERROR_ALLOC_FAIL {
                E_OUTOFMEMORY
            } else {
                BAD_FILE_TYPE
            }
        })?;
        out.try_reserve(raw).map_err(|_| E_OUTOFMEMORY)?;
        out.extend_from_slice(&block);
        frames = next;
        remaining -= raw;
    }
    if remaining != 0 {
        return Err(BAD_FILE_TYPE);
    }
    Ok(out)
}

pub(super) struct Input<'a> {
    body: std::borrow::Cow<'a, [u8]>,
    binary: bool,
    double: bool,
}

impl<'a> Input<'a> {
    pub(super) fn open(bytes: &'a [u8]) -> Hr<Self> {
        use std::borrow::Cow;
        if bytes.len() > MAX_BYTES {
            return Err(super::BAD_VALUE);
        }
        let header = bytes.get(..16).ok_or(BAD_FILE_TYPE)?;
        if &header[..4] != b"xof " {
            return Err(BAD_FILE_TYPE);
        }
        if !matches!(&header[4..8], b"0302" | b"0303") {
            return Err(BAD_VERSION);
        }
        let (binary, compressed) = match &header[8..12] {
            b"txt " => (false, false),
            b"bin " => (true, false),
            b"tzip" => (false, true),
            b"bzip" => (true, true),
            _ => return Err(BAD_FILE_TYPE),
        };
        let double = match &header[12..] {
            b"0032" => false,
            b"0064" => true,
            _ => return Err(BAD_FLOAT_SIZE),
        };
        let body = if compressed {
            let mut bytes = decompress(&bytes[16..])?;
            // An empty binary document may contain an MSZIP frame
            // encoding just LF (the empty_bzip_file fixture).
            if binary && bytes == b"\n" {
                bytes.clear();
            }
            Cow::Owned(bytes)
        } else {
            Cow::Borrowed(&bytes[16..])
        };
        Ok(Self {
            body,
            binary,
            double,
        })
    }

    pub(super) fn step_limit(&self) -> usize {
        (self.body.len() * 8).clamp(4096, MAX_BYTES)
    }

    pub(super) fn tokens(&self) -> Tokens<'_> {
        Tokens {
            rest: &self.body,
            next: None,
            binary: self.binary,
            double: self.double,
            list_len: 0,
            float_list: false,
        }
    }
}

impl<'a> Tokens<'a> {
    pub(super) fn is_binary(&self) -> bool {
        self.binary
    }

    pub(super) fn peek(&mut self) -> Hr<Token<'a>> {
        if self.next.is_none() {
            self.next = Some(self.read()?);
        }
        self.next.ok_or(PARSE_ERROR)
    }

    pub(super) fn take(&mut self) -> Hr<Token<'a>> {
        match self.next.take() {
            Some(t) => Ok(t),
            None => self.read(),
        }
    }

    pub(super) fn word(&mut self) -> Hr<&'a [u8]> {
        match self.take()? {
            Token::Word(name) => Ok(name),
            _ => Err(PARSE_ERROR),
        }
    }

    pub(super) fn eat(&mut self, c: u8) -> Hr<bool> {
        if self.peek()? != Token::Punct(c) {
            return Ok(false);
        }
        self.next = None;
        Ok(true)
    }

    pub(super) fn expect(&mut self, c: u8) -> Hr<()> {
        if self.eat(c)? {
            Ok(())
        } else {
            Err(PARSE_ERROR)
        }
    }

    pub(super) fn separator(&mut self, string: bool) -> Hr<()> {
        // Binary number lists encode successive values without separators.
        // Text and binary strings use one or more semicolons or a comma.
        let mut seen = false;
        while self.eat(b';')? {
            seen = true;
        }
        if self.eat(b',')? || seen || (self.binary && !string) {
            Ok(())
        } else {
            Err(PARSE_ERROR)
        }
    }

    fn bytes(&mut self, len: usize) -> Hr<&'a [u8]> {
        let (head, tail) = self.rest.split_at_checked(len).ok_or(PARSE_ERROR)?;
        self.rest = tail;
        Ok(head)
    }

    fn fixed<const N: usize>(&mut self) -> Hr<[u8; N]> {
        self.bytes(N)?.try_into().map_err(|_| PARSE_ERROR)
    }

    fn dword(&mut self) -> Hr<u32> {
        Ok(u32::from_le_bytes(self.fixed()?))
    }

    fn read(&mut self) -> Hr<Token<'a>> {
        if self.binary {
            self.bin()
        } else {
            self.text()
        }
    }

    fn bin(&mut self) -> Hr<Token<'a>> {
        loop {
            if self.list_len > 0 {
                self.list_len -= 1;
                if !self.float_list {
                    return Ok(Token::Integer(i64::from(self.dword()?)));
                }
                return Ok(Token::Float(if self.double {
                    f64::from_le_bytes(self.fixed()?)
                } else {
                    f64::from(f32::from_le_bytes(self.fixed()?))
                }));
            }
            if self.rest.is_empty() || self.rest == [0] {
                return Ok(Token::Eof);
            }
            let kind = u16::from_le_bytes(self.fixed()?);
            return Ok(match kind {
                1 | 2 => {
                    let len = self.dword()? as usize;
                    let value = self.bytes(len)?;
                    if kind == 1 {
                        if !identifier(value) {
                            return Err(PARSE_ERROR);
                        }
                        Token::Word(value)
                    } else {
                        if value.contains(&0) {
                            return Err(PARSE_ERROR);
                        }
                        Token::String(value)
                    }
                }
                3 => Token::Integer(i64::from(self.dword()?)),
                5 => Token::Guid(Guid::from_bytes(self.fixed()?)),
                6 | 7 => {
                    self.list_len = self.dword()? as usize;
                    self.float_list = kind == 7;
                    let width = if self.float_list && self.double { 8 } else { 4 };
                    if self.list_len > self.rest.len() / width {
                        return Err(PARSE_ERROR);
                    }
                    continue;
                }
                10 => Token::Punct(b'{'),
                11 => Token::Punct(b'}'),
                14 => Token::Punct(b'['),
                15 => Token::Punct(b']'),
                18 => Token::Punct(b'.'),
                19 | 20 => {
                    // SDK binary string records describe a DWORD terminator.
                    // The older XOF writer emits a WORD token.
                    if self.rest.starts_with(&[0, 0]) {
                        self.rest = &self.rest[2..];
                    }
                    Token::Punct(if kind == 19 { b',' } else { b';' })
                }
                31 => Token::Word(b"template"),
                40 => Token::Word(b"WORD"),
                41 => Token::Word(b"DWORD"),
                42 => Token::Word(b"FLOAT"),
                43 => Token::Word(b"DOUBLE"),
                44 => Token::Word(b"CHAR"),
                45 => Token::Word(b"UCHAR"),
                46 => Token::Word(b"SWORD"),
                47 => Token::Word(b"SDWORD"),
                49 => Token::Word(b"STRING"),
                52 => Token::Word(b"array"),
                _ => return Err(PARSE_ERROR),
            });
        }
    }

    fn text(&mut self) -> Hr<Token<'a>> {
        loop {
            self.rest = self.rest.trim_ascii_start();
            if self.rest.starts_with(b"//") || self.rest.starts_with(b"#") {
                let end = self
                    .rest
                    .iter()
                    .position(|&c| c == b'\n')
                    .unwrap_or(self.rest.len());
                self.rest = &self.rest[end..];
                continue;
            }
            break;
        }
        let Some(&first) = self.rest.first() else {
            return Ok(Token::Eof);
        };
        match first {
            0 if self.rest.iter().all(|&c| c == 0 || c.is_ascii_whitespace()) => Ok(Token::Eof),
            b'{' | b'}' | b',' | b';' | b'[' | b']' => {
                self.rest = &self.rest[1..];
                Ok(Token::Punct(first))
            }
            b'.' if !self.rest.get(1).is_some_and(u8::is_ascii_digit) => {
                self.rest = &self.rest[1..];
                Ok(Token::Punct(first))
            }
            b'<' => {
                let raw = self.bytes(38)?;
                let body = &raw[1..37];
                // guid() is also used for trusted compile-time literals and
                // panics on malformed input. Validate every byte before use.
                if raw[37] != b'>'
                    || !body.iter().enumerate().all(|(i, &c)| {
                        if matches!(i, 8 | 13 | 18 | 23) {
                            c == b'-'
                        } else {
                            c.is_ascii_hexdigit()
                        }
                    })
                {
                    return Err(PARSE_ERROR);
                }
                Ok(Token::Guid(guid(
                    std::str::from_utf8(body).map_err(|_| PARSE_ERROR)?,
                )))
            }
            b'"' => {
                let rest = &self.rest[1..];
                let end = rest
                    .iter()
                    .position(|&c| c == b'"' || c == 0)
                    .ok_or(PARSE_ERROR)?;
                if rest[end] != b'"' {
                    return Err(PARSE_ERROR);
                }
                self.rest = &rest[end + 1..];
                Ok(Token::String(&rest[..end]))
            }
            _ => {
                let n = self
                    .rest
                    .iter()
                    .position(|&c| c.is_ascii_whitespace() || b"{}[];,<>\"/#\0".contains(&c))
                    .unwrap_or(self.rest.len());
                if n == 0 || n > MAX_NAME {
                    return Err(PARSE_ERROR);
                }
                let value = self.bytes(n)?;
                if first.is_ascii_digit() || matches!(first, b'+' | b'-' | b'.') {
                    let text = std::str::from_utf8(value).map_err(|_| PARSE_ERROR)?;
                    if let Ok(i) = text.parse::<i64>() {
                        return Ok(Token::Integer(i));
                    }
                    if let Ok(f) = text.parse::<f64>() {
                        return Ok(Token::Float(f));
                    }
                }
                if !identifier(value) {
                    return Err(PARSE_ERROR);
                }
                Ok(Token::Word(value))
            }
        }
    }
}
