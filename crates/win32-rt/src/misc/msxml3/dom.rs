// Ported from Wine 11.23 dlls/msxml3/ (LGPL-2.1-or-later)
//! Pure-Rust XML 1.0 DOM tree, parser, serializer, and XPath 1.0 evaluator
//! shared across `msxml.dll`, `msxml2.dll`, `msxml3.dll`, `msxml4.dll`, and `msxml6.dll`.

use super::budget::Arena;
use super::handles661::DocHandleTable;
use super::rowset662::ExternalRowset;
use crate::types::{E_FAIL, E_NOTIMPL, E_OUTOFMEMORY, HRESULT};
use std::collections::HashMap;

pub const NODE_ELEMENT: i32 = 1;
pub const NODE_ATTRIBUTE: i32 = 2;
pub const NODE_TEXT: i32 = 3;
pub const NODE_CDATA_SECTION: i32 = 4;
pub const NODE_ENTITY_REFERENCE: i32 = 5;
pub const NODE_ENTITY: i32 = 6;
pub const NODE_PROCESSING_INSTRUCTION: i32 = 7;
pub const NODE_COMMENT: i32 = 8;
pub const NODE_DOCUMENT: i32 = 9;
pub const NODE_DOCUMENT_TYPE: i32 = 10;
pub const NODE_DOCUMENT_FRAGMENT: i32 = 11;
pub const NODE_NOTATION: i32 = 12;

pub const XML_E_INVALIDATROOTLEVEL: i32 = 0xC00C_E555u32 as i32;
pub const XML_E_SYNTAX: i32 = 0xC00C_E556u32 as i32;
pub const XML_E_UNCLOSEDTAG: i32 = 0xC00C_E557u32 as i32;
pub const XML_E_MISMATCHEDTAG: i32 = 0xC00C_E558u32 as i32;
pub const XML_E_DUPLICATEATTR: i32 = 0xC00C_E559u32 as i32;
pub const XML_E_MISSINGROOT: i32 = 0xC00C_E55Au32 as i32;

/// `SetDOMFlags` bit 0: bypass XML 1.0 single-root-element check under `NODE_DOCUMENT`.
pub const DOM_FLAG_ALLOW_MULTI_ROOT: u32 = 0x1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomMutateError {
    Invalid,
    InvalidAtRootLevel,
}

pub type NodeId = usize;

#[derive(Clone, Debug, Default)]
pub struct ParseErrorInfo {
    pub error_code: i32,
    pub url: String,
    pub reason: String,
    pub src_text: String,
    pub line: i32,
    pub linepos: i32,
    pub filepos: i32,
}

impl From<HRESULT> for ParseErrorInfo {
    fn from(error_code: HRESULT) -> Self {
        Self { error_code, ..Self::default() }
    }
}

#[derive(Clone, Debug)]
pub struct XmlNode {
    pub id: NodeId,
    pub kind: i32,
    pub name: String,
    pub value: String,
    pub namespace_uri: String,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub attrs: Vec<NodeId>,
}

impl XmlNode {
    pub fn prefix(&self) -> &str {
        if self.kind == NODE_ELEMENT || self.kind == NODE_ATTRIBUTE {
            if let Some((p, _)) = self.name.split_once(':') {
                return p;
            }
        }
        ""
    }

    pub fn base_name(&self) -> &str {
        if self.kind == NODE_ELEMENT || self.kind == NODE_ATTRIBUTE {
            if let Some((_, local)) = self.name.split_once(':') {
                return local;
            }
            return &self.name;
        }
        if self.kind == NODE_PROCESSING_INSTRUCTION {
            return &self.name;
        }
        ""
    }

    pub fn node_type_string(&self) -> &'static str {
        match self.kind {
            NODE_ELEMENT => "element",
            NODE_ATTRIBUTE => "attribute",
            NODE_TEXT => "text",
            NODE_CDATA_SECTION => "cdatasection",
            NODE_ENTITY_REFERENCE => "entityreference",
            NODE_ENTITY => "entity",
            NODE_PROCESSING_INSTRUCTION => "processinginstruction",
            NODE_COMMENT => "comment",
            NODE_DOCUMENT => "document",
            NODE_DOCUMENT_TYPE => "documenttype",
            NODE_DOCUMENT_FRAGMENT => "documentfragment",
            NODE_NOTATION => "notation",
            _ => "invalid",
        }
    }
}

/// Complete DOM document arena.
#[derive(Debug)]
pub struct XmlDocument {
    pub nodes: Arena<XmlNode>,
    pub(super) rowset: Option<ExternalRowset>,
    pub root_id: NodeId,
    pub doc_epoch: u64,
    pub dom_flags: u32,
    pub(super) handles: DocHandleTable,
    pub parse_error: ParseErrorInfo,
    pub url: String,
    pub async_mode: bool,
    pub validate_on_parse: bool,
    pub resolve_externals: bool,
    pub preserve_whitespace: bool,
    pub properties: HashMap<String, String>,
    pub selection_namespaces: HashMap<String, String>,
}

impl XmlDocument {
    pub fn new() -> Result<Self, HRESULT> {
        let mut nodes = Arena::new(1)?;
        let root = XmlNode {
            id: 0,
            kind: NODE_DOCUMENT,
            name: "#document".to_string(),
            value: String::new(),
            namespace_uri: String::new(),
            parent: None,
            children: Vec::new(),
            attrs: Vec::new(),
        };
        let mut props = HashMap::new();
        props.insert("SelectionLanguage".to_string(), "XPath".to_string());
        nodes.push(root)?;
        Ok(Self {
            nodes,
            rowset: None,
            root_id: 0,
            doc_epoch: 1,
            dom_flags: 0,
            handles: DocHandleTable::default(),
            parse_error: ParseErrorInfo::default(),
            url: String::new(),
            async_mode: true,
            validate_on_parse: true,
            resolve_externals: true,
            preserve_whitespace: false,
            properties: props,
            selection_namespaces: HashMap::new(),
        })
    }

    pub fn alloc_node(&mut self, kind: i32, name: String, value: String, ns_uri: String) -> Result<NodeId, HRESULT> {
        let id = self.nodes.len();
        // The attached accessor can back one resident page. Crossing a
        // page boundary needs the external SQLXML page codec.
        if self.rowset.is_some() && id >= 250 {
            return Err(E_NOTIMPL);
        }
        self.nodes.push(XmlNode {
            id,
            kind,
            name,
            value,
            namespace_uri: ns_uri,
            parent: None,
            children: Vec::new(),
            attrs: Vec::new(),
        })?;
        Ok(id)
    }

    pub fn get(&self, id: NodeId) -> Option<&XmlNode> {
        self.nodes.get(id)
    }

    pub fn is_live_node(&self, doc_epoch: u64, id: NodeId) -> bool {
        if id == self.root_id {
            self.nodes.get(id).is_some()
        } else {
            self.doc_epoch == doc_epoch && self.nodes.get(id).is_some()
        }
    }

    pub fn get_live(&self, doc_epoch: u64, id: NodeId) -> Option<&XmlNode> {
        if self.is_live_node(doc_epoch, id) {
            self.nodes.get(id)
        } else {
            None
        }
    }

    pub fn get_live_mut(&mut self, doc_epoch: u64, id: NodeId) -> Option<&mut XmlNode> {
        if self.is_live_node(doc_epoch, id) {
            self.nodes.get_mut(id)
        } else {
            None
        }
    }

    pub fn document_element(&self) -> Option<NodeId> {
        self.nodes[self.root_id]
            .children
            .iter()
            .copied()
            .find(|&cid| self.nodes[cid].kind == NODE_ELEMENT)
    }

    pub fn set_document_element(&mut self, elem: Option<NodeId>) -> Result<(), DomMutateError> {
        match (self.document_element(), elem) {
            (Some(old), Some(new)) => self.try_replace_child(self.root_id, new, old),
            (None, Some(new)) => self.try_append_child(self.root_id, new),
            (Some(old), None) => {
                self.remove_child(self.root_id, old);
                Ok(())
            }
            (None, None) => Ok(()),
        }
    }

