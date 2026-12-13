// IPropertyDescription and IPropertyDescriptionSearchInfo metadata. Wine
// 12.0-rc2 include/{propsys,shtypes,structuredquerycondition}.idl, Copyright
// 2009 Maarten Lankhorst. Schema defaults and label pairs per the Microsoft
// Learn typeInfo, displayInfo and labelInfo specifications.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

pub(in crate::misc::propsys) const IID_SEARCH: Guid = guid("078f91bd-29a2-440f-924e-46a291524520");

type This = *mut ComObj<PropertyDescInner>;

unsafe fn write(out: *mut u32, value: u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(value);
    S_OK
}

unsafe fn text(out: *mut *mut u16, s: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let ptr = alloc_cotask_wide(s);
    out.write_unaligned(ptr);
    if ptr.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

pub(super) fn search_flags(desc: &SystemPropDesc) -> u32 {
    if let Some(m) = &desc.meta {
        return m.search_flags;
    }
    // Microsoft property descriptions specify SearchInfo independently
    // from typeInfo.isViewable and typeInfo.includeInFullTextQuery.
    match desc.canonical_name.as_ref() {
        "System.FileDescription" | "System.Software.ProductName" => 1,
        "System.ItemNameDisplay"
        | "System.Company"
        | "System.Copyright"
        | "System.OriginalFileName"
        | "System.FileName"
        | "System.FileExtension"
        | "System.ItemPathDisplay"
        | "System.ParsingName"
        | "System.Title"
        | "System.Author"
        | "System.Keywords"
        | "System.Comment" => 3,
        "System.DateModified"
        | "System.DateCreated"
        | "System.DateAccessed"
        | "System.FileAttributes"
        | "System.Size"
        | "System.AppUserModel.RelaunchIconResource"
        | "System.Media.Duration"
        | "System.Audio.EncodingBitrate"
        | "System.Audio.SampleRate"
        | "System.Audio.SampleSize"
        | "System.Video.FrameRate"
        | "System.Video.FrameWidth"
        | "System.Video.FrameHeight"
        | "System.Image.HorizontalSize"
        | "System.Image.VerticalSize"
        | "System.Rating"
        | "System.Priority"
        | "System.FlagStatus"
        | "System.Importance" => 2,
        _ => 0,
    }
}

pub(super) fn display_kind(desc: &SystemPropDesc) -> i32 {
    if let Some(kind) = desc.meta.as_ref().and_then(|m| m.display) {
        return kind;
    }
    match desc.vt & VT_TYPEMASK {
        _ if desc.canonical_name == "System.FileAttributes" => 0,
        _ if matches!(
            desc.canonical_name.as_ref(),
            "System.Rating" | "System.Priority" | "System.Importance" | "System.FlagStatus"
        ) =>
        {
            4
        }
        VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_I4 | VT_UI4 | VT_I8 | VT_UI8 | VT_R4 | VT_R8 => 1,
        VT_BOOL => 2,
        VT_DATE | VT_FILETIME => 3,
        _ => 0,
    }
}

fn grouping(desc: &SystemPropDesc) -> u32 {
    desc.meta
        .as_ref()
        .and_then(|m| m.group)
        .unwrap_or_else(|| match desc.vt & VT_TYPEMASK {
            _ if desc.canonical_name == "System.Size" => 2,
            VT_DATE | VT_FILETIME => 4,
            _ => 0,
        })
}

fn relative(desc: &SystemPropDesc) -> u32 {
    desc.meta
        .as_ref()
        .and_then(|m| m.relative)
        .unwrap_or_else(|| match desc.vt & VT_TYPEMASK {
            _ if desc.canonical_name == "System.Size" => 2,
            _ if desc.canonical_name == "System.Media.Duration" => 6,
            _ if desc.canonical_name == "System.Rating" => 9,
            _ if desc.canonical_name == "System.Priority" => 10,
            VT_DATE | VT_FILETIME => 1,
            _ => 0,
        })
}

fn sort(desc: &SystemPropDesc) -> u32 {
    desc.meta.as_ref().and_then(|m| m.sort).unwrap_or_else(|| {
        if desc.meta.is_some() {
            return 0;
        }
        match desc.vt & VT_TYPEMASK {
            _ if desc.canonical_name == "System.Size" => 3,
            VT_DATE | VT_FILETIME => 4,
            VT_LPWSTR => 1,
            _ => 0,
        }
    })
}

pub(in crate::misc::propsys) unsafe extern "win64" fn edit_invitation(
    this: This,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let desc = &ComObj::inner(this).desc;
    if let Some(s) = desc.meta.as_ref().and_then(|m| m.invitation.as_deref()) {
        text(out, s)
    } else {
        TYPE_E_ELEMENTNOTFOUND
    }
}

pub(in crate::misc::propsys) unsafe extern "win64" fn column_width(
    this: This,
    out: *mut u32,
) -> HRESULT {
    write(
        out,
        ComObj::inner(this)
            .desc
            .meta
            .as_ref()
            .map_or(20, |m| m.width),
    )
}

pub(in crate::misc::propsys) unsafe extern "win64" fn column_state(
    this: This,
    out: *mut u32,
) -> HRESULT {
    let entry = ComObj::inner(this);
    let mut state = match display_kind(&entry.desc) {
        1 => 2,
        3 => 3,
        _ => 1,
    };
    if entry.view_flags & 0x40 != 0 {
        state |= 0x10;
    }
    if entry.view_flags & 0x100 != 0 && entry.view_flags & 0x80 == 0 {
        state |= 0x80;
    }
    if entry.view_flags & 0x800 != 0 {
        state |= 0x100;
    }
    write(out, state)
}

pub(in crate::misc::propsys) unsafe extern "win64" fn grouping_range(
    this: This,
    out: *mut u32,
) -> HRESULT {
    write(out, grouping(&ComObj::inner(this).desc))
}

pub(in crate::misc::propsys) unsafe extern "win64" fn relative_type(
    this: This,
    out: *mut u32,
) -> HRESULT {
    write(out, relative(&ComObj::inner(this).desc))
}

pub(in crate::misc::propsys) unsafe extern "win64" fn relative_description(
    this: This,
    left: *const u8,
    right: *const u8,
    first: *mut *mut u16,
    second: *mut *mut u16,
) -> HRESULT {
    write_null_out(first);
    write_null_out(second);
    if left.is_null() || right.is_null() || first.is_null() || second.is_null() {
        return E_POINTER;
    }
    if first == second {
        return E_INVALIDARG;
    }
    let kind = relative(&ComObj::inner(this).desc);
    let mut pair = match kind {
        1 | 4 => ("Earlier", "Later"),
        2 | 3 => ("Smaller", "Larger"),
        5 | 6 => ("Shorter", "Longer"),
        7 | 8 => ("Slower", "Faster"),
        9 | 10 => ("Lower", "Higher"),
        _ => ("Different", "Different"),
    };
    let cmp = PropVariantCompare(left, right);
    if cmp == 0 {
        pair = ("Same", "Same");
    } else if cmp > 0 {
        pair = (pair.1, pair.0);
    }
    let hr = text(first, pair.0);
    if hr < 0 {
        return hr;
    }
    let hr = text(second, pair.1);
    if hr < 0 {
        CoTaskMemFree(first.read_unaligned().cast());
        write_null_out(first);
    }
    hr
}

pub(in crate::misc::propsys) unsafe extern "win64" fn sort_description(
    this: This,
    out: *mut u32,
) -> HRESULT {
    write(out, sort(&ComObj::inner(this).desc))
}

pub(in crate::misc::propsys) unsafe extern "win64" fn sort_label(
    this: This,
    descending: BOOL,
    out: *mut *mut u16,
) -> HRESULT {
    let pair = match sort(&ComObj::inner(this).desc) {
        1 => ("A on top", "Z on top"),
        2 => ("Lowest on top", "Highest on top"),
        3 => ("Smallest on top", "Largest on top"),
        4 => ("Oldest on top", "Newest on top"),
        _ => ("Sort going up", "Sort going down"),
    };
    text(out, if descending == FALSE { pair.0 } else { pair.1 })
}

pub(in crate::misc::propsys) unsafe extern "win64" fn aggregation(
    this: This,
    out: *mut u32,
) -> HRESULT {
    let desc = &ComObj::inner(this).desc;
    let aggregate = if let Some(m) = &desc.meta {
        m.aggregate
    } else {
        match desc.canonical_name.as_ref() {
            "System.Size" => 2,
            "System.Author" | "System.Keywords" => 5,
            "System.DateModified" => 6,
            _ => 0,
        }
    };
    write(out, aggregate)
}

pub(in crate::misc::propsys) unsafe extern "win64" fn condition(
    this: This,
    kind: *mut u32,
    operation: *mut u32,
) -> HRESULT {
    if kind.is_null() || operation.is_null() {
        return E_POINTER;
    }
    let desc = &ComObj::inner(this).desc;
    let condition = desc
        .meta
        .as_ref()
        .and_then(|m| m.condition)
        .unwrap_or_else(|| match desc.vt & VT_TYPEMASK {
            _ if desc.canonical_name == "System.Size" => 2,
            VT_DATE | VT_FILETIME => 3,
            VT_BOOL => 4,
            VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_I4 | VT_UI4 | VT_I8 | VT_UI8 | VT_R4 | VT_R8 => 5,
            _ => 1,
        });
    let op = desc
        .meta
        .as_ref()
        .and_then(|m| m.operation)
        .unwrap_or(match condition {
            1 => 9, // COP_VALUE_CONTAINS
            2 => 4, // COP_GREATERTHAN
            _ => 1, // COP_EQUAL
        });
    kind.write_unaligned(condition);
    operation.write_unaligned(op);
    S_OK
}

pub(in crate::misc::propsys) unsafe extern "win64" fn search_info(
    this: This,
    out: *mut u32,
) -> HRESULT {
    write(out, search_flags(&ComObj::inner(this).desc))
}

pub(in crate::misc::propsys) unsafe extern "win64" fn column_index(
    this: This,
    out: *mut u32,
) -> HRESULT {
    let desc = &ComObj::inner(this).desc;
    let index = desc.meta.as_ref().map_or_else(
        || if search_flags(desc) & 2 != 0 { 3 } else { 0 },
        |m| m.column_index,
    );
    write(out, index)
}

pub(in crate::misc::propsys) unsafe extern "win64" fn max_size(
    this: This,
    out: *mut u32,
) -> HRESULT {
    write(
        out,
        ComObj::inner(this)
            .desc
            .meta
            .as_ref()
            .map_or(512, |m| m.max_size),
    )
}
