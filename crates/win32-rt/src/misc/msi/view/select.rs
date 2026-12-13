// SPDX-License-Identifier: LGPL-2.1-or-later
// SELECT, WHERE and ORDER BY behavior adapted from Wine 12.0-rc2
// dlls/msi/{select,where,distinct}.c, copyright Mike McCormack and
// CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Bind column names once per execution. Equality joins use an index, and
//! nested predicates retain SQL's AND-before-OR precedence.

use super::*;
use std::cmp::Ordering;

type Tables<'a> = [Cow<'a, MsiTable>];

fn sources<'a>(db: &'a MsiDatabase, names: &[String]) -> Result<Vec<Cow<'a, MsiTable>>, u32> {
    let mut result = Vec::new();
    for (i, name) in names.iter().enumerate() {
        if names[..i].iter().any(|n| n.eq_ignore_ascii_case(name)) {
            return Err(BAD);
        }
        result.push(table(db, name)?);
    }
    Ok(result)
}

fn resolve(tables: &Tables<'_>, name: &Name) -> Result<Column, u32> {
    let mut result = None;
    for (i, t) in tables.iter().enumerate() {
        if name
            .table
            .as_ref()
            .is_some_and(|s| !s.eq_ignore_ascii_case(&t.name))
        {
            continue;
        }
        if let Some(j) = t.col_index(&name.field) {
            if result.is_some() {
                return Err(BAD);
            }
            result = Some(Column(i, j));
        }
    }
    result.ok_or(BAD)
}

fn numeric(column: &MsiColumn) -> bool {
    matches!(
        column
            .col_type
            .as_bytes()
            .first()
            .map(u8::to_ascii_lowercase),
        Some(b'i' | b'j')
    )
}

pub(super) fn schema(
    db: &MsiDatabase,
    names: &[String],
    fields: &[Name],
    filter: &Option<Filter>,
    order: &[Name],
) -> Result<(Vec<MsiColumn>, Vec<Column>), u32> {
    let tables = sources(db, names)?;
    let columns = if fields.is_empty() {
        tables
            .iter()
            .enumerate()
            .flat_map(|(t, table)| (0..table.columns.len()).map(move |c| Column(t, c)))
            .collect()
    } else {
        fields
            .iter()
            .map(|field| resolve(&tables, field))
            .collect::<Result<Vec<_>, _>>()?
    };
    if columns.is_empty() || columns.len() > 255 {
        return Err(BAD);
    }
    for name in order {
        resolve(&tables, name)?;
    }
    bind(&tables, filter, &[])?;
    let schema = columns
        .iter()
        .map(|&Column(t, c)| tables[t].columns[c].clone())
        .collect();
    Ok((schema, columns))
}