    pub fn detach(&mut self, child: NodeId) {
        if let Some(parent) = self.nodes.get(child).and_then(|n| n.parent) {
            if let Some(p) = self.nodes.get_mut(parent) {
                p.children.retain(|&c| c != child);
                p.attrs.retain(|&a| a != child);
            }
            self.nodes[child].parent = None;
        }
    }

    fn check_insertion(
        &self,
        parent: NodeId,
        incoming: NodeId,
        replacing: Option<NodeId>,
    ) -> Result<(), DomMutateError> {
        if matches!(self.nodes[incoming].kind, NODE_DOCUMENT | NODE_ATTRIBUTE) {
            return Err(DomMutateError::Invalid);
        }
        if self.nodes[parent].kind == NODE_ATTRIBUTE
            && !matches!(self.nodes[incoming].kind, NODE_TEXT | NODE_ENTITY_REFERENCE)
        {
            return Err(DomMutateError::Invalid);
        }
        // Check before detaching any node, including fragment children.
        let mut ancestor = Some(parent);
        while let Some(id) = ancestor {
            if id == incoming {
                return Err(DomMutateError::Invalid);
            }
            ancestor = self.nodes[id].parent;
        }
        if self.nodes[parent].kind != NODE_DOCUMENT {
            return Ok(());
        }
        if (self.dom_flags & DOM_FLAG_ALLOW_MULTI_ROOT) != 0 {
            return Ok(());
        }
        let incoming_elems = if self.nodes[incoming].kind == NODE_ELEMENT {
            1usize
        } else if self.nodes[incoming].kind == NODE_DOCUMENT_FRAGMENT {
            self.nodes[incoming]
                .children
                .iter()
                .filter(|&&fc| self.nodes[fc].kind == NODE_ELEMENT)
                .count()
        } else {
            0usize
        };
        if incoming_elems == 0 {
            return Ok(());
        }
        let existing_elems = self.nodes[parent]
            .children
            .iter()
            .filter(|&&cid| {
                self.nodes[cid].kind == NODE_ELEMENT
                    && Some(cid) != replacing
                    && cid != incoming
            })
            .count();
        if existing_elems + incoming_elems > 1 {
            return Err(DomMutateError::InvalidAtRootLevel);
        }
        Ok(())
    }

