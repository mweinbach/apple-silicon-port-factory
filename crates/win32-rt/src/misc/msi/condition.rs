//! Windows Installer conditions and session-local action sequences.
//! Adapted from Wine 12.0-rc2 dlls/msi/{cond.y,action.c,install.c,custom.c}.
//! Copyright 2003 Mike McCormack and 2004-2005 Aric Stewart for CodeWeavers.
//! LGPL-2.1-or-later.

use super::*;
use crate::strings::{from_ansi_opt, from_wide_opt, wupper};
use std::cmp::Ordering as Cmp;

// Unlike SQL, MSI distinguishes an integer literal from the quoted string
// containing its digits. Only symbols can be coerced against an integer.
enum Value {
    Integer(i32),
    Literal(String),
    Symbol(String),
}

impl Value {
    fn truth(&self) -> bool {
        match self {
            Self::Integer(n) => *n != 0,
            Self::Literal(s) | Self::Symbol(s) => !s.is_empty(),
        }
    }

    fn compare(self, op: &str, rhs: Self) -> bool {
        let insensitive = op.starts_with('~');
        let op = op.strip_prefix('~').unwrap_or(op);
        let comparison = |ordering: Cmp| match op {
            "=" => ordering == Cmp::Equal,
            "<>" => ordering != Cmp::Equal,
            "<" => ordering == Cmp::Less,
            ">" => ordering == Cmp::Greater,
            "<=" => ordering != Cmp::Greater,
            ">=" => ordering != Cmp::Less,
            _ => false,
        };
        let ints = |a: i32, b: i32| match op {
            "><" => a & b != 0,
            "<<" => !insensitive && ((a >> 16) & 0xffff) == b,
            ">>" => !insensitive && (a & 0xffff) == b,
            _ => comparison(a.cmp(&b)),
        };
        match (self, rhs) {
            (Self::Integer(a), Self::Integer(b)) => ints(a, b),
            (Self::Symbol(s), Self::Integer(b)) => {
                decimal_integer(&s).map_or(op == "<>", |a| ints(a, b))
            }
            (Self::Integer(a), Self::Symbol(s)) => {
                decimal_integer(&s).map_or(op == "<>", |b| ints(a, b))
            }
            (Self::Literal(_), Self::Integer(_)) | (Self::Integer(_), Self::Literal(_)) => {
                op == "<>"
            }
            (lhs, rhs) => {
                let convert = matches!(lhs, Self::Symbol(_)) || matches!(rhs, Self::Symbol(_));
                let (Self::Literal(a) | Self::Symbol(a)) = lhs else {
                    return false;
                };
                let (Self::Literal(b) | Self::Symbol(b)) = rhs else {
                    return false;
                };
                let substring = matches!(op, "><" | "<<" | ">>");
                if substring && (a.is_empty() || b.is_empty()) {
                    return !a.is_empty();
                }
                let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
                if (substring || convert) && digits(&a) && digits(&b) {
                    return ints(a.parse().unwrap_or(i32::MAX), b.parse().unwrap_or(i32::MAX));
                }
                let fold = |s: &str| -> Vec<u16> {
                    s.encode_utf16()
                        .map(|c| if insensitive { wupper(c) } else { c })
                        .collect()
                };
                let (left, right) = (fold(&a), fold(&b));
                match op {
                    "><" => left.windows(right.len()).any(|w| w == right),
                    "<<" => left.starts_with(&right),
                    ">>" => left.ends_with(&right),
                    _ => comparison(left.cmp(&right)),
                }
            }
        }
    }
}

const KEYWORDS: [&str; 6] = ["NOT", "AND", "OR", "IMP", "XOR", "EQV"];

fn ident_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'#' | b'-' | b'.')
}

struct Parser<'a> {
    rest: &'a str,
    session: Option<&'a MsiInstall>,
    properties: &'a HashMap<String, String>,
}

impl<'a> Parser<'a> {
    fn skip_spaces(&mut self) {
        self.rest = self.rest.trim_start_matches(' ');
    }

    fn keyword(&mut self, word: &str) -> bool {
        self.skip_spaces();
        if self
            .rest
            .get(..word.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(word))
            && !self
                .rest
                .as_bytes()
                .get(word.len())
                .is_some_and(|&ch| ident_char(ch))
        {
            self.rest = &self.rest[word.len()..];
            true
        } else {
            false
        }
    }

