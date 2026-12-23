//! Build the offline mnemonic index from the dispatch matches that actually lead to
//! report_unimplemented. The op-family catalog describes target coverage and includes
//! mnemonics with no handler. Comments, tests and nested arithmetic matches are not handlers.

use std::collections::BTreeSet;
use std::{env, fs, path::PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ident,
    Punct,
    Lit,
}

#[derive(Clone, Copy)]
struct Tok {
    start: usize,
    end: usize,
    kind: Kind,
}

impl Tok {
    fn as_str(self, src: &str) -> &str {
        &src[self.start..self.end]
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn skip_quoted(b: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start;
    while i < b.len() {
        if b[i] == b'\\' {
            i = (i + 2).min(b.len());
        } else if b[i] == quote {
            return i + 1;
        } else {
            i += 1;
        }
    }
    panic!("unterminated quoted literal in emulator dispatcher");
}

fn try_raw_string(b: &[u8], i: usize) -> Option<usize> {
    let after_r = if b[i] == b'r' {
        i + 1
    } else if matches!(b[i], b'b' | b'c') && b.get(i + 1) == Some(&b'r') {
        i + 2
    } else {
        return None;
    };
    let mut j = after_r;
    while b.get(j) == Some(&b'#') {
        j += 1;
    }
    let hashes = j - after_r;
    if b.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    while j < b.len() {
        if b[j] == b'"' && b[j + 1..].len() >= hashes && b[j + 1..j + 1 + hashes].iter().all(|&c| c == b'#') {
            return Some(j + 1 + hashes);
        }
        j += 1;
    }
    panic!("unterminated raw string literal in emulator dispatcher");
}

fn lex(src: &str) -> Vec<Tok> {
    let b = src.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i < b.len() && depth > 0 {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            assert_eq!(depth, 0, "unterminated block comment in emulator dispatcher");
            continue;
        }
        if let Some(end) = try_raw_string(b, i) {
            toks.push(Tok { start: i, end, kind: Kind::Lit });
            i = end;
            continue;
        }
        if b[i] == b'"' || (matches!(b[i], b'b' | b'c') && b.get(i + 1) == Some(&b'"')) {
            let quote_pos = if b[i] == b'"' { i } else { i + 1 };
            let end = skip_quoted(b, quote_pos + 1, b'"');
            toks.push(Tok { start: i, end, kind: Kind::Lit });
            i = end;
            continue;
        }
        if b[i] == b'b' && b.get(i + 1) == Some(&b'\'') {
            let end = skip_quoted(b, i + 2, b'\'');
            toks.push(Tok { start: i, end, kind: Kind::Lit });
            i = end;
            continue;
        }
        if b[i] == b'\'' {
            if b.get(i + 1) == Some(&b'\\') {
                let end = skip_quoted(b, i + 1, b'\'');
                toks.push(Tok { start: i, end, kind: Kind::Lit });
                i = end;
                continue;
            }
            if let Some(ch) = src[i + 1..].chars().next() {
                let after = i + 1 + ch.len_utf8();
                if b.get(after) == Some(&b'\'') {
                    toks.push(Tok { start: i, end: after + 1, kind: Kind::Lit });
                    i = after + 1;
                    continue;
                }
            }
            toks.push(Tok { start: i, end: i + 1, kind: Kind::Punct });
            i += 1;
            continue;
        }
        if b[i] == b'r'
            && b.get(i + 1) == Some(&b'#')
            && b.get(i + 2).copied().is_some_and(is_ident_start)
        {
            let start = i;
            i += 3;
            while i < b.len() && is_ident_cont(b[i]) {
                i += 1;
            }
            toks.push(Tok { start, end: i, kind: Kind::Ident });
            continue;
        }
        if is_ident_start(b[i]) {
            let start = i;
            i += 1;
            while i < b.len() && is_ident_cont(b[i]) {
                i += 1;
            }
            toks.push(Tok { start, end: i, kind: Kind::Ident });
            continue;
        }
        if b[i].is_ascii_digit() {
            let start = i;
            i += 1;
            while i < b.len() && is_ident_cont(b[i]) {
                i += 1;
            }
            toks.push(Tok { start, end: i, kind: Kind::Lit });
            continue;
        }
        if i + 2 <= b.len() {
            let two = &b[i..i + 2];
            if matches!(
                two,
                b"::" | b"=>" | b"->" | b".." | b"==" | b"!=" | b"<=" | b">=" | b"&&" | b"||"
                    | b"<<" | b">>" | b"+=" | b"-=" | b"*=" | b"/=" | b"%=" | b"&=" | b"|=" | b"^="
            ) {
                toks.push(Tok { start: i, end: i + 2, kind: Kind::Punct });
                i += 2;
                continue;
            }
        }
        let ch_len = src[i..].chars().next().unwrap().len_utf8();
        let kind = if b[i].is_ascii() { Kind::Punct } else { Kind::Ident };
        toks.push(Tok { start: i, end: i + ch_len, kind });
        i += ch_len;
    }
    toks
}

fn is_open_delim(s: &str) -> bool {
    matches!(s, "{" | "(" | "[")
}

fn match_delim(toks: &[Tok], src: &str, open: usize) -> usize {
    let want = match toks[open].as_str(src) {
        "{" => "}",
        "(" => ")",
        "[" => "]",
        other => panic!("expected opening delimiter, found {other:?}"),
    };
    let mut stack = vec![want];
    let mut i = open + 1;
    while i < toks.len() {
        let s = toks[i].as_str(src);
        match s {
            "{" => stack.push("}"),
            "(" => stack.push(")"),
            "[" => stack.push("]"),
            "}" | ")" | "]" => {
                let top = stack.pop().expect("unmatched closing delimiter");
                assert_eq!(s, top, "mismatched delimiter: expected {top}, found {s}");
                if stack.is_empty() {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unclosed delimiter in emulator dispatcher");
}

fn advance_to_brace(toks: &[Tok], src: &str, mut i: usize) -> usize {
    while i < toks.len() {
        let s = toks[i].as_str(src);
        if s == "{" {
            return i;
        }
        if s == "(" || s == "[" {
            i = match_delim(toks, src, i) + 1;
        } else {
            i += 1;
        }
    }
    panic!("expected '{{' in emulator dispatcher");
}

fn scan_fn_items<'a>(toks: &'a [Tok], src: &str, name: &str, allow_impl: bool) -> Option<&'a [Tok]> {
    let mut i = 0;
    while i < toks.len() {
        let s = toks[i].as_str(src);
        if s == "fn" {
            let ident = toks.get(i + 1).filter(|t| t.kind == Kind::Ident);
            let is_item = ident.is_some()
                && toks
                    .get(i + 2)
                    .is_some_and(|t| matches!(t.as_str(src), "(" | "<"));
            if is_item {
                let matches_name = ident.unwrap().as_str(src) == name;
                let mut j = i + 2;
                while j < toks.len() {
                    let tj = toks[j].as_str(src);
                    if tj == ";" {
                        i = j + 1;
                        break;
                    }
                    if tj == "{" {
                        let close = match_delim(toks, src, j);
                        if matches_name {
                            return Some(&toks[j + 1..close]);
                        }
                        i = close + 1;
                        break;
                    }
                    if tj == "(" || tj == "[" {
                        j = match_delim(toks, src, j) + 1;
                    } else {
                        j += 1;
                    }
                }
                continue;
            }
        } else if allow_impl && s == "impl" {
            let open = advance_to_brace(toks, src, i + 1);
            let close = match_delim(toks, src, open);
            if let Some(body) = scan_fn_items(&toks[open + 1..close], src, name, false) {
                return Some(body);
            }
            i = close + 1;
            continue;
        } else if is_open_delim(s) {
            i = match_delim(toks, src, i) + 1;
            continue;
        }
        i += 1;
    }
    None
}

fn handler<'a>(toks: &'a [Tok], src: &str, name: &str) -> &'a [Tok] {
    scan_fn_items(toks, src, name, true)
        .unwrap_or_else(|| panic!("readiness could not find runtime dispatcher {name}"))
}

#[derive(Default)]
struct Dispatch {
    matches: usize,
    mnemonics: BTreeSet<String>,
    guarded: Vec<String>,
}

impl Dispatch {
    fn record_pattern(&mut self, pat: &[Tok], src: &str) {
        assert!(!pat.is_empty(), "empty interpreter dispatch pattern; update readiness");
        let start = usize::from(pat[0].as_str(src) == "|");
        let mut i = start;
        while i < pat.len() {
            let case_start = i;
            while i < pat.len() && pat[i].as_str(src) != "|" {
                i += 1;
            }
            let case = &pat[case_start..i];
            match case {
                [prefix, sep, ident]
                    if prefix.kind == Kind::Ident
                        && prefix.as_str(src) == "Mnemonic"
                        && sep.as_str(src) == "::"
                        && ident.kind == Kind::Ident =>
                {
                    self.mnemonics.insert(ident.as_str(src).to_string());
                }
                // The MMX dispatcher brings the Mnemonic variants into scope.
                [ident] if ident.kind == Kind::Ident && ident.as_str(src) != "_" => {
                    self.mnemonics.insert(ident.as_str(src).to_string());
                }
                _ => panic!("unexpected interpreter dispatch pattern; update readiness"),
            }
            if i < pat.len() {
                i += 1; // skip '|'
                assert!(i < pat.len(), "trailing '|' in interpreter dispatch pattern");
            }
        }
    }

