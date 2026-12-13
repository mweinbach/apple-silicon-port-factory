//! Use one INF snapshot for both SourceDisksFiles and SourceDisksNames.
//! An alternate queue architecture affects newly captured media paths.
use super::*;

#[derive(Default)]
pub(in super::super) struct Media {
    pub description: Option<String>,
    pub tag: Option<String>,
    pub path: Option<String>,
    pub directory: String,
}

pub(in super::super) fn media(h: HANDLE, source: &str, arch: Option<&str>) -> Api<Media> {
    let files = files(h)?;
    let lookup = |section: &str, key: &str| {
        let qualified = format!("{section}.{}", arch.unwrap_or("amd64"));
        let selected = select(&files, &qualified, Some(key), 0, None)
            .or_else(|_| select(&files, section, Some(key), 0, None));
        match selected {
            Ok(ctx) => resolve(&files, ctx).map(Some),
            Err(SECTION_NOT_FOUND | LINE_NOT_FOUND) => Ok(None),
            Err(code) => Err(code),
        }
    };
    let Some((file, line)) = lookup("SourceDisksFiles", source)? else {
        return Ok(Media::default());
    };
    let expanded = |index| line.field(index).map(|f| file.expand(&f.text));
    let id = parse_integer(&expanded(1).ok_or(ERROR_INVALID_DATA)?)? as u32;
    let directory = expanded(2).unwrap_or_default();
    let mut result = Media {
        directory,
        ..Default::default()
    };
    if let Some((file, line)) = lookup("SourceDisksNames", &id.to_string())? {
        let field = |index| {
            line.field(index)
                .map(|f| file.expand(&f.text))
                .filter(|s| !s.is_empty())
        };
        result.description = field(1);
        result.tag = field(2);
        result.path = field(4);
    }
    Ok(result)
}

pub(in super::super) unsafe fn copy_context(
    input: *const u8,
) -> Api<(HANDLE, String, String, String)> {
    if !cfgmgr::accessible(input as usize, 24, false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (files, ctx) = context(input)?;
    let (file, line) = resolve(&files, ctx)?;
    let name = |index| {
        line.field(index)
            .map(|f| file.expand(&f.text))
            .filter(|s| !s.is_empty())
    };
    let target = name(1).ok_or(ERROR_INVALID_DATA)?;
    let source = name(2).unwrap_or_else(|| target.clone());
    let section = file.sections[ctx.section as usize].name.clone();
    Ok((ctx.root as HANDLE, section, source, target))
}

pub(in super::super) unsafe fn architecture(input: *const u8) -> Api<Option<&'static str>> {
    if input.is_null() {
        return Ok(None);
    }
    if !cfgmgr::accessible(input as usize, 4, false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let size = input.cast::<u32>().read_unaligned() as usize;
    if !matches!(size, 20 | 28) || !cfgmgr::accessible(input as usize, size, false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let suffix = query::suffix(input)?;
    let flags = input.add(18).cast::<u16>().read_unaligned();
    if flags != 0 {
        if size == 28 && flags == 1 {
            return Err(crate::types::err::ERROR_NOT_SUPPORTED);
        }
        return Err(ERROR_INVALID_PARAMETER);
    }
    suffix
        .strip_prefix(".NT")
        .map(Some)
        .ok_or(crate::types::err::ERROR_NOT_SUPPORTED)
}