    pub fn try_append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), DomMutateError> {
        if parent >= self.nodes.len() || child >= self.nodes.len() || parent == child {
            return Err(DomMutateError::Invalid);
        }
        self.check_insertion(parent, child, None)?;
        if self.nodes[child].kind == NODE_DOCUMENT_FRAGMENT {
            let frag_children = self.nodes[child].children.clone();
            for fc in frag_children {
                self.detach(fc);
                self.nodes[fc].parent = Some(parent);
                self.nodes[parent].children.push(fc);
            }
            return Ok(());
        }
        self.detach(child);
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.push(child);
        Ok(())
    }

    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> bool {
        self.try_append_child(parent, child).is_ok()
    }

    pub fn try_insert_before(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        ref_child: Option<NodeId>,
    ) -> Result<(), DomMutateError> {
        let Some(ref_id) = ref_child else {
            return self.try_append_child(parent, new_child);
        };
        if parent >= self.nodes.len() || new_child >= self.nodes.len() || parent == new_child {
            return Err(DomMutateError::Invalid);
        }
        let Some(pos) = self.nodes[parent].children.iter().position(|&c| c == ref_id) else {
            return Err(DomMutateError::Invalid);
        };
        if new_child == ref_id {
            return Ok(());
        }
        self.check_insertion(parent, new_child, None)?;
        if self.nodes[new_child].kind == NODE_DOCUMENT_FRAGMENT {
            let frag_children = self.nodes[new_child].children.clone();
            let mut insert_at = pos;
            for fc in frag_children {
                self.detach(fc);
                self.nodes[fc].parent = Some(parent);
                self.nodes[parent].children.insert(insert_at, fc);
                insert_at += 1;
            }
            return Ok(());
        }
        self.detach(new_child);
        let pos = self.nodes[parent]
            .children
            .iter()
            .position(|&c| c == ref_id)
            .unwrap_or(self.nodes[parent].children.len());
        self.nodes[new_child].parent = Some(parent);
        self.nodes[parent].children.insert(pos, new_child);
        Ok(())
    }

    pub fn insert_before(&mut self, parent: NodeId, new_child: NodeId, ref_child: Option<NodeId>) -> bool {
        self.try_insert_before(parent, new_child, ref_child).is_ok()
    }

    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> bool {
        if parent >= self.nodes.len() || child >= self.nodes.len() {
            return false;
        }
        let before = self.nodes[parent].children.len();
        self.nodes[parent].children.retain(|&c| c != child);
        if self.nodes[parent].children.len() < before {
            self.nodes[child].parent = None;
            true
        } else {
            false
        }
    }

    pub fn try_replace_child(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        old_child: NodeId,
    ) -> Result<(), DomMutateError> {
        if parent >= self.nodes.len()
            || new_child >= self.nodes.len()
            || old_child >= self.nodes.len()
            || parent == new_child
        {
            return Err(DomMutateError::Invalid);
        }
        let Some(pos) = self.nodes[parent].children.iter().position(|&c| c == old_child) else {
            return Err(DomMutateError::Invalid);
        };
        if new_child == old_child {
            return Ok(());
        }
        self.check_insertion(parent, new_child, Some(old_child))?;
        if self.nodes[new_child].kind == NODE_DOCUMENT_FRAGMENT {
            let frag_children = self.nodes[new_child].children.clone();
            self.nodes[old_child].parent = None;
            self.nodes[parent].children.remove(pos);
            let mut insert_at = pos;
            for fc in frag_children {
                self.detach(fc);
                self.nodes[fc].parent = Some(parent);
                self.nodes[parent].children.insert(insert_at, fc);
                insert_at += 1;
            }
            return Ok(());
        }
        self.detach(new_child);
        let pos = self.nodes[parent]
            .children
            .iter()
            .position(|&c| c == old_child)
            .unwrap_or(pos);
        self.nodes[old_child].parent = None;
        self.nodes[new_child].parent = Some(parent);
        self.nodes[parent].children[pos] = new_child;
        Ok(())
    }

    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> Result<NodeId, HRESULT> {
        let checkpoint = self.nodes.checkpoint();
        let result = self.copy_subtree(id, deep);
        if result.is_err() {
            self.nodes.rollback(checkpoint);
        }
        result
    }

    fn copy_subtree(&mut self, id: NodeId, deep: bool) -> Result<NodeId, HRESULT> {
        let src = self.nodes.get(id).ok_or(E_FAIL)?.clone();
        let copy = self.alloc_node(src.kind, src.name, src.value, src.namespace_uri)?;
        for aid in src.attrs {
            let a_copy = self.copy_subtree(aid, true)?;
            self.nodes[a_copy].parent = Some(copy);
            self.nodes[copy].attrs.push(a_copy);
        }
        if deep {
            for cid in src.children {
                let c_copy = self.copy_subtree(cid, true)?;
                self.nodes[c_copy].parent = Some(copy);
                self.nodes[copy].children.push(c_copy);
            }
        }
        Ok(copy)
    }

    pub fn set_attribute(&mut self, elem_id: NodeId, name: &str, value: &str) -> Result<NodeId, HRESULT> {
        if self.nodes.get(elem_id).ok_or(E_FAIL)?.kind != NODE_ELEMENT {
            return Err(E_FAIL);
        }
        let existing = self.nodes[elem_id]
            .attrs
            .iter()
            .copied()
            .find(|&aid| self.nodes[aid].name == name);
        if let Some(aid) = existing {
            self.nodes[aid].value = value.to_string();
            return Ok(aid);
        }
        let aid = self.alloc_node(
            NODE_ATTRIBUTE,
            name.to_string(),
            value.to_string(),
            String::new(),
        )?;
        self.nodes[aid].parent = Some(elem_id);
        self.nodes[elem_id].attrs.push(aid);
        Ok(aid)
    }

    pub fn set_attribute_node(&mut self, elem_id: NodeId, attr_id: NodeId) -> Option<Option<NodeId>> {
        if self.nodes.get(elem_id)?.kind != NODE_ELEMENT
            || self.nodes.get(attr_id)?.kind != NODE_ATTRIBUTE
        {
            return None;
        }
        let mut ancestor = Some(elem_id);
        while let Some(id) = ancestor {
            if id == attr_id {
                return None;
            }
            ancestor = self.nodes[id].parent;
        }
        let name = self.nodes[attr_id].name.clone();
        self.detach(attr_id);
        let prev = self.nodes[elem_id]
            .attrs
            .iter()
            .copied()
            .find(|&aid| self.nodes[aid].name == name);
        if let Some(old_id) = prev {
            self.nodes[elem_id].attrs.retain(|&aid| aid != old_id);
            self.nodes[old_id].parent = None;
        }
        self.nodes[attr_id].parent = Some(elem_id);
        self.nodes[elem_id].attrs.push(attr_id);
        Some(prev)
    }

    pub fn get_attribute(&self, elem_id: NodeId, name: &str) -> Option<&str> {
        let node = self.nodes.get(elem_id)?;
        for &aid in &node.attrs {
            if self.nodes[aid].name == name {
                return Some(&self.nodes[aid].value);
            }
        }
        None
    }

    pub fn get_attribute_node(&self, elem_id: NodeId, name: &str) -> Option<NodeId> {
        let node = self.nodes.get(elem_id)?;
        node.attrs
            .iter()
            .copied()
            .find(|&aid| self.nodes[aid].name == name)
    }

    pub fn remove_attribute(&mut self, elem_id: NodeId, name: &str) -> Option<NodeId> {
        let aid = self.get_attribute_node(elem_id, name)?;
        self.nodes[elem_id].attrs.retain(|&x| x != aid);
        self.nodes[aid].parent = None;
        Some(aid)
    }

    pub fn sibling_prev(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.nodes.get(id)?.parent?;
        let children = &self.nodes[parent].children;
        let idx = children.iter().position(|&c| c == id)?;
        if idx > 0 {
            Some(children[idx - 1])
        } else {
            None
        }
    }

    pub fn sibling_next(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.nodes.get(id)?.parent?;
        let children = &self.nodes[parent].children;
        let idx = children.iter().position(|&c| c == id)?;
        children.get(idx + 1).copied()
    }

    pub fn text_content(&self, id: NodeId) -> String {
        let Some(node) = self.nodes.get(id) else {
            return String::new();
        };
        match node.kind {
            NODE_TEXT | NODE_CDATA_SECTION | NODE_ATTRIBUTE | NODE_COMMENT
            | NODE_PROCESSING_INSTRUCTION => node.value.clone(),
            NODE_ELEMENT | NODE_DOCUMENT | NODE_DOCUMENT_FRAGMENT => {
                let mut out = String::new();
                self.collect_text(id, &mut out);
                out
            }
            _ => String::new(),
        }
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        let node = &self.nodes[id];
        for &cid in &node.children {
            let child = &self.nodes[cid];
            match child.kind {
                NODE_TEXT | NODE_CDATA_SECTION => out.push_str(&child.value),
                NODE_ELEMENT | NODE_DOCUMENT_FRAGMENT => self.collect_text(cid, out),
                _ => {}
            }
        }
    }

    pub fn set_text_content(&mut self, id: NodeId, text: &str) -> Result<(), HRESULT> {
        let Some(kind) = self.nodes.get(id).map(|n| n.kind) else {
            return Err(E_FAIL);
        };
        match kind {
            NODE_TEXT | NODE_CDATA_SECTION | NODE_ATTRIBUTE | NODE_COMMENT
            | NODE_PROCESSING_INSTRUCTION => {
                self.nodes[id].value = text.to_string();
                Ok(())
            }
            NODE_ELEMENT | NODE_DOCUMENT_FRAGMENT => {
                let replacement = if text.is_empty() {
                    None
                } else {
                    Some(self.alloc_node(NODE_TEXT, "#text".to_string(), text.to_string(), String::new())?)
                };
                let old_children = std::mem::take(&mut self.nodes[id].children);
                for cid in old_children {
                    self.nodes[cid].parent = None;
                }
                if let Some(tid) = replacement {
                    self.append_child(id, tid);
                }
                Ok(())
            }
            _ => Err(E_FAIL),
        }
    }

    pub fn get_elements_by_tag_name(&self, root: NodeId, tag: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.collect_by_tag(root, tag, &mut out);
        out
    }

    fn collect_by_tag(&self, cur: NodeId, tag: &str, out: &mut Vec<NodeId>) {
        let children = &self.nodes[cur].children;
        for &cid in children {
            let node = &self.nodes[cid];
            if node.kind == NODE_ELEMENT && (tag == "*" || node.name == tag) {
                out.push(cid);
            }
            self.collect_by_tag(cid, tag, out);
        }
    }

    pub fn normalize_element(&mut self, elem_id: NodeId) {
        let children = self.nodes[elem_id].children.clone();
        let mut merged: Vec<NodeId> = Vec::new();
        for cid in children {
            let kind = self.nodes[cid].kind;
            if kind == NODE_TEXT {
                if self.nodes[cid].value.is_empty() {
                    self.nodes[cid].parent = None;
                    continue;
                }
                if let Some(&last_id) = merged.last() {
                    if self.nodes[last_id].kind == NODE_TEXT {
                        let extra = self.nodes[cid].value.clone();
                        self.nodes[last_id].value.push_str(&extra);
                        self.nodes[cid].parent = None;
                        continue;
                    }
                }
            } else if kind == NODE_ELEMENT {
                self.normalize_element(cid);
            }
            merged.push(cid);
        }
        self.nodes[elem_id].children = merged;
    }

    pub fn set_selection_namespaces(&mut self, spec: &str) {
        self.selection_namespaces.clear();
        let mut rest = spec.trim();
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("xmlns:") {
                if let Some(eq) = after.find('=') {
                    let prefix = after[..eq].trim();
                    let val_part = after[eq + 1..].trim_start();
                    let quote = val_part.chars().next();
                    if let Some(q @ ('\'' | '"')) = quote {
                        let inner = &val_part[1..];
                        if let Some(end) = inner.find(q) {
                            let uri = &inner[..end];
                            self.selection_namespaces
                                .insert(prefix.to_string(), uri.to_string());
                            rest = inner[end + 1..].trim_start();
                            continue;
                        }
                    }
                }
            }
            // Advance past next whitespace token
            if let Some(ws) = rest.find(char::is_whitespace) {
                rest = rest[ws..].trim_start();
            } else {
                break;
            }
        }
    }

    pub fn serialize_node(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write_xml(id, &mut out);
        out
    }

    fn write_xml(&self, id: NodeId, out: &mut String) {
        let Some(node) = self.nodes.get(id) else {
            return;
        };
        match node.kind {
            NODE_DOCUMENT | NODE_DOCUMENT_FRAGMENT => {
                for &cid in &node.children {
                    self.write_xml(cid, out);
                }
            }
            NODE_ELEMENT => {
                out.push('<');
                out.push_str(&node.name);
                for &aid in &node.attrs {
                    let a = &self.nodes[aid];
                    out.push(' ');
                    out.push_str(&a.name);
                    out.push_str("=\"");
                    push_escaped_attr(&a.value, out);
                    out.push('"');
                }
                if node.children.is_empty() {
                    out.push_str("/>");
                } else {
                    out.push('>');
                    for &cid in &node.children {
                        self.write_xml(cid, out);
                    }
                    out.push_str("</");
                    out.push_str(&node.name);
                    out.push('>');
                }
            }
            NODE_ATTRIBUTE => {
                out.push_str(&node.name);
                out.push_str("=\"");
                push_escaped_attr(&node.value, out);
                out.push('"');
            }
            NODE_TEXT => push_escaped_text(&node.value, out),
            NODE_CDATA_SECTION => {
                out.push_str("<![CDATA[");
                out.push_str(&node.value);
                out.push_str("]]>");
            }
            NODE_COMMENT => {
                out.push_str("<!--");
                out.push_str(&node.value);
                out.push_str("-->");
            }
            NODE_PROCESSING_INSTRUCTION => {
                out.push_str("<?");
                out.push_str(&node.name);
                if !node.value.is_empty() {
                    out.push(' ');
                    out.push_str(&node.value);
                }
                out.push_str("?>");
            }
            NODE_DOCUMENT_TYPE => {
                out.push_str("<!DOCTYPE ");
                out.push_str(&node.name);
                out.push('>');
            }
            _ => {}
        }
    }

    /// Replace document contents by parsing `xml_str`. Returns `true` on well-formed XML.
    pub fn load_xml(&mut self, xml_str: &str) -> Result<bool, HRESULT> {
        let next_epoch = self.doc_epoch.checked_add(1).ok_or(E_FAIL)?;

        let mut fresh = XmlDocument::new()?;
        fresh.doc_epoch = next_epoch;
        fresh.dom_flags = self.dom_flags;
        fresh.async_mode = self.async_mode;
        fresh.validate_on_parse = self.validate_on_parse;
        fresh.resolve_externals = self.resolve_externals;
        fresh.preserve_whitespace = self.preserve_whitespace;

        let mut parser = XmlParser::new(xml_str, &mut fresh)?;
        match parser.parse_document() {
            Ok(()) => {
                if self.rowset.is_some() && fresh.nodes.len() > 250 {
                    return Err(E_NOTIMPL);
                }
                fresh.rowset = self.rowset.take();
                fresh.properties = std::mem::take(&mut self.properties);
                fresh.selection_namespaces = std::mem::take(&mut self.selection_namespaces);
                *self = fresh;
                Ok(true)
            }
            Err(err) if err.error_code == E_OUTOFMEMORY => Err(E_OUTOFMEMORY),
            Err(err) => {
                self.doc_epoch = next_epoch;
                self.handles.invalidate_on_reload();
                self.nodes.truncate(1);
                self.nodes[0].children.clear();
                self.parse_error = err;
                Ok(false)
            }
        }
    }

    /// Evaluate an XPath expression relative to `context_id`.
    pub fn select_nodes(&self, context_id: NodeId, expr: &str) -> Result<Vec<NodeId>, &'static str> {
        eval_xpath(self, context_id, expr)
    }

    pub fn select_single_node(&self, context_id: NodeId, expr: &str) -> Result<Option<NodeId>, &'static str> {
        let list = eval_xpath(self, context_id, expr)?;
        Ok(list.into_iter().next())
    }
}

