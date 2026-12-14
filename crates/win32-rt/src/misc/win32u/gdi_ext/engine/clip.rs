//! Driver-created CLIPOBJ instances can describe DC_TRIVIAL or DC_RECT.
//! A path snapshot owns its rectangle independently of the original clip.
use super::*;

struct ClipState {
    public: Box<UnsafeCell<Clip>>,
    exhausted: bool,
}

fn clips() -> MutexGuard<'static, HashMap<usize, ClipState>> {
    static ALL: OnceLock<Mutex<HashMap<usize, ClipState>>> = OnceLock::new();
    ALL.get_or_init(Default::default).lock().unwrap()
}

pub unsafe extern "win64" fn NtGdiEngCreateClip() -> *mut u8 {
    let mut all = clips();
    if all.try_reserve(1).is_err() {
        return null_mut();
    }
    let public = Box::new(UnsafeCell::new(Clip::default()));
    let ptr = public.get().cast::<u8>();
    all.insert(
        ptr as usize,
        ClipState {
            public,
            exhausted: false,
        },
    );
    ptr
}

pub unsafe extern "win64" fn NtGdiEngDeleteClip(clip: *mut u8) {
    clips().remove(&(clip as usize));
}

impl ClipState {
    unsafe fn bounds(&self) -> Option<Rect> {
        let clip = self.public.get().read();
        match clip.complexity {
            DC_RECT if clip.bounds.valid() => Some(clip.bounds),
            DC_TRIVIAL => Some(Rect::default()),
            _ => None,
        }
    }
}

pub unsafe extern "win64" fn NtGdiCLIPOBJ_cEnumStart(
    clip: *mut u8,
    _all: BOOL,
    kind: u32,
    direction: u32,
    _limit: u32,
) -> u32 {
    let mut all = clips();
    let Some(state) = all.get_mut(&(clip as usize)) else {
        return u32::MAX;
    };
    // CT_RECTANGLES and CD_RIGHTDOWN..CD_ANY. A single bank rectangle is
    // independent of traversal direction and fits any positive limit.
    if kind != 0 || direction > 4 {
        return u32::MAX;
    }
    let Some(rect) = state.bounds() else {
        return u32::MAX;
    };
    state.exhausted = false;
    u32::from(!rect.empty())
}

pub unsafe extern "win64" fn NtGdiCLIPOBJ_bEnum(
    clip: *mut u8,
    bytes: u32,
    result: *mut u32,
) -> BOOL {
    let mut all = clips();
    let Some(state) = all.get_mut(&(clip as usize)) else {
        return FALSE;
    };
    let Some(rect) = state.bounds() else {
        return FALSE;
    };
    if bytes < 4 || !guest_buffer(result, 1, true) {
        return FALSE;
    }
    if state.exhausted || rect.empty() {
        result.write_unaligned(0);
        return FALSE;
    }
    // ENUMRECTS starts with a DWORD count. A short but usable buffer
    // yields zero rectangles and TRUE, allowing a larger retry.
    if bytes < 20 {
        result.write_unaligned(0);
        return TRUE;
    }
    if !guest_buffer(result, 5, true) {
        return FALSE;
    }
    result.write_unaligned(1);
    result.add(1).cast::<Rect>().write_unaligned(rect);
    state.exhausted = true;
    FALSE
}

const PO_ALL_INTEGERS: u32 = 4;
const PO_ENUM_AS_INTEGERS: u32 = 8;
const PD_BEGINSUBPATH: u32 = 1;
const PD_ENDSUBPATH: u32 = 2;
const PD_CLOSEFIGURE: u32 = 8;

enum PathKind {
    Rect {
        rect: Rect,
        points: Box<UnsafeCell<[[i32; 2]; 4]>>,
    },
    Polylines {
        subpaths: Vec<Box<UnsafeCell<Vec<[i32; 2]>>>>,
        cursor: usize,
    },
}

struct PathState {
    public: Box<UnsafeCell<[u32; 2]>>,
    fixed: Rect,
    kind: PathKind,
    exhausted: bool,
}

fn paths() -> MutexGuard<'static, HashMap<usize, PathState>> {
    static ALL: OnceLock<Mutex<HashMap<usize, PathState>>> = OnceLock::new();
    ALL.get_or_init(Default::default).lock().unwrap()
}

fn fixed(rect: Rect) -> Option<Rect> {
    Some(Rect {
        left: rect.left.checked_mul(16)?,
        top: rect.top.checked_mul(16)?,
        right: rect.right.checked_mul(16)?,
        bottom: rect.bottom.checked_mul(16)?,
    })
}

