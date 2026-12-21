//! HLSL lexer with `#line` filename/line tracking and `#pragma` skipping.

use super::{HlslError, Span};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum TokKind {
    Ident(String),
    Int(i64),
    Uint(u64),
    Float(f64),
    Str(String),
    Bool(bool),
    // Punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Dot,
    Colon,
    Question,
    // Operators
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Bang,
    Eq,
    Lt,
    Gt,
    PlusPlus,
    MinusMinus,
    AndAnd,
    OrOr,
    EqEq,
    BangEq,
    LtEq,
    GtEq,
    Shl,
    Shr,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,
    ShlEq,
    ShrEq,
    Eof,
}

#[derive(Clone, Debug)]
pub(super) struct Token {
    pub kind: TokKind,
    pub span: Span,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn parse_line_directive(rest: &str, file: &mut String, line: &mut u32) {
    let rest = rest.trim();
    let mut parts = rest.splitn(2, |c: char| c.is_ascii_whitespace());
    if let Some(num_str) = parts.next() {
        if let Ok(n) = num_str.parse::<u32>() {
            *line = n;
        }
    }
    if let Some(tail) = parts.next() {
        let tail = tail.trim();
        if let Some(inner) = tail.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            let mut out = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(n) = chars.next() {
                        match n {
                            '\\' => out.push('\\'),
                            '"' => out.push('"'),
                            other => {
                                out.push('\\');
                                out.push(other);
                            }
                        }
                    }
                } else {
                    out.push(c);
                }
            }
            *file = out;
        }
    }
}