#[derive(Clone, Copy)]
enum Operand<'a> {
    Field(Column),
    Constant(&'a FieldVal),
}
impl<'a> Operand<'a> {
    fn bind(tables: &Tables<'_>, source: &'a Value, args: &'a [FieldVal]) -> Result<Self, u32> {
        match source {
            Value::Field(name) => resolve(tables, name).map(Self::Field),
            Value::Constant(value) => Ok(Self::Constant(value)),
            // Schema checks run before binding a parameter record.
            Value::Parameter(i) => Ok(Self::Constant(args.get(*i).unwrap_or(&FieldVal::Null))),
        }
    }
    fn read<'b>(&'b self, rows: &[&'b [FieldVal]]) -> Option<&'b FieldVal> {
        match self {
            Self::Field(Column(t, c)) => rows.get(*t)?.get(*c),
            Self::Constant(value) => Some(value),
        }
    }
}

fn compare(a: &FieldVal, b: &FieldVal) -> Ordering {
    match (a, b) {
        (FieldVal::Null, FieldVal::Null) => Ordering::Equal,
        (FieldVal::Null, _) => Ordering::Less,
        (_, FieldVal::Null) => Ordering::Greater,
        (FieldVal::Int(l), FieldVal::Int(r)) => l.cmp(r),
        (FieldVal::Str(l), FieldVal::Str(r)) => l.cmp(r),
        (FieldVal::Int(l), FieldVal::Str(r)) => {
            decimal_integer(r).map_or(Ordering::Less, |v| l.cmp(&v))
        }
        (FieldVal::Str(l), FieldVal::Int(r)) => {
            decimal_integer(l).map_or(Ordering::Greater, |v| v.cmp(r))
        }
        (FieldVal::Stream { data: l, .. }, FieldVal::Stream { data: r, .. }) => l.cmp(r),
        (FieldVal::Stream { .. }, _) => Ordering::Greater,
        (_, FieldVal::Stream { .. }) => Ordering::Less,
    }
}

pub(super) struct Condition<'a>(Option<Predicate<'a>>);
enum Predicate<'a> {
    Compare(Operand<'a>, Op, Operand<'a>),
    Null(Operand<'a>, bool),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

impl<'a> Predicate<'a> {
    fn bind(tables: &Tables<'_>, expr: &'a Filter, args: &'a [FieldVal]) -> Result<Self, u32> {
        let op = |v| Operand::bind(tables, v, args);
        Ok(match expr {
            Filter::Compare(left, operator, right) => {
                let (a, b) = (op(left)?, op(right)?);
                if let (Operand::Field(Column(t1, c1)), Operand::Field(Column(t2, c2))) = (a, b) {
                    if numeric(&tables[t1].columns[c1]) != numeric(&tables[t2].columns[c2]) {
                        return Err(BAD);
                    }
                }
                Self::Compare(a, *operator, b)
            }
            Filter::IsNull(v, n) => Self::Null(op(v)?, *n),
            Filter::And(l, r) => Self::And(
                Box::new(Self::bind(tables, l, args)?),
                Box::new(Self::bind(tables, r, args)?),
            ),
            Filter::Or(l, r) => Self::Or(
                Box::new(Self::bind(tables, l, args)?),
                Box::new(Self::bind(tables, r, args)?),
            ),
        })
    }

    // Only an equality that is required for the whole predicate can limit
    // the inner rows. Choosing an index inside an OR would discard matches.
    fn join(&self, source: usize) -> Option<(Column, usize)> {
        match self {
            Self::And(a, b) => a.join(source).or_else(|| b.join(source)),
            Self::Compare(Operand::Field(a), Op::Eq, Operand::Field(b)) => {
                if a.0 == source && b.0 < source {
                    Some((*b, a.1))
                } else if b.0 == source && a.0 < source {
                    Some((*a, b.1))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
    fn matches(&self, rows: &[&[FieldVal]]) -> bool {
        match self {
            Self::Null(v, not) => v
                .read(rows)
                .is_some_and(|v| matches!(v, FieldVal::Null) != *not),
            Self::And(a, b) => a.matches(rows) && b.matches(rows),
            Self::Or(a, b) => a.matches(rows) || b.matches(rows),
            Self::Compare(l, op, r) => {
                let (Some(a), Some(b)) = (l.read(rows), r.read(rows)) else {
                    return false;
                };
                if matches!(a, FieldVal::Null) || matches!(b, FieldVal::Null) {
                    return false;
                }
                let order = compare(a, b);
                match op {
                    Op::Eq => order.is_eq(),
                    Op::Ne => order.is_ne(),
                    Op::Lt => order.is_lt(),
                    Op::Gt => order.is_gt(),
                    Op::Le => order.is_le(),
                    Op::Ge => order.is_ge(),
                }
            }
        }
    }
}

fn bind<'a>(
    tables: &Tables<'_>,
    filter: &'a Option<Filter>,
    args: &'a [FieldVal],
) -> Result<Condition<'a>, u32> {
    filter
        .as_ref()
        .map(|f| Predicate::bind(tables, f, args))
        .transpose()
        .map(Condition)
}

pub(super) fn where_clause<'a>(
    tbl: &MsiTable,
    filter: &'a Option<Filter>,
    args: &'a [FieldVal],
) -> Result<Condition<'a>, u32> {
    bind(&[Cow::Borrowed(tbl)], filter, args)
}
impl Condition<'_> {
    pub(super) fn includes(&self, row: &[FieldVal]) -> bool {
        self.0
            .as_ref()
            .is_none_or(|condition| condition.matches(&[row]))
    }
}

struct Index<'a> {
    parent: Column,
    entries: HashMap<&'a FieldVal, Vec<usize>>,
}

struct Scan<'a> {
    tables: &'a Tables<'a>,
    filter: Condition<'a>,
    indexes: Vec<Option<Index<'a>>>,
    columns: &'a [Column],
    distinct: Option<HashSet<Vec<&'a FieldVal>>>,
    found: Vec<Vec<usize>>,
    steps: usize,
    budget: usize,
}

