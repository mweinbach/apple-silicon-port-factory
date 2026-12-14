//! Typed visual style properties adapted from Wine 12.0-rc2
//! dlls/uxtheme/{property,metric,msstyles}.c and include/uxtheme.h.
//! Copyright 2003 Kevin Koltzau. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const MAX_INTLIST_COUNT: usize = 402;

impl Property {
    fn numbers(&self) -> impl Iterator<Item = Result<i32, std::num::ParseIntError>> + '_ {
        self.raw
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|s| !s.is_empty())
            .map(str::parse)
    }

    pub(super) fn coordinates<const N: usize>(&self) -> Option<[i32; N]> {
        let mut iter = self.numbers();
        let mut values = [0; N];
        for item in &mut values {
            *item = iter.next()?.ok()?;
        }
        Some(values)
    }

    fn list(&self) -> Option<Vec<i32>> {
        self.numbers()
            .take(MAX_INTLIST_COUNT)
            .collect::<Result<_, _>>()
            .ok()
    }

    pub(super) fn color(&self) -> Option<u32> {
        let [r, g, b] = self.coordinates::<3>()?;
        Some(u32::from_le_bytes([
            r.try_into().ok()?,
            g.try_into().ok()?,
            b.try_into().ok()?,
            0,
        ]))
    }

    pub(super) fn number(&self, id: i32) -> Option<i32> {
        match self.kind {
            Kind::Int | Kind::Size | Kind::Position | Kind::Margins | Kind::IntList => {
                self.numbers().next()?.ok()
            }
            Kind::Bool if self.raw.eq_ignore_ascii_case("true") => Some(TRUE),
            Kind::Bool if self.raw.eq_ignore_ascii_case("false") => Some(FALSE),
            Kind::Color => self.color().map(|v| v as i32),
            Kind::Enum => schema::variant(id, &self.raw),
            _ => None,
        }
    }

    pub(super) fn font(&self, dpi: u32) -> Option<[u8; 92]> {
        if self.kind != Kind::Font {
            return None;
        }
        let mut fields = self.raw.split(',').map(str::trim);
        let face = fields.next()?;
        let points = fields.next()?.parse::<i32>().ok()?;
        if face.is_empty() || points <= 0 || dpi == 0 {
            return None;
        }
        let pixels = i32::try_from((i64::from(points) * i64::from(dpi) + 36) / 72).ok()?;
        let mut font = [0u8; 92];
        font[..4].copy_from_slice(&(-pixels).to_le_bytes());
        let mut weight = 400i32;
        for attr in fields {
            match attr.to_ascii_uppercase().as_str() {
                "BOLD" => weight = 700,
                "ITALIC" => font[20] = 1,
                "UNDERLINE" => font[21] = 1,
                "STRIKEOUT" => font[22] = 1,
                _ => (),
            }
        }
        font[16..20].copy_from_slice(&weight.to_le_bytes());
        font[23] = 1; // DEFAULT_CHARSET
        for (dst, unit) in font[28..90].chunks_exact_mut(2).zip(face.encode_utf16()) {
            dst.copy_from_slice(&unit.to_le_bytes());
        }
        Some(font)
    }
}

impl Class {
    pub(super) fn property(&self, part: i32, state: i32, id: i32, kind: Kind) -> Option<&Property> {
        self.lookup(part, state, id)
            .map(|(p, _)| p)
            .filter(|p| p.kind == kind)
    }

    pub(super) fn number(&self, part: i32, state: i32, id: i32) -> Option<i32> {
        self.lookup(part, state, id)?.0.number(id)
    }

    pub(super) fn margins(&self, part: i32, state: i32, id: i32) -> Option<[i32; 4]> {
        self.property(part, state, id, Kind::Margins)?.coordinates()
    }

    pub(super) fn font(&self, part: i32, state: i32, id: i32, dc: usize) -> Option<[u8; 92]> {
        let dpi = if dc == 0 {
            self.dpi
        } else {
            unsafe { gdi::GetDeviceCaps(dc, 90) }.try_into().ok()?
        };
        self.property(part, state, id, Kind::Font)?.font(dpi)
    }

    pub(super) fn metric(&self, id: i32) -> Option<i32> {
        self.style.metrics.get(&id)?.number(id)
    }

    pub(super) fn system_font(&self, id: i32) -> Option<[u8; 92]> {
        self.style.metrics.get(&id)?.font(self.dpi)
    }
}

pub(in crate::misc::uxtheme) fn system_number(theme: usize, id: i32) -> Option<i32> {
    class(theme).ok()?.metric(id)
}

pub(in crate::misc::uxtheme) fn system_font(theme: usize, id: i32) -> Option<[u8; 92]> {
    class(theme).ok()?.system_font(id)
}

pub(in crate::misc::uxtheme) fn system_font_96(theme: usize, id: i32) -> Option<[u8; 92]> {
    class(theme).ok()?.style.metrics.get(&id)?.font(96)
}

fn typed<T>(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    kind: Kind,
    parse: impl FnOnce(&Property) -> Option<T>,
) -> Result<T, HRESULT> {
    class(theme)?
        .property(part, state, id, kind)
        .and_then(parse)
        .ok_or(E_PROP_ID_UNSUPPORTED)
}

pub unsafe extern "win64" fn GetThemeColor(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut u32,
) -> HRESULT {
    output(
        out,
        typed(theme, part, state, id, Kind::Color, Property::color),
    )
}

pub unsafe extern "win64" fn GetThemeBool(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut BOOL,
) -> HRESULT {
    output(
        out,
        typed(theme, part, state, id, Kind::Bool, |p| p.number(id)),
    )
}

pub unsafe extern "win64" fn GetThemeEnumValue(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut i32,
) -> HRESULT {
    output(
        out,
        typed(theme, part, state, id, Kind::Enum, |p| p.number(id)),
    )
}

