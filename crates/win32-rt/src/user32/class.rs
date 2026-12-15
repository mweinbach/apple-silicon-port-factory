//! Window classes: `RegisterClass[Ex][A|W]`, `UnregisterClass`, `GetClassInfo`.
//!
//! One process-wide table. Classes are looked up by atom or by
//! case-insensitive name (the `hInstance` part of the key is ignored, which
//! only matters for apps registering the same name from two modules).

use super::*;
use crate::types::*;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub const CS_VREDRAW: u32 = 0x0001;
pub const CS_HREDRAW: u32 = 0x0002;
pub const CS_DBLCLKS: u32 = 0x0008;
pub const CS_PARENTDC: u32 = 0x0080;
pub const CS_SAVEBITS: u32 = 0x0800;
pub const CS_GLOBALCLASS: u32 = 0x4000;

/// Predefined dialog box class atom (`WC_DIALOG` = `#32770`).
pub const ATOM_DIALOG: ATOM = 32770;
const DLGWINDOWEXTRA: i32 = 30;

#[derive(Debug)]
pub struct Class {
    pub atom: ATOM,
    pub name: String,
    pub style: AtomicU32,
    pub wndproc: AtomicUsize,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub instance: AtomicUsize,
    pub icon: AtomicUsize,
    pub icon_sm: AtomicUsize,
    pub cursor: Mutex<usize>,
    pub background: AtomicUsize,
    pub menu_name: AtomicUsize,
    pub extra: Mutex<Vec<u8>>,
    pub unicode: bool,
    /// Built-in USER32 system global class (cannot be unregistered by applications).
    pub system: bool,
    // The registration list and desktop do not change on SetClassLong(GCL_STYLE).
    pub(super) global: bool,
    pub(super) desktop_id: Option<u64>,
}

struct Table {
    next_atom: ATOM,
    classes: Vec<Arc<Class>>,
}

fn builtin_system_classes(next_atom: &mut ATOM) -> Vec<Arc<Class>> {
    let mut classes = Vec::new();
    let mut push_sys = |atom_override: Option<ATOM>, name: &str, style: u32, wndproc: usize, wnd_extra: i32| {
        let atom = match atom_override {
            Some(a) => a,
            None => {
                let a = *next_atom;
                *next_atom = next_atom.wrapping_add(1);
                a
            }
        };
        classes.push(Arc::new(Class {
            atom,
            name: name.to_string(),
            style: AtomicU32::new(style | CS_GLOBALCLASS),
            wndproc: AtomicUsize::new(wndproc),
            cls_extra: 0,
            wnd_extra,
            instance: AtomicUsize::new(0),
            icon: AtomicUsize::new(0),
            icon_sm: AtomicUsize::new(0),
            cursor: Mutex::new(0),
            background: AtomicUsize::new(0),
            menu_name: AtomicUsize::new(0),
            extra: Mutex::new(Vec::new()),
            unicode: true,
            system: true,
            global: true,
            desktop_id: None,
        }));
    };

    push_sys(
        Some(ATOM_DIALOG),
        "#32770",
        CS_DBLCLKS | CS_SAVEBITS,
        super::WNDPROC_HANDLE_DEF_DLG_W,
        DLGWINDOWEXTRA,
    );
    push_sys(
        Some(super::defproc::switcher::CLASS),
        "#32771",
        CS_SAVEBITS | CS_HREDRAW | CS_VREDRAW,
        super::register_typed_host_wndproc(super::defproc::switcher::window_proc),
        0,
    );
    push_sys(
        None,
        "Button",
        CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW | CS_PARENTDC,
        super::WNDPROC_HANDLE_BUTTON,
        8, // Private bytes. Only the state WORD at offset zero is public.
    );
    push_sys(
        None,
        "Edit",
        CS_DBLCLKS | CS_PARENTDC,
        super::WNDPROC_HANDLE_EDIT,
        0,
    );
    push_sys(
        None,
        "Static",
        CS_DBLCLKS | CS_PARENTDC,
        super::WNDPROC_HANDLE_STATIC,
        0,
    );
    push_sys(
        None,
        "ListBox",
        CS_DBLCLKS | CS_PARENTDC,
        super::WNDPROC_HANDLE_DEFAULT_CTRL,
        0,
    );
    push_sys(
        None,
        "ScrollBar",
        CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW | CS_PARENTDC,
        super::WNDPROC_HANDLE_DEFAULT_CTRL,
        0,
    );
    push_sys(
        None,
        "ComboBox",
        CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW | CS_PARENTDC,
        super::WNDPROC_HANDLE_DEFAULT_CTRL,
        0,
    );
    // Wine 12.0-rc2 dlls/win32u/class.c (Copyright 1993, 1996, 2003
    // Alexandre Julliard, 1995 Martin von Loewis, 1998 Juergen Schmied,
    // LGPL-2.1-or-later). The dropdown list has its own global class.
    push_sys(
        None,
        "ComboLBox",
        CS_DBLCLKS | CS_SAVEBITS,
        super::WNDPROC_HANDLE_DEFAULT_CTRL,
        std::mem::size_of::<usize>() as i32,
    );
    push_sys(
        None,
        "IME",
        0,
        super::register_typed_host_wndproc(super::misc::ime_wndproc),
        (2 * std::mem::size_of::<usize>()) as i32,
    );
    push_sys(
        None,
        "MDIClient",
        0,
        super::WNDPROC_HANDLE_DEFAULT_CTRL,
        (2 * std::mem::size_of::<usize>()) as i32,
    );
    // COLOR_APPWORKSPACE + 1, encoded as a class background brush.
    classes.last().unwrap().background.store(13, Ordering::Relaxed);
    classes
}

