// ODBC ABI adapted from Wine 12.0-rc2, dlls/odbc32/{odbc32.spec,proxyodbc.c}
// and include/{sqltypes.h,sqlext.h}. Copyright 1999 Xiang Li, Corel Corporation.
// LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md.
//! SQLDescribeParam for a dynamically typed SQLite source.
//!
//! SQLite supplies real marker numbers but no parameter type API. Resolve
//! direct column markers against the live table schema, without executing
//! the application's statement or splicing identifiers into driver SQL.
//! A more complex expression has no reliable description in this driver.

use super::*;

// SQL_NTS is shared by query text, bound parameters and SQLPutData. Walk
// the accessible portion of one page at a time, including the possibility
// of an unaligned UTF-16 unit crossing the page boundary. The upper bound
// excludes the terminator, and the result is always measured in bytes.
pub(super) unsafe fn terminated_bytes(
    text: *const u8,
    wide: bool,
    max_bytes: usize,
) -> Result<Option<usize>, DiagRecord> {
    let unreadable = || DiagRecord::new("HY009", 0, "Inaccessible SQL input");
    let unit = if wide { 2 } else { 1 };
    let mut offset = 0;
    while offset <= max_bytes {
        let at = (text as usize).checked_add(offset).ok_or_else(unreadable)?;
        let count = ((4096 - (at & 4095)) / unit)
            .max(1)
            .min((max_bytes - offset) / unit + 1);
        if crate::kernel32::memory::inaccessible(at, count * unit, false).is_some() {
            return Err(unreadable());
        }
        if let Some(i) = (0..count).find(|&i| {
            if wide {
                (at as *const u16).add(i).read_unaligned() == 0
            } else {
                (at as *const u8).add(i).read() == 0
            }
        }) {
            return Ok(Some(offset + i * unit));
        }
        offset += count * unit;
    }
    Ok(None)
}

// Read only the supplied number of code units. A malformed or oversized
// query must not execute a prefix.
pub(super) unsafe fn statement_text(
    text: *const u8,
    length: i32,
    wide: bool,
) -> Result<String, DiagRecord> {
    use crate::kernel32::memory::inaccessible;
    const MAX_CHARS: usize = 1024 * 1024;
    let invalid_length = || DiagRecord::new("HY090", 0, "Invalid statement length");
    let unreadable = || DiagRecord::new("HY009", 0, "Inaccessible statement text");
    if text.is_null() {
        return Err(unreadable());
    }
    let unit = if wide { 2 } else { 1 };
    let chars = if length == SQL_NTS {
        terminated_bytes(text, wide, MAX_CHARS * unit)?
            .filter(|&n| n != 0)
            .ok_or_else(invalid_length)?
            / unit
    } else {
        let chars = usize::try_from(length)
            .ok()
            .filter(|n| (1..=MAX_CHARS).contains(n))
            .ok_or_else(invalid_length)?;
        if inaccessible(text as usize, chars * unit, false).is_some() {
            return Err(unreadable());
        }
        chars
    };
    let sql = if wide {
        read_sql_str_w(text.cast(), chars as i32)
    } else {
        read_sql_str_a(text, chars as i32)
    };
    Ok(sql)
}

fn unsupported() -> DiagRecord {
    DiagRecord::new("HYC00", 0, "Cannot determine the parameter's target column")
}

fn invalid_index() -> DiagRecord {
    DiagRecord::new("07009", 0, "Invalid parameter marker")
}

// Certain SQLite PRAGMAs take effect when a statement is *compiled*. A
// metadata query must never apply those changes. Skip the leading comments
// and empty statements that SQLite accepts before the first keyword.
pub(super) fn keyword(mut sql: &str) -> &str {
    loop {
        sql = sql
            .trim_start_matches(|c: char| c.is_ascii_whitespace() || matches!(c, ';' | '\u{feff}'));
        if let Some(line) = sql.strip_prefix("--") {
            sql = line.split_once('\n').map_or("", |(_, rest)| rest);
        } else if let Some(comment) = sql.strip_prefix("/*") {
            sql = comment.split_once("*/").map_or("", |(_, rest)| rest);
        } else {
            return sql
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or("");
        }
    }
}

