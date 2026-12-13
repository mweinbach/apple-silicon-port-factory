// SPDX-License-Identifier: LGPL-2.1-or-later
// Installer dialog data adapted from Wine 12.0-rc2 dlls/msi/dialog.c.
// Copyright 2005 Mike McCormack and Aric Stewart for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Read named fields, never SQL assembled from a caller-provided name.
//! Microsoft Learn: Dialog, Control, Billboard and BBControl tables.

use super::*;
use std::collections::HashSet;

const MAX_CONTROLS: usize = 256;
const MAX_TEXT: usize = 4096;
const VISIBLE: u32 = 1;
const ENABLED: u32 = 2;
const NO_PREFIX: u32 = 0x20000;
const NO_WRAP: u32 = 0x40000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Text,
    Button,
    Billboard,
}

pub(super) struct Item {
    pub name: String,
    pub kind: Kind,
    pub xywh: [i32; 4],
    pub caption: String,
    pub style: u32,
    pub id: u16,
    next: String,
}

pub(super) struct Model {
    pub title: String,
    pub center: [i32; 2],
    pub size: [i32; 2],
    pub minimize: bool,
    pub items: Vec<Item>,
}

struct Row<'a>(&'a MsiTable, &'a [FieldVal]);
impl<'a> Row<'a> {
    fn field(&self, column: &str) -> Option<&'a FieldVal> {
        self.1.get(self.0.col_index(column)?)
    }
    fn text(&self, column: &str) -> Option<&'a str> {
        match self.field(column)? {
            FieldVal::Str(text) if text.len() <= MAX_TEXT && !text.contains('\0') => Some(text),
            FieldVal::Null => Some(""),
            _ => None,
        }
    }
    fn number(&self, column: &str, max: i32) -> Option<i32> {
        match self.field(column)? {
            FieldVal::Int(n) if (0..=max).contains(n) => Some(*n),
            FieldVal::Null if column == "Attributes" => Some(0),
            _ => None,
        }
    }
    fn length(&self, column: &str) -> Option<i32> {
        self.number(column, i16::MAX as i32)
    }
    fn id(&self, column: &str) -> Option<&'a str> {
        let name = self.text(column)?;
        valid_id(name).then_some(name)
    }
}

fn valid_id(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 72
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
}

fn rows<'a>(db: &'a MsiDatabase, table: &str) -> Option<impl Iterator<Item = Row<'a>>> {
    let t = db.tables.get(table)?;
    Some(t.rows.iter().map(move |row| Row(t, row)))
}

fn single<'a>(db: &'a MsiDatabase, table: &str, name: &str) -> Option<Row<'a>> {
    let mut matching = rows(db, table)?.filter(|r| r.id(table) == Some(name));
    let row = matching.next()?;
    matching.next().is_none().then_some(row)
}

fn controls(db: &MsiDatabase, name: &str, board: bool) -> Option<Vec<Item>> {
    let (table, parent) = if board {
        ("BBControl", "Billboard_")
    } else {
        ("Control", "Dialog_")
    };
    let mut items = Vec::new();
    let mut unique = HashSet::new();
    for row in rows(db, table)?.filter(|r| r.id(parent) == Some(name)) {
        let key = row.id(table)?;
        if items.len() >= MAX_CONTROLS || !unique.insert(key) {
            return None;
        }
        let attributes = row.number("Attributes", i32::MAX)? as u32;
        let (kind, flags) = match row.text("Type")? {
            "Text" => (Kind::Text, VISIBLE | ENABLED | NO_PREFIX | NO_WRAP),
            "PushButton" if !board => (Kind::Button, VISIBLE | ENABLED),
            "Billboard" if !board => (Kind::Billboard, VISIBLE | ENABLED),
            _ => return None,
        };
        if attributes & !flags != 0 {
            return None;
        }
        let mut style = 0x4000_0000; // WS_CHILD
        if attributes & VISIBLE != 0 {
            style |= 0x1000_0000;
        }
        if kind != Kind::Billboard && attributes & ENABLED == 0 {
            style |= 0x0800_0000;
        }
        if attributes & NO_PREFIX != 0 {
            style |= 0x80; // SS_NOPREFIX
        }
        if attributes & NO_WRAP != 0 {
            style |= 0x0c; // SS_LEFTNOWORDWRAP
        }
        let text = row.text("Text")?;
        if (kind == Kind::Billboard && !text.is_empty())
            || (!board && (!row.text("Property")?.is_empty() || !row.text("Help")?.is_empty()))
        {
            return None;
        }
        let next = if board { "" } else { row.text("Control_Next")? };
        items.push(Item {
            name: key.to_owned(),
            kind,
            xywh: [
                row.length("X")?,
                row.length("Y")?,
                row.length("Width")?,
                row.length("Height")?,
            ],
            caption: text.to_owned(),
            style,
            id: 100 + items.len() as u16,
            next: next.to_owned(),
        });
    }
    (!items.is_empty()).then_some(items)
}