fn push_escaped_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

fn push_escaped_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

// ---------------------------------------------------------------------------
// XML 1.0 Parser
// ---------------------------------------------------------------------------

pub fn decode_xml_bytes(raw: &[u8]) -> String {
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&raw[3..]).into_owned();
    }
    if raw.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if raw.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    raw.iter().map(|&b| b as char).collect()
}

struct XmlParser<'a> {
    src: &'a str,
    chars: Arena<(usize, char)>,
    pos: usize,
    doc: &'a mut XmlDocument,
    ns_stack: Vec<HashMap<String, String>>,
}

impl<'a> XmlParser<'a> {
    fn new(src: &'a str, doc: &'a mut XmlDocument) -> Result<Self, HRESULT> {
        let mut chars = Arena::new(src.chars().count())?;
        for entry in src.char_indices() {
            chars.push(entry)?;
        }
        let mut base_ns = HashMap::new();
        base_ns.insert("xml".to_string(), "http://www.w3.org/XML/1998/namespace".to_string());
        Ok(Self {
            src,
            chars,
            pos: 0,
            doc,
            ns_stack: vec![base_ns],
        })
    }

    fn eof(&self) -> bool {
        self.pos >= self.chars.len()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).map(|&(_, c)| c)
    }

    fn starts_with(&self, pat: &str) -> bool {
        let mut idx = self.pos;
        for pc in pat.chars() {
            match self.chars.get(idx) {
                Some(&(_, c)) if c == pc => idx += 1,
                _ => return false,
            }
        }
        true
    }

    fn advance(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.chars.len());
    }

    fn skip_ws(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn err(&self, code: i32, reason: &str) -> ParseErrorInfo {
        let mut line = 1i32;
        let mut linepos = 1i32;
        let mut line_start = 0usize;
        let cur_idx = self.pos.min(self.chars.len());
        for i in 0..cur_idx {
            let (byte_idx, c) = self.chars[i];
            if c == '\n' {
                line += 1;
                linepos = 1;
                line_start = byte_idx + 1;
            } else {
                linepos += 1;
            }
        }
        let line_end = self
            .src
            .get(line_start..)
            .and_then(|s| s.find('\n').map(|o| line_start + o))
            .unwrap_or(self.src.len());
        let src_text = self
            .src
            .get(line_start..line_end)
            .unwrap_or("")
            .trim_end_matches('\r')
            .to_string();
        ParseErrorInfo {
            error_code: code,
            url: self.doc.url.clone(),
            reason: reason.to_string(),
            src_text,
            line,
            linepos,
            filepos: cur_idx as i32,
        }
    }

    fn resolve_ns(&self, prefix: &str) -> String {
        for frame in self.ns_stack.iter().rev() {
            if let Some(uri) = frame.get(prefix) {
                return uri.clone();
            }
        }
        String::new()
    }

    fn parse_name(&mut self) -> Result<String, ParseErrorInfo> {
        let start = self.pos;
        match self.peek() {
            Some(c) if is_name_start(c) => self.pos += 1,
            _ => return Err(self.err(XML_E_SYNTAX, "Expected XML name")),
        }
        while let Some(c) = self.peek() {
            if is_name_char(c) {
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok(self.chars[start..self.pos].iter().map(|&(_, c)| c).collect())
    }

    fn decode_entities(&self, raw: &str) -> Result<String, ParseErrorInfo> {
        let mut out = String::with_capacity(raw.len());
        let mut i = 0;
        let bytes = raw.as_bytes();
        while i < raw.len() {
            if bytes[i] == b'&' {
                let Some(semi_rel) = raw[i + 1..].find(';') else {
                    return Err(self.err(XML_E_SYNTAX, "Unterminated entity reference"));
                };
                let ent = &raw[i + 1..i + 1 + semi_rel];
                if let Some(num) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                    let cp = u32::from_str_radix(num, 16)
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or_else(|| self.err(XML_E_SYNTAX, "Invalid hex character reference"))?;
                    out.push(cp);
                } else if let Some(num) = ent.strip_prefix('#') {
                    let cp = num
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or_else(|| self.err(XML_E_SYNTAX, "Invalid decimal character reference"))?;
                    out.push(cp);
                } else {
                    match ent {
                        "amp" => out.push('&'),
                        "lt" => out.push('<'),
                        "gt" => out.push('>'),
                        "quot" => out.push('"'),
                        "apos" => out.push('\''),
                        _ => {
                            out.push('&');
                            out.push_str(ent);
                            out.push(';');
                        }
                    }
                }
                i += semi_rel + 2;
            } else {
                let ch = raw[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        Ok(out)
    }

    fn parse_document(&mut self) -> Result<(), ParseErrorInfo> {
        // Strip leading UTF-8 BOM if present as U+FEFF
        if self.peek() == Some('\u{FEFF}') {
            self.advance(1);
        }
        let mut root_count = 0usize;
        let root_id = self.doc.root_id;

        while !self.eof() {
            self.skip_ws();
            if self.eof() {
                break;
            }
            if self.starts_with("<?") {
                let pi = self.parse_pi()?;
                self.doc.append_child(root_id, pi);
            } else if self.starts_with("<!--") {
                let cm = self.parse_comment()?;
                self.doc.append_child(root_id, cm);
            } else if self.starts_with("<!DOCTYPE") {
                let dt = self.parse_doctype()?;
                self.doc.append_child(root_id, dt);
            } else if self.peek() == Some('<') {
                root_count += 1;
                if root_count > 1 {
                    return Err(self.err(XML_E_SYNTAX, "Only one top-level element is allowed"));
                }
                let el = self.parse_element()?;
                self.doc.append_child(root_id, el);
            } else {
                return Err(self.err(XML_E_SYNTAX, "Invalid content at top level of document"));
            }
        }
        if root_count == 0 {
            return Err(self.err(XML_E_MISSINGROOT, "XML document must have a top-level element"));
        }
        Ok(())
    }

    fn parse_pi(&mut self) -> Result<NodeId, ParseErrorInfo> {
        self.advance(2); // "<?"
        let target = self.parse_name()?;
        self.skip_ws();
        let start = self.pos;
        while !self.eof() && !self.starts_with("?>") {
            self.pos += 1;
        }
        if !self.starts_with("?>") {
            return Err(self.err(XML_E_SYNTAX, "Unterminated processing instruction"));
        }
        let data: String = self.chars[start..self.pos]
            .iter()
            .map(|&(_, c)| c)
            .collect::<String>()
            .trim_end()
            .to_string();
        self.advance(2);
        Ok(self
            .doc
            .alloc_node(NODE_PROCESSING_INSTRUCTION, target, data, String::new())?)
    }

    fn parse_comment(&mut self) -> Result<NodeId, ParseErrorInfo> {
        self.advance(4); // "<!--"
        let start = self.pos;
        while !self.eof() && !self.starts_with("-->") {
            self.pos += 1;
        }
        if !self.starts_with("-->") {
            return Err(self.err(XML_E_SYNTAX, "Unterminated XML comment"));
        }
        let text: String = self.chars[start..self.pos].iter().map(|&(_, c)| c).collect();
        self.advance(3);
        Ok(self
            .doc
            .alloc_node(NODE_COMMENT, "#comment".to_string(), text, String::new())?)
    }

    fn parse_cdata(&mut self) -> Result<NodeId, ParseErrorInfo> {
        self.advance(9); // "<![CDATA["
        let start = self.pos;
        while !self.eof() && !self.starts_with("]]>") {
            self.pos += 1;
        }
        if !self.starts_with("]]>") {
            return Err(self.err(XML_E_SYNTAX, "Unterminated CDATA section"));
        }
        let text: String = self.chars[start..self.pos].iter().map(|&(_, c)| c).collect();
        self.advance(3);
        Ok(self.doc.alloc_node(
            NODE_CDATA_SECTION,
            "#cdata-section".to_string(),
            text,
            String::new(),
        )?)
    }

    fn parse_doctype(&mut self) -> Result<NodeId, ParseErrorInfo> {
        self.advance(9); // "<!DOCTYPE"
        self.skip_ws();
        let name = self.parse_name()?;
        let mut depth = 0i32;
        let mut quote: Option<char> = None;
        while !self.eof() {
            let c = self.peek().unwrap();
            self.pos += 1;
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else {
                match c {
                    '"' | '\'' => quote = Some(c),
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    '>' if depth <= 0 => break,
                    _ => {}
                }
            }
        }
        Ok(self
            .doc
            .alloc_node(NODE_DOCUMENT_TYPE, name, String::new(), String::new())?)
    }

    fn parse_element(&mut self) -> Result<NodeId, ParseErrorInfo> {
        self.advance(1); // '<'
        let tag_name = self.parse_name()?;
        let mut raw_attrs: Vec<(String, String)> = Vec::new();
        let mut ns_frame: HashMap<String, String> = HashMap::new();

        loop {
            self.skip_ws();
            if self.starts_with("/>") || self.peek() == Some('>') {
                break;
            }
            if self.eof() {
                return Err(self.err(XML_E_UNCLOSEDTAG, "Unexpected EOF in start tag"));
            }
            let attr_name = self.parse_name()?;
            if raw_attrs.iter().any(|(k, _)| k == &attr_name) {
                return Err(self.err(XML_E_DUPLICATEATTR, "Duplicate attribute name"));
            }
            self.skip_ws();
            if self.peek() != Some('=') {
                return Err(self.err(XML_E_SYNTAX, "Expected '=' after attribute name"));
            }
            self.advance(1);
            self.skip_ws();
            let quote = match self.peek() {
                Some(q @ ('"' | '\'')) => {
                    self.advance(1);
                    q
                }
                _ => return Err(self.err(XML_E_SYNTAX, "Expected quoted attribute value")),
            };
            let val_start = self.pos;
            while let Some(c) = self.peek() {
                if c == quote {
                    break;
                }
                if c == '<' {
                    return Err(self.err(XML_E_SYNTAX, "'<' not allowed in attribute value"));
                }
                self.pos += 1;
            }
            if self.peek() != Some(quote) {
                return Err(self.err(XML_E_SYNTAX, "Unterminated attribute value"));
            }
            let raw_val: String = self.chars[val_start..self.pos]
                .iter()
                .map(|&(_, c)| c)
                .collect();
            self.advance(1);
            let decoded = self.decode_entities(&raw_val)?;
            if attr_name == "xmlns" {
                ns_frame.insert(String::new(), decoded.clone());
            } else if let Some(pfx) = attr_name.strip_prefix("xmlns:") {
                ns_frame.insert(pfx.to_string(), decoded.clone());
            }
            raw_attrs.push((attr_name, decoded));
        }

        let self_closing = if self.starts_with("/>") {
            self.advance(2);
            true
        } else if self.peek() == Some('>') {
            self.advance(1);
            false
        } else {
            return Err(self.err(XML_E_UNCLOSEDTAG, "Expected '>' or '/>'"));
        };

        self.ns_stack.push(ns_frame);
        let elem_ns = if let Some((pfx, _)) = tag_name.split_once(':') {
            self.resolve_ns(pfx)
        } else {
            self.resolve_ns("")
        };
        let elem_id = self
            .doc
            .alloc_node(NODE_ELEMENT, tag_name.clone(), String::new(), elem_ns)?;

        for (aname, aval) in raw_attrs {
            let attr_ns = if aname == "xmlns" || aname.starts_with("xmlns:") {
                "http://www.w3.org/2000/xmlns/".to_string()
            } else if let Some((pfx, _)) = aname.split_once(':') {
                self.resolve_ns(pfx)
            } else {
                String::new()
            };
            let aid = self.doc.alloc_node(NODE_ATTRIBUTE, aname, aval, attr_ns)?;
            self.doc.nodes[aid].parent = Some(elem_id);
            self.doc.nodes[elem_id].attrs.push(aid);
        }

        if !self_closing {
            loop {
                if self.eof() {
                    self.ns_stack.pop();
                    return Err(self.err(XML_E_UNCLOSEDTAG, "Unclosed XML element"));
                }
                if self.starts_with("</") {
                    self.advance(2);
                    let close_name = self.parse_name()?;
                    self.skip_ws();
                    if self.peek() != Some('>') {
                        self.ns_stack.pop();
                        return Err(self.err(XML_E_SYNTAX, "Expected '>' in end tag"));
                    }
                    self.advance(1);
                    if close_name != tag_name {
                        self.ns_stack.pop();
                        return Err(self.err(XML_E_MISMATCHEDTAG, "Mismatched closing tag"));
                    }
                    break;
                } else if self.starts_with("<![CDATA[") {
                    let cd = self.parse_cdata()?;
                    self.doc.append_child(elem_id, cd);
                } else if self.starts_with("<!--") {
                    let cm = self.parse_comment()?;
                    self.doc.append_child(elem_id, cm);
                } else if self.starts_with("<?") {
                    let pi = self.parse_pi()?;
                    self.doc.append_child(elem_id, pi);
                } else if self.peek() == Some('<') {
                    let child = self.parse_element()?;
                    self.doc.append_child(elem_id, child);
                } else {
                    let tstart = self.pos;
                    while let Some(c) = self.peek() {
                        if c == '<' {
                            break;
                        }
                        self.pos += 1;
                    }
                    let raw_text: String = self.chars[tstart..self.pos]
                        .iter()
                        .map(|&(_, c)| c)
                        .collect();
                    let decoded = self.decode_entities(&raw_text)?;
                    if self.doc.preserve_whitespace || !decoded.chars().all(|c| c.is_whitespace()) {
                        let tid = self.doc.alloc_node(
                            NODE_TEXT,
                            "#text".to_string(),
                            decoded,
                            String::new(),
                        )?;
                        self.doc.append_child(elem_id, tid);
                    }
                }
            }
        }

        self.ns_stack.pop();
        Ok(elem_id)
    }
}

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == ':'
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | ':' | '-' | '.')
}

// ---------------------------------------------------------------------------
// XPath 1.0 Evaluator
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Axis {
    Child,
    DescendantOrSelf,
    Descendant,
    Attribute,
    SelfAxis,
    Parent,
    FollowingSibling,
    PrecedingSibling,
    Ancestor,
}

#[derive(Clone, Debug)]
struct Step {
    axis: Axis,
    node_test: String,
    predicates: Vec<String>,
}

fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut bracket = 0i32;
    let mut paren = 0i32;
    let mut quote: Option<char> = None;

    for (idx, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '[' => bracket += 1,
            ']' => bracket -= 1,
            '(' => paren += 1,
            ')' => paren -= 1,
            ch if ch == sep && bracket == 0 && paren == 0 => {
                parts.push(s[start..idx].to_string());
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(s[start..].to_string());
    parts
}

fn eval_xpath(doc: &XmlDocument, context_id: NodeId, expr: &str) -> Result<Vec<NodeId>, &'static str> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err("empty XPath expression");
    }
    let unions = split_top_level(trimmed, '|');
    let mut combined: Vec<NodeId> = Vec::new();
    for branch in unions {
        let part = branch.trim();
        if part.is_empty() {
            continue;
        }
        let nodes = eval_xpath_path(doc, context_id, part)?;
        for nid in nodes {
            if !combined.contains(&nid) {
                combined.push(nid);
            }
        }
    }
    Ok(combined)
}

fn parse_step(raw: &str, default_axis: Axis) -> Result<Step, &'static str> {
    let s = raw.trim();
    if s == "." {
        return Ok(Step {
            axis: Axis::SelfAxis,
            node_test: "*".to_string(),
            predicates: Vec::new(),
        });
    }
    if s == ".." {
        return Ok(Step {
            axis: Axis::Parent,
            node_test: "*".to_string(),
            predicates: Vec::new(),
        });
    }

    // Separate predicates `[...]` from head
    let mut head_end = s.len();
    let mut preds = Vec::new();
    let mut i = 0usize;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if head_end == s.len() {
                head_end = i;
            }
            let start = i + 1;
            let mut depth = 1i32;
            let mut quote: Option<u8> = None;
            i += 1;
            while i < bytes.len() && depth > 0 {
                let b = bytes[i];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'\'' || b == b'"' {
                    quote = Some(b);
                } else if b == b'[' {
                    depth += 1;
                } else if b == b']' {
                    depth -= 1;
                }
                i += 1;
            }
            if depth != 0 {
                return Err("unclosed '[' in XPath predicate");
            }
            preds.push(s[start..i - 1].trim().to_string());
        } else {
            i += 1;
        }
    }

    let head = s[..head_end].trim();
    let (axis, node_test) = if let Some(after) = head.strip_prefix('@') {
        (Axis::Attribute, after.trim().to_string())
    } else if let Some((ax, test)) = head.split_once("::") {
        let axis = match ax.trim() {
            "child" => Axis::Child,
            "descendant" => Axis::Descendant,
            "descendant-or-self" => Axis::DescendantOrSelf,
            "attribute" => Axis::Attribute,
            "self" => Axis::SelfAxis,
            "parent" => Axis::Parent,
            "following-sibling" => Axis::FollowingSibling,
            "preceding-sibling" => Axis::PrecedingSibling,
            "ancestor" => Axis::Ancestor,
            _ => return Err("unsupported XPath axis"),
        };
        (axis, test.trim().to_string())
    } else {
        (default_axis, head.to_string())
    };

    Ok(Step {
        axis,
        node_test,
        predicates: preds,
    })
}