pub(super) fn tokenize(src: &str, initial_file: &str) -> Result<Vec<Token>, HlslError> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut file = initial_file.to_owned();
    let mut line = 1u32;
    let mut col = 1u32;
    let mut line_start = true;
    let mut out = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            i += 1;
            line += 1;
            col = 1;
            line_start = true;
            continue;
        }
        if b == b'\r' {
            i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
            line += 1;
            col = 1;
            line_start = true;
            continue;
        }
        if b == b' ' || b == b'\t' || b == 0x0b || b == 0x0c {
            i += 1;
            col += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
                col += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            col += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            col += 2;
            continue;
        }
        if b == b'#' && line_start {
            let start = i + 1;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            let dir = src[start..i].trim();
            if let Some(rest) = dir.strip_prefix("line") {
                if rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_whitespace()) {
                    parse_line_directive(rest, &mut file, &mut line);
                    // Subtract 1 because the trailing newline will increment `line`.
                    line = line.saturating_sub(1);
                }
            } else if dir.starts_with("pragma") || dir.is_empty() {
                // Skip compiler pragmas after preprocessing.
            } else {
                let span = Span { file: file.clone(), line, col };
                return Err(HlslError::unsupported(&span, format!("directive '#{dir}'")));
            }
            col = 1;
            continue;
        }
        line_start = false;
        let span = Span { file: file.clone(), line, col };

        if b == b'"' {
            i += 1;
            col += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < bytes.len() {
                let c = bytes[i];
                if c == b'\n' || c == b'\r' {
                    break;
                }
                i += 1;
                col += 1;
                if c == b'"' {
                    closed = true;
                    break;
                }
                if c == b'\\' && i < bytes.len() {
                    let esc = bytes[i];
                    i += 1;
                    col += 1;
                    s.push(match esc {
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'\\' => '\\',
                        b'"' => '"',
                        other => other as char,
                    });
                } else {
                    s.push(c as char);
                }
            }
            if !closed {
                return Err(HlslError::diag(&span, "unterminated string literal"));
            }
            out.push(Token { kind: TokKind::Str(s), span });
            continue;
        }

        if is_ident_start(b) {
            let start = i;
            while i < bytes.len() && is_ident_cont(bytes[i]) {
                i += 1;
                col += 1;
            }
            let ident = &src[start..i];
            let kind = match ident {
                "true" => TokKind::Bool(true),
                "false" => TokKind::Bool(false),
                _ => TokKind::Ident(ident.to_owned()),
            };
            out.push(Token { kind, span });
            continue;
        }

        if b.is_ascii_digit() || (b == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            if b == b'0' && matches!(bytes.get(i + 1), Some(b'x' | b'X')) {
                i += 2;
                col += 2;
                let hex_start = i;
                while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                    col += 1;
                }
                if i == hex_start {
                    return Err(HlslError::diag(&span, "invalid hexadecimal literal"));
                }
                let mut unsigned = false;
                while i < bytes.len() && matches!(bytes[i], b'u' | b'U' | b'l' | b'L') {
                    if matches!(bytes[i], b'u' | b'U') {
                        unsigned = true;
                    }
                    i += 1;
                    col += 1;
                }
                let raw = u64::from_str_radix(&src[hex_start..hex_start + (i - hex_start).min(src[hex_start..].bytes().take_while(u8::is_ascii_hexdigit).count())], 16)
                    .map_err(|_| HlslError::diag(&span, "hexadecimal literal overflow"))?;
                let kind = if unsigned || raw > i32::MAX as u64 {
                    TokKind::Uint(raw)
                } else {
                    TokKind::Int(raw as i64)
                };
                out.push(Token { kind, span });
                continue;
            }
            let mut is_float = false;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
                col += 1;
            }
            if bytes.get(i) == Some(&b'.') {
                is_float = true;
                i += 1;
                col += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                    col += 1;
                }
            }
            if matches!(bytes.get(i), Some(b'e' | b'E')) {
                is_float = true;
                i += 1;
                col += 1;
                if matches!(bytes.get(i), Some(b'+' | b'-')) {
                    i += 1;
                    col += 1;
                }
                let exp_start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                    col += 1;
                }
                if i == exp_start {
                    return Err(HlslError::diag(&span, "invalid floating-point exponent"));
                }
            }
            let num_end = i;
            let mut unsigned = false;
            while i < bytes.len() && matches!(bytes[i], b'f' | b'F' | b'h' | b'H' | b'l' | b'L' | b'u' | b'U') {
                match bytes[i] {
                    b'f' | b'F' | b'h' | b'H' => is_float = true,
                    b'u' | b'U' => unsigned = true,
                    _ => {}
                }
                i += 1;
                col += 1;
            }
            let text = &src[start..num_end];
            let kind = if is_float {
                let v = text
                    .parse::<f64>()
                    .map_err(|_| HlslError::diag(&span, format!("invalid float literal '{text}'")))?;
                TokKind::Float(v)
            } else if text.starts_with('0') && text.len() > 1 {
                let v = u64::from_str_radix(&text[1..], 8)
                    .map_err(|_| HlslError::diag(&span, format!("invalid octal literal '{text}'")))?;
                if unsigned || v > i32::MAX as u64 {
                    TokKind::Uint(v)
                } else {
                    TokKind::Int(v as i64)
                }
            } else {
                let v = text
                    .parse::<u64>()
                    .map_err(|_| HlslError::diag(&span, format!("invalid integer literal '{text}'")))?;
                if unsigned || v > i32::MAX as u64 {
                    TokKind::Uint(v)
                } else {
                    TokKind::Int(v as i64)
                }
            };
            out.push(Token { kind, span });
            continue;
        }

        let b1 = bytes.get(i + 1).copied();
        let b2 = bytes.get(i + 2).copied();
        let (kind, len) = match (b, b1, b2) {
            (b'<', Some(b'<'), Some(b'=')) => (TokKind::ShlEq, 3),
            (b'>', Some(b'>'), Some(b'=')) => (TokKind::ShrEq, 3),
            (b'+', Some(b'+'), _) => (TokKind::PlusPlus, 2),
            (b'-', Some(b'-'), _) => (TokKind::MinusMinus, 2),
            (b'&', Some(b'&'), _) => (TokKind::AndAnd, 2),
            (b'|', Some(b'|'), _) => (TokKind::OrOr, 2),
            (b'=', Some(b'='), _) => (TokKind::EqEq, 2),
            (b'!', Some(b'='), _) => (TokKind::BangEq, 2),
            (b'<', Some(b'='), _) => (TokKind::LtEq, 2),
            (b'>', Some(b'='), _) => (TokKind::GtEq, 2),
            (b'<', Some(b'<'), _) => (TokKind::Shl, 2),
            (b'>', Some(b'>'), _) => (TokKind::Shr, 2),
            (b'+', Some(b'='), _) => (TokKind::PlusEq, 2),
            (b'-', Some(b'='), _) => (TokKind::MinusEq, 2),
            (b'*', Some(b'='), _) => (TokKind::StarEq, 2),
            (b'/', Some(b'='), _) => (TokKind::SlashEq, 2),
            (b'%', Some(b'='), _) => (TokKind::PercentEq, 2),
            (b'&', Some(b'='), _) => (TokKind::AmpEq, 2),
            (b'|', Some(b'='), _) => (TokKind::PipeEq, 2),
            (b'^', Some(b'='), _) => (TokKind::CaretEq, 2),
            (b'(', _, _) => (TokKind::LParen, 1),
            (b')', _, _) => (TokKind::RParen, 1),
            (b'{', _, _) => (TokKind::LBrace, 1),
            (b'}', _, _) => (TokKind::RBrace, 1),
            (b'[', _, _) => (TokKind::LBracket, 1),
            (b']', _, _) => (TokKind::RBracket, 1),
            (b';', _, _) => (TokKind::Semi, 1),
            (b',', _, _) => (TokKind::Comma, 1),
            (b'.', _, _) => (TokKind::Dot, 1),
            (b':', _, _) => (TokKind::Colon, 1),
            (b'?', _, _) => (TokKind::Question, 1),
            (b'+', _, _) => (TokKind::Plus, 1),
            (b'-', _, _) => (TokKind::Minus, 1),
            (b'*', _, _) => (TokKind::Star, 1),
            (b'/', _, _) => (TokKind::Slash, 1),
            (b'%', _, _) => (TokKind::Percent, 1),
            (b'&', _, _) => (TokKind::Amp, 1),
            (b'|', _, _) => (TokKind::Pipe, 1),
            (b'^', _, _) => (TokKind::Caret, 1),
            (b'~', _, _) => (TokKind::Tilde, 1),
            (b'!', _, _) => (TokKind::Bang, 1),
            (b'=', _, _) => (TokKind::Eq, 1),
            (b'<', _, _) => (TokKind::Lt, 1),
            (b'>', _, _) => (TokKind::Gt, 1),
            _ => {
                return Err(HlslError::diag(
                    &span,
                    format!("unexpected character '{}'", src[i..].chars().next().unwrap()),
                ));
            }
        };
        i += len;
        col += len as u32;
        out.push(Token { kind, span });
    }

    out.push(Token {
        kind: TokKind::Eof,
        span: Span { file, line, col },
    });
    Ok(out)
}
