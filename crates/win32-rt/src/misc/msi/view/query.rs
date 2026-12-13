// SPDX-License-Identifier: LGPL-2.1-or-later
// MSI query grammar adapted from Wine 12.0-rc2 dlls/msi/{sql.y,tokenize.c},
// copyright 2002–2005 Mike McCormack for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Parse the complete command before allowing any data changes. Quoted
//! identifiers stay distinct from keywords throughout tokenization.

use super::*;

const BAD: u32 = ERROR_BAD_QUERY_SYNTAX;

pub(super) struct Query {
    pub parameters: usize,
    pub command: Command,
}

pub(super) enum Command {
    Create(MsiTable, bool),
    Drop(String),
    Alter(String, Alter),
    Insert {
        table: String,
        columns: Vec<String>,
        values: Vec<Value>,
        temporary: bool,
    },
    Select {
        tables: Vec<String>,
        columns: Vec<Name>,
        filter: Option<Filter>,
        order: Vec<Name>,
        distinct: bool,
    },
    Update {
        table: String,
        set: Vec<(String, Value)>,
        filter: Option<Filter>,
    },
    Delete {
        table: String,
        filter: Option<Filter>,
    },
}

pub(super) enum Alter {
    Hold,
    Free,
    Add(MsiColumn, bool),
}

pub(super) struct Name {
    pub table: Option<String>,
    pub field: String,
}

pub(super) enum Value {
    Field(Name),
    Constant(FieldVal),
    Parameter(usize),
}