    fn identifier(&mut self) -> Option<&'a str> {
        self.skip_spaces();
        let first = *self.rest.as_bytes().first()?;
        if !first.is_ascii_alphabetic() && first != b'_' {
            return None;
        }
        let n = self.rest.bytes().take_while(|&ch| ident_char(ch)).count();
        let (name, tail) = self.rest.split_at(n);
        if KEYWORDS.iter().any(|kw| kw.eq_ignore_ascii_case(name)) {
            return None;
        }
        self.rest = tail;
        Some(name)
    }

    fn value(&mut self) -> Option<Value> {
        self.skip_spaces();
        let first = *self.rest.as_bytes().first()?;
        match first {
            b'"' => {
                let (literal, tail) = self.rest[1..].split_once('"')?;
                self.rest = tail;
                Some(Value::Literal(literal.to_owned()))
            }
            b'-' | b'.' | b'0'..=b'9' => {
                // The MSI scanner groups dots and minus signs into one token.
                // Its decimal conversion stops at the first non-digit.
                let n = self
                    .rest
                    .bytes()
                    .take_while(|&ch| ch.is_ascii_digit() || matches!(ch, b'.' | b'-'))
                    .count();
                let (token, tail) = self.rest.split_at(n);
                self.rest = tail;
                let sign = usize::from(first == b'-');
                let len = token[sign..].bytes().take_while(u8::is_ascii_digit).count();
                let number = if len == 0 {
                    0
                } else {
                    token[..len + sign].parse().unwrap_or(if sign == 0 {
                        i32::MAX
                    } else {
                        i32::MIN
                    })
                };
                Some(Value::Integer(number))
            }
            b'%' | b'$' | b'?' | b'&' | b'!' => {
                self.rest = &self.rest[1..];
                let name = self.identifier()?;
                if first == b'%' {
                    return Some(Value::Symbol(
                        crate::process::get_env(name).unwrap_or_default(),
                    ));
                }
                Some(
                    feature::condition_state(self.session?, char::from(first), name)
                        .map(Value::Integer)
                        .unwrap_or_else(|| Value::Literal(String::new())),
                )
            }
            _ => {
                let name = self.identifier()?;
                Some(Value::Symbol(
                    self.properties.get(name)
                        .cloned()
                        .unwrap_or_default(),
                ))
            }
        }
    }

    fn factor(&mut self, depth: usize) -> Option<bool> {
        let mut invert = false;
        while self.keyword("NOT") {
            invert = !invert;
        }
        let value = if let Some(tail) = self.rest.strip_prefix('(') {
            if depth >= 96 {
                return None;
            }
            self.rest = tail;
            let result = self.expression(depth + 1)?;
            self.skip_spaces();
            self.rest = self.rest.strip_prefix(')')?;
            result
        } else {
            let lhs = self.value()?;
            self.skip_spaces();
            let op = [
                "~<=", "~><", "~>>", "~<>", "~>=", "~<<", "~=", "~<", "~>", ">=", "><", "<<", "<>",
                "<=", ">>", ">", "<", "=",
            ]
            .into_iter()
            .find(|op| self.rest.starts_with(op));
            if let Some(op) = op {
                self.rest = &self.rest[op.len()..];
                lhs.compare(op, self.value()?)
            } else {
                lhs.truth()
            }
        };
        Some(invert ^ value)
    }

    fn term(&mut self, depth: usize) -> Option<bool> {
        let mut result = self.factor(depth)?;
        while self.keyword("AND") {
            // Always parse the RHS. A malformed expression is an error even
            // when short-circuit evaluation would have skipped it.
            result &= self.factor(depth)?;
        }
        Some(result)
    }

    fn expression(&mut self, depth: usize) -> Option<bool> {
        let mut result = self.term(depth)?;
        loop {
            if self.keyword("OR") {
                result |= self.term(depth)?;
            } else if self.keyword("XOR") {
                result ^= self.term(depth)?;
            } else if self.keyword("EQV") {
                result = result == self.term(depth)?;
            } else if self.keyword("IMP") {
                result = !result | self.term(depth)?;
            } else {
                return Some(result);
            }
        }
    }
}

pub(super) fn evaluate(inst: &MsiInstall, condition: &str) -> i32 {
    evaluate_with(Some(inst), &inst.properties, condition)
}

/// Advertisement and metadata-only servicing have property snapshots but
/// no current feature/component actions. State operands without a session
/// must report an invalid condition rather than evaluate as empty strings.
pub(super) fn evaluate_properties(properties: &HashMap<String, String>, condition: &str) -> i32 {
    evaluate_with(None, properties, condition)
}

