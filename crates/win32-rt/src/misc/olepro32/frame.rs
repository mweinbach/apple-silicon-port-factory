//! OLE property page hosting using the runtime's modal USER32 dialog loop.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/olepropframe.c, include/ocidl.idl
//! and include/olectl.h. Copyright 1999 Corel Corporation and Sean Langley,
//! 2010 Geoffrey Hausheer and Piotr Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::OCPFIPARAMS;
use crate::com::{
    com_add_ref, com_call_qi, com_call_slot_raw, com_release, guid, qi_helper,
    register_vtable_once, ComObj, ComPtr, Guid,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::{
    combase::{interface, malloc},
    ole32,
};
use crate::types::*;
use crate::user32::{dialog, register_typed_host_wndproc, wm, ws, MSG, RECT};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;

type ResultHr<T> = Result<T, HRESULT>;
type Object = *mut c_void;
type SiteObject = *mut ComObj<Site>;

const IID_PAGE: Guid = guid("b196b28d-bab4-101a-b69c-00aa00341d07");
const IID_PAGE2: Guid = guid("01e44665-24ac-101b-84ed-08002b2ec713");
const IID_SITE: Guid = guid("b196b28c-bab4-101a-b69c-00aa00341d07");
const MAX_PAGES: usize = 100; // prsht.h MAXPROPPAGES
const ID_OK: u16 = 1;
const ID_CANCEL: u16 = 2;
const ID_APPLY: u16 = 0x3021;
const FIRST_PAGE: u16 = 0x600;
const DIRTY: u32 = 1;
const CLEAN: u32 = 4;

fn check(hr: HRESULT) -> ResultHr<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn call(object: Object, slot: usize, args: &[u64]) -> ResultHr<HRESULT> {
    interface::method(object, slot)?;
    let hr = com_call_slot_raw(object, slot, args).ok_or(E_NOINTERFACE)? as HRESULT;
    check(hr)?;
    Ok(hr)
}

unsafe fn owned(hr: HRESULT, object: Object) -> ResultHr<ComPtr> {
    check(hr)?;
    interface::method(object, 2)?;
    ComPtr::from_raw(object).ok_or(E_NOINTERFACE)
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), true).is_none()
}

unsafe fn label(p: *const u16) -> ResultHr<Vec<u16>> {
    if p.is_null() {
        return Ok(vec![0]);
    }
    // The same bounded, page-at-a-time UTF-16 walk as object filenames.
    ole32::registry::checked_filename(p)
        .map_err(|hr| if hr == E_POINTER { hr } else { E_INVALIDARG })
}

struct Site {
    locale: u32,
    status: AtomicU32,
    hwnd: AtomicUsize,
}

unsafe extern "win64" fn site_qi(this: SiteObject, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_helper(this, iid, out, &[IID_SITE])
}

unsafe extern "win64" fn status(this: SiteObject, flags: u32) -> HRESULT {
    let state = &ComObj::inner(this).status;
    if flags & CLEAN != 0 {
        state.fetch_and(!DIRTY, Ordering::AcqRel);
    } else if flags & DIRTY != 0 {
        state.fetch_or(DIRTY, Ordering::AcqRel);
    }
    S_OK
}

unsafe extern "win64" fn locale(this: SiteObject, out: *mut u32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(ComObj::inner(this).locale);
    S_OK
}

unsafe extern "win64" fn container(_this: SiteObject, out: *mut Object) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    // The documented result of IPropertyPageSite::GetPageContainer.
    E_NOTIMPL
}

unsafe extern "win64" fn translate(this: SiteObject, msg: *mut MSG) -> HRESULT {
    if !writable(msg) {
        return E_POINTER;
    }
    let hwnd = ComObj::inner(this).hwnd.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() && dialog::IsDialogMessageW(hwnd, msg) != FALSE {
        S_OK
    } else {
        S_FALSE
    }
}

fn new_site(lcid: u32) -> SiteObject {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    let vt = register_vtable_once(&VT, || {
        [
            site_qi as *const () as usize,
            com_add_ref::<Site> as *const () as usize,
            com_release::<Site> as *const () as usize,
            status as *const () as usize,
            locale as *const () as usize,
            container as *const () as usize,
            translate as *const () as usize,
        ]
    });
    ComObj::new(
        vt,
        Site {
            locale: lcid,
            status: AtomicU32::new(0),
            hwnd: AtomicUsize::new(0),
        },
    )
}