pub unsafe extern "win64" fn GetThemeInt(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut i32,
) -> HRESULT {
    output(
        out,
        typed(theme, part, state, id, Kind::Int, |p| p.number(id)),
    )
}

pub unsafe extern "win64" fn GetThemeMetric(
    theme: usize,
    _dc: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut i32,
) -> HRESULT {
    output(
        out,
        class(theme).and_then(|c| c.number(part, state, id).ok_or(E_PROP_ID_UNSUPPORTED)),
    )
}

pub unsafe extern "win64" fn GetThemePosition(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut [i32; 2],
) -> HRESULT {
    output(
        out,
        typed(
            theme,
            part,
            state,
            id,
            Kind::Position,
            Property::coordinates,
        ),
    )
}

pub unsafe extern "win64" fn GetThemeRect(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut RECT,
) -> HRESULT {
    output(
        out,
        typed(theme, part, state, id, Kind::Rect, |p| {
            let [l, t, r, b] = p.coordinates()?;
            Some(RECT::new(l, t, r, b))
        }),
    )
}

pub unsafe extern "win64" fn GetThemeMargins(
    theme: usize,
    _dc: usize,
    part: i32,
    state: i32,
    id: i32,
    _rect: *const RECT,
    out: *mut [i32; 4],
) -> HRESULT {
    // Wine clears all four members even for a missing property or invalid theme.
    let result = typed(theme, part, state, id, Kind::Margins, Property::coordinates);
    if !buffered::output(out, result.unwrap_or_default()) {
        return E_POINTER;
    }
    result.err().unwrap_or(S_OK)
}

pub unsafe extern "win64" fn GetThemeFont(
    theme: usize,
    dc: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut u8,
) -> HRESULT {
    output(
        out.cast(),
        class(theme).and_then(|c| c.font(part, state, id, dc).ok_or(E_PROP_ID_UNSUPPORTED)),
    )
}

pub unsafe extern "win64" fn GetThemePropertyOrigin(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut i32,
) -> HRESULT {
    // PO_NOTFOUND is a successful lookup result.
    output(
        out,
        class(theme).map(|c| c.lookup(part, state, id).map_or(4, |(_, origin)| origin)),
    )
}

pub unsafe extern "win64" fn GetThemeIntList(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: *mut i32,
) -> HRESULT {
    let values = match typed(theme, part, state, id, Kind::IntList, Property::list) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    // INTLIST starts with iValueCount. Leave the unused array tail alone.
    let bytes: Vec<_> = std::iter::once(values.len() as i32)
        .chain(values)
        .flat_map(i32::to_le_bytes)
        .collect();
    if guest_io_accessible(out as usize, bytes.len(), true)
        && write_guest_io_bytes(out.cast(), &bytes).is_ok()
    {
        S_OK
    } else {
        E_POINTER
    }
}

pub unsafe extern "win64" fn GetThemeTransitionDuration(
    theme: usize,
    part: i32,
    from: i32,
    to: i32,
    id: i32,
    duration: *mut u32,
) -> HRESULT {
    if duration.is_null() || from < 1 || to < 1 {
        return E_INVALIDARG;
    }
    let values = match typed(theme, part, 0, id, Kind::IntList, Property::list) {
        Ok(v) => v,
        Err(hr) => {
            if hr == E_PROP_ID_UNSUPPORTED && !buffered::output(duration, 0) {
                return E_POINTER;
            }
            return hr;
        }
    };
    let n = values.first().copied().unwrap_or_default();
    // The largest complete matrix in an INTLIST has 20 states.
    if !(1..=20).contains(&n) || from > n || to > n || values.len() != (1 + n * n) as usize {
        return if buffered::output(duration, 0) {
            E_INVALIDARG
        } else {
            E_POINTER
        };
    }
    output(duration, Ok(values[(n * (from - 1) + to) as usize] as u32))
}

unsafe fn property_string(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    kind: Kind,
    out: LPWSTR,
    capacity: i32,
) -> HRESULT {
    let Ok(c) = class(theme) else { return E_HANDLE };
    match c.property(part, state, id, kind) {
        Some(prop) => write_string(out, capacity, &prop.raw),
        None => E_PROP_ID_UNSUPPORTED,
    }
}

pub unsafe extern "win64" fn GetThemeString(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: LPWSTR,
    capacity: i32,
) -> HRESULT {
    property_string(theme, part, state, id, Kind::String, out, capacity)
}

pub unsafe extern "win64" fn GetThemeFilename(
    theme: usize,
    part: i32,
    state: i32,
    id: i32,
    out: LPWSTR,
    capacity: i32,
) -> HRESULT {
    property_string(theme, part, state, id, Kind::FileName, out, capacity)
}

pub unsafe extern "win64" fn GetThemeSysInt(theme: usize, id: i32, out: *mut i32) -> HRESULT {
    let Ok(c) = class(theme) else { return E_HANDLE };
    if id != 1301 {
        return STG_E_INVALIDPARAMETER;
    } // TMT_MINCOLORDEPTH
    output(out, c.metric(id).ok_or(E_PROP_ID_UNSUPPORTED))
}

pub unsafe extern "win64" fn GetThemeSysString(
    theme: usize,
    id: i32,
    out: LPWSTR,
    capacity: i32,
) -> HRESULT {
    let Ok(c) = class(theme) else { return E_HANDLE };
    if !(1401..=1404).contains(&id) {
        return STG_E_INVALIDPARAMETER;
    }
    match c.style.metrics.get(&id) {
        Some(p) if p.kind == Kind::String => write_string(out, capacity, &p.raw),
        _ => E_PROP_ID_UNSUPPORTED,
    }
}