fn evaluate_with(
    session: Option<&MsiInstall>,
    properties: &HashMap<String, String>,
    condition: &str,
) -> i32 {
    let mut parser = Parser { rest: condition, session, properties };
    parser.skip_spaces();
    if parser.rest.is_empty() {
        return MSICONDITION_NONE;
    }
    match parser.expression(0) {
        Some(value) if parser.rest.is_empty() => i32::from(value),
        _ => MSICONDITION_ERROR,
    }
}

pub(super) fn evaluate_handle(h: MSIHANDLE, text: &str) -> i32 {
    let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    match state.handles.get(&h) {
        Some(MsiObject::Install(inst)) => evaluate(inst, text),
        _ => MSICONDITION_ERROR,
    }
}

fn text_at(row: &[FieldVal], col: usize) -> Option<&str> {
    match row.get(col)? {
        FieldVal::Str(s) => Some(s),
        FieldVal::Null => Some(""),
        _ => None,
    }
}

const ERROR_FUNCTION_NOT_CALLED: u32 = 1626;

pub(super) fn custom_action(h: MSIHANDLE, action: &str) -> u32 {
    let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(MsiObject::Install(inst)) = state.handles.get_mut(&h) else {
        return ERROR_INVALID_HANDLE;
    };
    // Read the row before formatting, which may itself query the database.
    let (kind, source, target) = {
        let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
        let Some(table) = db.tables.get("CustomAction") else {
            return ERROR_FUNCTION_NOT_CALLED;
        };
        let (Some(name), Some(kind), Some(source), Some(target)) = (
            table.col_index("Action"),
            table.col_index("Type"),
            table.col_index("Source"),
            table.col_index("Target"),
        ) else {
            return ERROR_BAD_QUERY_SYNTAX;
        };
        let Some(row) = table
            .rows
            .iter()
            .find(|row| text_at(row, name) == Some(action))
        else {
            return ERROR_FUNCTION_NOT_CALLED;
        };
        let (Some(FieldVal::Int(kind)), Some(source), Some(target)) =
            (row.get(kind), text_at(row, source), text_at(row, target))
        else {
            return ERROR_FUNCTION_FAILED;
        };
        (*kind, source.to_owned(), target.to_owned())
    };
    // HideTarget applies only to logging. Never include a target, property
    // value or potentially sensitive command line in diagnostics.
    const HIDE_TARGET: i32 = 0x2000;
    let kind = kind & !HIDE_TARGET;
    if !matches!(kind, 19 | 35 | 51) {
        // Running an executable, script or deferred action requires an
        // installer execution engine outside a read-only package session.
        log::warn!("msi!MsiDoAction: unsupported custom action type {kind:#x}");
        return ERROR_FUNCTION_NOT_CALLED;
    }
    if (kind == 19) != source.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let record = MsiRecord {
        fields: vec![FieldVal::Str(target)],
    };
    let formatted = match format_msi_record_text(Some(inst), &record) {
        Ok(text) => text,
        Err(error) => return error,
    };
    if kind == 19 {
        const ERROR_INSTALL_FAILURE: u32 = 1603;
        let level = inst.ui_level;
        let (code, text) = ui::error_text(inst, formatted);
        drop(state);
        ui::show_error(level, code, &text);
        return ERROR_INSTALL_FAILURE;
    }
    if kind == 35 {
        drop(state);
        return session::set_path(h, Some(source), Some(formatted));
    }
    if formatted.is_empty() {
        inst.properties.remove(&source);
    } else {
        inst.properties.insert(source, formatted);
    }
    ERROR_SUCCESS
}