#[repr(C)]
#[derive(Default)]
struct PageInfo {
    cb: u32,
    title: *mut u16,
    width: i32,
    height: i32,
    doc: *mut u16,
    help: *mut u16,
    context: u32,
}
const _: () = assert!(size_of::<PageInfo>() == 48);

impl Drop for PageInfo {
    fn drop(&mut self) {
        let strings = [self.title, self.doc, self.help];
        for (index, &p) in strings.iter().enumerate() {
            if !p.is_null() && !strings[..index].contains(&p) {
                unsafe {
                    if malloc::owns(p.cast()) {
                        ole32::CoTaskMemFree(p.cast());
                    }
                }
            }
        }
    }
}

struct Page {
    object: ComPtr,
    site: ComPtr,
    title: Vec<u16>,
    width: i32,
    height: i32,
    sited: bool,
    bound: bool,
    active: Cell<bool>,
}

impl Page {
    unsafe fn new(class: Guid, objects: &mut [Object], lcid: u32) -> ResultHr<Self> {
        let mut raw = null_mut();
        let hr = ole32::CoCreateInstance(
            class.to_bytes().as_ptr(),
            null_mut(),
            1,
            IID_PAGE.to_bytes().as_ptr(),
            &mut raw,
        );
        let object = owned(hr, raw)?;
        let site = ComPtr::from_raw(new_site(lcid).cast()).ok_or(E_OUTOFMEMORY)?;
        let mut page = Self {
            object,
            site,
            title: Vec::new(),
            width: 0,
            height: 0,
            sited: false,
            bound: false,
            active: Cell::new(false),
        };
        call(raw, 3, &[page.site.as_ptr() as u64])?;
        page.sited = true;
        let list = if objects.is_empty() {
            null_mut()
        } else {
            objects.as_mut_ptr()
        };
        call(raw, 7, &[objects.len() as u64, list as u64])?;
        page.bound = !objects.is_empty();
        let mut info = PageInfo::default();
        info.cb = size_of::<PageInfo>() as u32;
        call(raw, 6, &[(&mut info) as *mut _ as u64])?;
        if info.width < 0 || info.height < 0 {
            return Err(E_INVALIDARG);
        }
        page.title = label(info.title)?;
        page.width = info.width;
        page.height = info.height;
        Ok(page)
    }

    fn site_state(&self) -> &Site {
        // This site was allocated above, independently of the guest page.
        unsafe { ComObj::inner(self.site.as_ptr().cast()) }
    }

    unsafe fn show(&self, hwnd: HWND, area: &RECT, initial: i32) -> ResultHr<()> {
        let raw = self.object.as_ptr();
        self.site_state()
            .hwnd
            .store(hwnd as usize, Ordering::Release);
        call(raw, 4, &[hwnd as u64, area as *const _ as u64, TRUE as u64])?;
        self.active.set(true);
        call(raw, 8, &[5])?; // SW_SHOW
        if initial != 0 {
            let mut second = null_mut();
            let hr = com_call_qi(raw, &IID_PAGE2, &mut second);
            if hr != E_NOINTERFACE {
                let second = owned(hr, second)?;
                call(second.as_ptr(), 14, &[initial as u32 as u64])?;
            }
        }
        Ok(())
    }

    unsafe fn hide(&self) -> ResultHr<()> {
        self.site_state().hwnd.store(0, Ordering::Release);
        if self.active.replace(false) {
            let hide = call(self.object.as_ptr(), 8, &[0]);
            let off = call(self.object.as_ptr(), 5, &[]);
            hide?;
            off?;
        }
        Ok(())
    }

    unsafe fn apply(&self) -> ResultHr<()> {
        let raw = self.object.as_ptr();
        if self.site_state().status.load(Ordering::Acquire) & DIRTY != 0
            || call(raw, 10, &[])? == S_OK
        {
            let hr = call(raw, 11, &[])?;
            if hr != S_OK {
                return Err(hr);
            }
            self.site_state().status.fetch_and(!DIRTY, Ordering::AcqRel);
        }
        Ok(())
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe {
            let _ = self.hide();
            if self.bound {
                let _ = call(self.object.as_ptr(), 7, &[0, 0]);
            }
            if self.sited {
                let _ = call(self.object.as_ptr(), 3, &[0]);
            }
        }
    }
}

