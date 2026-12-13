//! ID3DXBaseEffect value conversions and unaligned matrix/vector access.
//! Based on Wine 12 dlls/d3dx9_36/effect.c (Christian Costa and Rico
//! Schüller), LGPL-2.1-or-later.

use super::*;
use handles::Selection;
use model::convert;

impl Selection {
    fn color(self) -> bool {
        self.ty.kind == 3
            && self.ty.elements == 0
            && self.ty.width() >= 3
            && (self.ty.class == 1 || self.ty.class == 2 && self.ty.cols == 1)
    }
    fn range(self) -> std::ops::Range<usize> {
        self.offset..self.offset + self.ty.words()
    }
}

fn pack(v: &[u32]) -> u32 {
    v.iter().zip([16, 8, 0, 24]).fold(0, |word, (&x, shift)| {
        word | (((f32::from_bits(x).clamp(0.0, 1.0) * 255.) as u32) << shift)
    })
}
fn unpack(word: u32) -> [u32; 4] {
    [16, 8, 0, 24].map(|shift| ((((word >> shift) & 255) as f32) * (1. / 255.)).to_bits())
}

unsafe extern "win64" fn set_value(this: This, h: Handle, data: *const u8, bytes: u32) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        let size = sel.ty.bytes();
        if size > bytes as usize {
            return Err(INVALID);
        }
        checked_range(data, size, false)?;
        match sel.ty.kind {
            4 => set_text(fx, sel, data.cast::<Handle>().read_unaligned()),
            5..=9 | 15 | 16 => set_object(fx, sel, data.cast::<Object>().read_unaligned()),
            _ => fx.change(sel.id, |d| {
                let out = &mut d.words_mut()?[sel.range()];
                for (i, v) in out.iter_mut().enumerate() {
                    *v = data.cast::<u32>().add(i).read_unaligned();
                }
                Ok(())
            }),
        }
    })
}

unsafe extern "win64" fn get_value(this: This, h: Handle, data: *mut u8, bytes: u32) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        let size = sel.ty.bytes();
        if size > bytes as usize {
            return Err(INVALID);
        }
        checked_range(data, size, true)?;
        match fx.value(sel.id) {
            Datum::Text(s) => store(
                data.cast::<Handle>(),
                s.as_ref().map_or(null(), |s| s.as_ptr().cast()),
            ),
            Datum::Object(obj) => give(obj.as_deref(), data.cast()),
            Datum::Words(w) => {
                for (i, &v) in w[sel.range()].iter().enumerate() {
                    let word = if sel.ty.kind == 1 {
                        u32::from(v != 0)
                    } else {
                        v
                    };
                    data.cast::<u32>().add(i).write_unaligned(word);
                }
                Ok(())
            }
        }
    })
}

pub(super) unsafe extern "win64" fn set_raw(
    this: This,
    h: Handle,
    data: *const u8,
    offset: u32,
    bytes: u32,
) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        if sel.ty.class == 4 || offset as usize + bytes as usize > sel.ty.bytes() {
            return Err(INVALID);
        }
        checked_range(data, bytes as usize, false)?;
        fx.change(sel.id, |d| {
            let out = d.words_mut()?[sel.range()].as_mut_ptr().cast::<u8>();
            std::ptr::copy(data, out.add(offset as usize), bytes as usize);
            Ok(())
        })
    })
}

unsafe fn scalar_set(this: This, h: Handle, kind: u32, v: u32) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        fx.change(sel.id, |d| {
            let w = &mut d.words_mut()?[sel.range()];
            if kind == 2 && sel.color() {
                w.copy_from_slice(&unpack(v)[..sel.ty.width()]);
            } else if sel.ty.elements == 0 && w.len() == 1 {
                w[0] = convert(v, kind, sel.ty.kind);
            } else {
                return Err(INVALID);
            }
            Ok(())
        })
    })
}
unsafe fn scalar_get(this: This, h: Handle, kind: u32, out: *mut u32) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        let d = fx.value(sel.id);
        let w = &d.words()?[sel.range()];
        if kind == 2 && sel.color() {
            store(out, pack(w))
        } else if sel.ty.elements == 0 && w.len() == 1 {
            store(out, convert(w[0], sel.ty.kind, kind))
        } else {
            Err(INVALID)
        }
    })
}

unsafe extern "win64" fn set_bool(this: This, h: Handle, value: i32) -> HRESULT {
    scalar_set(this, h, 1, u32::from(value != 0))
}
unsafe extern "win64" fn get_bool(this: This, h: Handle, out: *mut i32) -> HRESULT {
    scalar_get(this, h, 1, out.cast())
}
unsafe extern "win64" fn set_int(this: This, h: Handle, value: i32) -> HRESULT {
    scalar_set(this, h, 2, value as u32)
}
unsafe extern "win64" fn get_int(this: This, h: Handle, out: *mut i32) -> HRESULT {
    scalar_get(this, h, 2, out.cast())
}
unsafe extern "win64" fn set_float(this: This, h: Handle, value: f32) -> HRESULT {
    scalar_set(this, h, 3, value.to_bits())
}
crate::win64_bridge!(fn set_float(This, Handle, f32) -> HRESULT);
unsafe extern "win64" fn get_float(this: This, h: Handle, out: *mut f32) -> HRESULT {
    scalar_get(this, h, 3, out.cast())
}

