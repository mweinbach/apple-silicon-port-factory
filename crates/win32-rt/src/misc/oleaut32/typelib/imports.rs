//! MSFT referenced type libraries and inherited interface resolution.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h}. Copyright
//! 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

#[derive(Clone)]
pub(super) struct Import {
    file: Arc<ImportFile>,
    target: Target,
}

#[derive(Clone, Copy)]
enum Target {
    Index(usize),
    Guid(Guid),
}

struct ImportFile {
    id: Guid,
    lcid: u32,
    major: u16,
    minor: u16,
    name: String,
    loaded: OnceLock<ComPtr>,
}

pub(super) fn parse(
    info: &[u8],
    files: &[u8],
    guid: impl Fn(u32) -> Option<Guid>,
) -> Option<Vec<Import>> {
    if info.len() % 12 != 0 || info.len() / 12 > 1 << 19 {
        return None;
    }
    let mut libs = HashMap::new();
    let mut offset = 0usize;
    while offset < files.len() {
        if libs.len() >= 1 << 15 {
            return None;
        }
        let count = word(files, offset + 12)? as usize >> 2;
        let raw = slice(files, offset + 14, count)?;
        let wide = unsafe { string::mb_to_wide(string::CP_ACP, 0, raw).ok()? };
        let name = String::from_utf16_lossy(&wide);
        if name.contains('\0') {
            return None;
        }
        libs.insert(
            offset as u32,
            Arc::new(ImportFile {
                id: guid(dword(files, offset)?)?,
                lcid: dword(files, offset + 4)?,
                major: word(files, offset + 8)?,
                minor: word(files, offset + 10)?,
                name,
                loaded: OnceLock::new(),
            }),
        );
        offset = (offset + 14 + count).next_multiple_of(4);
    }
    info.chunks_exact(12)
        .map(|record| {
            let file = libs.get(&dword(record, 4)?)?.clone();
            let target = dword(record, 8)?;
            let target = if dword(record, 0)? & 0x10000 != 0 {
                Target::Guid(guid(target)?)
            } else {
                Target::Index(target as usize)
            };
            Some(Import { file, target })
        })
        .collect()
}

impl ImportFile {
    fn load(&self, source: &Library) -> Result<*mut Lib, HRESULT> {
        if let Some(file) = self.loaded.get() {
            return Ok(file.as_ptr().cast());
        }
        let id = (self.id, self.major, self.minor);
        if source.ancestors.len() >= 32 || source.ancestors.contains(&id) {
            return Err(TYPE_E_CIRCULARTYPE);
        }
        // Opening an imported type library only reads data. An unregistered
        // filename supplied by a .tlb never registers a library or runs a DLL.
        let registered = find_path(self.id, self.major, self.minor, self.lcid).ok();
        let adjacent = source.origin.as_deref().and_then(|path| {
            if self.name.contains(['\\', '/', ':']) || self.name.is_empty() {
                return None;
            }
            let (dir, _) = split_resource(path).0.rsplit_once('\\')?;
            Some(format!(r"{dir}\{}", self.name))
        });
        for path in [registered.as_deref(), adjacent.as_deref(), Some(&self.name)]
            .into_iter()
            .flatten()
        {
            let Ok((_, mut library)) = read_library(path) else {
                continue;
            };
            let attr = library.attr;
            if attr.guid != self.id || attr.major != self.major || attr.minor < self.minor {
                continue;
            }
            let source_id = (source.attr.guid, source.attr.major, source.attr.minor);
            let resolved_id = (attr.guid, attr.major, attr.minor);
            if source_id == resolved_id || source.ancestors.contains(&resolved_id) {
                return Err(TYPE_E_CIRCULARTYPE);
            }
            library.ancestors.clone_from(&source.ancestors);
            library.ancestors.push(source_id);
            // Loading and disk I/O happen outside initialization. Failed
            // lookups can succeed later, for example after registration.
            let pending = unsafe {
                let object = ComObj::new(library_vtable(), library);
                ComPtr::from_raw(object.cast()).ok_or(E_OUTOFMEMORY)?
            };
            let loaded = self.loaded.get_or_init(|| pending);
            return Ok(loaded.as_ptr().cast());
        }
        Err(TYPE_E_CANTLOADLIBRARY)
    }
}

// An imported library stays alive through its source library's OnceLock.
// A local type always uses the original library's pointer and instance data.
#[derive(Clone, Copy)]
pub(super) struct Entry<'a> {
    pub(super) object: *mut Lib,
    pub(super) library: &'a Library,
    pub(super) index: usize,
}