fn table() -> &'static Mutex<Table> {
    static T: OnceLock<Mutex<Table>> = OnceLock::new();
    T.get_or_init(|| {
        let mut next_atom = FIRST_CLASS_ATOM;
        let classes = builtin_system_classes(&mut next_atom);
        Mutex::new(Table { next_atom, classes })
    })
}

/// Class name argument: an atom (`MAKEINTATOM`) or a string.
pub enum ClassName {
    Atom(ATOM),
    Name(String),
}

impl ClassName {
    pub unsafe fn from_w(p: LPCWSTR) -> ClassName {
        if is_int_resource(p) {
            ClassName::Atom(p as usize as ATOM)
        } else {
            class_name_string(p as usize, true).map(Self::Name).unwrap_or(Self::Atom(0))
        }
    }
    pub unsafe fn from_a(p: LPCSTR) -> ClassName {
        if is_int_resource(p as *const u16) {
            ClassName::Atom(p as usize as ATOM)
        } else {
            class_name_string(p as usize, false).map(Self::Name).unwrap_or(Self::Atom(0))
        }
    }
}

impl std::fmt::Display for ClassName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClassName::Atom(a) => write!(f, "#{a:#x}"),
            ClassName::Name(n) => write!(f, "{n:?}"),
        }
    }
}

pub fn find(name: &ClassName) -> Option<Arc<Class>> {
    let t = table().lock().unwrap();
    t.classes
        .iter()
        .find(|c| match name {
            ClassName::Atom(a) => c.atom == *a,
            ClassName::Name(n) => c.name.eq_ignore_ascii_case(n),
        })
        .cloned()
}

pub(super) fn still_registered(class: &Arc<Class>) -> bool {
    class.system || table().lock().unwrap().classes.iter().any(|c| Arc::ptr_eq(c, class))
}

pub(super) fn unload_module(selector: u16, in_use: impl Fn(&Arc<Class>) -> bool) -> bool {
    let mut t = table().lock().unwrap();
    super::window::projection516::unload_unused(&mut t.classes, selector, in_use)
}

/// Keep the registration pinned until its desktop record has been published.
pub(crate) fn project_registered(name: &str, instance: usize) -> Result<usize, u32> {
    let desktop = super::misc::station::input_desktop_id().ok_or(e::CLASS_DOES_NOT_EXIST)?;
    let teb = crate::teb::current();
    let t = table().lock().unwrap();
    let c = t.classes.iter().find(|c| c.name.eq_ignore_ascii_case(name))
        .ok_or(e::CLASS_DOES_NOT_EXIST)?;
    super::window::projection516::project_class(c, instance, desktop, teb)
}

pub struct ClassDesc {
    pub name: String,
    pub style: u32,
    pub wndproc: usize,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub instance: usize,
    pub icon: usize,
    pub icon_sm: usize,
    pub cursor: usize,
    pub background: usize,
    pub menu_name: usize,
    pub unicode: bool,
}

// Wine 12.0-rc2 server/{class,atom}.c, Copyright 1999-2000, 2003
// Alexandre Julliard, 2000 Turchanov Sergei, 2002 Mike McCormack.
// Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
const FIRST_CLASS_ATOM: ATOM = 0xc000;
const MAX_CLASS_EXTRA: i32 = 4096;