unsafe extern "win64" fn set_array<const KIND: u32>(
    this: This,
    h: Handle,
    v: *const u32,
    count: u32,
) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        if sel.ty.class == 4 {
            return Err(INVALID);
        }
        let n = sel.ty.words().min(count as usize);
        checked_range(v, n, false)?;
        fx.change(sel.id, |d| {
            let w = d.words_mut()?;
            for i in 0..n {
                let bits = v.add(i).read_unaligned();
                w[sel.offset + i] = convert(
                    if KIND == 1 {
                        u32::from(bits != 0)
                    } else {
                        bits
                    },
                    KIND,
                    sel.ty.kind,
                );
            }
            Ok(())
        })
    })
}

unsafe extern "win64" fn get_array<const KIND: u32>(
    this: This,
    h: Handle,
    v: *mut u32,
    count: u32,
) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        let d = fx.value(sel.id);
        let w = d.words()?;
        let n = sel.ty.words().min(count as usize);
        checked_range(v, n, true)?;
        for i in 0..n {
            let bits = convert(w[sel.offset + i], sel.ty.kind, KIND);
            v.add(i).write_unaligned(if KIND == 1 {
                u32::from(bits != 0)
            } else {
                bits
            });
        }
        Ok(())
    })
}

#[derive(Clone, Copy)]
enum Layout {
    Vector,
    Matrix { transpose: bool, pointers: bool },
}

impl Layout {
    fn stride(self) -> usize {
        if matches!(self, Self::Vector) {
            4
        } else {
            16
        }
    }
    fn lane(self, j: usize, cols: usize) -> usize {
        match self {
            Self::Vector => j,
            Self::Matrix {
                transpose: false, ..
            } => (j / cols) * 4 + j % cols,
            Self::Matrix {
                transpose: true, ..
            } => (j % cols) * 4 + j / cols,
        }
    }
    fn valid(self, t: Type) -> bool {
        match self {
            Self::Vector => t.class <= 1,
            Self::Matrix { .. } => matches!(t.class, 2 | 3),
        }
    }
    /// Validate every destination before performing any writes. Collecting
    /// the pointer list up front also handles aliases with the list itself.
    unsafe fn addresses(self, base: *mut u32, n: usize, write: bool) -> Hr<Vec<*mut u32>> {
        if let Self::Matrix { pointers: true, .. } = self {
            let list = base.cast::<*mut u32>();
            checked_range(list, n, false)?;
            (0..n)
                .map(|i| {
                    let v = list.add(i).read_unaligned();
                    checked_range(v, 16, write)?;
                    Ok(v)
                })
                .collect()
        } else {
            checked_range(base, n * self.stride(), write)?;
            Ok((0..n).map(|i| base.add(i * self.stride())).collect())
        }
    }
}

unsafe fn transfer(
    this: This,
    h: Handle,
    base: *mut u32,
    count: Option<u32>,
    layout: Layout,
    get: bool,
) -> HRESULT {
    if count == Some(0) {
        return S_OK;
    }
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        let ty = sel.ty;
        if !layout.valid(ty)
            || count.is_none() && ty.elements != 0
            || count.is_some_and(|n| n > ty.elements)
        {
            return Err(INVALID);
        }
        let addresses = layout.addresses(base, count.unwrap_or(1) as usize, get)?;
        let color =
            count.is_none() && ty.kind == 2 && ty.width() == 1 && matches!(layout, Layout::Vector);
        if get {
            let d = fx.value(sel.id);
            let w = &d.words()?[sel.range()];
            for (i, ptr) in addresses.into_iter().enumerate() {
                let mut lanes = [0u32; 16];
                if color {
                    lanes[..4].copy_from_slice(&unpack(w[0]));
                } else {
                    for j in 0..ty.width() {
                        lanes[layout.lane(j, ty.cols as usize)] =
                            convert(w[i * ty.width() + j], ty.kind, 3);
                    }
                }
                for (lane, &bits) in lanes[..layout.stride()].iter().enumerate() {
                    ptr.add(lane).write_unaligned(bits);
                }
            }
            Ok(())
        } else {
            fx.change(sel.id, |d| {
                let w = &mut d.words_mut()?[sel.range()];
                for (i, ptr) in addresses.into_iter().enumerate() {
                    if color {
                        w[0] = pack(&ptr.cast::<[u32; 4]>().read_unaligned());
                    } else {
                        for j in 0..ty.width() {
                            let word = ptr.add(layout.lane(j, ty.cols as usize)).read_unaligned();
                            w[i * ty.width() + j] = convert(word, 3, ty.kind);
                        }
                    }
                }
                Ok(())
            })
        }
    })
}