fn eval_xpath_path(doc: &XmlDocument, context_id: NodeId, path: &str) -> Result<Vec<NodeId>, &'static str> {
    let mut cur: Vec<NodeId>;
    let mut rest = path;
    let mut steps: Vec<Step> = Vec::new();

    if let Some(after) = rest.strip_prefix("//") {
        cur = vec![doc.root_id];
        rest = after;
        let parts = split_path_steps(rest)?;
        for (idx, (is_desc, seg)) in parts.into_iter().enumerate() {
            let axis = if idx == 0 || is_desc {
                Axis::DescendantOrSelf
            } else {
                Axis::Child
            };
            steps.push(parse_step(&seg, axis)?);
        }
    } else if let Some(after) = rest.strip_prefix('/') {
        cur = vec![doc.root_id];
        if after.is_empty() {
            return Ok(cur);
        }
        for (is_desc, seg) in split_path_steps(after)? {
            let axis = if is_desc {
                Axis::DescendantOrSelf
            } else {
                Axis::Child
            };
            steps.push(parse_step(&seg, axis)?);
        }
    } else {
        cur = vec![context_id];
        for (is_desc, seg) in split_path_steps(rest)? {
            let axis = if is_desc {
                Axis::DescendantOrSelf
            } else {
                Axis::Child
            };
            steps.push(parse_step(&seg, axis)?);
        }
    }

    for step in steps {
        let mut next_nodes: Vec<NodeId> = Vec::new();
        for &cid in &cur {
            let mut candidates = Vec::new();
            collect_axis(doc, cid, &step.axis, &mut candidates);
            let mut matched: Vec<NodeId> = candidates
                .into_iter()
                .filter(|&id| matches_node_test(doc, id, &step.axis, &step.node_test))
                .collect();
            for pred in &step.predicates {
                let total = matched.len();
                let mut filtered = Vec::new();
                for (i, &nid) in matched.iter().enumerate() {
                    if eval_predicate(doc, nid, i + 1, total, pred) {
                        filtered.push(nid);
                    }
                }
                matched = filtered;
            }
            for nid in matched {
                if !next_nodes.contains(&nid) {
                    next_nodes.push(nid);
                }
            }
        }
        cur = next_nodes;
        if cur.is_empty() {
            break;
        }
    }

    Ok(cur)
}

