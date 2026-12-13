// Wine 12.0-rc2 include/urlmon.idl, include/hlink.idl and dlls/urlmon/umon.c
// (Copyright 1999 Ulrich Czekalla, 2002 Huw D M Davies, 2005 Jacek Caban).
// Frame service lookup follows dlls/mshtml/navigate.c (Copyright 2006-2010
// Jacek Caban for CodeWeavers). Adapted for explicit guest frames only.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::binding::invoke;
use super::*;
use crate::misc::hlink::{
    HlinkCreateFromMoniker, HlinkCreateFromString, IID_IHlink, IID_IHlinkFrame,
};
use std::ptr::{null, null_mut, read_unaligned};

const HLNF_INTERNALJUMP: u32 = 1;
const HLNF_OPENINNEWWINDOW: u32 = 2;
const HLNF_NAVIGATINGBACK: u32 = 4;
const HLNF_NAVIGATINGFORWARD: u32 = 8;
const HLNF_CREATENOHISTORY: u32 = 0x20;
const HLID_PREVIOUS: u32 = 0xffff_ffff;
const HLID_NEXT: u32 = 0xffff_fffe;
const HLID_CURRENT: u32 = 0xffff_fffd;

enum Target {
    Name(LPCWSTR),
    Moniker(*mut c_void),
}

impl Target {
    unsafe fn is_empty(&self) -> bool {
        match *self {
            Self::Name(text) => text.is_null() || read_unaligned(text) == 0,
            Self::Moniker(mk) => mk.is_null(),
        }
    }

    unsafe fn create_link(self, location: LPCWSTR) -> Result<OwnedComPtr, HRESULT> {
        // The shared HLINK constructors split a URL fragment from its
        // target, or keep an existing moniker's identity and AddRef it.
        let mut link = null_mut();
        let hr = match self {
            Self::Name(text) => HlinkCreateFromString(
                text,
                location,
                null(),
                null_mut(),
                0,
                null_mut(),
                &IID_IHlink,
                &mut link,
            ),
            Self::Moniker(mk) => HlinkCreateFromMoniker(
                mk,
                location,
                null(),
                null_mut(),
                0,
                null_mut(),
                &IID_IHlink,
                &mut link,
            ),
        };
        if hr < 0 {
            Err(hr)
        } else if link.is_null() {
            Err(E_FAIL)
        } else {
            Ok(OwnedComPtr(link))
        }
    }
}

unsafe fn find_frame(source: *mut c_void) -> Result<OwnedComPtr, HRESULT> {
    if source.is_null() {
        log::warn!("URLMON cannot navigate outside a guest hyperlink frame");
        return Err(E_NOTIMPL);
    }
    match OwnedComPtr::query(source, &IID_IHlinkFrame) {
        Err(E_NOINTERFACE) => {}
        result => return result,
    }
    let provider = OwnedComPtr::query(source, &callback::IID_IServiceProvider)?;
    let mut frame = null_mut::<c_void>();
    // SID_SHlinkFrame == IID_IHlinkFrame (hlink.idl).
    let iid = &IID_IHlinkFrame as *const Guid as u64;
    let hr = invoke(
        provider.0,
        3,
        &[iid, iid, std::ptr::addr_of_mut!(frame) as u64],
    );
    if hr < 0 {
        Err(hr)
    } else if frame.is_null() {
        Err(E_NOINTERFACE)
    } else {
        Ok(OwnedComPtr(frame))
    }
}

unsafe fn bind_context(input: *mut c_void) -> Result<OwnedComPtr, HRESULT> {
    if !input.is_null() {
        return Ok(OwnedComPtr::retain(input));
    }
    let mut created = null_mut();
    let hr = create_bind_context(0, &mut created);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(OwnedComPtr(created))
    }
}

unsafe fn get_interface(call: impl FnOnce(u64) -> HRESULT) -> Result<OwnedComPtr, HRESULT> {
    let mut interface = null_mut::<c_void>();
    let hr = call(std::ptr::addr_of_mut!(interface) as u64);
    if hr < 0 {
        return Err(hr);
    }
    if interface.is_null() {
        return Err(E_FAIL);
    }
    let interface = OwnedComPtr(interface);
    if hr != S_OK {
        return Err(E_FAIL);
    }
    Ok(interface)
}