unsafe extern "win64" fn vector<const GET: bool>(this: This, h: Handle, p: *mut u32) -> HRESULT {
    transfer(this, h, p, None, Layout::Vector, GET)
}
unsafe extern "win64" fn vectors<const GET: bool>(
    this: This,
    h: Handle,
    p: *mut u32,
    count: u32,
) -> HRESULT {
    transfer(this, h, p, Some(count), Layout::Vector, GET)
}
unsafe extern "win64" fn matrix<const GET: bool, const TRANSPOSE: bool>(
    this: This,
    h: Handle,
    p: *mut u32,
) -> HRESULT {
    transfer(
        this,
        h,
        p,
        None,
        Layout::Matrix {
            transpose: TRANSPOSE,
            pointers: false,
        },
        GET,
    )
}
unsafe extern "win64" fn matrices<const GET: bool, const TRANSPOSE: bool, const INDIRECT: bool>(
    this: This,
    h: Handle,
    p: *mut u32,
    count: u32,
) -> HRESULT {
    transfer(
        this,
        h,
        p,
        Some(count),
        Layout::Matrix {
            transpose: TRANSPOSE,
            pointers: INDIRECT,
        },
        GET,
    )
}

unsafe fn set_text(fx: &Fx, sel: Selection, s: Handle) -> Hr<()> {
    if sel.ty.kind != 4 {
        return Err(INVALID);
    }
    let text = if s.is_null() {
        None
    } else {
        Some(Arc::new(read_string(s)?))
    };
    fx.change(sel.id, |d| {
        *d = Datum::Text(text);
        Ok(())
    })
}

unsafe extern "win64" fn set_string(this: This, h: Handle, s: Handle) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| set_text(fx, fx.parameter(h)?, s))
}
unsafe extern "win64" fn get_string(this: This, h: Handle, out: *mut Handle) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let Datum::Text(text) = fx.value(fx.parameter(h)?.id) else {
            return Err(INVALID);
        };
        store(out, text.as_ref().map_or(null(), |s| s.as_ptr().cast()))
    })
}

unsafe fn set_object(fx: &Fx, sel: Selection, obj: Object) -> Hr<()> {
    let next = if obj.is_null() {
        None
    } else {
        Some(Arc::new(Interface::retain(obj)?))
    };
    fx.change(sel.id, |d| {
        *d = Datum::Object(next);
        Ok(())
    })
}
unsafe extern "win64" fn set_texture(this: This, h: Handle, obj: Object) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        if !(5..=9).contains(&sel.ty.kind) {
            return Err(INVALID);
        }
        set_object(fx, sel, obj)
    })
}
unsafe extern "win64" fn get_object<const KIND: u32>(this: This, h: Handle, out: Out) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        if sel.ty.kind != KIND && !(KIND == 5 && (6..=9).contains(&sel.ty.kind)) {
            return Err(INVALID);
        }
        let Datum::Object(obj) = fx.value(sel.id) else {
            return Err(INVALID);
        };
        give(obj.as_deref(), out)
    })
}
unsafe extern "win64" fn set_range(this: This, h: Handle, first: u32, end: u32) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let sel = fx.parameter(h)?;
        if sel.ty.elements == 0 || first > end || end > sel.ty.elements {
            return Err(INVALID);
        }
        fx.state.edit(|state| {
            state.ranges.insert(sel.id, first..end);
            Ok(())
        })
    })
}

pub(super) fn append(table: &mut Vec<usize>) {
    table.extend([
        set_value as *const () as usize,
        get_value as *const () as usize,
        set_bool as *const () as usize,
        get_bool as *const () as usize,
        set_array::<1> as *const () as usize,
        get_array::<1> as *const () as usize,
        set_int as *const () as usize,
        get_int as *const () as usize,
        set_array::<2> as *const () as usize,
        get_array::<2> as *const () as usize,
        crate::bridge_entry!(set_float) as usize,
        get_float as *const () as usize,
        set_array::<3> as *const () as usize,
        get_array::<3> as *const () as usize,
        vector::<false> as *const () as usize,
        vector::<true> as *const () as usize,
        vectors::<false> as *const () as usize,
        vectors::<true> as *const () as usize,
        matrix::<false, false> as *const () as usize,
        matrix::<true, false> as *const () as usize,
        matrices::<false, false, false> as *const () as usize,
        matrices::<true, false, false> as *const () as usize,
        matrices::<false, false, true> as *const () as usize,
        matrices::<true, false, true> as *const () as usize,
        matrix::<false, true> as *const () as usize,
        matrix::<true, true> as *const () as usize,
        matrices::<false, true, false> as *const () as usize,
        matrices::<true, true, false> as *const () as usize,
        matrices::<false, true, true> as *const () as usize,
        matrices::<true, true, true> as *const () as usize,
        set_string as *const () as usize,
        get_string as *const () as usize,
        set_texture as *const () as usize,
        get_object::<5> as *const () as usize,
        get_object::<15> as *const () as usize,
        get_object::<16> as *const () as usize,
        set_range as *const () as usize,
    ]);
}