pub(super) unsafe fn metadata_statement(
    db: *mut c_void,
    sql: &str,
) -> Result<LocalStatement, DiagRecord> {
    let first = keyword(sql);
    if first.eq_ignore_ascii_case("PRAGMA") || first.eq_ignore_ascii_case("EXPLAIN") {
        return Err(unsupported());
    }
    prepare_local(db, sql)
}

pub(super) unsafe fn count_markers(db: *mut c_void, sql: &str) -> Result<i32, DiagRecord> {
    let native = metadata_statement(db, sql)?;
    Ok(winsqlite3::sqlite3_bind_parameter_count(native.0))
}

#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    slot: i32,
}

impl Token<'_> {
    fn is(self, word: &str) -> bool {
        self.text.eq_ignore_ascii_case(word)
    }

    fn name(self) -> Option<String> {
        match self.text.as_bytes().first()? {
            b'[' => Some(self.text[1..self.text.len() - 1].to_owned()),
            b'"' => Some(self.text[1..self.text.len() - 1].replace("\"\"", "\"")),
            b'`' => Some(self.text[1..self.text.len() - 1].replace("``", "`")),
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | 0x80..=0xff => Some(self.text.to_owned()),
            _ => None,
        }
    }
}

fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$' | 0x80..=0xff)
}