impl Model {
    pub(super) fn read(db: &MsiDatabase, name: &str) -> Option<Self> {
        let dialog = single(db, "Dialog", name)?;
        let flags = dialog.number("Attributes", i32::MAX)?;
        // Preview is always modeless and inactive. Never simulate tracking
        // disk space, custom palettes or unsupported writing directions.
        if flags & !(1 | 2 | 4 | 16) != 0 {
            return None;
        }
        if rows(db, "ControlCondition").is_some_and(|mut rows| {
            rows.any(|r| r.id("Dialog_").is_none_or(|dialog| dialog == name))
        }) {
            return None;
        }
        if db
            .get_property("DefaultUIFont")
            .is_some_and(|font| !font.is_empty())
        {
            return None;
        }
        let mut items = controls(db, name, false)?;
        let first = dialog.id("Control_First")?;
        let mut next = first.to_owned();
        let mut ordered = Vec::with_capacity(items.len());
        // Follow the tab chain exactly once. Off-chain static labels remain
        // in authored order. Reject a missing link or a loop to a non-head.
        while !next.is_empty() {
            let at = items.iter().position(|item| item.name == next)?;
            let mut item = items.remove(at);
            next = std::mem::take(&mut item.next);
            if item.kind == Kind::Button {
                item.style |= 0x0001_0000; // WS_TABSTOP
            }
            ordered.push(item);
            if next == first {
                break;
            }
        }
        if items.iter().any(|item| !item.next.is_empty()) {
            return None;
        }
        ordered.extend(items);
        let default = dialog.text("Control_Default")?;
        let cancel = dialog.text("Control_Cancel")?;
        if !default.is_empty() {
            let item = ordered
                .iter_mut()
                .find(|item| item.name == default && item.kind == Kind::Button)?;
            item.style |= 1; // BS_DEFPUSHBUTTON
            item.id = 1;
        }
        if !cancel.is_empty() {
            let item = ordered
                .iter_mut()
                .find(|item| item.name == cancel && item.kind == Kind::Button)?;
            if cancel != default {
                item.id = 2;
            }
        }
        Some(Self {
            title: dialog.text("Title")?.to_owned(),
            center: [
                dialog.number("HCentering", 100)?,
                dialog.number("VCentering", 100)?,
            ],
            size: [dialog.length("Width")?, dialog.length("Height")?],
            minimize: flags & 4 != 0,
            items: ordered,
        })
    }

    pub(super) fn billboard(db: &MsiDatabase, name: &str) -> Option<Self> {
        single(db, "Billboard", name)?;
        Some(Self {
            title: String::new(),
            center: [0; 2],
            size: [0; 2],
            minimize: false,
            items: controls(db, name, true)?,
        })
    }

    pub(super) fn format(&mut self, session: &MsiInstall) -> Option<()> {
        for label in std::iter::once(&mut self.title)
            .chain(self.items.iter_mut().map(|item| &mut item.caption))
        {
            let record = MsiRecord {
                fields: vec![FieldVal::Str(std::mem::take(label))],
            };
            *label = format_msi_record_text(Some(session), &record).ok()?;
            if label.len() > MAX_TEXT
                || label.contains('\0')
                || label.starts_with("{\\")
                || label.starts_with("{&")
                || label.starts_with('\u{ffff}')
            {
                return None;
            }
        }
        Some(())
    }
}