fn sequence(h: MSIHANDLE, table: Option<String>) -> u32 {
    let Some(table) = table else {
        return ERROR_INVALID_PARAMETER;
    };
    // Snapshot only the action rows. Each condition sees property and costing
    // changes made by earlier actions, and dispatch runs without either lock.
    let mut actions = Vec::new();
    {
        let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(MsiObject::Install(inst)) = state.handles.get(&h) else {
            return ERROR_INVALID_HANDLE;
        };
        let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
        let Some(table) = db
            .find_table_key(&table)
            .and_then(|key| db.tables.get(&key))
        else {
            return ERROR_BAD_QUERY_SYNTAX;
        };
        let (Some(action), Some(condition), Some(sequence)) = (
            table.col_index("Action"),
            table.col_index("Condition"),
            table.col_index("Sequence"),
        ) else {
            return ERROR_BAD_QUERY_SYNTAX;
        };
        for row in &table.rows {
            let Some(FieldVal::Int(seq)) = row.get(sequence) else {
                continue;
            };
            if *seq <= 0 {
                continue;
            }
            let (Some(name), Some(cond)) = (text_at(row, action), text_at(row, condition)) else {
                return ERROR_FUNCTION_FAILED;
            };
            if name.is_empty() {
                return ERROR_FUNCTION_FAILED;
            }
            actions.push((*seq, name.to_owned(), cond.to_owned()));
        }
    }
    actions.sort_by_key(|(seq, _, _)| *seq);
    for (_, name, cond) in actions {
        match evaluate_handle(h, &cond) {
            MSICONDITION_FALSE => continue,
            // Fail closed instead of running a package row with an invalid
            // condition, or hiding an unsupported action behind a success.
            MSICONDITION_ERROR => return ERROR_FUNCTION_FAILED,
            _ => (),
        }
        let rc = feature::do_action(h, &name);
        if rc != ERROR_SUCCESS {
            return rc;
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiSequenceA(h: MSIHANDLE, table: LPCSTR, _mode: i32) -> u32 {
    sequence(h, from_ansi_opt(table))
}

pub unsafe extern "win64" fn MsiSequenceW(h: MSIHANDLE, table: LPCWSTR, _mode: i32) -> u32 {
    sequence(h, from_wide_opt(table))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    unsafe fn open_session() -> (MSIHANDLE, MSIHANDLE) {
        let db = msi_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .alloc(MsiObject::Database(Arc::new(Mutex::new(MsiDatabase::new(
                None, false,
            )))));
        let mut session = 0;
        assert_eq!(
            MsiOpenPackageW(to_wide_z(&format!("#{db}")).as_ptr(), &mut session),
            0
        );
        (db, session)
    }

    #[test]
    fn conditions_distinguish_numbers_symbols_literals_and_syntax_errors() {
        unsafe {
            let (db, session) = open_session();
            assert_eq!(MsiEvaluateConditionA(0, null()), MSICONDITION_ERROR);
            assert_eq!(MsiEvaluateConditionW(session, null()), MSICONDITION_NONE);
            for (key, value) in [("SETUP", "12"), ("Label", "RoadMap"), ("BadNumber", "0 ")] {
                assert_eq!(
                    MsiSetPropertyW(session, to_wide_z(key).as_ptr(), to_wide_z(value).as_ptr()),
                    0
                );
            }
            for (cond, expected) in [
                ("  ", MSICONDITION_NONE),
                ("SETUP = 12 AND NOT missing", MSICONDITION_TRUE),
                ("SETUP <= 9 OR SETUP = 13", MSICONDITION_FALSE),
                (
                    "NOT NOT (SETUP > 0) aNd Label ~>< \"adM\"",
                    MSICONDITION_TRUE,
                ),
                ("Label ~<< \"road\" AND Label >> \"Map\"", MSICONDITION_TRUE),
                ("Label << \"road\"", MSICONDITION_FALSE),
                ("missing >< \"\"", MSICONDITION_FALSE),
                ("Label >< missing", MSICONDITION_TRUE),
                ("BadNumber = 0", MSICONDITION_FALSE),
                ("BadNumber <> 0", MSICONDITION_TRUE),
                ("12 = \"12\"", MSICONDITION_FALSE),
                ("SETUP = \"012\"", MSICONDITION_TRUE),
                ("\"100\" < \"21\"", MSICONDITION_TRUE),
                ("12 >< 4 AND 65538 << 1 AND 65538 >> 2", MSICONDITION_TRUE),
                ("1 XOR 0 IMP 0 EQV 0", MSICONDITION_TRUE),
                ("1 OR 0 AND 0", MSICONDITION_TRUE),
                (
                    "!Missing OR $Missing OR ?Missing OR &Missing",
                    MSICONDITION_FALSE,
                ),
                ("0 AND (missing =", MSICONDITION_ERROR),
                ("~NOT Label", MSICONDITION_ERROR),
                ("1 = \"12", MSICONDITION_ERROR),
                ("1 IMPL 0", MSICONDITION_ERROR),
                ("(1 AND 1) = 2", MSICONDITION_ERROR),
            ] {
                let narrow = format!("{cond}\0");
                assert_eq!(
                    MsiEvaluateConditionA(session, narrow.as_ptr()),
                    expected,
                    "{cond:?}"
                );
                let text = to_wide_z(cond);
                let mut odd = vec![0u8; text.len() * 2 + 1];
                std::ptr::copy_nonoverlapping(
                    text.as_ptr().cast::<u8>(),
                    odd.as_mut_ptr().add(1),
                    text.len() * 2,
                );
                assert_eq!(
                    MsiEvaluateConditionW(session, odd.as_ptr().add(1).cast()),
                    expected,
                    "{cond:?}"
                );
            }
            let deep = format!("{}1{}\0", "(".repeat(300), ")".repeat(300));
            assert_eq!(
                MsiEvaluateConditionA(session, deep.as_ptr()),
                MSICONDITION_ERROR
            );
            assert_eq!(MsiCloseHandle(session), 0);
            assert_eq!(MsiCloseHandle(db), 0);
        }
    }

    #[test]
    fn sequence_orders_session_assignments_and_refuses_unknown_actions() {
        unsafe {
            let level = MsiSetInternalUI(INSTALLUILEVEL_NONE, std::ptr::null_mut());
            let (db, session) = open_session();
            for sql in [
                "CREATE TABLE `CustomAction` (`Action` CHAR(72) NOT NULL, `Type` SHORT NOT NULL, `Source` CHAR(72), `Target` CHAR(255) PRIMARY KEY `Action`)",
                "CREATE TABLE `Plan` (`Action` CHAR(72) NOT NULL, `Condition` CHAR(255), `Sequence` SHORT PRIMARY KEY `Action`)",
                "CREATE TABLE `Error` (`Error` SHORT NOT NULL, `Message` CHAR(80) PRIMARY KEY `Error`)",
                "INSERT INTO `Error` VALUES (25001, 'A test failure')",
                "INSERT INTO `CustomAction` VALUES ('Abort', 19, NULL, '25001')",
                "INSERT INTO `CustomAction` VALUES ('NoExecution', 2, 'BINARY', 'unused')",
                "INSERT INTO `CustomAction` VALUES ('First', 8243, 'STAGE', 'ready')",
                "INSERT INTO `CustomAction` VALUES ('Second', 51, 'RESULT', '[STAGE]-ok')",
                "INSERT INTO `Plan` VALUES ('Second', 'STAGE = \"ready\"', 20)",
                "INSERT INTO `Plan` VALUES ('First', NULL, 10)",
                "INSERT INTO `Plan` VALUES ('Skip', '0', 1)",
                "INSERT INTO `Plan` VALUES ('Cleanup', NULL, -1)",
            ] {
                let mut view = 0;
                assert_eq!(MsiDatabaseOpenViewW(db, to_wide_z(sql).as_ptr(), &mut view), 0, "{sql}");
                assert_eq!(MsiViewExecute(view, 0), 0, "{sql}");
                assert_eq!(MsiCloseHandle(view), 0);
            }
            assert_eq!(
                custom_action(session, "NoExecution"),
                ERROR_FUNCTION_NOT_CALLED
            );
            assert_eq!(custom_action(session, "Abort"), 1603);
            assert_eq!(
                MsiSetInternalUI(level, std::ptr::null_mut()),
                INSTALLUILEVEL_NONE
            );
            assert_eq!(MsiSequenceA(session, null(), 0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                MsiSequenceW(db, to_wide_z("Plan").as_ptr(), 0),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(MsiSequenceA(session, c"Plan".as_ptr().cast(), 0), 0);
            assert_eq!(
                evaluate_handle(session, "RESULT = \"ready-ok\""),
                MSICONDITION_TRUE
            );
            let mut view = 0;
            let sql = to_wide_z("INSERT INTO `Plan` VALUES ('Unsupported', NULL, 30)");
            assert_eq!(MsiDatabaseOpenViewW(db, sql.as_ptr(), &mut view), 0);
            assert_eq!(MsiViewExecute(view, 0), 0);
            assert_eq!(MsiCloseHandle(view), 0);
            assert_eq!(
                MsiSequenceW(session, to_wide_z("Plan").as_ptr(), 0),
                ERROR_FUNCTION_NOT_CALLED
            );
            assert_eq!(MsiCloseHandle(session), 0);
            assert_eq!(MsiCloseHandle(db), 0);
        }
    }
}