// Only tokenize the first statement SQLite prepared. Quoted strings, quoted
// identifiers and comments are opaque. Cross-check named slots with SQLite,
// including aliases such as "?1" and repeated occurrences of ":name".
unsafe fn tokens<'a>(
    sql: &'a str,
    native: *mut c_void,
    count: i32,
) -> Result<Vec<Token<'a>>, DiagRecord> {
    let bytes = sql.as_bytes();
    let mut at = 0;
    let mut max_slot = 0i32;
    let mut out = Vec::new();
    while at < bytes.len() {
        let begin = at;
        let ch = bytes[at];
        at += 1;
        let mut slot = 0;
        match ch {
            c if c.is_ascii_whitespace() => continue,
            b';' if out.is_empty() => continue,
            b';' => break,
            b'-' if bytes.get(at) == Some(&b'-') => {
                at += sql[at..].find('\n').unwrap_or(bytes.len() - at);
                continue;
            }
            b'/' if bytes.get(at) == Some(&b'*') => {
                at += 1;
                at += sql[at..].find("*/").map_or(bytes.len() - at, |n| n + 2);
                continue;
            }
            b'\'' | b'"' | b'`' | b'[' => {
                let end = if ch == b'[' { b']' } else { ch };
                loop {
                    let n = bytes[at..]
                        .iter()
                        .position(|&b| b == end)
                        .ok_or_else(unsupported)?;
                    at += n + 1;
                    if ch == b'[' || bytes.get(at) != Some(&end) {
                        break;
                    }
                    at += 1;
                }
            }
            b'?' => {
                while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                    at += 1;
                }
                slot = if begin + 1 == at {
                    max_slot.checked_add(1).ok_or_else(unsupported)?
                } else {
                    sql[begin + 1..at].parse().map_err(|_| unsupported())?
                };
            }
            b':' | b'@' | b'$' => {
                while bytes.get(at).is_some_and(|&c| word(c)) {
                    at += 1;
                }
                let name = CString::new(&sql[begin..at]).map_err(|_| unsupported())?;
                slot = winsqlite3::sqlite3_bind_parameter_index(native, name.as_ptr());
                if slot <= 0 {
                    return Err(unsupported());
                }
            }
            c if word(c) => {
                while bytes.get(at).is_some_and(|&c| word(c)) {
                    at += 1;
                }
            }
            b'!' | b'<' | b'>' | b'='
                if bytes.get(at) == Some(&b'=') || (ch == b'<' && bytes.get(at) == Some(&b'>')) =>
            {
                at += 1;
            }
            _ => {}
        }
        max_slot = max_slot.max(slot);
        out.push(Token {
            text: &sql[begin..at],
            slot,
        });
    }
    if max_slot != count {
        return Err(unsupported());
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
enum Column {
    Name(String),
    Position(usize),
}

struct Target {
    table: String,
    schema: Option<String>,
    column: Column,
}

fn insert_column(tokens: &[Token<'_>], mut at: usize, slot: i32) -> Option<Column> {
    let mut names = Vec::new();
    if tokens.get(at)?.is("(") {
        loop {
            at += 1;
            names.push(tokens.get(at)?.name()?);
            at += 1;
            match tokens.get(at)?.text {
                ")" => {
                    at += 1;
                    break;
                }
                "," => {}
                _ => return None,
            }
        }
    }
    if !tokens.get(at)?.is("VALUES") {
        return None;
    }
    // Count only top-level expressions in each row constructor. In particular
    // a comma inside a string or a function call is not a column separator.
    // Visit all occurrences of a named parameter in a single pass.
    let mut assigned = None;
    at += 1;
    loop {
        if !tokens.get(at)?.is("(") {
            return None;
        }
        let mut position = 0;
        let mut depth = 1;
        while depth > 0 {
            at += 1;
            let token = tokens.get(at)?;
            if token.slot == slot {
                if depth != 1
                    || !matches!(tokens[at - 1].text, "(" | ",")
                    || !matches!(tokens.get(at + 1)?.text, ")" | ",")
                    || assigned.is_some_and(|prev| prev != position)
                {
                    return None;
                }
                assigned = Some(position);
            }
            match token.text {
                "(" => depth += 1,
                ")" => depth -= 1,
                "," if depth == 1 => position += 1,
                _ => {}
            }
        }
        if !tokens.get(at + 1).is_some_and(|t| t.is(",")) {
            // A reuse in RETURNING or an UPSERT expression may have an
            // entirely different meaning. Do not guess its target.
            if tokens.get(at + 1..)?.iter().any(|t| t.slot == slot) {
                return None;
            }
            let index = assigned?;
            return if names.is_empty() {
                Some(Column::Position(index))
            } else {
                names.get(index).cloned().map(Column::Name)
            };
        }
        at += 2;
    }
}

fn compared_column(tokens: &[Token<'_>], marker: usize) -> Option<Column> {
    let boundary = |t: Token<'_>| {
        ["WHERE", "AND", "OR", "SET", ",", "("]
            .iter()
            .any(|w| t.is(w))
    };
    let end = |next: usize| {
        tokens.get(next).is_none_or(|&t| {
            [
                "WHERE",
                "AND",
                "OR",
                "ORDER",
                "GROUP",
                "LIMIT",
                "RETURNING",
                ",",
                ")",
            ]
            .iter()
            .any(|w| t.is(w))
        })
    };
    let comparison = |t: Token<'_>| {
        matches!(t.text, "=" | "==" | "!=" | "<>" | "<" | ">" | ">=" | "<=")
            || t.is("IS")
            || t.is("LIKE")
            || t.is("GLOB")
    };
    // col = ?  or  alias.col = ?
    if marker >= 3 && comparison(tokens[marker - 1]) && end(marker + 1) {
        let before = if tokens[marker - 3].is(".") {
            marker.checked_sub(5)?
        } else {
            marker - 3
        };
        if boundary(tokens[before]) {
            return tokens[marker - 2].name().map(Column::Name);
        }
    }
    // ? = col  or  ? = alias.col
    if marker > 0 && boundary(tokens[marker - 1]) && comparison(*tokens.get(marker + 1)?) {
        let col = if tokens.get(marker + 3).is_some_and(|t| t.is(".")) {
            marker + 4
        } else {
            marker + 2
        };
        if end(col + 1) {
            return tokens.get(col)?.name().map(Column::Name);
        }
    }
    None
}

fn target(tokens: &[Token<'_>], slot: i32) -> Result<Target, DiagRecord> {
    let Some(first) = tokens.first() else {
        return Err(invalid_index());
    };
    let insert = first.is("INSERT") || first.is("REPLACE");
    let update = first.is("UPDATE");
    let mut pos = if insert {
        tokens
            .iter()
            .position(|t| t.is("INTO"))
            .ok_or_else(unsupported)?
            + 1
    } else if update {
        if tokens.get(1).is_some_and(|t| t.is("OR")) {
            3
        } else {
            1
        }
    } else if first.is("SELECT") || first.is("DELETE") {
        let Some(from) = tokens.iter().position(|t| t.is("FROM")) else {
            return Err(invalid_index());
        };
        if tokens[..from].iter().any(|t| t.slot == slot) {
            return Err(invalid_index());
        }
        from + 1
    } else {
        return Err(invalid_index());
    };
    let mut name = tokens
        .get(pos)
        .and_then(|t| t.name())
        .ok_or_else(unsupported)?;
    pos += 1;
    let schema = if tokens.get(pos).is_some_and(|t| t.is(".")) {
        pos += 2;
        let table = tokens
            .get(pos - 1)
            .and_then(|t| t.name())
            .ok_or_else(unsupported)?;
        Some(std::mem::replace(&mut name, table))
    } else {
        None
    };
    if tokens.get(pos).is_some_and(|t| t.is("AS")) {
        pos += 2;
    }
    if !tokens.iter().any(|t| t.slot == slot) {
        return Err(invalid_index());
    }
    let column = if insert {
        insert_column(tokens, pos, slot).ok_or_else(unsupported)?
    } else {
        // Require one unambiguous source. Never infer a type from a nested
        // query, a join, an UPDATE ... FROM or the first table of a union.
        if tokens
            .get(pos..)
            .ok_or_else(unsupported)?
            .iter()
            .any(|t| t.is("SELECT") || t.is("FROM") || t.is("JOIN"))
        {
            return Err(unsupported());
        }
        let clause = if update { "SET" } else { "WHERE" };
        if !tokens.get(pos).is_some_and(|t| t.is(clause)) {
            pos += 1; // optional bare alias
        }
        if !tokens.get(pos).is_some_and(|t| t.is(clause)) {
            return Err(unsupported());
        }
        let mut column = None;
        for (index, _) in tokens.iter().enumerate().filter(|(_, t)| t.slot == slot) {
            let candidate = compared_column(tokens, index).ok_or_else(unsupported)?;
            if column.as_ref().is_some_and(|c| *c != candidate) {
                return Err(unsupported());
            }
            column = Some(candidate);
        }
        column.ok_or_else(invalid_index)?
    };
    Ok(Target {
        table: name,
        schema,
        column,
    })
}

// Keep data types and widths consistent with SQLColumns. Hidden and generated
// columns are excluded from positional INSERTs. SQLite resolves an unqualified
// table name itself, including temporary tables shadowing main.
unsafe fn describe(
    db: *mut c_void,
    sql: &str,
    number: u16,
) -> Result<(SQLSMALLINT, SQLULEN, SQLSMALLINT), DiagRecord> {
    if number == 0 {
        return Err(invalid_index());
    }
    let first = keyword(sql);
    if !["INSERT", "REPLACE", "DELETE", "UPDATE", "SELECT"]
        .iter()
        .any(|word| first.eq_ignore_ascii_case(word))
    {
        return Err(unsupported());
    }
    let app = prepare_local(db, sql)?;
    let count = winsqlite3::sqlite3_bind_parameter_count(app.0);
    if i32::from(number) > count {
        return Err(invalid_index());
    }
    let native_text = winsqlite3::sqlite3_sql(app.0);
    if native_text.is_null() {
        return Err(unsupported());
    }
    let statement = CStr::from_ptr(native_text)
        .to_str()
        .map_err(|_| unsupported())?;
    let tokens = tokens(statement, app.0, count)?;
    let target = target(&tokens, i32::from(number))?;
    let schema = prepare_local(
        db,
        r#"SELECT name, type, "notnull", pk, hidden FROM pragma_table_xinfo(?1, ?2) ORDER BY cid"#,
    )?;
    for (idx, value) in [(1, Some(target.table)), (2, target.schema)] {
        let rc = match value {
            Some(text) => winsqlite3::sqlite3_bind_text(
                schema.0,
                idx,
                text.as_ptr().cast(),
                text.len() as i32,
                winsqlite3::SQLITE_TRANSIENT,
            ),
            None => winsqlite3::sqlite3_bind_null(schema.0, idx),
        };
        if rc != winsqlite3::SQLITE_OK {
            return Err(database_error(db, "HY000", rc));
        }
    }
    let mut ordinal = 0;
    loop {
        match winsqlite3::sqlite3_step(schema.0) {
            winsqlite3::SQLITE_DONE => return Err(unsupported()),
            winsqlite3::SQLITE_ROW => {}
            rc => return Err(database_error(db, "HY000", rc)),
        }
        let hidden = winsqlite3::sqlite3_column_int(schema.0, 4);
        let found = match &target.column {
            Column::Name(name) => {
                let column = winsqlite3::sqlite3_column_text(schema.0, 0);
                !column.is_null()
                    && CStr::from_ptr(column.cast())
                        .to_bytes()
                        .eq_ignore_ascii_case(name.as_bytes())
            }
            Column::Position(index) => hidden == 0 && *index == ordinal,
        };
        ordinal += usize::from(hidden == 0);
        if !found {
            continue;
        }
        let decl = winsqlite3::sqlite3_column_text(schema.0, 1);
        if decl.is_null() {
            return Err(unsupported());
        }
        let ty = CStr::from_ptr(decl.cast())
            .to_string_lossy()
            .to_ascii_uppercase();
        let not_null = winsqlite3::sqlite3_column_int(schema.0, 2) != 0;
        let pk = winsqlite3::sqlite3_column_int(schema.0, 3) != 0;
        let nullable = i16::from(!not_null && !(pk && ty == "INTEGER"));
        let (kind, size) = metadata::declared_type(&ty);
        return Ok((kind, size, nullable));
    }
}

pub unsafe extern "win64" fn SQLDescribeParam(
    hstmt: SQLHANDLE,
    number: SQLUSMALLINT,
    data_type: *mut SQLSMALLINT,
    size: *mut SQLULEN,
    decimal_digits: *mut SQLSMALLINT,
    nullable: *mut SQLSMALLINT,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let (stmt, db, _, _) = match connected_statement(&mut state, hstmt) {
        Ok(parts) => parts,
        Err(rc) => return rc,
    };
    if stmt.pending.is_some() {
        return stmt.error("HY010", "Parameter input is pending");
    }
    let sql = if let Some((text, count)) = stmt.last_direct.as_ref() {
        if number == 0 || i32::from(number) > *count {
            return stmt.error("07009", "Invalid parameter marker");
        }
        text.as_str()
    } else if let Some(sql) = stmt.prepared_sql.as_deref() {
        sql
    } else {
        return stmt.error("HY010", "No prepared or executed statement");
    };
    let (kind, width, can_null) = match describe(db, sql, number) {
        Ok(meta) => meta,
        Err(diag) => {
            stmt.diag.push(diag);
            return SQL_ERROR;
        }
    };
    for (ptr, len) in [
        (data_type as usize, size_of::<SQLSMALLINT>()),
        (size as usize, size_of::<SQLULEN>()),
        (decimal_digits as usize, size_of::<SQLSMALLINT>()),
        (nullable as usize, size_of::<SQLSMALLINT>()),
    ] {
        if ptr != 0 && crate::kernel32::memory::inaccessible(ptr, len, true).is_some() {
            return stmt.error("HY009", "Inaccessible parameter metadata buffer");
        }
    }
    if !size.is_null() {
        size.write_unaligned(width);
    }
    for (ptr, value) in [(data_type, kind), (decimal_digits, 0), (nullable, can_null)] {
        if !ptr.is_null() {
            ptr.write_unaligned(value);
        }
    }
    SQL_SUCCESS
}

#[cfg(test)]
mod tests;
