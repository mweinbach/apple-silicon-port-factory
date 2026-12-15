//! MSXML3 SP7 AMD64 DOM handle and document flag helpers (RVAs 83750,
//! 85da0, 838e0 and 6e310):
//! - `#6`  `GetDOMNodeFromHandle` -> [`msxml3_get_dom_node_from_handle`]
//! - `#7`  `GetDOMNodeHandle`     -> [`msxml3_get_dom_node_handle`]
//! - `#9`  `ReleaseDOMNodeHandle` -> [`msxml3_release_dom_node_handle`]
//! - `#10` `SetDOMFlags`          -> [`msxml3_set_dom_flags`]
//!
//! All caller-supplied COM pointers are validated exclusively through a private
//! live-object registry (never dereferenced unchecked), handles are bounded
//! opaque generation-tagged tokens (never host pointers), and document reloads
//! bump `doc_epoch` and invalidate handle tables to prevent handle or wrapper
//! revival.

use super::dom::{NodeId, XmlDocument, NODE_DOCUMENT};
use super::{create_node_wrapper_for_snapshot, SharedDoc};
use crate::kernel32::guest::OutputBatch;
use crate::thread::defer_lock;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// Upper bound on concurrently pinned distinct in-memory DOM node handles per document.
pub(super) const MAX_HANDLES_PER_DOC: usize = 4096;

/// Opaque handle bit layout (positive 64-bit `isize`, never `0` or `-1`, never a host pointer):
/// - bits 56..62: fixed non-zero tag `0x2A` (bit 63 = 0 -> always > 0)
/// - bits 16..55: monotonic 40-bit non-zero generation counter
/// - bits  0..15: bounded slot index `< MAX_HANDLES_PER_DOC`
const HANDLE_TAG_SHIFT: u32 = 56;
const HANDLE_TAG: u64 = 0x2A;
const HANDLE_GEN_SHIFT: u32 = 16;
const HANDLE_GEN_MASK: u64 = (1u64 << 40) - 1;
const HANDLE_SLOT_MASK: u64 = 0xFFFF;

static NEXT_WRAPPER_GEN: AtomicU64 = AtomicU64::new(1);
static NEXT_HANDLE_GEN: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Private live DOM COM wrapper registry (no unchecked COM pointer deref)
// ---------------------------------------------------------------------------

struct LiveDomEntry {
    wrapper_gen: u64,
    doc: Weak<Mutex<XmlDocument>>,
    doc_epoch: u64,
    node_id: NodeId,
    kind: i32,
}

pub(super) struct LiveDomCapture {
    wrapper_gen: u64,
    pub(super) doc: SharedDoc,
    pub(super) doc_epoch: u64,
    pub(super) node_id: NodeId,
    pub(super) kind: i32,
}

impl LiveDomCapture {
    /// A guest COM callback may have released the last reference to the
    /// original wrapper even though we still pin the shared document.
    pub(super) fn still_registered(&self, ptr: *mut c_void) -> bool {
        defer_lock(live_registry())
            .get(&(ptr as usize))
            .is_some_and(|entry| entry.wrapper_gen == self.wrapper_gen)
    }
}

static LIVE_DOM_OBJECTS: OnceLock<Mutex<HashMap<usize, LiveDomEntry>>> = OnceLock::new();

fn live_registry() -> &'static Mutex<HashMap<usize, LiveDomEntry>> {
    LIVE_DOM_OBJECTS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn next_wrapper_gen() -> u64 {
    loop {
        let g = NEXT_WRAPPER_GEN.fetch_add(1, Ordering::Relaxed);
        if g != 0 {
            return g;
        }
    }
}

pub(super) fn register_live_dom(
    addr: usize,
    wrapper_gen: u64,
    doc: &SharedDoc,
    doc_epoch: u64,
    node_id: NodeId,
    kind: i32,
) {
    let mut map = defer_lock(live_registry());
    map.insert(
        addr,
        LiveDomEntry {
            wrapper_gen,
            doc: Arc::downgrade(doc),
            doc_epoch,
            node_id,
            kind,
        },
    );
}

pub(super) fn unregister_live_dom(addr: usize, wrapper_gen: u64) {
    let mut map = defer_lock(live_registry());
    if map
        .get(&addr)
        .is_some_and(|entry| entry.wrapper_gen == wrapper_gen)
    {
        map.remove(&addr);
    }
}

/// Capture and pin a live `DomNodeInner` COM wrapper without dereferencing `ptr`.
pub(super) fn capture_live_dom(ptr: *mut c_void) -> Option<LiveDomCapture> {
    if ptr.is_null() {
        return None;
    }
    let addr = ptr as usize;
    let map = defer_lock(live_registry());
    let entry = map.get(&addr)?;
    let doc = entry.doc.upgrade()?;
    Some(LiveDomCapture {
        wrapper_gen: entry.wrapper_gen,
        doc,
        doc_epoch: entry.doc_epoch,
        node_id: entry.node_id,
        kind: entry.kind,
    })
}