// The ordinary USER32 DLGTEMPLATE layout is packed to WORDs. Each
// DLGITEMTEMPLATE is DWORD-aligned, including after variable UTF-16 labels.
fn button(words: &mut Vec<u16>, id: u16, x: i32, y: i32, width: i32, label: &[u16]) {
    if words.len() & 1 != 0 {
        words.push(0);
    }
    let style = ws::CHILD | ws::VISIBLE | ws::TABSTOP | u32::from(id == ID_OK);
    words.extend_from_slice(&[
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        x as u16,
        y as u16,
        width as u16,
        14,
        id,
        0xffff,
        0x80,
    ]);
    words.extend_from_slice(label);
    words.push(0);
}

unsafe fn template(
    params: &OCPFIPARAMS,
    pages: &[Page],
    caption: &[u16],
) -> ResultHr<(Vec<u16>, RECT)> {
    let base = dialog::GetDialogBaseUnits();
    let horizontal = (base & 0xffff).max(1) as i32;
    let vertical = (base >> 16).max(1) as i32;
    let units = |pixels: i32, factor: i32, base: i32| -> ResultHr<i32> {
        let value = (i64::from(pixels) * i64::from(factor) + i64::from(base - 1)) / i64::from(base);
        if value > i64::from(i16::MAX) {
            return Err(E_INVALIDARG);
        }
        Ok(value as i32)
    };
    let mut width = 174;
    let mut height = 36;
    for page in pages {
        width = width.max(units(page.width, 4, horizontal)?);
        height = height.max(units(page.height, 8, vertical)?);
    }
    let selectors = if pages.len() > 1 { pages.len() } else { 0 };
    let columns = selectors.clamp(1, 4);
    let rows = selectors.div_ceil(columns);
    width = width.max(60 * columns as i32);
    let top = 6 + rows as i32 * 17;
    let bottom = top + height;
    if width + 12 > i16::MAX as i32 || bottom + 26 > i16::MAX as i32 {
        return Err(E_INVALIDARG);
    }
    let style = ws::POPUP | ws::VISIBLE | ws::CAPTION | ws::SYSMENU | 0x80; // DS_MODALFRAME
    let mut words = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        (3 + selectors) as u16,
        params.x as u16,
        params.y as u16,
        (width + 12) as u16,
        (bottom + 26) as u16,
        0,
        0,
    ];
    words.extend_from_slice(caption);
    let stride = width / columns as i32;
    for (idx, page) in pages.iter().take(selectors).enumerate() {
        let x = 6 + (idx % columns) as i32 * stride;
        let y = 6 + (idx / columns) as i32 * 17;
        button(
            &mut words,
            FIRST_PAGE + idx as u16,
            x,
            y,
            stride - 2,
            &page.title,
        );
    }
    for (idx, (id, label)) in [(ID_OK, "OK"), (ID_CANCEL, "Cancel"), (ID_APPLY, "Apply")]
        .iter()
        .enumerate()
    {
        button(
            &mut words,
            *id,
            width - 152 + idx as i32 * 54,
            bottom + 6,
            50,
            &crate::strings::to_wide_z(label),
        );
    }
    Ok((words, RECT::new(6, top, 6 + width, bottom)))
}

struct Frame {
    id: usize,
    hwnd: Cell<HWND>,
    pages: Vec<Page>,
    selected: Cell<Option<usize>>,
    area: Cell<RECT>,
    initial: i32,
    busy: Cell<bool>,
    result: Cell<HRESULT>,
}

thread_local! {
    // A dialog can open another modal frame from a guest callback. Resolve
    // by a non-pointer token on initialization and by the real HWND later.
    static FRAMES: RefCell<Vec<Rc<Frame>>> = const { RefCell::new(Vec::new()) };
}

impl Frame {
    unsafe fn select(&self, index: usize, initial: i32) -> ResultHr<()> {
        if self.selected.get() == Some(index) {
            return Ok(());
        }
        self.hide()?;
        let page = self.pages.get(index).ok_or(E_INVALIDARG)?;
        self.selected.set(Some(index));
        page.show(self.hwnd.get(), &self.area.get(), initial)
    }

    unsafe fn hide(&self) -> ResultHr<()> {
        if let Some(index) = self.selected.take() {
            self.pages[index].hide()?;
        }
        Ok(())
    }

    unsafe fn command(&self, id: u16) -> ResultHr<()> {
        if id >= FIRST_PAGE && ((id - FIRST_PAGE) as usize) < self.pages.len() {
            return self.select((id - FIRST_PAGE) as usize, 0);
        }
        if id == ID_OK || id == ID_APPLY {
            for page in &self.pages {
                page.apply()?;
            }
        }
        if id == ID_OK || id == ID_CANCEL {
            dialog::EndDialog(self.hwnd.get(), id as isize);
        }
        Ok(())
    }
}