pub(super) enum Filter {
    Compare(Value, Op, Value),
    IsNull(Value, bool),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

#[derive(Clone, Copy)]
pub(super) enum Op {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

pub(super) fn temporary(col: &MsiColumn) -> bool {
    matches!(
        col.col_type.as_bytes().first().map(u8::to_ascii_lowercase),
        Some(b'g' | b'j')
    )
}

fn tokenize(input: &str) -> Result<Vec<&str>, u32> {
    let bytes = input.as_bytes();
    let mut pos = 0;
    let mut tokens = Vec::new();
    while pos < bytes.len() {
        let start = pos;
        let byte = bytes[pos];
        pos += 1;
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'\'' | 96 | b'"' | b'[' => {
                let end = if byte == b'[' { b']' } else { byte };
                while bytes.get(pos).is_some_and(|ch| *ch != end) {
                    pos += 1;
                }
                if pos == bytes.len() {
                    return Err(BAD);
                }
                pos += 1;
            }
            b'<' | b'>' | b'!' => {
                if bytes.get(pos) == Some(&b'=') || byte == b'<' && bytes.get(pos) == Some(&b'>') {
                    pos += 1;
                }
            }
            b';' => {
                if !input[pos..].trim().is_empty() {
                    return Err(BAD);
                }
                break;
            }
            b'(' | b')' | b',' | b'*' | b'.' | b'?' | b'=' | b'-' => (),
            c if c.is_ascii_alphanumeric() || c == b'_' || c >= 128 => {
                while bytes
                    .get(pos)
                    .is_some_and(|&ch| ch.is_ascii_alphanumeric() || ch == b'_' || ch >= 128)
                {
                    pos += 1;
                }
            }
            _ => return Err(BAD),
        }
        // All token boundaries lie at ASCII delimiters or string ends.
        if tokens.len() >= 8192 {
            return Err(BAD);
        }
        tokens.push(&input[start..pos]);
    }
    Ok(tokens)
}

struct Parser<'a> {
    input: Vec<&'a str>,
    cursor: usize,
    parameters: usize,
    comparisons: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self, word: &str) -> bool {
        self.input
            .get(self.cursor)
            .is_some_and(|tok| tok.eq_ignore_ascii_case(word))
    }
    fn eat(&mut self, word: &str) -> bool {
        let found = self.peek(word);
        if found {
            self.cursor += 1;
        }
        found
    }
    fn require(&mut self, word: &str) -> Result<(), u32> {
        self.eat(word).then_some(()).ok_or(BAD)
    }
    fn next(&mut self) -> Result<&'a str, u32> {
        let value = *self.input.get(self.cursor).ok_or(BAD)?;
        self.cursor += 1;
        Ok(value)
    }
    fn identifier(&mut self) -> Result<String, u32> {
        let token = self.next()?;
        let name = match token.as_bytes()[0] {
            96 | b'"' | b'[' => &token[1..token.len() - 1],
            c if c.is_ascii_alphabetic() || c == b'_' || c >= 128 => token,
            _ => return Err(BAD),
        };
        if name.is_empty() || name.encode_utf16().count() > 64 {
            return Err(BAD);
        }
        Ok(name.to_owned())
    }
    fn field(&mut self) -> Result<Name, u32> {
        let name = self.identifier()?;
        if self.eat(".") {
            Ok(Name {
                table: Some(name),
                field: self.identifier()?,
            })
        } else {
            Ok(Name {
                table: None,
                field: name,
            })
        }
    }
    fn list<T>(&mut self, item: fn(&mut Self) -> Result<T, u32>) -> Result<Vec<T>, u32> {
        let mut items = vec![item(self)?];
        while self.eat(",") {
            if items.len() >= 255 {
                return Err(BAD);
            }
            items.push(item(self)?);
        }
        Ok(items)
    }
    fn value(&mut self, allow_field: bool) -> Result<Value, u32> {
        if self.eat("?") {
            self.parameters += 1;
            return Ok(Value::Parameter(self.parameters));
        }
        if self.eat("NULL") {
            return Ok(Value::Constant(FieldVal::Null));
        }
        let negative = self.eat("-");
        let token = *self.input.get(self.cursor).ok_or(BAD)?;
        if negative || token.as_bytes()[0].is_ascii_digit() {
            self.cursor += 1;
            let number = token.parse::<i32>().map_err(|_| BAD)?;
            let number = if negative { -number } else { number };
            return Ok(Value::Constant(FieldVal::Int(number)));
        }
        if token.starts_with('\'') {
            self.cursor += 1;
            let text = &token[1..token.len() - 1];
            return Ok(Value::Constant(if text.is_empty() {
                FieldVal::Null
            } else {
                FieldVal::Str(text.to_owned())
            }));
        }
        if allow_field {
            return self.field().map(Value::Field);
        }
        Err(BAD)
    }
    fn constant(&mut self) -> Result<Value, u32> {
        self.value(false)
    }
    fn comparison(&mut self, depth: usize) -> Result<Filter, u32> {
        if depth > 32 {
            return Err(BAD);
        }
        if self.eat("(") {
            let inner = self.disjunction(depth + 1)?;
            self.require(")")?;
            return Ok(inner);
        }
        self.comparisons += 1;
        if self.comparisons > 32 {
            return Err(BAD);
        }
        let left = self.value(true)?;
        if self.eat("IS") {
            let negate = self.eat("NOT");
            self.require("NULL")?;
            return Ok(Filter::IsNull(left, negate));
        }
        let op = match self.next()? {
            "=" => Op::Eq,
            "<>" | "!=" => Op::Ne,
            ">" => Op::Gt,
            "<" => Op::Lt,
            ">=" => Op::Ge,
            "<=" => Op::Le,
            _ => return Err(BAD),
        };
        let right = self.value(true)?;
        Ok(Filter::Compare(left, op, right))
    }
    fn conjunction(&mut self, depth: usize) -> Result<Filter, u32> {
        let mut value = self.comparison(depth)?;
        while self.eat("AND") {
            value = Filter::And(Box::new(value), Box::new(self.comparison(depth)?));
        }
        Ok(value)
    }
    fn disjunction(&mut self, depth: usize) -> Result<Filter, u32> {
        let mut value = self.conjunction(depth)?;
        while self.eat("OR") {
            value = Filter::Or(Box::new(value), Box::new(self.conjunction(depth)?));
        }
        Ok(value)
    }
    fn filter(&mut self) -> Result<Option<Filter>, u32> {
        if self.eat("WHERE") {
            self.disjunction(0).map(Some)
        } else {
            Ok(None)
        }
    }
    fn definition(&mut self) -> Result<MsiColumn, u32> {
        let name = self.identifier()?;
        let (mut kind, width) = match self.next()?.to_ascii_uppercase().as_str() {
            "SHORT" | "INT" | "INTEGER" => ('i', 2),
            "LONG" => ('i', 4),
            "OBJECT" => ('v', 0),
            "CHAR" | "CHARACTER" if self.eat("(") => {
                let width = self.next()?.parse::<u8>().map_err(|_| BAD)?;
                self.require(")")?;
                ('s', width)
            }
            "CHAR" | "CHARACTER" | "LONGCHAR" => ('s', 0),
            _ => return Err(BAD),
        };
        let required = self.eat("NOT");
        if required {
            self.require("NULL")?;
        }
        if self.eat("TEMPORARY") {
            kind = match kind {
                's' => 'g',
                'i' => 'j',
                _ => return Err(BAD),
            };
        }
        if self.eat("LOCALIZABLE") {
            if kind != 's' {
                return Err(BAD);
            }
            kind = 'l';
        }
        if !required {
            kind = kind.to_ascii_uppercase();
        }
        Ok(MsiColumn {
            name,
            col_type: format!("{kind}{width}"),
            is_key: false,
        })
    }
    fn create(&mut self) -> Result<Command, u32> {
        self.require("TABLE")?;
        let name = self.identifier()?;
        self.require("(")?;
        let mut columns: Vec<MsiColumn> = Vec::new();
        loop {
            let col = self.definition()?;
            if columns.len() >= 255
                || columns
                    .iter()
                    .any(|c| c.name.eq_ignore_ascii_case(&col.name))
            {
                return Err(BAD);
            }
            columns.push(col);
            if !self.eat(",") || self.peek("PRIMARY") {
                break;
            }
        }
        self.require("PRIMARY")?;
        self.require("KEY")?;
        // Accept both the native MSI key list and the existing inline
        // single-key form supported by this runtime.
        let parens = self.eat("(");
        let names = if !parens && self.peek(")") {
            vec![columns.last().ok_or(BAD)?.name.clone()]
        } else {
            self.list(Self::identifier)?
        };
        if parens {
            self.require(")")?;
        }
        self.require(")")?;
        let hold = self.eat("HOLD");
        // MSI physically orders the primary keys in the order listed.
        // Existing non-key definitions keep their relative order.
        let persistent = columns.iter().any(|c| !temporary(c));
        let mut ordered = Vec::with_capacity(columns.len());
        for key in names {
            let index = columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(&key))
                .ok_or(BAD)?;
            let mut col = columns.remove(index);
            if col.col_type.starts_with(['v', 'V']) {
                return Err(BAD);
            }
            col.is_key = true;
            ordered.push(col);
        }
        ordered.extend(columns);
        let columns = ordered;
        if columns
            .windows(2)
            .any(|pair| temporary(&pair[0]) && !temporary(&pair[1]))
        {
            return Err(BAD);
        }
        Ok(Command::Create(
            MsiTable {
                name,
                columns,
                rows: Vec::new(),
                persistent,
            },
            hold,
        ))
    }

    fn command(&mut self) -> Result<Command, u32> {
        match self.next()?.to_ascii_uppercase().as_str() {
            "CREATE" => self.create(),
            "DROP" => {
                self.require("TABLE")?;
                self.identifier().map(Command::Drop)
            }
            "ALTER" => {
                self.require("TABLE")?;
                let name = self.identifier()?;
                let action = if self.eat("HOLD") {
                    Alter::Hold
                } else if self.eat("FREE") {
                    Alter::Free
                } else {
                    self.require("ADD")?;
                    Alter::Add(self.definition()?, self.eat("HOLD"))
                };
                Ok(Command::Alter(name, action))
            }
            "INSERT" => {
                self.require("INTO")?;
                let table = self.identifier()?;
                let columns = if self.eat("(") {
                    let names = self.list(Self::identifier)?;
                    self.require(")")?;
                    names
                } else {
                    Vec::new()
                };
                self.require("VALUES")?;
                self.require("(")?;
                let values = self.list(Self::constant)?;
                self.require(")")?;
                if !columns.is_empty() && columns.len() != values.len() {
                    return Err(BAD);
                }
                Ok(Command::Insert {
                    table,
                    columns,
                    values,
                    temporary: self.eat("TEMPORARY"),
                })
            }
            "SELECT" => {
                let distinct = self.eat("DISTINCT");
                let columns = if self.eat("*") {
                    Vec::new()
                } else {
                    self.list(Self::field)?
                };
                self.require("FROM")?;
                let tables = self.list(Self::identifier)?;
                if tables.len() > 8 {
                    return Err(BAD);
                }
                let filter = self.filter()?;
                let order = if self.eat("ORDER") {
                    self.require("BY")?;
                    self.list(Self::field)?
                } else {
                    Vec::new()
                };
                Ok(Command::Select {
                    tables,
                    columns,
                    filter,
                    order,
                    distinct,
                })
            }
            "UPDATE" => {
                let table = self.identifier()?;
                self.require("SET")?;
                let set = self.list(|p| {
                    let name = p.identifier()?;
                    p.require("=")?;
                    Ok((name, p.constant()?))
                })?;
                Ok(Command::Update {
                    table,
                    set,
                    filter: self.filter()?,
                })
            }
            "DELETE" => {
                self.require("FROM")?;
                let table = self.identifier()?;
                Ok(Command::Delete {
                    table,
                    filter: self.filter()?,
                })
            }
            _ => Err(BAD),
        }
    }
}

pub(super) fn parse(sql: &str) -> Result<Query, u32> {
    let mut parser = Parser {
        input: tokenize(sql)?,
        cursor: 0,
        parameters: 0,
        comparisons: 0,
    };
    let command = parser.command()?;
    if parser.cursor != parser.input.len() {
        return Err(BAD);
    }
    Ok(Query {
        parameters: parser.parameters,
        command,
    })
}