impl<'a> Entry<'a> {
    pub(super) fn ty(self) -> &'a TypeInfo {
        &self.library.types[self.index]
    }

    pub(super) fn resolve(self, href: u32) -> Result<Self, HRESULT> {
        if let Some(index) = self.library.local_ref(href) {
            return Ok(Self { index, ..self });
        }
        let offset = (href & !3) as usize;
        if offset % 12 != 0 {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        let import = self
            .library
            .imports
            .get(offset / 12)
            .ok_or(TYPE_E_ELEMENTNOTFOUND)?;
        let object = import.file.load(self.library)?;
        let library = unsafe { ComObj::inner(object) };
        let index = match import.target {
            Target::Guid(id) => library
                .types
                .iter()
                .position(|ty| ty.attr.guid == id)
                .ok_or(TYPE_E_ELEMENTNOTFOUND)?,
            Target::Index(index) if index < library.types.len() => index,
            _ => return Err(TYPE_E_ELEMENTNOTFOUND),
        };
        Ok(Self {
            object,
            library,
            index,
        })
    }

    // MSFT_FixupTypeInfo adjusts pointer-sized aliases when a Win64
    // process loads a Win32 file. Only follow ARRAYDESC pointers allocated
    // by this call's DescriptorStorage. Named aliases can cross libraries.
    pub(super) unsafe fn alias_layout(
        self,
        storage: &mut DescriptorStorage,
        desc: TypeDesc,
        depth: u8,
    ) -> Result<Option<(u32, u16)>, HRESULT> {
        if depth > 32 {
            return Err(TYPE_E_CIRCULARTYPE);
        }
        let size = match desc.vt {
            16 | 17 => 1,
            2 | 11 | 18 => 2,
            3 | 4 | 10 | 19 | 22 | 23 | 25 => 4,
            5..=9 | 13 | 20 | 21 | 26 | 27 | 30 | 31 | 37 | 38 | 64 => 8,
            12 => 24,
            14 => 16,
            24 => 0,
            VT_CARRAY => {
                let array = desc.value as *const u8;
                if array.is_null() {
                    return Err(TYPE_E_INVDATAREAD);
                }
                let element = array.cast::<TypeDesc>().read_unaligned();
                let dimensions = array.add(16).cast::<u16>().read_unaligned();
                let Some((mut bytes, align)) = self.alias_layout(storage, element, depth + 1)?
                else {
                    return Ok(None);
                };
                for i in 0..dimensions as usize {
                    let count = array.add(20 + i * 8).cast::<u32>().read_unaligned();
                    bytes = bytes.checked_mul(count).ok_or(TYPE_E_SIZETOOBIG)?;
                }
                // The legacy layout helper uses four-byte alignment for
                // primitive array elements. Named types supply their own.
                return Ok(Some((
                    bytes,
                    if element.vt == VT_USERDEFINED {
                        align
                    } else {
                        align.min(4)
                    },
                )));
            }
            VT_USERDEFINED => {
                let target = match self.resolve(desc.value as u32) {
                    Ok(target) => target,
                    // Keep the recorded size if an optional import is absent.
                    Err(TYPE_E_CANTLOADLIBRARY | TYPE_E_LIBNOTREGISTERED) => return Ok(None),
                    Err(hr) => return Err(hr),
                };
                let ty = target.ty();
                if ty.attr.kind == TKIND_ALIAS && target.library.attr.syskind != SYS_WIN64 {
                    let alias = storage.desc(target.library, ty.data, 0)?;
                    return target.alias_layout(storage, alias, depth + 1);
                }
                return Ok(Some((ty.attr.instance_size, ty.attr.alignment)));
            }
            _ => return Ok(None),
        };
        Ok(Some((size, size.min(8) as u16)))
    }

    fn base(self) -> Option<Self> {
        let ty = self.ty();
        let href = match ty.attr.kind {
            TKIND_COCLASS => ty.default_interface()?,
            TKIND_INTERFACE | TKIND_DISPATCH => ty.implemented.first()?.0,
            _ => return None,
        };
        self.resolve(href).ok()
    }
}

impl Info {
    pub(super) fn entry_for_type(&self) -> Entry<'_> {
        Entry {
            object: self.parent,
            library: self.library(),
            index: self.index,
        }
    }

    pub(super) fn hierarchy_entries(&self) -> impl Iterator<Item = Entry<'_>> {
        let mut prior = None::<Entry<'_>>;
        let mut seen = Vec::new();
        // Resolve on demand so a successful local lookup never touches disk.
        std::iter::from_fn(move || {
            let entry = match prior {
                None => self.entry_for_type(),
                Some(entry) => entry.base()?,
            };
            let key = (entry.object, entry.index);
            if seen.len() >= 256 || seen.contains(&key) {
                return None;
            }
            seen.push(key);
            prior = Some(entry);
            Some(entry)
        })
    }
}

pub(super) fn authored(
    attr: LibAttr,
    name: String,
    target: Guid,
    index: u32,
    loaded: Option<ComPtr>,
) -> Import {
    let cache = OnceLock::new();
    if let Some(lib) = loaded {
        let _ = cache.set(lib);
    }
    let file = Arc::new(ImportFile {
        id: attr.guid,
        lcid: attr.lcid,
        major: attr.major,
        minor: attr.minor,
        name,
        loaded: cache,
    });
    let target = if target == Guid::ZERO {
        Target::Index(index as usize)
    } else {
        Target::Guid(target)
    };
    Import { file, target }
}