fn split_path_steps(s: &str) -> Result<Vec<(bool, String)>, &'static str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut is_desc = false;
    let mut bracket = 0i32;
    let mut paren = 0i32;
    let mut quote: Option<char> = None;
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut i = 0;

    while i < chars.len() {
        let (bidx, c) = chars[i];
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '[' => bracket += 1,
            ']' => bracket -= 1,
            '(' => paren += 1,
            ')' => paren -= 1,
            '/' if bracket == 0 && paren == 0 => {
                let seg = s[start..bidx].trim();
                if !seg.is_empty() {
                    out.push((is_desc, seg.to_string()));
                }
                if i + 1 < chars.len() && chars[i + 1].1 == '/' {
                    is_desc = true;
                    i += 2;
                    start = if i < chars.len() { chars[i].0 } else { s.len() };
                    continue;
                } else {
                    is_desc = false;
                    i += 1;
                    start = if i < chars.len() { chars[i].0 } else { s.len() };
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push((is_desc, tail.to_string()));
    }
    Ok(out)
}

fn collect_axis(doc: &XmlDocument, id: NodeId, axis: &Axis, out: &mut Vec<NodeId>) {
    let Some(node) = doc.get(id) else {
        return;
    };
    match axis {
        Axis::Child => out.extend_from_slice(&node.children),
        Axis::Attribute => out.extend_from_slice(&node.attrs),
        Axis::SelfAxis => out.push(id),
        Axis::Parent => {
            if let Some(p) = node.parent {
                out.push(p);
            }
        }
        Axis::Descendant => collect_descendants(doc, id, out),
        Axis::DescendantOrSelf => {
            out.push(id);
            collect_descendants(doc, id, out);
        }
        Axis::FollowingSibling => {
            if let Some(p) = node.parent {
                let ch = &doc.nodes[p].children;
                if let Some(pos) = ch.iter().position(|&c| c == id) {
                    out.extend_from_slice(&ch[pos + 1..]);
                }
            }
        }
        Axis::PrecedingSibling => {
            if let Some(p) = node.parent {
                let ch = &doc.nodes[p].children;
                if let Some(pos) = ch.iter().position(|&c| c == id) {
                    out.extend(ch[..pos].iter().rev().copied());
                }
            }
        }
        Axis::Ancestor => {
            let mut cur = node.parent;
            while let Some(p) = cur {
                out.push(p);
                cur = doc.nodes[p].parent;
            }
        }
    }
}

fn collect_descendants(doc: &XmlDocument, id: NodeId, out: &mut Vec<NodeId>) {
    for &cid in &doc.nodes[id].children {
        out.push(cid);
        collect_descendants(doc, cid, out);
    }
}

fn matches_node_test(doc: &XmlDocument, id: NodeId, axis: &Axis, test: &str) -> bool {
    let node = &doc.nodes[id];
    match test {
        "node()" => true,
        "text()" => node.kind == NODE_TEXT || node.kind == NODE_CDATA_SECTION,
        "comment()" => node.kind == NODE_COMMENT,
        "processing-instruction()" => node.kind == NODE_PROCESSING_INSTRUCTION,
        "*" => match axis {
            Axis::Attribute => node.kind == NODE_ATTRIBUTE,
            Axis::SelfAxis | Axis::Parent => true,
            _ => node.kind == NODE_ELEMENT,
        },
        name => {
            let want_kind = match axis {
                Axis::Attribute => NODE_ATTRIBUTE,
                _ => NODE_ELEMENT,
            };
            if node.kind != want_kind {
                return false;
            }
            if node.name == name {
                return true;
            }
            // Namespace-prefix matching via SelectionNamespaces
            if let Some((pfx, local)) = name.split_once(':') {
                if let Some(uri) = doc.selection_namespaces.get(pfx) {
                    return node.namespace_uri == *uri
                        && (local == "*" || node.base_name() == local);
                }
            }
            false
        }
    }
}

fn eval_predicate(doc: &XmlDocument, id: NodeId, pos: usize, total: usize, pred: &str) -> bool {
    let p = pred.trim();
    if p.is_empty() {
        return true;
    }
    // Positional integer predicate `[1]`
    if let Ok(idx) = p.parse::<usize>() {
        return pos == idx;
    }
    if p == "last()" {
        return pos == total;
    }
    // Boolean `or` / `and`
    if let Some((l, r)) = split_keyword(p, " or ") {
        return eval_predicate(doc, id, pos, total, l) || eval_predicate(doc, id, pos, total, r);
    }
    if let Some((l, r)) = split_keyword(p, " and ") {
        return eval_predicate(doc, id, pos, total, l) && eval_predicate(doc, id, pos, total, r);
    }
    if let Some(inner) = p.strip_prefix("not(").and_then(|s| s.strip_suffix(')')) {
        return !eval_predicate(doc, id, pos, total, inner);
    }
    if let Some(inner) = p.strip_prefix("contains(").and_then(|s| s.strip_suffix(')')) {
        let args = split_top_level(inner, ',');
        if args.len() == 2 {
            let a = eval_pred_str(doc, id, pos, total, &args[0]);
            let b = eval_pred_str(doc, id, pos, total, &args[1]);
            return a.contains(&b);
        }
    }
    if let Some(inner) = p.strip_prefix("starts-with(").and_then(|s| s.strip_suffix(')')) {
        let args = split_top_level(inner, ',');
        if args.len() == 2 {
            let a = eval_pred_str(doc, id, pos, total, &args[0]);
            let b = eval_pred_str(doc, id, pos, total, &args[1]);
            return a.starts_with(&b);
        }
    }

    for (op_str, op_id) in [("!=", 1), ("<=", 2), (">=", 3), ("=", 0), ("<", 4), (">", 5)] {
        if let Some((l, r)) = split_op(p, op_str) {
            let lv = eval_pred_str(doc, id, pos, total, l);
            let rv = eval_pred_str(doc, id, pos, total, r);
            if op_id >= 2 {
                if let (Ok(ln), Ok(rn)) = (lv.trim().parse::<f64>(), rv.trim().parse::<f64>()) {
                    return match op_id {
                        2 => ln <= rn,
                        3 => ln >= rn,
                        4 => ln < rn,
                        5 => ln > rn,
                        _ => false,
                    };
                }
            }
            return match op_id {
                0 => lv == rv,
                1 => lv != rv,
                2 => lv <= rv,
                3 => lv >= rv,
                4 => lv < rv,
                5 => lv > rv,
                _ => false,
            };
        }
    }

    // Node-set existence check (`[@attr]`, `[child]`)
    if let Some(aname) = p.strip_prefix('@') {
        return doc.get_attribute(id, aname.trim()).is_some();
    }
    eval_xpath(doc, id, p).map(|v| !v.is_empty()).unwrap_or(false)
}

fn eval_pred_str(doc: &XmlDocument, id: NodeId, pos: usize, total: usize, expr: &str) -> String {
    let e = expr.trim();
    if (e.starts_with('\'') && e.ends_with('\'') && e.len() >= 2)
        || (e.starts_with('"') && e.ends_with('"') && e.len() >= 2)
    {
        return e[1..e.len() - 1].to_string();
    }
    if e == "position()" {
        return pos.to_string();
    }
    if e == "last()" {
        return total.to_string();
    }
    if e == "." || e == "text()" {
        return doc.text_content(id);
    }
    if let Some(aname) = e.strip_prefix('@') {
        return doc
            .get_attribute(id, aname.trim())
            .unwrap_or("")
            .to_string();
    }
    if e.parse::<f64>().is_ok() {
        return e.to_string();
    }
    if let Ok(nodes) = eval_xpath(doc, id, e) {
        if let Some(&first) = nodes.first() {
            return doc.text_content(first);
        }
    }
    String::new()
}

fn split_keyword<'a>(s: &'a str, kw: &str) -> Option<(&'a str, &'a str)> {
    let mut quote: Option<char> = None;
    let mut paren = 0i32;
    for (idx, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' => paren += 1,
            ')' => paren -= 1,
            _ if paren == 0 && s[idx..].starts_with(kw) => {
                return Some((&s[..idx], &s[idx + kw.len()..]));
            }
            _ => {}
        }
    }
    None
}