/// Creates a live `PATHOBJ*` backed by arbitrary 28.4 fixed-point vector
/// subpaths (e.g. from `NtGdiFONTOBJ_cGetGlyphs(..., FO_PATHOBJ, ...)`).
/// Compatible with `NtGdiPATHOBJ_vGetBounds`, `NtGdiPATHOBJ_vEnumStart`,
/// `NtGdiPATHOBJ_bEnum`, and `NtGdiEngDeletePath`.
pub(crate) fn create_outline_path(bounds_fx: [i32; 4], subpaths: Vec<Vec<[i32; 2]>>) -> *mut u8 {
    let mut all = paths();
    if all.try_reserve(1).is_err() {
        return null_mut();
    }
    let total_pts: u32 = subpaths
        .iter()
        .map(|sp| sp.len() as u32)
        .fold(0u32, u32::saturating_add);
    let public = Box::new(UnsafeCell::new([0u32, total_pts]));
    let ptr = public.get().cast::<u8>();
    let boxed_subpaths = subpaths
        .into_iter()
        .map(|sp| Box::new(UnsafeCell::new(sp)))
        .collect();
    all.insert(
        ptr as usize,
        PathState {
            public,
            fixed: Rect {
                left: bounds_fx[0],
                top: bounds_fx[1],
                right: bounds_fx[2],
                bottom: bounds_fx[3],
            },
            kind: PathKind::Polylines {
                subpaths: boxed_subpaths,
                cursor: 0,
            },
            exhausted: false,
        },
    );
    ptr
}

pub unsafe extern "win64" fn NtGdiCLIPOBJ_ppoGetPath(clip: *mut u8) -> *mut u8 {
    let rect = clips()
        .get(&(clip as usize))
        .and_then(|state| state.bounds());
    let Some(rect) = rect.filter(|r| !r.empty()) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let Some(fixed) = fixed(rect) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let mut all = paths();
    if all.try_reserve(1).is_err() {
        return null_mut();
    }
    let public = Box::new(UnsafeCell::new([PO_ALL_INTEGERS, 4]));
    let ptr = public.get().cast::<u8>();
    all.insert(
        ptr as usize,
        PathState {
            public,
            fixed,
            kind: PathKind::Rect {
                rect,
                points: Box::new(UnsafeCell::new([[0; 2]; 4])),
            },
            exhausted: false,
        },
    );
    ptr
}

pub unsafe extern "win64" fn NtGdiEngDeletePath(path: *mut u8) {
    paths().remove(&(path as usize));
}

pub unsafe extern "win64" fn NtGdiPATHOBJ_vGetBounds(path: *const u8, out: *mut u8) {
    let all = paths();
    let Some(state) = all.get(&(path as usize)) else {
        return;
    };
    if guest_buffer(out, 16, true) {
        // RECTFX includes the extreme points of the outline. Its upper
        // limits are exclusive, so advance each by one 28.4 unit.
        let mut bounds = state.fixed;
        bounds.right = bounds.right.saturating_add(1);
        bounds.bottom = bounds.bottom.saturating_add(1);
        out.cast::<Rect>().write_unaligned(bounds);
    }
}

pub unsafe extern "win64" fn NtGdiPATHOBJ_vEnumStart(path: *mut u8) {
    if let Some(state) = paths().get_mut(&(path as usize)) {
        state.exhausted = false;
        if let PathKind::Polylines { cursor, .. } = &mut state.kind {
            *cursor = 0;
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct PathData {
    flags: u32,
    count: u32,
    points: usize,
}

pub unsafe extern "win64" fn NtGdiPATHOBJ_bEnum(path: *mut u8, out: *mut u8) -> BOOL {
    let mut all = paths();
    let Some(state) = all.get_mut(&(path as usize)) else {
        return FALSE;
    };
    let out = out.cast::<PathData>();
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    if state.exhausted {
        out.write_unaligned(PathData::default());
        return FALSE;
    }
    let flags = state.public.get().read()[0];
    match &mut state.kind {
        PathKind::Rect { rect, points } => {
            let r = if flags & PO_ENUM_AS_INTEGERS != 0 {
                *rect
            } else {
                state.fixed
            };
            let pts = points.get();
            pts.write([
                [r.left, r.top],
                [r.right, r.top],
                [r.right, r.bottom],
                [r.left, r.bottom],
            ]);
            out.write_unaligned(PathData {
                flags: PD_BEGINSUBPATH | PD_ENDSUBPATH | PD_CLOSEFIGURE,
                count: 4,
                points: pts as usize,
            });
            state.exhausted = true;
            // FALSE means this is the last record, including a one-record path.
            FALSE
        }
        PathKind::Polylines { subpaths, cursor } => {
            if *cursor >= subpaths.len() {
                out.write_unaligned(PathData::default());
                state.exhausted = true;
                return FALSE;
            }
            let idx = *cursor;
            let vec_ref = &*subpaths[idx].get();
            out.write_unaligned(PathData {
                flags: PD_BEGINSUBPATH | PD_ENDSUBPATH | PD_CLOSEFIGURE,
                count: vec_ref.len() as u32,
                points: vec_ref.as_ptr() as usize,
            });
            *cursor += 1;
            if *cursor >= subpaths.len() {
                state.exhausted = true;
                FALSE
            } else {
                TRUE
            }
        }
    }
}

pub(super) fn path_rect(path: *const u8) -> Option<Rect> {
    paths().get(&(path as usize)).and_then(|s| match &s.kind {
        PathKind::Rect { rect, .. } => Some(*rect),
        PathKind::Polylines { .. } => None,
    })
}