unsafe extern "win64" fn frame_proc(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    let frame = FRAMES.with(|frames| {
        frames
            .borrow()
            .iter()
            .rev()
            .find(|entry| {
                if msg == wm::INITDIALOG {
                    entry.id == lparam as usize && entry.hwnd.get().is_null()
                } else {
                    entry.hwnd.get() == hwnd
                }
            })
            .cloned()
    });
    let Some(frame) = frame else {
        return 0;
    };
    if msg == wm::DESTROY {
        frame.hwnd.set(null_mut());
        if let Err(hr) = frame.hide() {
            frame.result.set(hr);
        }
        return 0;
    }
    if msg != wm::INITDIALOG && msg != wm::COMMAND {
        return 0;
    }
    let id = wparam as u16;
    if msg == wm::COMMAND
        && (wparam >> 16 != 0
            || (!matches!(id, ID_OK | ID_CANCEL | ID_APPLY)
                && !(FIRST_PAGE..FIRST_PAGE + frame.pages.len() as u16).contains(&id)))
    {
        return 0;
    }
    if frame.busy.replace(true) {
        // Queue synchronous commands raised by Activate, Show or Apply.
        if msg == wm::COMMAND {
            crate::user32::message::PostMessageW(hwnd, msg, wparam, lparam);
        }
        return 1;
    }
    let result = if msg == wm::INITDIALOG {
        frame.hwnd.set(hwnd);
        let mut area = frame.area.get();
        if dialog::MapDialogRect(hwnd, &mut area) == FALSE {
            Err(E_FAIL)
        } else {
            frame.area.set(area);
            frame.select(0, frame.initial)
        }
    } else {
        frame.command(id)
    };
    frame.busy.set(false);
    if let Err(hr) = result {
        frame.result.set(hr);
        dialog::EndDialog(hwnd, -1);
    }
    1
}