fn split_op<'a>(s: &'a str, op: &str) -> Option<(&'a str, &'a str)> {
    let mut quote: Option<char> = None;
    let mut paren = 0i32;
    for (idx, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' => paren += 1,
            ')' => paren -= 1,
            _ if paren == 0 && s[idx..].starts_with(op) => {
                // Avoid splitting '=' inside '!=', '<=', '>='
                if op == "=" && idx > 0 {
                    let prev = s.as_bytes()[idx - 1];
                    if matches!(prev, b'!' | b'<' | b'>') {
                        continue;
                    }
                }
                return Some((&s[..idx], &s[idx + op.len()..]));
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::budget::{set_limit, used};
    use super::super::{
        create_dom_document_from_xml, doc_get_doc_element, doc_import_node, DomNodeInner,
    };
    use super::*;
    use crate::com::{com_call_release, ComObj};
    use crate::types::S_OK;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::null_mut;

    struct LimitGuard;

    impl Drop for LimitGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = set_limit(0);
            }
        }
    }

    #[test]
    fn failed_clone_rolls_back_growth_and_preserves_spare_capacity() {
        let _guard = LimitGuard;
        let node_bytes = size_of::<XmlNode>() as i32;
        unsafe {
            assert_eq!(set_limit(0), S_OK);
            assert_eq!(used(), 0);

            // 1. Failed clone hitting OOM after using spare slot preserves len, cap, and budget.
            assert_eq!(set_limit(4 * node_bytes), S_OK);
            let mut doc = XmlDocument::new().unwrap();
            let root = doc
                .alloc_node(NODE_ELEMENT, "root".into(), String::new(), String::new())
                .unwrap();
            let child = doc
                .alloc_node(NODE_ELEMENT, "child".into(), String::new(), String::new())
                .unwrap();
            doc.append_child(0, root);
            doc.append_child(root, child);
            assert_eq!(doc.nodes.len(), 3);
            assert_eq!(doc.nodes.capacity(), 4);
            assert_eq!(used(), 4 * node_bytes);

            assert_eq!(doc.clone_node(root, true), Err(E_OUTOFMEMORY));
            assert_eq!(doc.nodes.len(), 3);
            assert_eq!(doc.nodes.capacity(), 4);
            assert_eq!(used(), 4 * node_bytes);
            drop(doc);
            assert_eq!(used(), 0);

            // 2. Clone that grows capacity (2 -> 4) then fails mid-subtree refunds exact growth.
            assert_eq!(set_limit(8 * node_bytes), S_OK);
            let mut doc = XmlDocument::new().unwrap();
            let root = doc
                .alloc_node(NODE_ELEMENT, "root".into(), String::new(), String::new())
                .unwrap();
            doc.append_child(0, root);
            doc.nodes[root].children.push(999); // forces E_FAIL after cloning root grows 2 -> 4
            assert_eq!(doc.nodes.len(), 2);
            assert_eq!(doc.nodes.capacity(), 2);
            assert_eq!(used(), 2 * node_bytes);

            assert_eq!(doc.clone_node(root, true), Err(E_FAIL));
            assert_eq!(doc.nodes.len(), 2);
            assert_eq!(doc.nodes.capacity(), 2);
            assert_eq!(used(), 2 * node_bytes);
            drop(doc);
            assert_eq!(used(), 0);
        }
    }

    #[test]
    fn failed_import_truncates_and_refunds_attempted_growth() {
        let _guard = LimitGuard;
        let node_bytes = size_of::<XmlNode>() as i32;
        let char_bytes = size_of::<(usize, char)>() as i32;
        unsafe {
            assert_eq!(set_limit(0), S_OK);
            assert_eq!(used(), 0);

            // Source document allocated while accounting is disabled stays uncharged.
            let src_xml = "<r><a/><b/><c/></r>";
            let src = create_dom_document_from_xml(src_xml);
            assert!(!src.is_null());
            assert_eq!(used(), 0);

            let mut src_el: *mut c_void = null_mut();
            assert_eq!(
                doc_get_doc_element(src as *mut ComObj<DomNodeInner>, &mut src_el),
                S_OK
            );
            assert!(!src_el.is_null());

            // Limit allows dst(2) + tmp parse peak(1 + 8 + chars) and dst growth 2 -> 4 (12 nodes),
            // but rejects dst growth 4 -> 8 (16 nodes) during copy_across_docs.
            let parse_peak = 11 * node_bytes + (src_xml.chars().count() as i32) * char_bytes;
            let limit = parse_peak.max(12 * node_bytes);
            assert!(limit < 16 * node_bytes);
            assert_eq!(set_limit(limit), S_OK);

            let dst = create_dom_document_from_xml("<d/>");
            assert!(!dst.is_null());
            assert_eq!(used(), 2 * node_bytes);

            let mut imported: *mut c_void = null_mut();
            assert_eq!(
                doc_import_node(
                    dst as *mut ComObj<DomNodeInner>,
                    src_el,
                    -1,
                    &mut imported,
                ),
                E_OUTOFMEMORY
            );
            assert!(imported.is_null());
            assert_eq!(used(), 2 * node_bytes);

            {
                let d = ComObj::inner(dst as *mut ComObj<DomNodeInner>)
                    .doc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                assert_eq!(d.nodes.len(), 2);
                assert_eq!(d.nodes.capacity(), 2);
                assert_eq!(d.serialize_node(0), "<d/>");
            }

            com_call_release(src_el);
            com_call_release(src);
            com_call_release(dst);
            assert_eq!(used(), 0);
        }
    }

    #[test]
    fn failed_parse_refunds_temp_and_truncated_arena_across_limit_toggles() {
        let _guard = LimitGuard;
        let node_bytes = size_of::<XmlNode>() as i32;
        let char_bytes = size_of::<(usize, char)>() as i32;
        unsafe {
            assert_eq!(set_limit(0), S_OK);
            assert_eq!(used(), 0);

            // 1. OOM mid-parse after temporary fresh.nodes grows (1 -> 2 -> 4) refunds all temp
            //    arenas and leaves the existing document intact.
            assert_eq!(set_limit(64 * node_bytes), S_OK);
            let mut doc = XmlDocument::new().unwrap();
            assert_eq!(doc.load_xml("<ok><a/></ok>"), Ok(true));
            assert_eq!(doc.nodes.len(), 3);
            assert_eq!(doc.nodes.capacity(), 4);
            assert_eq!(used(), 4 * node_bytes);

            let big_xml = "<big><a/><b/><c/><d/></big>";
            let oom_limit = 8 * node_bytes + (big_xml.chars().count() as i32) * char_bytes;
            assert_eq!(set_limit(oom_limit), S_OK);
            assert_eq!(doc.load_xml(big_xml), Err(E_OUTOFMEMORY));
            assert_eq!(used(), 4 * node_bytes);
            assert_eq!(doc.serialize_node(0), "<ok><a/></ok>");

            // 2. Malformed XML truncates existing doc to root node and refunds released capacity.
            assert_eq!(set_limit(64 * node_bytes), S_OK);
            assert_eq!(doc.load_xml("<ok><a/><b/><c/><d/></ok>"), Ok(true));
            assert_eq!(doc.nodes.len(), 6);
            assert_eq!(doc.nodes.capacity(), 8);
            assert_eq!(used(), 8 * node_bytes);

            assert_eq!(doc.load_xml("<bad><unclosed></bad>"), Ok(false));
            assert_eq!(doc.nodes.len(), 1);
            assert_eq!(doc.nodes.capacity(), 1);
            assert_eq!(used(), node_bytes);
            drop(doc);
            assert_eq!(used(), 0);

            // 3. Uncharged root + charged growth: malformed reload refunds only charged tail.
            assert_eq!(set_limit(0), S_OK);
            let mut doc = XmlDocument::new().unwrap();
            assert_eq!(used(), 0);

            assert_eq!(set_limit(32 * node_bytes), S_OK);
            let root = doc
                .alloc_node(NODE_ELEMENT, "root".into(), String::new(), String::new())
                .unwrap();
            assert!(doc.append_child(0, root));
            for name in ["a", "b"] {
                let id = doc
                    .alloc_node(NODE_ELEMENT, name.into(), String::new(), String::new())
                    .unwrap();
                assert!(doc.append_child(root, id));
            }
            assert_eq!(doc.nodes.len(), 4);
            assert_eq!(doc.nodes.capacity(), 4);
            assert_eq!(used(), 3 * node_bytes);

            assert_eq!(doc.load_xml("<bad>"), Ok(false));
            assert_eq!(doc.nodes.len(), 1);
            assert_eq!(doc.nodes.capacity(), 1);
            assert_eq!(used(), 0);
            drop(doc);
            assert_eq!(used(), 0);
        }
    }
}