fn next_class_atom(next: ATOM, used: impl Iterator<Item = ATOM>) -> Option<ATOM> {
    if next >= FIRST_CLASS_ATOM {
        return Some(next);
    }
    // Once the monotonic counter has filled the string range, recycle
    // released slots without colliding with a live class or a numeric atom.
    let mut free = [u64::MAX; 256];
    for atom in used {
        if let Some(offset) = atom.checked_sub(FIRST_CLASS_ATOM) {
            free[usize::from(offset / 64)] &= !(1u64 << (offset % 64));
        }
    }
    free.iter().enumerate().find_map(|(i, word)| {
        (*word != 0).then(|| FIRST_CLASS_ATOM + (i * 64 + word.trailing_zeros() as usize) as ATOM)
    })
}

pub fn register(d: ClassDesc) -> ATOM {
    if d.wndproc == 0 || !(0..=MAX_CLASS_EXTRA).contains(&d.cls_extra)
        || !(0..=MAX_CLASS_EXTRA).contains(&d.wnd_extra)
    {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let desktop_id = super::misc::station::input_desktop_id();
    let mut t = table().lock().unwrap();
    if t.classes.iter().any(|c| c.name.eq_ignore_ascii_case(&d.name)) {
        set_error(e::CLASS_ALREADY_EXISTS);
        return 0;
    }
    let Some(atom) = next_class_atom(t.next_atom, t.classes.iter().map(|class| class.atom)) else {
        set_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    };
    let mut extra = Vec::new();
    if extra.try_reserve_exact(d.cls_extra as usize).is_err() || t.classes.try_reserve(1).is_err() {
        set_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    extra.resize(d.cls_extra as usize, 0u8);
    if t.next_atom != 0 {
        t.next_atom = atom.checked_add(1).unwrap_or(0);
    }
    log::debug!("RegisterClass {:?} atom {atom:#x} style {:#x} wndproc {:#x}", d.name, d.style, d.wndproc);
    t.classes.push(Arc::new(Class {
        atom,
        name: d.name,
        style: AtomicU32::new(d.style),
        wndproc: AtomicUsize::new(d.wndproc),
        cls_extra: d.cls_extra,
        wnd_extra: d.wnd_extra,
        instance: AtomicUsize::new(d.instance),
        icon: AtomicUsize::new(d.icon),
        icon_sm: AtomicUsize::new(d.icon_sm),
        cursor: Mutex::new(d.cursor),
        background: AtomicUsize::new(d.background),
        menu_name: AtomicUsize::new(d.menu_name),
        extra: Mutex::new(extra),
        unicode: d.unicode,
        system: false,
        global: d.style & CS_GLOBALCLASS != 0,
        desktop_id,
    }));
    atom
}

/// `WNDCLASSW` / `WNDCLASSA` (identical layout; string pointer types differ).
#[repr(C)]
pub struct WNDCLASS {
    pub style: u32,
    pub wndproc: usize,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub instance: usize,
    pub icon: usize,
    pub cursor: usize,
    pub background: usize,
    pub menu_name: usize,
    pub class_name: usize,
}
const _: () = assert!(std::mem::size_of::<WNDCLASS>() == 72);

/// `WNDCLASSEXW` / `WNDCLASSEXA`.
#[repr(C)]
pub struct WNDCLASSEX {
    pub cb_size: u32,
    pub style: u32,
    pub wndproc: usize,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub instance: usize,
    pub icon: usize,
    pub cursor: usize,
    pub background: usize,
    pub menu_name: usize,
    pub class_name: usize,
    pub icon_sm: usize,
}
const _: () = assert!(std::mem::size_of::<WNDCLASSEX>() == 80);

unsafe fn class_name_string(p: usize, unicode: bool) -> Option<String> {
    if p == 0 {
        return None;
    }
    if is_int_resource(p as *const u16) {
        // Registering by atom name is legal but unusual; give it a stable name.
        return Some(format!("#{}", p));
    }
    // Class names pass through a counted Unicode string. Capture guest
    // memory page by page, retaining the runtime's lossy UTF-16 / ACP
    // decoding and allowing up to the descriptor's full byte range.
    if unicode {
        let units = guest::wide_units(p as LPCWSTR, 0x8000)?;
        Some(String::from_utf16_lossy(&units))
    } else {
        let bytes = guest::ansi_bytes(p as LPCSTR, 0x10000)?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

unsafe fn register_common(c: &WNDCLASS, icon_sm: usize, unicode: bool) -> ATOM {
    let Some(name) = class_name_string(c.class_name, unicode) else {
        set_error(if c.class_name == 0 { e::INVALID_PARAMETER } else { e::NOACCESS });
        return 0;
    };
    register(ClassDesc {
        name,
        style: c.style,
        wndproc: c.wndproc,
        cls_extra: c.cls_extra,
        wnd_extra: c.wnd_extra,
        instance: c.instance,
        icon: c.icon,
        icon_sm,
        cursor: c.cursor,
        background: c.background,
        menu_name: c.menu_name,
        unicode,
    })
}

fn ex_to_plain(c: &WNDCLASSEX) -> WNDCLASS {
    WNDCLASS {
        style: c.style,
        wndproc: c.wndproc,
        cls_extra: c.cls_extra,
        wnd_extra: c.wnd_extra,
        instance: c.instance,
        icon: c.icon,
        cursor: c.cursor,
        background: c.background,
        menu_name: c.menu_name,
        class_name: c.class_name,
    }
}

unsafe fn read_class_descriptor<T>(c: *const T) -> Option<T> {
    if c.is_null() {
        set_error(e::INVALID_PARAMETER);
        return None;
    }
    if !guest::valid(c as usize, std::mem::size_of::<T>(), false) {
        set_error(e::NOACCESS);
        return None;
    }
    Some(c.read_unaligned())
}

pub unsafe extern "win64" fn RegisterClassW(c: *const WNDCLASS) -> ATOM {
    let Some(wc) = read_class_descriptor(c) else { return 0 };
    register_common(&wc, 0, true)
}

pub unsafe extern "win64" fn RegisterClassA(c: *const WNDCLASS) -> ATOM {
    let Some(wc) = read_class_descriptor(c) else { return 0 };
    register_common(&wc, 0, false)
}

unsafe fn register_ex(c: *const WNDCLASSEX, unicode: bool) -> ATOM {
    let Some(wcx) = read_class_descriptor(c) else { return 0 };
    if wcx.cb_size as usize != std::mem::size_of::<WNDCLASSEX>() {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    register_common(&ex_to_plain(&wcx), wcx.icon_sm, unicode)
}

pub unsafe extern "win64" fn RegisterClassExW(c: *const WNDCLASSEX) -> ATOM {
    register_ex(c, true)
}

pub unsafe extern "win64" fn RegisterClassExA(c: *const WNDCLASSEX) -> ATOM {
    register_ex(c, false)
}

fn unregister(name: ClassName) -> BOOL {
    let Some(c) = find(&name) else {
        set_error(e::CLASS_DOES_NOT_EXIST);
        return FALSE;
    };
    if c.system {
        set_error(e::CLASS_DOES_NOT_EXIST);
        return FALSE;
    }
    super::window::with_unused_class(&c, || {
        let mut t = table().lock().unwrap();
        let Some(index) = t.classes.iter().position(|x| Arc::ptr_eq(x, &c)) else {
            set_error(e::CLASS_DOES_NOT_EXIST);
            return FALSE;
        };
        super::window::projection516::retire_class(&c);
        t.classes.remove(index);
        TRUE
    })
}

pub unsafe extern "win64" fn UnregisterClassW(name: LPCWSTR, _inst: HINSTANCE) -> BOOL {
    unregister(ClassName::from_w(name))
}

pub unsafe extern "win64" fn UnregisterClassA(name: LPCSTR, _inst: HINSTANCE) -> BOOL {
    unregister(ClassName::from_a(name))
}

// Write the output fields separately. GetClassInfo preserves caller-owned
// cbSize and lpszClassName, which may not have been initialized.
pub(crate) unsafe fn fill_info(c: &Class, out: *mut WNDCLASSEX, ex: bool) {
    let raw = out.cast::<u8>();
    raw.add(if ex { 4 } else { 0 }).cast::<u32>().write_unaligned(c.style.load(Ordering::Relaxed));
    raw.add(8).cast::<usize>().write_unaligned(c.wndproc.load(Ordering::Relaxed));
    raw.add(16).cast::<i32>().write_unaligned(c.cls_extra);
    raw.add(20).cast::<i32>().write_unaligned(c.wnd_extra);
    raw.add(24).cast::<usize>().write_unaligned(c.instance.load(Ordering::Relaxed));
    raw.add(32).cast::<usize>().write_unaligned(c.icon.load(Ordering::Relaxed));
    raw.add(40).cast::<usize>().write_unaligned(*c.cursor.lock().unwrap());
    raw.add(48).cast::<usize>().write_unaligned(c.background.load(Ordering::Relaxed));
    raw.add(56).cast::<usize>().write_unaligned(c.menu_name.load(Ordering::Relaxed));
    if ex {
        raw.add(72).cast::<usize>().write_unaligned(c.icon_sm.load(Ordering::Relaxed));
    }
}

unsafe fn get_class_info(name: ClassName, out: *mut WNDCLASSEX, ex: bool) -> BOOL {
    if out.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let bytes = if ex { std::mem::size_of::<WNDCLASSEX>() } else { std::mem::size_of::<WNDCLASS>() };
    if !guest::valid(out as usize, bytes, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    match find(&name) {
        Some(c) => {
            fill_info(&c, out, ex);
            c.atom as BOOL
        }
        None => {
            set_error(e::CLASS_DOES_NOT_EXIST);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn GetClassInfoExW(_inst: HINSTANCE, name: LPCWSTR, out: *mut WNDCLASSEX) -> BOOL {
    get_class_info(ClassName::from_w(name), out, true)
}

pub unsafe extern "win64" fn GetClassInfoW(_inst: HINSTANCE, name: LPCWSTR, out: *mut WNDCLASS) -> BOOL {
    get_class_info(ClassName::from_w(name), out as *mut WNDCLASSEX, false)
}

pub unsafe extern "win64" fn GetClassInfoA(_inst: HINSTANCE, name: LPCSTR, out: *mut WNDCLASS) -> BOOL {
    get_class_info(ClassName::from_a(name), out.cast(), false)
}

pub unsafe extern "win64" fn GetClassInfoExA(_inst: HINSTANCE, name: LPCSTR, out: *mut WNDCLASSEX) -> BOOL {
    get_class_info(ClassName::from_a(name), out, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "win64" fn proc_(_h: usize, _m: u32, _w: WPARAM, _l: LPARAM) -> LRESULT {
        0
    }

    #[test]
    fn class_descriptors_reject_unreadable_inputs_and_short_output_spans() {
        unsafe {
            let short = crate::heap::alloc(8, false);
            assert!(!short.is_null());
            short.cast::<u64>().write_unaligned(0xa1b2_c3d4_e5f6_0718);
            assert_eq!(RegisterClassA(short.cast()), 0);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(RegisterClassW(1 as _), 0);
            assert_eq!(RegisterClassExA(1 as _), 0);
            assert_eq!(RegisterClassExW(short.cast()), 0);
            let wc = WNDCLASS {
                style: 0, wndproc: proc_ as *const () as usize, cls_extra: 0, wnd_extra: 0,
                instance: 0, icon: 0, cursor: 0, background: 0, menu_name: 0, class_name: usize::MAX,
            };
            assert_eq!(RegisterClassW(&wc), 0);
            assert_eq!(RegisterClassA(&wc), 0);
            let instance = std::ptr::null_mut();
            let name = crate::strings::to_wide_z("Static");
            assert_eq!(GetClassInfoW(instance, name.as_ptr(), short.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(GetClassInfoExA(instance, b"Static\0".as_ptr(), short.cast()), FALSE);
            assert_eq!(GetClassInfoA(instance, b"Static\0".as_ptr(), 1 as _), FALSE);
            assert_eq!(GetClassInfoExW(instance, name.as_ptr(), 1 as _), FALSE);
            assert_eq!(short.cast::<u64>().read_unaligned(), 0xa1b2_c3d4_e5f6_0718);
            assert!(crate::heap::free(short));
        }
    }

    #[test]
    fn class_atom_exhaustion_and_extra_bounds() {
        let range = FIRST_CLASS_ATOM..=u16::MAX;
        assert_eq!(next_class_atom(0, range.clone()), None);
        assert_eq!(next_class_atom(0, range.filter(|&a| a != 0xee00)), Some(0xee00));
        assert_eq!(next_class_atom(0, [1, ATOM_DIALOG].into_iter()), Some(FIRST_CLASS_ATOM));
        for (cls_extra, wnd_extra) in [(4097, 0), (0, 4097), (-1, 0), (0, i32::MAX)] {
            assert_eq!(register(ClassDesc {
                name: "ClassExtraBounds".to_owned(), style: 0, wndproc: proc_ as *const () as usize,
                cls_extra, wnd_extra, instance: 0, icon: 0, icon_sm: 0, cursor: 0,
                background: 0, menu_name: 0, unicode: true,
            }), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn register_find_unregister() {
        let name = crate::strings::to_wide_z("Aw2TestClassA");
        let wc = WNDCLASS {
            style: CS_DBLCLKS,
            wndproc: proc_ as *const () as usize,
            cls_extra: 0,
            wnd_extra: 8,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: name.as_ptr() as usize,
        };
        unsafe {
            let a = RegisterClassW(&wc);
            assert!(a >= 0xC000);
            assert_eq!(RegisterClassW(&wc), 0, "duplicate registration must fail");
            assert_eq!(find(&ClassName::Atom(a)).unwrap().wnd_extra, 8);
            assert!(find(&ClassName::Name("aw2testclassa".into())).is_some());
            assert_eq!(UnregisterClassW(name.as_ptr(), std::ptr::null_mut()), TRUE);
            assert!(find(&ClassName::Atom(a)).is_none());
        }
    }

    #[test]
    fn mdi_client_class_is_global_and_has_private_storage() {
        let client = find(&ClassName::Name("MDICLIENT".into())).unwrap();
        assert!(client.system);
        assert_eq!(client.wnd_extra, 16);
        assert_eq!(client.background.load(Ordering::Relaxed), 13);
    }

    #[test]
    fn combo_list_class_is_global_and_distinct_from_listbox() {
        let combo = find(&ClassName::Name("combolbox".into())).unwrap();
        let ordinary = find(&ClassName::Name("listbox".into())).unwrap();
        assert!(combo.system);
        assert_ne!(combo.atom, ordinary.atom);
        assert_eq!(combo.wnd_extra, 8);
        assert_eq!(combo.style.load(Ordering::Relaxed), CS_GLOBALCLASS | CS_DBLCLKS | CS_SAVEBITS);
        assert_eq!(combo.wndproc.load(Ordering::Relaxed), WNDPROC_HANDLE_DEFAULT_CTRL);
    }

    #[test]
    fn nonclient_metrics_a_and_w_succeed() {
        use super::misc::{LogFontA, LogFontW, NonClientMetricsA, NonClientMetricsW};
        use core::mem::{offset_of, size_of};

        // Verify exact documented Win32 struct sizes and field byte offsets.
        assert_eq!(size_of::<LogFontA>(), 60);
        assert_eq!(size_of::<LogFontW>(), 92);
        assert_eq!(size_of::<NonClientMetricsA>(), 344);
        assert_eq!(size_of::<NonClientMetricsW>(), 504);

        assert_eq!(offset_of!(NonClientMetricsA, cb_size), 0);
        assert_eq!(offset_of!(NonClientMetricsA, i_border_width), 4);
        assert_eq!(offset_of!(NonClientMetricsA, i_scroll_width), 8);
        assert_eq!(offset_of!(NonClientMetricsA, i_scroll_height), 12);
        assert_eq!(offset_of!(NonClientMetricsA, i_caption_width), 16);
        assert_eq!(offset_of!(NonClientMetricsA, i_caption_height), 20);
        assert_eq!(offset_of!(NonClientMetricsA, lf_caption_font), 24);
        assert_eq!(offset_of!(NonClientMetricsA, i_sm_caption_width), 84);
        assert_eq!(offset_of!(NonClientMetricsA, i_sm_caption_height), 88);
        assert_eq!(offset_of!(NonClientMetricsA, lf_sm_caption_font), 92);
        assert_eq!(offset_of!(NonClientMetricsA, i_menu_width), 152);
        assert_eq!(offset_of!(NonClientMetricsA, i_menu_height), 156);
        assert_eq!(offset_of!(NonClientMetricsA, lf_menu_font), 160);
        assert_eq!(offset_of!(NonClientMetricsA, lf_status_font), 220);
        assert_eq!(offset_of!(NonClientMetricsA, lf_message_font), 280);
        assert_eq!(offset_of!(NonClientMetricsA, i_padded_border_width), 340);

        assert_eq!(offset_of!(NonClientMetricsW, cb_size), 0);
        assert_eq!(offset_of!(NonClientMetricsW, i_border_width), 4);
        assert_eq!(offset_of!(NonClientMetricsW, i_scroll_width), 8);
        assert_eq!(offset_of!(NonClientMetricsW, i_scroll_height), 12);
        assert_eq!(offset_of!(NonClientMetricsW, i_caption_width), 16);
        assert_eq!(offset_of!(NonClientMetricsW, i_caption_height), 20);
        assert_eq!(offset_of!(NonClientMetricsW, lf_caption_font), 24);
        assert_eq!(offset_of!(NonClientMetricsW, i_sm_caption_width), 116);
        assert_eq!(offset_of!(NonClientMetricsW, i_sm_caption_height), 120);
        assert_eq!(offset_of!(NonClientMetricsW, lf_sm_caption_font), 124);
        assert_eq!(offset_of!(NonClientMetricsW, i_menu_width), 216);
        assert_eq!(offset_of!(NonClientMetricsW, i_menu_height), 220);
        assert_eq!(offset_of!(NonClientMetricsW, lf_menu_font), 224);
        assert_eq!(offset_of!(NonClientMetricsW, lf_status_font), 316);
        assert_eq!(offset_of!(NonClientMetricsW, lf_message_font), 408);
        assert_eq!(offset_of!(NonClientMetricsW, i_padded_border_width), 500);

        unsafe {
            // NONCLIENTMETRICSA (Vista+ 344 bytes)
            let mut ncm_a = vec![0u8; 344];
            (ncm_a.as_mut_ptr() as *mut u32).write_unaligned(344);
            assert_eq!(
                super::misc::SystemParametersInfoA(0x0029, 344, ncm_a.as_mut_ptr(), 0),
                TRUE
            );
            assert_eq!((ncm_a.as_ptr().add(4) as *const i32).read_unaligned(), 1);
            assert_eq!((ncm_a.as_ptr().add(8) as *const i32).read_unaligned(), 17);
            assert_eq!((ncm_a.as_ptr().add(16) as *const i32).read_unaligned(), 36);
            assert_eq!((ncm_a.as_ptr().add(24) as *const i32).read_unaligned(), -12);
            assert_eq!(&ncm_a[24 + 28..24 + 28 + 9], b"Segoe UI\0");
            assert_eq!((ncm_a.as_ptr().add(84) as *const i32).read_unaligned(), 22);
            assert_eq!((ncm_a.as_ptr().add(88) as *const i32).read_unaligned(), 22);
            assert_eq!(&ncm_a[92 + 28..92 + 28 + 9], b"Segoe UI\0");
            assert_eq!((ncm_a.as_ptr().add(152) as *const i32).read_unaligned(), 19);
            assert_eq!((ncm_a.as_ptr().add(156) as *const i32).read_unaligned(), 19);
            assert_eq!(&ncm_a[160 + 28..160 + 28 + 9], b"Segoe UI\0");
            assert_eq!(&ncm_a[220 + 28..220 + 28 + 9], b"Segoe UI\0");
            assert_eq!(&ncm_a[280 + 28..280 + 28 + 9], b"Segoe UI\0");
            assert_eq!((ncm_a.as_ptr().add(340) as *const i32).read_unaligned(), 4);

            // Pre-Vista 340-byte NONCLIENTMETRICSA must not overwrite past byte 340.
            let mut ncm_a_old = vec![0xAAu8; 344];
            (ncm_a_old.as_mut_ptr() as *mut u32).write_unaligned(340);
            assert_eq!(
                super::misc::SystemParametersInfoA(0x0029, 340, ncm_a_old.as_mut_ptr(), 0),
                TRUE
            );
            assert_eq!(&ncm_a_old[340..344], &[0xAAu8; 4]);

            // NONCLIENTMETRICSW (Vista+ 504 bytes)
            let mut ncm_w = vec![0u8; 504];
            (ncm_w.as_mut_ptr() as *mut u32).write_unaligned(504);
            assert_eq!(
                super::misc::SystemParametersInfoW(0x0029, 504, ncm_w.as_mut_ptr(), 0),
                TRUE
            );
            assert_eq!((ncm_w.as_ptr().add(24) as *const i32).read_unaligned(), -12);
            assert_eq!(
                crate::strings::from_wide(ncm_w.as_ptr().add(24 + 28) as *const u16),
                "Segoe UI"
            );
            assert_eq!((ncm_w.as_ptr().add(116) as *const i32).read_unaligned(), 22);
            assert_eq!((ncm_w.as_ptr().add(120) as *const i32).read_unaligned(), 22);
            assert_eq!(
                crate::strings::from_wide(ncm_w.as_ptr().add(124 + 28) as *const u16),
                "Segoe UI"
            );
            assert_eq!((ncm_w.as_ptr().add(216) as *const i32).read_unaligned(), 19);
            assert_eq!((ncm_w.as_ptr().add(220) as *const i32).read_unaligned(), 19);
            assert_eq!(
                crate::strings::from_wide(ncm_w.as_ptr().add(224 + 28) as *const u16),
                "Segoe UI"
            );
            assert_eq!(
                crate::strings::from_wide(ncm_w.as_ptr().add(316 + 28) as *const u16),
                "Segoe UI"
            );
            assert_eq!(
                crate::strings::from_wide(ncm_w.as_ptr().add(408 + 28) as *const u16),
                "Segoe UI"
            );
            assert_eq!((ncm_w.as_ptr().add(500) as *const i32).read_unaligned(), 4);
        }
    }

    #[test]
    fn register_class_ex_preserves_icon_sm_menu_name_and_unaligned_io() {
        unsafe {
            let name_ex = crate::strings::to_wide_z("TestClassExFieldsUnaligned");
            let wcx = WNDCLASSEX {
                cb_size: std::mem::size_of::<WNDCLASSEX>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                wndproc: proc_ as *const () as usize,
                cls_extra: 4,
                wnd_extra: 12,
                instance: 0x1000_0000,
                icon: 0x1111,
                cursor: 0x2222,
                background: 0x3333,
                menu_name: 0x4444,
                class_name: name_ex.as_ptr() as usize,
                icon_sm: 0x5555,
            };
            // Deliberately misalign guest struct buffer by 1 byte.
            let mut raw_in = vec![0u8; std::mem::size_of::<WNDCLASSEX>() + 1];
            let unaligned_in = raw_in.as_mut_ptr().add(1) as *mut WNDCLASSEX;
            assert!(!unaligned_in.is_aligned());
            std::ptr::write_unaligned(unaligned_in, wcx);
            let atom = RegisterClassExW(unaligned_in);
            assert!(atom >= 0xC000);

            // Query into an unaligned output buffer with sentinel cb_size and class_name.
            let mut raw_out = vec![0u8; std::mem::size_of::<WNDCLASSEX>() + 1];
            let unaligned_out = raw_out.as_mut_ptr().add(1) as *mut WNDCLASSEX;
            std::ptr::write_unaligned(
                unaligned_out,
                WNDCLASSEX {
                    cb_size: 0xDEAD_BEEF,
                    style: 0,
                    wndproc: 0,
                    cls_extra: 0,
                    wnd_extra: 0,
                    instance: 0,
                    icon: 0,
                    cursor: 0,
                    background: 0,
                    menu_name: 0,
                    class_name: 0x7777,
                    icon_sm: 0,
                },
            );
            assert_eq!(GetClassInfoExW(0x1000_0000 as HINSTANCE, name_ex.as_ptr(), unaligned_out), atom as BOOL);
            let got = std::ptr::read_unaligned(unaligned_out);
            assert_eq!(got.cb_size, 0xDEAD_BEEF, "GetClassInfoEx must preserve caller cbSize");
            assert_eq!(got.class_name, 0x7777, "GetClassInfoEx must preserve caller lpszClassName");
            assert_eq!(got.icon, 0x1111);
            assert_eq!(got.icon_sm, 0x5555, "RegisterClassEx must preserve distinct hIconSm");
            assert_eq!(got.menu_name, 0x4444, "RegisterClassEx must preserve lpszMenuName");
            assert_eq!(UnregisterClassW(name_ex.as_ptr(), std::ptr::null_mut()), TRUE);

            // Plain RegisterClassW preserves menu_name and leaves icon_sm as 0 (not copied from icon).
            let name_plain = crate::strings::to_wide_z("TestClassPlainMenu");
            let wc = WNDCLASS {
                style: CS_DBLCLKS,
                wndproc: proc_ as *const () as usize,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0x8888,
                cursor: 0,
                background: 0,
                menu_name: 0x9999,
                class_name: name_plain.as_ptr() as usize,
            };
            let atom2 = RegisterClassW(&wc);
            assert!(atom2 >= 0xC000);
            let cls2 = find(&ClassName::Atom(atom2)).unwrap();
            assert_eq!(cls2.icon.load(Ordering::Relaxed), 0x8888);
            assert_eq!(cls2.icon_sm.load(Ordering::Relaxed), 0);
            assert_eq!(cls2.menu_name.load(Ordering::Relaxed), 0x9999);
            assert_eq!(UnregisterClassW(name_plain.as_ptr(), std::ptr::null_mut()), TRUE);
        }
    }
}