// Microsoft's HlinkGoBack and HlinkGoForward require the initiating
// object to be the current object in its own frame. Require a registered
// current object, without permitting a bind or activation to find one.
unsafe fn history_target(
    source: *mut c_void,
    frame: *mut c_void,
    id: u32,
) -> Result<(OwnedComPtr, OwnedComPtr), HRESULT> {
    let browse = get_interface(|out| invoke(frame, 4, &[out]))?;
    let link = |index: u32| get_interface(|out| invoke(browse.0, 13, &[index as u64, out]));
    let current = link(HLID_CURRENT)?;
    let moniker = get_interface(|out| invoke(current.0, 6, &[0, out, 0]))?;
    let registered =
        get_interface(|out| invoke(browse.0, 4, &[moniker.0 as u64, FALSE as u64, out]))?;
    let caller = OwnedComPtr::query(source, &IID_IUnknown)?;
    let owner = OwnedComPtr::query(registered.0, &IID_IUnknown)?;
    if owner.0 != caller.0 {
        return Err(E_FAIL);
    }
    let target = link(id)?;
    // QueryService, GetObject and GetHlink can call guest code. A
    // reentrant stack change invalidates the original current object.
    let observed = link(HLID_CURRENT)?;
    if OwnedComPtr::query(observed.0, &IID_IUnknown)?.0
        != OwnedComPtr::query(current.0, &IID_IUnknown)?.0
    {
        return Err(E_FAIL);
    }
    Ok((browse, target))
}

unsafe fn history(source: *mut c_void, id: u32, flags: u32) -> HRESULT {
    if source.is_null() {
        return E_INVALIDARG;
    }
    let frame = match find_frame(source) {
        Ok(frame) => frame,
        Err(hr) => return hr,
    };
    let context = match bind_context(null_mut()) {
        Ok(context) => context,
        Err(hr) => return hr,
    };
    let (_browse, target) = match history_target(source, frame.0, id) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    // The host frame decides whether to complete or cancel, and updates
    // its stack. Moving the cursor here could double-advance after reentry.
    invoke(
        frame.0,
        5,
        &[flags as u64, context.0 as u64, 0, target.0 as u64],
    )
}

pub unsafe extern "win64" fn HlinkGoBack(source: *mut c_void) -> HRESULT {
    history(source, HLID_PREVIOUS, HLNF_NAVIGATINGBACK)
}

pub unsafe extern "win64" fn HlinkGoForward(source: *mut c_void) -> HRESULT {
    history(source, HLID_NEXT, HLNF_NAVIGATINGFORWARD)
}

unsafe fn navigate(
    target: Target,
    location: LPCWSTR,
    frame_name: LPCWSTR,
    source: *mut c_void,
    context: *mut c_void,
    sink: *mut c_void,
    flags: u32,
    reserved: u32,
) -> HRESULT {
    if reserved != 0 || (target.is_empty() && (location.is_null() || read_unaligned(location) == 0))
    {
        return E_INVALIDARG;
    }
    if flags & !(HLNF_INTERNALJUMP | HLNF_OPENINNEWWINDOW | HLNF_CREATENOHISTORY) != 0 {
        log::warn!("URLMON unsupported hyperlink history or navigation flags {flags:#x}");
        return E_NOTIMPL;
    }
    let frame = match find_frame(source) {
        Ok(frame) => frame,
        Err(hr) => return hr,
    };
    // Two-argument HlinkNavigate* helpers omit the context. The frame
    // needs a real IBindCtx even for synchronous navigation.
    let context = match bind_context(context) {
        Ok(context) => context,
        Err(hr) => return hr,
    };
    let _sink = (!sink.is_null()).then(|| OwnedComPtr::retain(sink));
    let link = match target.create_link(location) {
        Ok(link) => link,
        Err(hr) => return hr,
    };
    if !frame_name.is_null() {
        let hr = invoke(link.0, 11, &[frame_name as u64]);
        if hr < 0 {
            return hr;
        }
    }
    let flags = if flags == 0 {
        HLNF_OPENINNEWWINDOW
    } else {
        flags
    };
    // Never use IHlink::Navigate's stand-alone fallback or ShellExecute.
    // The supplied frame implements the operation and owns the result.
    invoke(
        frame.0,
        5,
        &[flags as u64, context.0 as u64, sink as u64, link.0 as u64],
    )
}