fn capture_live_doc(ptr: *mut c_void) -> Option<SharedDoc> {
    let cap = capture_live_dom(ptr)?;
    if cap.kind == NODE_DOCUMENT && cap.node_id == 0 {
        Some(cap.doc)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Bounded per-document opaque DOM node handle table
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct HandleSlot {
    generation: u64,
    doc_epoch: u64,
    node_id: NodeId,
    pin_count: u32,
}

#[derive(Clone, Debug, Default)]
pub(super) struct DocHandleTable {
    slots: Vec<Option<HandleSlot>>,
    node_to_slot: HashMap<(u64, NodeId), usize>,
    active_count: usize,
}

fn encode_handle(slot_idx: usize, generation: u64) -> isize {
    debug_assert!(slot_idx < MAX_HANDLES_PER_DOC);
    debug_assert!(generation != 0 && generation <= HANDLE_GEN_MASK);
    let raw = (HANDLE_TAG << HANDLE_TAG_SHIFT)
        | ((generation & HANDLE_GEN_MASK) << HANDLE_GEN_SHIFT)
        | ((slot_idx as u64) & HANDLE_SLOT_MASK);
    raw as isize
}

fn decode_handle(handle: isize) -> Option<(usize, u64)> {
    if handle <= 0 {
        return None;
    }
    let raw = handle as u64;
    if (raw >> HANDLE_TAG_SHIFT) != HANDLE_TAG {
        return None;
    }
    let slot_idx = (raw & HANDLE_SLOT_MASK) as usize;
    let generation = (raw >> HANDLE_GEN_SHIFT) & HANDLE_GEN_MASK;
    if generation == 0 || slot_idx >= MAX_HANDLES_PER_DOC {
        return None;
    }
    Some((slot_idx, generation))
}

impl DocHandleTable {
    pub(super) fn pin(&mut self, doc_epoch: u64, node_id: NodeId) -> Result<isize, HRESULT> {
        if let Some(&slot_idx) = self.node_to_slot.get(&(doc_epoch, node_id)) {
            if let Some(Some(slot)) = self.slots.get_mut(slot_idx) {
                if slot.doc_epoch == doc_epoch && slot.node_id == node_id && slot.pin_count > 0 {
                    slot.pin_count = slot.pin_count.checked_add(1).ok_or(E_OUTOFMEMORY)?;
                    return Ok(encode_handle(slot_idx, slot.generation));
                }
            }
            self.node_to_slot.remove(&(doc_epoch, node_id));
        }

        if self.active_count >= MAX_HANDLES_PER_DOC {
            return Err(E_OUTOFMEMORY);
        }

        let slot_idx = if let Some(idx) = self.slots.iter().position(|s| s.is_none()) {
            idx
        } else {
            if self.slots.len() >= MAX_HANDLES_PER_DOC {
                return Err(E_OUTOFMEMORY);
            }
            let idx = self.slots.len();
            self.slots.push(None);
            idx
        };

        let generation = NEXT_HANDLE_GEN.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |g| {
            (g <= HANDLE_GEN_MASK).then_some(g + 1)
        }).map_err(|_| E_OUTOFMEMORY)?;
        self.slots[slot_idx] = Some(HandleSlot {
            generation,
            doc_epoch,
            node_id,
            pin_count: 1,
        });
        self.node_to_slot.insert((doc_epoch, node_id), slot_idx);
        self.active_count += 1;
        Ok(encode_handle(slot_idx, generation))
    }

    pub(super) fn resolve(&self, handle: isize, current_epoch: u64) -> Option<NodeId> {
        let (slot_idx, generation) = decode_handle(handle)?;
        let slot = self.slots.get(slot_idx)?.as_ref()?;
        if slot.generation == generation && slot.pin_count > 0 && slot.doc_epoch == current_epoch {
            Some(slot.node_id)
        } else {
            None
        }
    }

    pub(super) fn release(&mut self, handle: isize) {
        let Some((slot_idx, generation)) = decode_handle(handle) else {
            return;
        };
        let remove_key = match self.slots.get_mut(slot_idx) {
            Some(Some(slot)) if slot.generation == generation => {
                slot.pin_count = slot.pin_count.saturating_sub(1);
                if slot.pin_count == 0 {
                    Some((slot.doc_epoch, slot.node_id))
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(key) = remove_key {
            self.node_to_slot.remove(&key);
            self.slots[slot_idx] = None;
            self.active_count = self.active_count.saturating_sub(1);
        }
    }

    pub(super) fn invalidate_on_reload(&mut self) {
        self.slots.clear();
        self.node_to_slot.clear();
        self.active_count = 0;
    }

}

// ---------------------------------------------------------------------------
// Internal Win64 ABI entrypoints for ordinals #6, #7, #9, #10
// ---------------------------------------------------------------------------

/// Ordinal `#6`: `HRESULT WINAPI GetDOMNodeFromHandle(IUnknown *pDoc, INT_PTR handle, IXMLDOMNode **ppNode)`
pub(crate) unsafe extern "win64" fn msxml3_get_dom_node_from_handle(
    p_doc: *mut c_void,
    handle: isize,
    pp_node: *mut *mut c_void,
) -> HRESULT {
    if pp_node.is_null() {
        return E_POINTER;
    }
    let Some(out) = OutputBatch::capture([(pp_node as usize, 8)]) else {
        return E_POINTER;
    };
    if !out.publish([&[0; 8]]) {
        return E_POINTER;
    }

    let Some(doc) = capture_live_doc(p_doc) else {
        return E_INVALIDARG;
    };

    let resolved = {
        let d = defer_lock(&doc);
        if handle == -1 {
            d.nodes
                .get(d.root_id)
                .map(|n| (d.root_id, n.kind, d.doc_epoch))
        } else if handle == 0 {
            d.document_element()
                .and_then(|id| d.nodes.get(id).map(|n| (id, n.kind, d.doc_epoch)))
        } else {
            d.handles
                .resolve(handle, d.doc_epoch)
                .and_then(|id| d.nodes.get(id).map(|n| (id, n.kind, d.doc_epoch)))
        }
    };

    if let Some((nid, kind, epoch)) = resolved {
        let wrapper = create_node_wrapper_for_snapshot(doc, epoch, nid, kind);
        if !out.publish([&(wrapper as usize).to_le_bytes()]) {
            crate::com::com_release(wrapper.cast::<crate::com::ComObj<super::DomNodeInner>>());
            return E_POINTER;
        }
    }
    S_OK
}

/// Ordinal `#7`: `HRESULT WINAPI GetDOMNodeHandle(IXMLDOMNode *pNode, IXMLDOMNode *pRootElem, INT_PTR *pHandle)`
pub(crate) unsafe extern "win64" fn msxml3_get_dom_node_handle(
    p_node: *mut c_void,
    p_root_elem: *mut c_void,
    p_handle: *mut isize,
) -> HRESULT {
    if p_handle.is_null() {
        return E_POINTER;
    }
    let Some(out) = OutputBatch::capture([(p_handle as usize, 8)]) else {
        return E_POINTER;
    };
    if !out.publish([&[0; 8]]) {
        return E_POINTER;
    }

    let Some(node) = capture_live_dom(p_node) else {
        return E_INVALIDARG;
    };
    let root_opt = if p_root_elem.is_null() {
        None
    } else {
        match capture_live_dom(p_root_elem) {
            Some(r) => Some(r),
            None => return E_INVALIDARG,
        }
    };

    if node.kind == NODE_DOCUMENT && node.node_id == 0 {
        return if out.publish([&(-1isize).to_le_bytes()]) { S_OK } else { E_POINTER };
    }

    let handle_res = {
        let mut d = defer_lock(&node.doc);
        if !d.is_live_node(node.doc_epoch, node.node_id) {
            return E_FAIL;
        }
        // A foreign root can own an external rowset. Release its pin
        // after the document lock so teardown can reenter the DOM.
        if let Some(root) = &root_opt {
            if Arc::ptr_eq(&node.doc, &root.doc)
                && root.node_id == node.node_id
                && d.is_live_node(root.doc_epoch, root.node_id)
            {
                Ok(0isize)
            } else {
                d.handles.pin(node.doc_epoch, node.node_id)
            }
        } else {
            d.handles.pin(node.doc_epoch, node.node_id)
        }
    };

    match handle_res {
        Ok(h) => {
            if !out.publish([&h.to_le_bytes()]) {
                crate::thread::defer_lock(&node.doc).handles.release(h);
                return E_POINTER;
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

/// Ordinal `#9`: `HRESULT WINAPI ReleaseDOMNodeHandle(IUnknown *pDoc, INT_PTR handle)`
pub(crate) unsafe extern "win64" fn msxml3_release_dom_node_handle(
    p_doc: *mut c_void,
    handle: isize,
) -> HRESULT {
    let Some(doc) = capture_live_doc(p_doc) else {
        return E_INVALIDARG;
    };
    if handle != -1 && handle != 0 {
        let mut d = defer_lock(&doc);
        d.handles.release(handle);
    }
    S_OK
}

/// Ordinal `#10`: `HRESULT WINAPI SetDOMFlags(IUnknown *pDoc, DWORD dwFlags)`
pub(crate) unsafe extern "win64" fn msxml3_set_dom_flags(
    p_doc: *mut c_void,
    dw_flags: u32,
) -> HRESULT {
    let Some(doc) = capture_live_doc(p_doc) else {
        return E_INVALIDARG;
    };
    let mut d = defer_lock(&doc);
    d.dom_flags = dw_flags;
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::dom::{ParseErrorInfo, XML_E_INVALIDATROOTLEVEL};
    use super::super::{
        alloc_bstr_str, create_dom_document_from_xml, create_parse_error, doc_create_comment,
        doc_create_element, doc_create_fragment, doc_get_doc_element, doc_load_xml, dom_doc_vtbl,
        node_append_child, node_get_name, node_get_text, node_get_xml, node_insert_before,
        node_replace_child, node_select_single_node, DomNodeInner, VARIANT_FALSE, VARIANT_TRUE,
        VT_UNKNOWN,
    };
    use super::*;
    use crate::com::{com_call_release, ComObj};
    use crate::misc::oleaut32::SysFreeString;
    use crate::strings::from_wide;

    unsafe fn make_unk_variant(ptr: *mut c_void) -> [u8; 24] {
        let mut var = [0u8; 24];
        std::ptr::write_unaligned(var.as_mut_ptr() as *mut u16, VT_UNKNOWN);
        std::ptr::write_unaligned(var.as_mut_ptr().add(8) as *mut *mut c_void, ptr);
        var
    }

    unsafe fn node_name_string(node: *mut c_void) -> Result<String, HRESULT> {
        let mut b: *mut u16 = std::ptr::null_mut();
        let hr = node_get_name(node as *mut ComObj<DomNodeInner>, &mut b);
        if hr != S_OK {
            return Err(hr);
        }
        let s = from_wide(b);
        SysFreeString(b);
        Ok(s)
    }

    unsafe fn node_text_string(node: *mut c_void) -> Result<String, HRESULT> {
        let mut b: *mut u16 = std::ptr::null_mut();
        let hr = node_get_text(node as *mut ComObj<DomNodeInner>, &mut b);
        if hr != S_OK {
            return Err(hr);
        }
        let s = from_wide(b);
        SysFreeString(b);
        Ok(s)
    }

    unsafe fn node_xml_string(node: *mut c_void) -> Result<String, HRESULT> {
        let mut b: *mut u16 = std::ptr::null_mut();
        let hr = node_get_xml(node as *mut ComObj<DomNodeInner>, &mut b);
        if hr != S_OK {
            return Err(hr);
        }
        let s = from_wide(b);
        SysFreeString(b);
        Ok(s)
    }

    unsafe fn create_elem(doc: *mut c_void, tag: &str) -> *mut c_void {
        let b = alloc_bstr_str(tag);
        let mut out: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            doc_create_element(doc as *mut ComObj<DomNodeInner>, b, &mut out),
            S_OK
        );
        SysFreeString(b);
        assert!(!out.is_null());
        out
    }

    #[test]
    fn handles_roundtrip_sentinels_and_pin_refcount() {
        unsafe {
            let doc = create_dom_document_from_xml("<root><child>hello</child></root>");
            let d = doc as *mut ComObj<DomNodeInner>;

            // Document node -> -1 (even when pRootElem == doc).
            let mut h_doc = 0isize;
            assert_eq!(
                msxml3_get_dom_node_handle(doc, std::ptr::null_mut(), &mut h_doc),
                S_OK
            );
            assert_eq!(h_doc, -1);
            assert_eq!(msxml3_get_dom_node_handle(doc, doc, &mut h_doc), S_OK);
            assert_eq!(h_doc, -1);

            let mut resolved_doc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                msxml3_get_dom_node_from_handle(doc, -1, &mut resolved_doc),
                S_OK
            );
            assert!(!resolved_doc.is_null());
            assert_eq!(node_name_string(resolved_doc).as_deref(), Ok("#document"));
            com_call_release(resolved_doc);

            // Root element with pRootElem == root -> 0 (no pin).
            let mut root_el: *mut c_void = std::ptr::null_mut();
            assert_eq!(doc_get_doc_element(d, &mut root_el), S_OK);
            let mut h_root = 123isize;
            assert_eq!(msxml3_get_dom_node_handle(root_el, root_el, &mut h_root), S_OK);
            assert_eq!(h_root, 0);

            let mut resolved_root: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                msxml3_get_dom_node_from_handle(doc, 0, &mut resolved_root),
                S_OK
            );
            assert!(!resolved_root.is_null());
            assert_eq!(node_name_string(resolved_root).as_deref(), Ok("root"));
            com_call_release(resolved_root);

            // Root element with pRootElem == NULL -> opaque pinned handle (!= 0, != -1).
            let mut h_root_pinned = 0isize;
            assert_eq!(
                msxml3_get_dom_node_handle(root_el, std::ptr::null_mut(), &mut h_root_pinned),
                S_OK
            );
            assert!(h_root_pinned > 0);
            assert_eq!((h_root_pinned as u64) >> HANDLE_TAG_SHIFT, HANDLE_TAG);
            assert_eq!(msxml3_release_dom_node_handle(doc, h_root_pinned), S_OK);

            // Child node -> opaque positive handle, pinned twice, survives wrapper drop.
            let xp = alloc_bstr_str("/root/child");
            let mut child: *mut c_void = std::ptr::null_mut();
            assert_eq!(node_select_single_node(d, xp, &mut child), S_OK);
            SysFreeString(xp);

            let mut h1 = 0isize;
            let mut h2 = 0isize;
            assert_eq!(msxml3_get_dom_node_handle(child, root_el, &mut h1), S_OK);
            assert_eq!(msxml3_get_dom_node_handle(child, root_el, &mut h2), S_OK);
            assert!(h1 > 0);
            assert_eq!(h1, h2);
            // Opaque token must not leak host pointer addresses.
            assert_ne!(h1 as usize, child as usize);
            assert_ne!(h1 as usize, doc as usize);
            assert_eq!((h1 as u64) >> HANDLE_TAG_SHIFT, HANDLE_TAG);

            // Release the child wrapper; handle must still resolve.
            com_call_release(child);

            let mut child2: *mut c_void = std::ptr::null_mut();
            assert_eq!(msxml3_get_dom_node_from_handle(doc, h1, &mut child2), S_OK);
            assert!(!child2.is_null());
            assert_eq!(node_name_string(child2).as_deref(), Ok("child"));
            assert_eq!(node_text_string(child2).as_deref(), Ok("hello"));

            // First release drops pin_count 2 -> 1; handle still resolves.
            assert_eq!(msxml3_release_dom_node_handle(doc, h1), S_OK);
            let mut child3: *mut c_void = std::ptr::null_mut();
            assert_eq!(msxml3_get_dom_node_from_handle(doc, h1, &mut child3), S_OK);
            assert!(!child3.is_null());
            com_call_release(child3);

            // Second release drops pin_count 1 -> 0; handle no longer resolves.
            assert_eq!(msxml3_release_dom_node_handle(doc, h2), S_OK);
            let mut gone: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(msxml3_get_dom_node_from_handle(doc, h1, &mut gone), S_OK);
            assert!(gone.is_null());

            // Re-pinning the same node produces a fresh generation != h1.
            let mut h3 = 0isize;
            assert_eq!(msxml3_get_dom_node_handle(child2, root_el, &mut h3), S_OK);
            assert!(h3 > 0 && h3 != h1);
            let mut still_gone: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                msxml3_get_dom_node_from_handle(doc, h1, &mut still_gone),
                S_OK
            );
            assert!(still_gone.is_null());

            // Extra releases (sentinels, stale, bogus) are safe S_OK no-ops.
            assert_eq!(msxml3_release_dom_node_handle(doc, -1), S_OK);
            assert_eq!(msxml3_release_dom_node_handle(doc, 0), S_OK);
            assert_eq!(msxml3_release_dom_node_handle(doc, h1), S_OK);
            assert_eq!(msxml3_release_dom_node_handle(doc, 0x12345), S_OK);
            assert_eq!(msxml3_release_dom_node_handle(doc, h3), S_OK);

            // Empty document: handle 0 -> *ppNode = NULL, S_OK.
            let empty_doc = create_dom_document_from_xml("");
            let mut empty_root: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                msxml3_get_dom_node_from_handle(empty_doc, 0, &mut empty_root),
                S_OK
            );
            assert!(empty_root.is_null());

            com_call_release(empty_doc);
            com_call_release(child2);
            com_call_release(root_el);
            com_call_release(doc);
        }
    }

    #[test]
    fn handles_reject_invalid_freed_forged_and_cross_doc_objects() {
        unsafe {
            let doc1 = create_dom_document_from_xml("<a1><b1/></a1>");
            let doc2 = create_dom_document_from_xml("<a2><b2/></a2>");
            let mut elem1: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                doc_get_doc_element(doc1 as *mut ComObj<DomNodeInner>, &mut elem1),
                S_OK
            );

            // Null out-pointers -> E_POINTER.
            assert_eq!(
                msxml3_get_dom_node_from_handle(doc1, -1, std::ptr::null_mut()),
                E_POINTER
            );
            assert_eq!(
                msxml3_get_dom_node_handle(doc1, std::ptr::null_mut(), std::ptr::null_mut()),
                E_POINTER
            );

            // Unmapped / misaligned / forged / non-DOM / non-document pointers must fail without deref.
            let unmapped = 0xDEAD_BEEF_CAFE_0000usize as *mut c_void;
            let misaligned = 0x1003usize as *mut c_void;
            let mut forged_vtable_obj: [usize; 4] = [dom_doc_vtbl() as usize, 1, 0, 0];
            let forged = forged_vtable_obj.as_mut_ptr() as *mut c_void;
            let parse_err = create_parse_error(ParseErrorInfo::default());
            let doomed = create_elem(doc1, "temp");
            com_call_release(doomed);

            for bad_doc in [
                std::ptr::null_mut(),
                unmapped,
                misaligned,
                forged,
                parse_err,
                doomed,
                elem1, // live DOM node, but NOT NODE_DOCUMENT
            ] {
                let mut out: *mut c_void = 0x1usize as *mut c_void;
                assert_eq!(
                    msxml3_get_dom_node_from_handle(bad_doc, -1, &mut out),
                    E_INVALIDARG
                );
                assert!(out.is_null());
                assert_eq!(msxml3_release_dom_node_handle(bad_doc, 1), E_INVALIDARG);
                assert_eq!(msxml3_set_dom_flags(bad_doc, 1), E_INVALIDARG);
            }

            for bad_node in [
                std::ptr::null_mut(),
                unmapped,
                misaligned,
                forged,
                parse_err,
                doomed,
            ] {
                let mut h = 99isize;
                assert_eq!(
                    msxml3_get_dom_node_handle(bad_node, std::ptr::null_mut(), &mut h),
                    E_INVALIDARG
                );
                assert_eq!(h, 0);
            }

            // Invalid non-null pRootElem must be rejected without deref.
            let mut h = 99isize;
            assert_eq!(msxml3_get_dom_node_handle(elem1, unmapped, &mut h), E_INVALIDARG);
            assert_eq!(h, 0);
            assert_eq!(msxml3_get_dom_node_handle(elem1, doomed, &mut h), E_INVALIDARG);
            assert_eq!(h, 0);

            // Cross-document handle and pRootElem isolation.
            let mut elem2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                doc_get_doc_element(doc2 as *mut ComObj<DomNodeInner>, &mut elem2),
                S_OK
            );
            let mut h_e1 = 0isize;
            assert_eq!(msxml3_get_dom_node_handle(elem1, elem2, &mut h_e1), S_OK);
            assert!(h_e1 > 0); // elem2 is in doc2, so must not match elem1 -> not 0.

            let mut h_e2 = 0isize;
            assert_eq!(
                msxml3_get_dom_node_handle(elem2, std::ptr::null_mut(), &mut h_e2),
                S_OK
            );
            assert!(h_e2 > 0 && h_e2 != h_e1);

            // Handle from doc1 must not resolve or release in doc2.
            let mut cross: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                msxml3_get_dom_node_from_handle(doc2, h_e1, &mut cross),
                S_OK
            );
            assert!(cross.is_null());
            assert_eq!(msxml3_release_dom_node_handle(doc2, h_e1), S_OK);

            // doc2's own handle must still resolve.
            let mut ok_e2: *mut c_void = std::ptr::null_mut();
            assert_eq!(msxml3_get_dom_node_from_handle(doc2, h_e2, &mut ok_e2), S_OK);
            assert!(!ok_e2.is_null());
            assert_eq!(node_name_string(ok_e2).as_deref(), Ok("a2"));

            assert_eq!(msxml3_release_dom_node_handle(doc1, h_e1), S_OK);
            assert_eq!(msxml3_release_dom_node_handle(doc2, h_e2), S_OK);

            com_call_release(ok_e2);
            com_call_release(parse_err);
            com_call_release(elem2);
            com_call_release(elem1);
            com_call_release(doc2);
            com_call_release(doc1);
        }
    }

    #[test]
    fn handles_and_wrappers_do_not_revive_after_reload() {
        unsafe {
            let doc = create_dom_document_from_xml("<oldroot><oldchild>v1</oldchild></oldroot>");
            let d = doc as *mut ComObj<DomNodeInner>;

            let mut old_root: *mut c_void = std::ptr::null_mut();
            assert_eq!(doc_get_doc_element(d, &mut old_root), S_OK);
            let xp = alloc_bstr_str("/oldroot/oldchild");
            let mut old_child: *mut c_void = std::ptr::null_mut();
            assert_eq!(node_select_single_node(d, xp, &mut old_child), S_OK);
            SysFreeString(xp);

            let mut h_old = 0isize;
            assert_eq!(
                msxml3_get_dom_node_handle(old_child, old_root, &mut h_old),
                S_OK
            );
            assert!(h_old > 0);

            // Reload with new XML reusing the exact same NodeIds (1 and 2).
            let new_xml = alloc_bstr_str("<newroot><newchild>v2</newchild></newroot>");
            let mut ok: i16 = 0;
            assert_eq!(doc_load_xml(d, new_xml, &mut ok), S_OK);
            assert_eq!(ok, VARIANT_TRUE);
            SysFreeString(new_xml);

            // 1. Old handle must NOT revive as <newchild>.
            let mut revived: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                msxml3_get_dom_node_from_handle(doc, h_old, &mut revived),
                S_OK
            );
            assert!(revived.is_null());

            // 2. Sentinels -1 and 0 still reflect the current document and new root.
            let mut new_root: *mut c_void = std::ptr::null_mut();
            assert_eq!(msxml3_get_dom_node_from_handle(doc, 0, &mut new_root), S_OK);
            assert!(!new_root.is_null());
            assert_eq!(node_name_string(new_root).as_deref(), Ok("newroot"));

            // 3. New handle minted at the same NodeId/slot must not collide with h_old.
            let xp2 = alloc_bstr_str("/newroot/newchild");
            let mut new_child: *mut c_void = std::ptr::null_mut();
            assert_eq!(node_select_single_node(d, xp2, &mut new_child), S_OK);
            SysFreeString(xp2);

            let mut h_new = 0isize;
            assert_eq!(
                msxml3_get_dom_node_handle(new_child, new_root, &mut h_new),
                S_OK
            );
            assert!(h_new > 0 && h_new != h_old);

            // Releasing h_old must not release h_new.
            assert_eq!(msxml3_release_dom_node_handle(doc, h_old), S_OK);
            let mut check_new: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                msxml3_get_dom_node_from_handle(doc, h_new, &mut check_new),
                S_OK
            );
            assert!(!check_new.is_null());
            assert_eq!(node_name_string(check_new).as_deref(), Ok("newchild"));
            com_call_release(check_new);

            // 4. Stale wrappers from before reload must NOT revive via DOM methods or handles.
            assert_eq!(node_name_string(old_child), Err(E_FAIL));
            assert_eq!(node_xml_string(old_child), Err(E_FAIL));
            assert_eq!(
                node_append_child(
                    new_root as *mut ComObj<DomNodeInner>,
                    old_child,
                    std::ptr::null_mut()
                ),
                E_INVALIDARG
            );
            let mut h_stale = 77isize;
            assert_eq!(
                msxml3_get_dom_node_handle(old_child, new_root, &mut h_stale),
                E_FAIL
            );
            // Passing stale old_root (same NodeId 1) as pRootElem must NOT match new_root -> not 0.
            let mut h_new_root = 0isize;
            assert_eq!(
                msxml3_get_dom_node_handle(new_root, old_root, &mut h_new_root),
                S_OK
            );
            assert!(h_new_root > 0);
            assert_eq!(msxml3_release_dom_node_handle(doc, h_new_root), S_OK);

            // 5. Failed reload must also bump epoch and invalidate active handles.
            let bad_xml = alloc_bstr_str("<broken>");
            let mut ok_bad: i16 = -1;
            assert_eq!(doc_load_xml(d, bad_xml, &mut ok_bad), S_FALSE);
            assert_eq!(ok_bad, VARIANT_FALSE);
            SysFreeString(bad_xml);

            let mut after_bad: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                msxml3_get_dom_node_from_handle(doc, h_new, &mut after_bad),
                S_OK
            );
            assert!(after_bad.is_null());
            let mut root_after_bad: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                msxml3_get_dom_node_from_handle(doc, 0, &mut root_after_bad),
                S_OK
            );
            assert!(root_after_bad.is_null());

            com_call_release(new_child);
            com_call_release(new_root);
            com_call_release(old_child);
            com_call_release(old_root);
            com_call_release(doc);
        }
    }

    #[test]
    fn handles_table_is_bounded_and_reclaims_slots() {
        unsafe {
            let doc = create_dom_document_from_xml("<root/>");
            let mut handles = Vec::with_capacity(MAX_HANDLES_PER_DOC);
            let mut first_elem: *mut c_void = std::ptr::null_mut();

            for i in 0..MAX_HANDLES_PER_DOC {
                let el = create_elem(doc, "n");
                let mut h = 0isize;
                assert_eq!(
                    msxml3_get_dom_node_handle(el, std::ptr::null_mut(), &mut h),
                    S_OK
                );
                assert!(h > 0);
                handles.push(h);
                if i == 0 {
                    first_elem = el;
                } else {
                    com_call_release(el);
                }
            }

            // Re-pinning an already pinned node at capacity succeeds (increments pin_count).
            let mut h_dup = 0isize;
            assert_eq!(
                msxml3_get_dom_node_handle(first_elem, std::ptr::null_mut(), &mut h_dup),
                S_OK
            );
            assert_eq!(h_dup, handles[0]);
            assert_eq!(msxml3_release_dom_node_handle(doc, h_dup), S_OK);

            // Pinning a (MAX_HANDLES_PER_DOC + 1)-th distinct node hits the bound.
            let extra = create_elem(doc, "overflow");
            let mut h_overflow = 99isize;
            assert_eq!(
                msxml3_get_dom_node_handle(extra, std::ptr::null_mut(), &mut h_overflow),
                E_OUTOFMEMORY
            );
            assert_eq!(h_overflow, 0);

            // Releasing one slot allows the extra node to be pinned with a new generation.
            let freed_h = handles.pop().unwrap();
            assert_eq!(msxml3_release_dom_node_handle(doc, freed_h), S_OK);
            let mut h_reclaimed = 0isize;
            assert_eq!(
                msxml3_get_dom_node_handle(extra, std::ptr::null_mut(), &mut h_reclaimed),
                S_OK
            );
            assert!(h_reclaimed > 0 && h_reclaimed != freed_h);
            handles.push(h_reclaimed);

            for h in handles {
                assert_eq!(msxml3_release_dom_node_handle(doc, h), S_OK);
            }
            {
                let d = ComObj::inner(doc as *mut ComObj<DomNodeInner>)
                    .doc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                assert_eq!(d.handles.active_count, 0);
            }

            com_call_release(extra);
            com_call_release(first_elem);
            com_call_release(doc);
        }
    }

    #[test]
    fn set_dom_flags_controls_root_element_rule_in_append_insert_replace() {
        unsafe {
            let doc = create_dom_document_from_xml("<r1/>");
            let d = doc as *mut ComObj<DomNodeInner>;

            let mut r1: *mut c_void = std::ptr::null_mut();
            assert_eq!(doc_get_doc_element(d, &mut r1), S_OK);

            // Non-element root child (comment) is always allowed.
            let c_text = alloc_bstr_str("note");
            let mut comment: *mut c_void = std::ptr::null_mut();
            assert_eq!(doc_create_comment(d, c_text, &mut comment), S_OK);
            SysFreeString(c_text);
            assert_eq!(
                node_append_child(d, comment, std::ptr::null_mut()),
                S_OK
            );

            // Default (bit 0 clear): 2nd root element fails with XML_E_INVALIDATROOTLEVEL
            // in appendChild, insertBefore, and replaceChild (replacing non-element).
            let r2 = create_elem(doc, "r2");
            assert_eq!(
                node_append_child(d, r2, std::ptr::null_mut()),
                XML_E_INVALIDATROOTLEVEL
            );

            let ref_r1 = make_unk_variant(r1);
            assert_eq!(
                node_insert_before(d, r2, ref_r1.as_ptr(), std::ptr::null_mut()),
                XML_E_INVALIDATROOTLEVEL
            );

            assert_eq!(
                node_replace_child(d, r2, comment, std::ptr::null_mut()),
                XML_E_INVALIDATROOTLEVEL
            );

            // Replacing the existing sole root element with another single element succeeds.
            assert_eq!(
                node_replace_child(d, r2, r1, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(node_xml_string(doc).as_deref(), Ok("<r2/><!--note-->"));

            // DocumentFragment with 2 elements fails across append/insert/replace without partial mutation.
            let mut frag: *mut c_void = std::ptr::null_mut();
            assert_eq!(doc_create_fragment(d, &mut frag), S_OK);
            let f1 = create_elem(doc, "f1");
            let f2 = create_elem(doc, "f2");
            assert_eq!(
                node_append_child(frag as *mut ComObj<DomNodeInner>, f1, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(
                node_append_child(frag as *mut ComObj<DomNodeInner>, f2, std::ptr::null_mut()),
                S_OK
            );

            assert_eq!(
                node_append_child(d, frag, std::ptr::null_mut()),
                XML_E_INVALIDATROOTLEVEL
            );
            let ref_comment = make_unk_variant(comment);
            assert_eq!(
                node_insert_before(d, frag, ref_comment.as_ptr(), std::ptr::null_mut()),
                XML_E_INVALIDATROOTLEVEL
            );
            assert_eq!(
                node_replace_child(d, frag, r2, std::ptr::null_mut()),
                XML_E_INVALIDATROOTLEVEL
            );
            assert_eq!(node_xml_string(doc).as_deref(), Ok("<r2/><!--note-->"));

            // Enable bit 0 via SetDOMFlags(doc, 1): multi-root append, insertBefore, replaceChild all succeed.
            assert_eq!(msxml3_set_dom_flags(doc, 1), S_OK);

            let r3 = create_elem(doc, "r3");
            assert_eq!(node_append_child(d, r3, std::ptr::null_mut()), S_OK);

            let r0 = create_elem(doc, "r0");
            let ref_r2 = make_unk_variant(r2);
            assert_eq!(
                node_insert_before(d, r0, ref_r2.as_ptr(), std::ptr::null_mut()),
                S_OK
            );

            let r4 = create_elem(doc, "r4");
            assert_eq!(
                node_replace_child(d, r4, comment, std::ptr::null_mut()),
                S_OK
            );

            // Fragment replacement with 2 elements under NODE_DOCUMENT now succeeds too.
            assert_eq!(
                node_replace_child(d, frag, r3, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(
                node_xml_string(doc).as_deref(),
                Ok("<r0/><r2/><r4/><f1/><f2/>")
            );

            // Flags persist across loadXML reload.
            let fresh_xml = alloc_bstr_str("<fresh/>");
            let mut ok: i16 = 0;
            assert_eq!(doc_load_xml(d, fresh_xml, &mut ok), S_OK);
            assert_eq!(ok, VARIANT_TRUE);
            SysFreeString(fresh_xml);

            let after_reload = create_elem(doc, "second");
            assert_eq!(
                node_append_child(d, after_reload, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(
                node_xml_string(doc).as_deref(),
                Ok("<fresh/><second/>")
            );

            // Clearing bit 0 restores XML 1.0 single-root enforcement across append/insert/replace.
            assert_eq!(msxml3_set_dom_flags(doc, 0), S_OK);
            let r5 = create_elem(doc, "r5");
            assert_eq!(
                node_append_child(d, r5, std::ptr::null_mut()),
                XML_E_INVALIDATROOTLEVEL
            );
            let ref_second = make_unk_variant(after_reload);
            assert_eq!(
                node_insert_before(d, r5, ref_second.as_ptr(), std::ptr::null_mut()),
                XML_E_INVALIDATROOTLEVEL
            );
            assert_eq!(
                node_replace_child(d, r5, after_reload, std::ptr::null_mut()),
                XML_E_INVALIDATROOTLEVEL
            );

            com_call_release(r5);
            com_call_release(after_reload);
            com_call_release(r4);
            com_call_release(r0);
            com_call_release(r3);
            com_call_release(f2);
            com_call_release(f1);
            com_call_release(frag);
            com_call_release(r2);
            com_call_release(comment);
            com_call_release(r1);
            com_call_release(doc);
        }
    }
}