    fn scan_match_mn(&mut self, toks: &[Tok], src: &str) {
        let mut i = 0;
        while i < toks.len() {
            let prev_is_member = i > 0 && matches!(toks[i - 1].as_str(src), "." | "::");
            if !prev_is_member
                && toks[i].as_str(src) == "match"
                && toks.get(i + 1).is_some_and(|t| t.kind == Kind::Ident && t.as_str(src) == "mn")
                && toks.get(i + 2).is_some_and(|t| t.as_str(src) == "{")
            {
                let close = match_delim(toks, src, i + 2);
                self.matches += 1;
                self.parse_arms(&toks[i + 3..close], src);
                i = close + 1;
                continue;
            }
            i += 1;
        }
    }

    fn parse_arms(&mut self, toks: &[Tok], src: &str) {
        let mut i = 0;
        while i < toks.len() {
            while i < toks.len()
                && toks[i].as_str(src) == "#"
                && toks.get(i + 1).is_some_and(|t| t.as_str(src) == "[")
            {
                i = match_delim(toks, src, i + 1) + 1;
            }
            if i >= toks.len() {
                break;
            }
            let pat_start = i;
            while i < toks.len() {
                let s = toks[i].as_str(src);
                if s == "=>" || s == "if" {
                    break;
                }
                if is_open_delim(s) {
                    i = match_delim(toks, src, i) + 1;
                } else {
                    i += 1;
                }
            }
            let pat = &toks[pat_start..i];
            let guard = if toks.get(i).is_some_and(|t| t.as_str(src) == "if") {
                i += 1;
                let gs = i;
                while i < toks.len() && toks[i].as_str(src) != "=>" {
                    if is_open_delim(toks[i].as_str(src)) {
                        i = match_delim(toks, src, i) + 1;
                    } else {
                        i += 1;
                    }
                }
                assert!(i > gs, "empty match guard in interpreter dispatcher");
                Some(&toks[gs..i])
            } else {
                None
            };
            assert!(
                toks.get(i).is_some_and(|t| t.as_str(src) == "=>"),
                "expected '=>' in interpreter dispatch match arm"
            );
            i += 1;
            let body_start = i;
            let body_end = consume_arm_body(toks, src, i);
            i = body_end;
            if toks.get(i).is_some_and(|t| t.as_str(src) == ",") {
                i += 1;
            }
            if pat.len() == 1 && pat[0].as_str(src) == "_" {
                // MMX dispatches its remaining packed-integer ops here.
                self.scan_match_mn(&toks[body_start..body_end], src);
            } else if let Some(guard_toks) = guard {
                assert!(!pat.is_empty(), "empty guarded interpreter dispatch pattern");
                let pat_src = src[pat[0].start..pat.last().unwrap().end].trim();
                let guard_src = src[guard_toks[0].start..guard_toks.last().unwrap().end].trim();
                self.guarded.push(format!("{pat_src} if {guard_src} => true,"));
            } else {
                self.record_pattern(pat, src);
            }
        }
    }
}

fn consume_block_expr(toks: &[Tok], src: &str, i: usize) -> Option<usize> {
    let s = toks.get(i)?.as_str(src);
    match s {
        "{" => Some(match_delim(toks, src, i) + 1),
        "unsafe" | "loop" if toks.get(i + 1).is_some_and(|t| t.as_str(src) == "{") => {
            Some(match_delim(toks, src, i + 1) + 1)
        }
        "match" | "while" | "for" => {
            let open = advance_to_brace(toks, src, i + 1);
            Some(match_delim(toks, src, open) + 1)
        }
        "if" => {
            let open = advance_to_brace(toks, src, i + 1);
            let mut j = match_delim(toks, src, open) + 1;
            while toks.get(j).is_some_and(|t| t.as_str(src) == "else") {
                j += 1;
                if toks.get(j).is_some_and(|t| t.as_str(src) == "if") {
                    let b = advance_to_brace(toks, src, j + 1);
                    j = match_delim(toks, src, b) + 1;
                } else if toks.get(j).is_some_and(|t| t.as_str(src) == "{") {
                    j = match_delim(toks, src, j) + 1;
                } else {
                    break;
                }
            }
            Some(j)
        }
        _ => None,
    }
}

fn consume_arm_body(toks: &[Tok], src: &str, start: usize) -> usize {
    if let Some(end) = consume_block_expr(toks, src, start) {
        let continues = toks.get(end).is_some_and(|t| {
            matches!(
                t.as_str(src),
                "." | "?" | "as" | ";" | "+" | "-" | "*" | "/" | "%" | "&" | "^" | "==" | "!="
                    | "<" | ">" | "<=" | ">=" | "&&" | "||" | "<<" | ">>" | "=" | "+=" | "-="
                    | "*=" | "/=" | "%=" | "&=" | "|=" | "^="
            )
        });
        if !continues {
            return end;
        }
    }
    let mut i = start;
    while i < toks.len() {
        let s = toks[i].as_str(src);
        if s == "," {
            return i;
        }
        if is_open_delim(s) {
            i = match_delim(toks, src, i) + 1;
        } else {
            i += 1;
        }
    }
    i
}

#[path = "src/zlib.rs"]
mod zlib;

fn main() {
    let catalog = "../../db/win32_apis.tsv";
    println!("cargo:rerun-if-changed=src/zlib.rs");
    println!("cargo:rerun-if-changed={catalog}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("win32.z");
    let raw = fs::read(catalog).unwrap();
    fs::write(out, zlib::compress_zlib(&raw).unwrap()).unwrap();

    let mut names = BTreeSet::new();
    let mut predicates = String::new();
    for (file, name) in [
        ("interp", "emu_run_region"),
        ("generic_ops", "exec_generic_inner"),
        ("simd_mov", "exec_simd_mov_int"),
        ("simd_fp", "exec_simd_fp_ext"),
        ("regfile_ext", "exec_x87_ins"),
        ("mmx", "execute"),
    ] {
        let path = format!("../x86-runtime/src/emu/{file}.rs");
        println!("cargo:rerun-if-changed={path}");
        let src = fs::read_to_string(&path).expect(&path);
        let toks = lex(&src);
        let mut dispatch = Dispatch::default();
        dispatch.scan_match_mn(handler(&toks, &src, name), &src);
        if file == "mmx" {
            assert_eq!(dispatch.matches, 2, "expected both MMX dispatch tables");
            let guarded = dispatch.guarded.join("\n");
            let cases = dispatch
                .mnemonics
                .into_iter()
                .collect::<Vec<_>>()
                .join(" | ");
            predicates.push_str(&format!(
                "fn has_mmx_handler(ins: &iced_x86::Instruction) -> bool {{
                    use Mnemonic::*;
                    let dest = ins.op0_register();
                    match ins.mnemonic() {{ {guarded} {cases} => true, _ => false }}
                }}\n"
            ));
        } else {
            assert_eq!(
                dispatch.matches, 1,
                "expected a mnemonic dispatch in {name}"
            );
            assert!(
                dispatch.guarded.is_empty(),
                "guarded dispatch in {name} requires a form check"
            );
            names.extend(dispatch.mnemonics);
        }
    }
    let cases = names
        .into_iter()
        .map(|n| format!("Mnemonic::{n}"))
        .collect::<Vec<_>>()
        .join(" | ");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("generic_handlers.rs");
    predicates.push_str(&format!(
        "fn has_handler(mn: Mnemonic) -> bool {{ matches!(mn, {cases}) }}"
    ));
    fs::write(out, predicates).unwrap();
}
