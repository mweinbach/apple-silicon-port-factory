// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dxof/parsing.c.
// Copyright 2008 Christian Costa. See LICENSE-LGPL-2.1.
//! Bind each input value to its declared member type. Object references
//! can only target a completed definition, so the resulting graph is acyclic.

use super::lexer::{Input, Token, Tokens};
use super::templates::{Dimension, Scalar, Schema, Templates, Type};
use super::{
    Guid, Hr, Node, BAD_ARRAY_SIZE, BAD_REFERENCE, E_OUTOFMEMORY, MAX_BYTES, MAX_DEPTH, MAX_NODES,
    PARSE_ERROR,
};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) struct Document {
    pub(super) roots: Vec<Arc<Node>>,
    pub(super) templates: Arc<Templates>,
    pub(super) names: HashMap<Vec<u8>, Option<Arc<Node>>>,
    pub(super) ids: HashMap<Guid, Arc<Node>>,
}

impl Document {
    pub(super) fn new(templates: Arc<Templates>) -> Self {
        Self {
            roots: Vec::new(),
            templates,
            names: HashMap::new(),
            ids: HashMap::new(),
        }
    }

    pub(super) fn index(&mut self, node: &Arc<Node>) -> Hr<()> {
        if node.id != Guid::ZERO {
            self.ids.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            if self.ids.insert(node.id, node.clone()).is_some() {
                return Err(BAD_REFERENCE);
            }
        }
        if !node.name.is_empty() {
            self.names.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            self.names
                .entry(node.name.clone())
                .and_modify(|hit| *hit = None)
                .or_insert_with(|| Some(node.clone()));
        }
        Ok(())
    }
}

struct Reader<'a> {
    tokens: Tokens<'a>,
    document: Document,
    dictionary: Arc<std::sync::OnceLock<Arc<Templates>>>,
    // Charge the expanded tree, not only physical input bytes. A sequence
    // of references to a previous parent must not create exponential work
    // in a downstream consumer that walks every edge.
    nodes: usize,
    bytes: usize,
    steps: usize,
}

#[derive(Default)]
struct Record {
    bytes: Vec<u8>,
    strings: Vec<Box<[u8]>>,
    counts: Vec<u32>,
}