pub(super) unsafe fn run(params: &OCPFIPARAMS) -> HRESULT {
    match run_frame(params) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe fn run_frame(params: &OCPFIPARAMS) -> ResultHr<()> {
    let count = params.cPages as usize;
    if count > MAX_PAGES {
        return Err(E_INVALIDARG);
    }
    if inaccessible(params.lpPages as usize, count * size_of::<Guid>(), false).is_some() {
        return Err(E_POINTER);
    }
    let n = params.cObjects as usize;
    if n > 0 && inaccessible(params.lplpUnk as usize, n * size_of::<Object>(), false).is_some() {
        return Err(E_POINTER);
    }
    // Snapshot every input before the first callback. COM page construction
    // can reenter the caller and modify or release its input buffers.
    let caption = label(params.lpszCaption)?;
    let ids = (0..count)
        .map(|i| params.lpPages.add(i).read_unaligned())
        .collect::<Vec<_>>();
    let mut objects = Vec::new();
    objects.try_reserve_exact(n).map_err(|_| E_OUTOFMEMORY)?;
    for i in 0..n {
        let object = params.lplpUnk.add(i).read_unaligned();
        if object.is_null() {
            return Err(E_POINTER);
        }
        interface::method(object, 0)?;
        objects.push(object);
    }
    let mut pages = Vec::with_capacity(count);
    for class in ids {
        pages.push(Page::new(class, &mut objects, params.lcid)?);
    }
    let (words, area) = template(params, &pages, &caption)?;
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let frame = Rc::new(Frame {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        hwnd: Cell::new(null_mut()),
        pages,
        selected: Cell::new(None),
        area: Cell::new(area),
        initial: params.dispidInitialProperty,
        busy: Cell::new(false),
        result: Cell::new(S_OK),
    });
    FRAMES.with(|frames| frames.borrow_mut().push(frame.clone()));
    let result = dialog::DialogBoxIndirectParamW(
        null_mut(),
        words.as_ptr().cast(),
        params.hWndOwner,
        register_typed_host_wndproc(frame_proc),
        frame.id as isize,
    );
    FRAMES.with(|frames| frames.borrow_mut().retain(|entry| entry.id != frame.id));
    frame.hide()?;
    if frame.result.get() != S_OK {
        return Err(frame.result.get());
    }
    if result == -1 {
        return Err(E_FAIL);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, IID_IUnknown};

    #[test]
    fn site_locale_and_dirty_state_survive_odd_outputs() {
        unsafe {
            let site = new_site(0x407);
            let mut out = null_mut();
            assert_eq!(site_qi(site, &IID_IUnknown, &mut out), S_OK);
            assert_eq!(out, site.cast());
            assert_eq!(com_call_release(out), 1);
            let mut odd = [0x7fu8; 6];
            let ptr = odd.as_mut_ptr().add(1).cast();
            assert_eq!(locale(site, ptr), S_OK);
            assert_eq!(odd, [0x7f, 7, 4, 0, 0, 0x7f]);
            assert_eq!(locale(site, null_mut()), E_POINTER);
            assert_eq!(container(site, &mut out), E_NOTIMPL);
            assert!(out.is_null());
            assert_eq!(container(site, null_mut()), E_POINTER);
            assert_eq!(translate(site, &mut MSG::default()), S_FALSE);
            assert_eq!(translate(site, null_mut()), E_POINTER);
            assert_eq!(status(site, DIRTY), S_OK);
            assert_eq!(ComObj::inner(site).status.load(Ordering::Acquire), DIRTY);
            assert_eq!(status(site, CLEAN), S_OK);
            assert_eq!(ComObj::inner(site).status.load(Ordering::Acquire), 0);
            assert_eq!(ComObj::release(site), 0);
        }
    }

    type Obj = *mut ComObj<RefCell<Vec<i32>>>;
    unsafe extern "win64" fn qi(this: Obj, iid: *const Guid, out: *mut Object) -> HRESULT {
        qi_helper(this, iid, out, &[IID_PAGE, IID_PAGE2])
    }
    unsafe extern "win64" fn activate(
        this: Obj,
        hwnd: HWND,
        area: *const RECT,
        modal: BOOL,
    ) -> HRESULT {
        if hwnd.is_null() || area.is_null() || area.read_unaligned().width() <= 0 || modal != TRUE {
            return E_INVALIDARG;
        }
        ComObj::inner(this).borrow_mut().push(4);
        S_OK
    }
    unsafe extern "win64" fn deactivate(this: Obj) -> HRESULT {
        ComObj::inner(this).borrow_mut().push(5);
        S_OK
    }
    unsafe extern "win64" fn show(this: Obj, command: u32) -> HRESULT {
        ComObj::inner(this).borrow_mut().push(80 + command as i32);
        S_OK
    }
    unsafe extern "win64" fn dirty(this: Obj) -> HRESULT {
        ComObj::inner(this).borrow_mut().push(10);
        S_FALSE
    }
    unsafe extern "win64" fn apply(this: Obj) -> HRESULT {
        ComObj::inner(this).borrow_mut().push(11);
        S_OK
    }
    unsafe extern "win64" fn edit(this: Obj, dispid: i32) -> HRESULT {
        ComObj::inner(this).borrow_mut().push(dispid);
        S_OK
    }

    #[test]
    fn selected_page_receives_activation_edit_apply_and_reverse_teardown() {
        unsafe {
            let vtable = crate::com::register_vtable([
                qi as *const () as usize,
                com_add_ref::<RefCell<Vec<i32>>> as *const () as usize,
                com_release::<RefCell<Vec<i32>>> as *const () as usize,
                0,
                activate as *const () as usize,
                deactivate as *const () as usize,
                0,
                0,
                show as *const () as usize,
                0,
                dirty as *const () as usize,
                apply as *const () as usize,
                0,
                0,
                edit as *const () as usize,
            ]);
            let raw: Obj = ComObj::new(vtable.as_ptr(), RefCell::new(Vec::new()));
            let site = new_site(0x409);
            let page = Page {
                object: ComPtr::retain(raw.cast()).unwrap(),
                site: ComPtr::from_raw(site.cast()).unwrap(),
                title: vec![0],
                width: 120,
                height: 25,
                sited: false,
                bound: false,
                active: Cell::new(false),
            };
            let rect = RECT::new(2, 0, 122, 25);
            assert_eq!(page.show(null_mut(), &rect, 0), Err(E_INVALIDARG));
            assert!(!page.active.get());
            page.show(1usize as HWND, &rect, -79).unwrap();
            status(site, DIRTY);
            page.apply().unwrap();
            page.apply().unwrap();
            drop(page);
            assert_eq!(&*ComObj::inner(raw).borrow(), &[4, 85, -79, 11, 10, 80, 5]);
            assert_eq!(ComObj::release(raw), 0);
        }
    }
}