impl<'a> Scan<'a> {
    fn search(
        &mut self,
        rows: &mut Vec<&'a [FieldVal]>,
        indices: &mut Vec<usize>,
    ) -> Result<(), u32> {
        let depth = rows.len();
        if depth == self.tables.len() {
            if self
                .filter
                .0
                .as_ref()
                .is_some_and(|expr| !expr.matches(rows))
            {
                return Ok(());
            }
            if let Some(seen) = &mut self.distinct {
                let values = self
                    .columns
                    .iter()
                    .map(|&Column(t, c)| &rows[t][c])
                    .collect::<Vec<_>>();
                if !seen.insert(values) {
                    return Ok(());
                }
                self.budget = self
                    .budget
                    .checked_sub(8 * self.columns.len())
                    .ok_or(ERROR_OUTOFMEMORY)?;
            }
            for (row, table) in rows.iter().zip(self.tables) {
                for (v, c) in row.iter().zip(&table.columns) {
                    if c.is_key {
                        charge(&mut self.budget, v)?;
                    }
                }
                self.budget = self
                    .budget
                    .checked_sub(std::mem::size_of::<RowId>() + 32)
                    .ok_or(ERROR_OUTOFMEMORY)?;
            }
            self.found.push(indices.clone());
            return Ok(());
        }
        let table = &self.tables[depth];
        let candidates = match &self.indexes[depth] {
            Some(index) => {
                let Column(t, c) = index.parent;
                let key = &rows[t][c];
                index.entries.get(key).map_or(0, Vec::len)
            }
            None => table.rows.len(),
        };
        for cursor in 0..candidates {
            self.steps = self.steps.checked_sub(1).ok_or(ERROR_OUTOFMEMORY)?;
            let i = match &self.indexes[depth] {
                Some(index) => {
                    let Column(t, c) = index.parent;
                    index.entries[&rows[t][c]][cursor]
                }
                None => cursor,
            };
            rows.push(&table.rows[i]);
            indices.push(i);
            self.search(rows, indices)?;
            indices.pop();
            rows.pop();
        }
        Ok(())
    }
}

pub(super) fn run(
    db: &MsiDatabase,
    snapshots: &Snapshots,
    names: &[String],
    columns: &[Column],
    filter: &Option<Filter>,
    order: &[Name],
    distinct: bool,
    args: &[FieldVal],
) -> Result<Vec<Vec<RowId>>, u32> {
    let tables = names
        .iter()
        .map(|name| source(db, snapshots, name))
        .collect::<Result<Vec<_>, _>>()?;
    let predicate = bind(&tables, filter, args)?;
    let mut indexes = Vec::new();
    let mut budget = ROW_BUDGET;
    for (t, table) in tables.iter().enumerate() {
        if table.rows.iter().any(|r| r.len() != table.columns.len()) {
            return Err(FAILED);
        }
        let item = if let Some((parent, c)) = predicate.0.as_ref().and_then(|expr| expr.join(t)) {
            let estimate = table.rows.len().checked_mul(64).ok_or(ERROR_OUTOFMEMORY)?;
            budget = budget.checked_sub(estimate).ok_or(ERROR_OUTOFMEMORY)?;
            let mut entries: HashMap<&FieldVal, Vec<usize>> = HashMap::new();
            for (index, row) in table.rows.iter().enumerate() {
                if row[c] != FieldVal::Null {
                    entries.entry(&row[c]).or_default().push(index);
                }
            }
            Some(Index { parent, entries })
        } else {
            None
        };
        indexes.push(item);
    }
    let mut scan = Scan {
        tables: &tables,
        filter: predicate,
        indexes,
        columns,
        distinct: distinct.then(HashSet::new),
        found: Vec::new(),
        steps: 2_000_000,
        budget,
    };
    scan.search(&mut Vec::new(), &mut Vec::new())?;
    let mut found = scan.found;
    if !order.is_empty() {
        let keys = order
            .iter()
            .map(|name| resolve(&tables, name))
            .collect::<Result<Vec<_>, _>>()?;
        found.sort_by(|a, b| {
            for &Column(t, c) in &keys {
                let order = compare(&tables[t].rows[a[t]][c], &tables[t].rows[b[t]][c]);
                if !order.is_eq() {
                    return order;
                }
            }
            Ordering::Equal
        });
    }
    Ok(found
        .into_iter()
        .map(|values| {
            values
                .into_iter()
                .enumerate()
                .map(|(t, index)| RowId::new(&db.sql, &tables[t], index))
                .collect()
        })
        .collect())
}