pub unsafe extern "win64" fn HlinkSimpleNavigateToString(
    target: LPCWSTR,
    location: LPCWSTR,
    frame: LPCWSTR,
    source: *mut c_void,
    context: *mut c_void,
    sink: *mut c_void,
    flags: u32,
    reserved: u32,
) -> HRESULT {
    navigate(
        Target::Name(target),
        location,
        frame,
        source,
        context,
        sink,
        flags,
        reserved,
    )
}

pub unsafe extern "win64" fn HlinkSimpleNavigateToMoniker(
    target: *mut c_void,
    location: LPCWSTR,
    frame: LPCWSTR,
    source: *mut c_void,
    context: *mut c_void,
    sink: *mut c_void,
    flags: u32,
    reserved: u32,
) -> HRESULT {
    navigate(
        Target::Moniker(target),
        location,
        frame,
        source,
        context,
        sink,
        flags,
        reserved,
    )
}

pub unsafe extern "win64" fn HlinkNavigateString(source: *mut c_void, target: LPCWSTR) -> HRESULT {
    HlinkSimpleNavigateToString(target, null(), null(), source, null_mut(), null_mut(), 0, 0)
}

pub unsafe extern "win64" fn HlinkNavigateMoniker(
    source: *mut c_void,
    target: *mut c_void,
) -> HRESULT {
    HlinkSimpleNavigateToMoniker(target, null(), null(), source, null_mut(), null_mut(), 0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree;

    struct Visit {
        flags: u32,
        context: usize,
        moniker: usize,
        name: Option<String>,
        location: Option<String>,
        frame_name: Option<String>,
    }

    type Frame = ComObj<Mutex<Vec<Visit>>>;

    unsafe extern "win64" fn query(
        this: *mut Frame,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IHlinkFrame])
    }

    unsafe fn take_text(text: LPWSTR) -> Option<String> {
        let value = strings::from_wide_opt(text);
        CoTaskMemFree(text.cast());
        value
    }

    unsafe extern "win64" fn visit(
        this: *mut Frame,
        flags: u32,
        context: *mut c_void,
        sink: *mut c_void,
        link: *mut c_void,
    ) -> HRESULT {
        if context.is_null() || link.is_null() || !sink.is_null() {
            return E_INVALIDARG;
        }
        let mut name = null_mut::<u16>();
        let mut location = null_mut::<u16>();
        let mut frame_name = null_mut::<u16>();
        let mut moniker = null_mut::<c_void>();
        let hr1 = invoke(
            link,
            8,
            &[
                0,
                std::ptr::addr_of_mut!(name) as u64,
                std::ptr::addr_of_mut!(location) as u64,
            ],
        );
        let hr2 = invoke(link, 12, &[std::ptr::addr_of_mut!(frame_name) as u64]);
        let hr3 = invoke(link, 6, &[0, std::ptr::addr_of_mut!(moniker) as u64, 0]);
        let record = Visit {
            flags,
            context: context as usize,
            name: take_text(name),
            location: take_text(location),
            frame_name: take_text(frame_name),
            moniker: moniker as usize,
        };
        if !moniker.is_null() {
            com_call_release(moniker);
        }
        if hr1 < 0 || hr2 < 0 || hr3 < 0 {
            return E_FAIL;
        }
        Frame::inner(this).lock().unwrap().push(record);
        if flags == HLNF_CREATENOHISTORY {
            E_ABORT
        } else {
            S_OK
        }
    }

    #[test]
    fn caller_frame_owns_navigation_and_observes_target_moniker_and_context() {
        static TABLE: OnceLock<[usize; 6]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                com_add_ref::<Mutex<Vec<Visit>>> as *const () as usize,
                com_release::<Mutex<Vec<Visit>>> as *const () as usize,
                0,
                0,
                visit as *const () as usize,
            ]
        });
        unsafe {
            let frame = Frame::new(table, Mutex::new(Vec::new()));
            let source = frame.cast();
            let mut text = vec![0xa5];
            text.extend(
                strings::to_wide_z("https://links.invalid/item#part")
                    .into_iter()
                    .flat_map(u16::to_le_bytes),
            );
            let target = text.as_ptr().add(1).cast();
            let mut ctx = null_mut();
            let mut mk = null_mut();
            assert_eq!(create_bind_context(0, &mut ctx), S_OK);
            assert_eq!(
                CreateURLMoniker(
                    null_mut(),
                    strings::to_wide_z("https://links.invalid/mk").as_ptr(),
                    &mut mk
                ),
                S_OK
            );
            assert_eq!(HlinkNavigateString(null_mut(), target), E_NOTIMPL);
            assert_eq!(HlinkNavigateString(ctx, target), E_NOINTERFACE);
            assert_eq!(HlinkNavigateMoniker(source, null_mut()), E_INVALIDARG);
            assert_eq!(
                HlinkSimpleNavigateToString(target, null(), null(), source, ctx, null_mut(), 0, 1),
                E_INVALIDARG
            );
            assert_eq!(
                HlinkSimpleNavigateToMoniker(mk, null(), null(), source, ctx, null_mut(), 4, 0),
                E_NOTIMPL
            );
            assert!(Frame::inner(frame).lock().unwrap().is_empty());

            assert_eq!(HlinkNavigateString(source, target), S_OK);
            assert_eq!(HlinkNavigateMoniker(source, mk), S_OK);
            let location = strings::to_wide_z("here");
            let name = strings::to_wide_z("details");
            assert_eq!(
                HlinkSimpleNavigateToMoniker(
                    mk,
                    location.as_ptr(),
                    name.as_ptr(),
                    source,
                    ctx,
                    null_mut(),
                    HLNF_CREATENOHISTORY,
                    0
                ),
                E_ABORT
            );
            assert_eq!(
                HlinkSimpleNavigateToString(
                    null(),
                    location.as_ptr(),
                    null(),
                    source,
                    ctx,
                    null_mut(),
                    HLNF_INTERNALJUMP,
                    0
                ),
                S_OK
            );
            let visits = Frame::inner(frame).lock().unwrap();
            assert_eq!(visits.len(), 4);
            assert_eq!(visits[0].flags, HLNF_OPENINNEWWINDOW);
            assert_eq!(
                visits[0].name.as_deref(),
                Some("https://links.invalid/item")
            );
            assert_eq!(visits[0].location.as_deref(), Some("part"));
            assert!(visits[0].frame_name.is_none());
            assert_eq!(visits[1].moniker, mk as usize);
            assert_eq!(visits[2].moniker, mk as usize);
            assert_eq!(visits[2].context, ctx as usize);
            assert_eq!(visits[2].location.as_deref(), Some("here"));
            assert_eq!(visits[2].frame_name.as_deref(), Some("details"));
            assert_eq!(visits[3].flags, HLNF_INTERNALJUMP);
            assert_eq!(visits[3].moniker, 0);
            assert_eq!(visits[3].location.as_deref(), Some("here"));
            drop(visits);
            assert_eq!(com_call_release(mk), 0);
            assert_eq!(com_call_release(ctx), 0);
            assert_eq!(com_release(frame), 0);
        }
    }
    struct History {
        browse: OwnedComPtr,
        cancelled: std::sync::atomic::AtomicBool,
        calls: AtomicU32,
    }

    unsafe extern "win64" fn history_query(
        this: *mut ComObj<History>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_IHlinkFrame])
    }

    unsafe extern "win64" fn browse_for_frame(
        this: *mut ComObj<History>,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let browse = ComObj::inner(this).browse.0;
        com_call_add_ref(browse);
        out.write_unaligned(browse);
        S_OK
    }

    unsafe extern "win64" fn follow_history(
        this: *mut ComObj<History>,
        flags: u32,
        context: *mut c_void,
        sink: *mut c_void,
        link: *mut c_void,
    ) -> HRESULT {
        let frame = ComObj::inner(this);
        frame.calls.fetch_add(1, Ordering::Relaxed);
        if context.is_null() || !sink.is_null() {
            return E_INVALIDARG;
        }
        let index = match flags {
            HLNF_NAVIGATINGBACK => HLID_PREVIOUS,
            HLNF_NAVIGATINGFORWARD => HLID_NEXT,
            _ => return E_INVALIDARG,
        };
        let expected = get_interface(|out| invoke(frame.browse.0, 13, &[index as u64, out]));
        if !matches!(expected, Ok(ref item) if item.0 == link) {
            return E_FAIL;
        }
        if frame.cancelled.load(Ordering::Relaxed) {
            return E_ABORT;
        }
        // Only the guest frame advances its own history cursor.
        invoke(frame.browse.0, 14, &[index as u64])
    }

    #[test]
    fn history_checks_current_registration_and_delegates_cursor_changes() {
        use crate::misc::hlink::{HlinkCreateBrowseContext, IID_IHlinkBrowseContext};
        static TABLE: OnceLock<[usize; 6]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                history_query as *const () as usize,
                com_add_ref::<History> as *const () as usize,
                com_release::<History> as *const () as usize,
                0,
                browse_for_frame as *const () as usize,
                follow_history as *const () as usize,
            ]
        });
        unsafe {
            let mut browse = null_mut();
            assert_eq!(
                HlinkCreateBrowseContext(null_mut(), &IID_IHlinkBrowseContext, &mut browse),
                S_OK
            );
            let make_frame = || {
                ComObj::new(
                    table,
                    History {
                        browse: OwnedComPtr::retain(browse),
                        cancelled: false.into(),
                        calls: 0.into(),
                    },
                )
            };
            let owner = make_frame();
            let other = make_frame();
            let source = owner.cast();
            let frame = ComObj::inner(owner);
            let moniker = |url: &str| {
                let mut mk = null_mut();
                assert_eq!(
                    CreateURLMoniker(null_mut(), strings::to_wide_z(url).as_ptr(), &mut mk),
                    S_OK
                );
                OwnedComPtr(mk)
            };
            let first = moniker("https://links.invalid/first");
            let second = moniker("https://links.invalid/next");
            assert_eq!(invoke(browse, 8, &[first.0 as u64, 0, 0]), S_OK);
            let mut id = 0u32;
            assert_eq!(
                invoke(
                    browse,
                    9,
                    &[0, second.0 as u64, 0, 0, std::ptr::addr_of_mut!(id) as u64]
                ),
                S_OK
            );
            assert_eq!(HlinkGoBack(null_mut()), E_INVALIDARG);
            assert_eq!(HlinkGoBack(source), E_FAIL);
            let mut cookies = [0u32; 2];
            for (cookie, mk) in cookies.iter_mut().zip([first, second]) {
                assert_eq!(
                    invoke(
                        browse,
                        3,
                        &[0, source as u64, mk.0 as u64, cookie as *mut u32 as u64]
                    ),
                    S_OK
                );
                assert_ne!(*cookie, 0);
            }
            assert_eq!(HlinkGoBack(other.cast()), E_FAIL);
            assert_eq!(HlinkGoForward(source), E_FAIL);
            assert_eq!(ComObj::inner(other).calls.load(Ordering::Relaxed), 0);
            assert_eq!(frame.calls.load(Ordering::Relaxed), 0);
            frame.cancelled.store(true, Ordering::Relaxed);
            assert_eq!(HlinkGoBack(source), E_ABORT);
            frame.cancelled.store(false, Ordering::Relaxed);
            assert_eq!(HlinkGoBack(source), S_OK);
            assert_eq!(HlinkGoBack(source), E_FAIL);
            assert_eq!(HlinkGoForward(source), S_OK);
            assert_eq!(HlinkGoForward(source), E_FAIL);
            assert_eq!(frame.calls.load(Ordering::Relaxed), 3);
            for cookie in cookies {
                assert_eq!(invoke(browse, 5, &[cookie as u64]), S_OK);
            }
            assert_eq!(com_release(other), 0);
            assert_eq!(com_release(owner), 0);
            assert_eq!(com_call_release(browse), 0);
        }
    }
}