impl Reader<'_> {
    fn append(&mut self, out: &mut Record, data: &[u8]) -> Hr<()> {
        self.bytes = self.bytes.checked_sub(data.len()).ok_or(E_OUTOFMEMORY)?;
        out.bytes
            .try_reserve(data.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        out.bytes.extend_from_slice(data);
        Ok(())
    }

    fn scalar(&mut self, out: &mut Record, ty: Scalar) -> Hr<u32> {
        let token = self.tokens.take()?;
        let mut counter = 0;
        match ty {
            Scalar::String => {
                let Token::String(value) = token else {
                    return Err(PARSE_ERROR);
                };
                let len = value.len().checked_add(1).ok_or(E_OUTOFMEMORY)?;
                self.bytes = self
                    .bytes
                    .checked_sub(len + size_of::<Box<[u8]>>())
                    .ok_or(E_OUTOFMEMORY)?;
                let mut storage = Vec::new();
                storage.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
                storage.extend_from_slice(value);
                storage.push(0);
                let stable = storage.into_boxed_slice();
                self.append(out, &(stable.as_ptr() as usize).to_le_bytes())?;
                out.strings.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                out.strings.push(stable);
            }
            Scalar::Real(width) => {
                let value = match token {
                    Token::Integer(i) => i as f64,
                    Token::Float(f) => f,
                    _ => return Err(PARSE_ERROR),
                };
                if !value.is_finite() {
                    return Err(PARSE_ERROR);
                }
                if width == 4 {
                    let value = value as f32;
                    if !value.is_finite() {
                        return Err(PARSE_ERROR);
                    }
                    self.append(out, &value.to_le_bytes())?;
                } else {
                    self.append(out, &value.to_le_bytes())?;
                }
            }
            Scalar::Unsigned(width) | Scalar::Signed(width) => {
                let Token::Integer(value) = token else {
                    return Err(PARSE_ERROR);
                };
                let bits = width * 8;
                let signed = matches!(ty, Scalar::Signed(_));
                // Binary integer lists consist of DWORDs. A negative
                // narrow integer may be widened with sign extension or
                // represented by the member's low bytes alone.
                let value = if signed && self.tokens.is_binary() {
                    i64::from(value as i32)
                } else {
                    value
                };
                let low = if signed { -(1i64 << (bits - 1)) } else { 0 };
                let high = if signed && !self.tokens.is_binary() {
                    1i64 << (bits - 1)
                } else {
                    1i64 << bits
                };
                if value < low || value >= high {
                    return Err(PARSE_ERROR);
                }
                counter = value as u32;
                self.append(out, &counter.to_le_bytes()[..width])?;
            }
        }
        self.tokens.separator(ty == Scalar::String)?;
        Ok(counter)
    }

    fn fields(&mut self, schema: &Schema, out: &mut Record) -> Hr<()> {
        // Reuse one set of counters per object, even for large arrays of
        // nested records such as MeshFace. Each element has its own scope.
        let base = out.counts.len();
        out.counts
            .try_reserve(schema.counters)
            .map_err(|_| E_OUTOFMEMORY)?;
        out.counts.resize(base + schema.counters, 0);
        for field in &schema.fields {
            let mut count = 1usize;
            for dim in &field.dimensions {
                let n = match *dim {
                    Dimension::Fixed(n) => n,
                    Dimension::Field(index) => *out.counts.get(base + index).ok_or(PARSE_ERROR)?,
                };
                count = count.checked_mul(n as usize).ok_or(BAD_ARRAY_SIZE)?;
            }
            self.steps = self.steps.checked_sub(count.max(1)).ok_or(BAD_ARRAY_SIZE)?;
            if matches!(&field.value, Type::Record(inner) if inner.fields.is_empty()) {
                continue;
            }
            for _ in 0..count {
                match &field.value {
                    Type::Primitive(ty) => {
                        let value = self.scalar(out, *ty)?;
                        if let Some(slot) = field.counter {
                            out.counts[base + slot] = value;
                        }
                    }
                    Type::Record(inner) => self.fields(inner, out)?,
                }
            }
        }
        out.counts.truncate(base);
        Ok(())
    }

    fn reference(&mut self, depth: usize) -> Hr<Arc<Node>> {
        self.tokens.expect(b'{')?;
        let name = self.tokens.word()?;
        let target = if let Token::Guid(id) = self.tokens.peek()? {
            self.tokens.take()?;
            self.document.ids.get(&id).filter(|node| node.name == name)
        } else {
            self.document.names.get(name).and_then(Option::as_ref)
        }
        .ok_or(BAD_REFERENCE)?;
        self.tokens.expect(b'}')?;
        if target.height + depth > MAX_DEPTH {
            return Err(BAD_REFERENCE);
        }
        self.nodes = self
            .nodes
            .checked_sub(target.expanded_nodes)
            .ok_or(BAD_REFERENCE)?;
        self.bytes = self
            .bytes
            .checked_sub(target.expanded_bytes)
            .ok_or(BAD_REFERENCE)?;
        Ok(Arc::new(Node {
            kind: target.kind,
            name: target.name.clone(),
            data: target.data.clone(),
            children: target.children.clone(),
            is_reference: true,
            dictionary: target.dictionary.clone(),
            id: target.id,
            strings: target.strings.clone(),
            height: target.height,
            expanded_nodes: target.expanded_nodes,
            expanded_bytes: target.expanded_bytes,
        }))
    }

    fn object(&mut self, depth: usize) -> Hr<Arc<Node>> {
        if depth >= MAX_DEPTH {
            return Err(PARSE_ERROR);
        }
        let before = (self.nodes, self.bytes);
        self.nodes = self.nodes.checked_sub(1).ok_or(E_OUTOFMEMORY)?;
        let schema = self.document.templates.get(self.tokens.word()?)?;
        let name = if let Token::Word(name) = self.tokens.peek()? {
            self.tokens.take()?;
            name
        } else {
            &[][..]
        };
        self.bytes = self
            .bytes
            .checked_sub(size_of::<Node>() + 2 * name.len())
            .ok_or(E_OUTOFMEMORY)?;
        self.tokens.expect(b'{')?;
        let id = if let Token::Guid(id) = self.tokens.peek()? {
            self.tokens.take()?;
            id
        } else {
            Guid::ZERO
        };
        let mut out = Record::default();
        self.fields(&schema, &mut out)?;
        let mut children = Vec::new();
        let mut height = 1;
        loop {
            let child = match self.tokens.peek()? {
                Token::Punct(b'}') => {
                    self.tokens.take()?;
                    break;
                }
                Token::Punct(b'{') => self.reference(depth + 1)?,
                Token::Word(_) => self.object(depth + 1)?,
                _ => return Err(PARSE_ERROR),
            };
            if !schema.accepts(child.kind, &self.document.templates) {
                return Err(PARSE_ERROR);
            }
            height = height.max(1 + child.height);
            children.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            children.push(child);
        }
        let node = Arc::new(Node {
            kind: schema.kind,
            id,
            name: name.to_vec(),
            data: out.bytes,
            children,
            is_reference: false,
            dictionary: self.dictionary.clone(),
            strings: out.strings.into(),
            height,
            expanded_nodes: before.0 - self.nodes,
            expanded_bytes: before.1 - self.bytes,
        });
        self.document.index(&node)?;
        Ok(node)
    }
}

pub(super) fn document(bytes: &[u8], templates: Arc<Templates>) -> Hr<Document> {
    let input = Input::open(bytes)?;
    let mut reader = Reader {
        tokens: input.tokens(),
        document: Document::new(templates),
        dictionary: Default::default(),
        nodes: MAX_NODES,
        bytes: MAX_BYTES,
        steps: input.step_limit(),
    };
    loop {
        match reader.tokens.peek()? {
            Token::Eof => {
                reader
                    .dictionary
                    .set(reader.document.templates.clone())
                    .map_err(|_| PARSE_ERROR)?;
                return Ok(reader.document);
            }
            Token::Word(word) if word.eq_ignore_ascii_case(b"template") => {
                reader.tokens.take()?;
                Arc::make_mut(&mut reader.document.templates).declaration(&mut reader.tokens)?;
            }
            Token::Word(_) => {
                let node = reader.object(0)?;
                reader
                    .document
                    .roots
                    .try_reserve(1)
                    .map_err(|_| E_OUTOFMEMORY)?;
                reader.document.roots.push(node);
            }
            _ => return Err(PARSE_ERROR),
        }
    }
}
