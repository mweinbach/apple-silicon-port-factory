//! Small in-memory PE resource trees. These tests neither install a theme
//! in the guest registry nor depend on a machine's configured style.

use super::*;
use crate::user32::resources::Name;
use std::ptr::null;

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn put(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn name(data: &mut Vec<u8>, name: Name<'_>) -> u32 {
    match name {
        Id(n) => n.into(),
        Text(s) => {
            let offset = data.len() as u32;
            data.extend((s.encode_utf16().count() as u16).to_le_bytes());
            data.extend(utf16(s));
            0x8000_0000 | offset
        }
    }
}

fn string_block(id: u16, text: &str) -> (Name<'static>, Vec<u8>) {
    let mut block = vec![0; (id as usize % 16) * 2];
    block.extend((text.encode_utf16().count() as u16).to_le_bytes());
    block.extend(utf16(text));
    block.resize(block.len() + (15 - id as usize % 16) * 2, 0);
    (Id(id / 16 + 1), block)
}

pub(super) fn fixture(ini: &str, version: u16) -> Resources {
    // Two vertical 2x1 frames of a top-down BGRA DIB.
    let mut dib = vec![0u8; 40];
    put(&mut dib, 0, 40);
    put(&mut dib, 4, 2);
    put(&mut dib, 8, (-2i32) as u32);
    put(&mut dib, 12, 0x0020_0001);
    dib.extend([0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 0, 0, 0, 0]);
    // Two horizontal samples encoded as BI_RLE4 and 16-bit RGB565.
    let mut rle = vec![0u8; 40];
    put(&mut rle, 0, 40);
    put(&mut rle, 4, 2);
    put(&mut rle, 8, 1);
    put(&mut rle, 12, 0x0004_0001);
    put(&mut rle, 16, 2);
    put(&mut rle, 20, 4);
    put(&mut rle, 32, 2);
    rle.extend([0, 0, 255, 0, 0, 255, 0, 0, 2, 0x01, 0, 1]);
    let mut fields = rle[..40].to_vec();
    put(&mut fields, 12, 0x0010_0001);
    put(&mut fields, 16, 3);
    put(&mut fields, 32, 0);
    fields.extend(
        [0xf800u32, 0x07e0, 0x001f, 0x07e0_001f]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    let groups = [
        (Text("COLORNAMES"), vec![(Id(1), utf16("Sky\0\0"))]),
        (
            Text("FILERESNAMES"),
            vec![(Id(1), utf16("LIGHT_INI\0LARGE_INI\0\0"))],
        ),
        (
            Text("PACKTHEM_VERSION"),
            vec![(Id(1), version.to_le_bytes().to_vec())],
        ),
        (Text("SIZENAMES"), vec![(Id(1), utf16("Normal\0Large\0\0"))]),
        (
            Text("STREAM"),
            vec![(Id(17), vec![0x81, 0, 0xff, 0x23, 0x71])],
        ),
        (
            Text("TEXTFILE"),
            vec![
                (Text("LARGE_INI"), utf16("[Edit.EditText]\r\nBorderSize=8")),
                (Text("LIGHT_INI"), utf16(ini)),
                (
                    Text("THEMES_INI"),
                    utf16("[Documentation]\r\nDisplayName=Blue Sky\r\nToolTip=Sky tooltip\r\n"),
                ),
            ],
        ),
        (
            Id(2),
            vec![
                (Text("ASSETS_CHECK_BMP"), dib),
                (Text("FIELDS_BMP"), fields),
                (Text("RLE_BMP"), rle),
            ],
        ),
        (
            Id(6),
            vec![
                string_block(1000, "Sky color"),
                string_block(2000, "Bright"),
                string_block(3001, "Large size"),
                string_block(4001, "Zoomed"),
                string_block(5003, "Author name"),
            ],
        ),
    ];
    let mut bytes = vec![0; 16 + groups.len() * 8];
    put(&mut bytes, 12, 6 | 2 << 16);
    for (i, (kind, entries)) in groups.into_iter().enumerate() {
        let key = name(&mut bytes, kind);
        let subdir = bytes.len();
        put(&mut bytes, 16 + i * 8, key);
        put(&mut bytes, 20 + i * 8, subdir as u32 | 0x8000_0000);
        bytes.resize(subdir + 16 + entries.len() * 8, 0);
        let named = matches!(entries[0].0, Text(_));
        put(
            &mut bytes,
            subdir + 12,
            (entries.len() as u32) << if named { 0 } else { 16 },
        );
        for (j, (entry, payload)) in entries.into_iter().enumerate() {
            let key = name(&mut bytes, entry);
            let lang = bytes.len();
            put(&mut bytes, subdir + 16 + j * 8, key);
            put(&mut bytes, subdir + 20 + j * 8, lang as u32 | 0x8000_0000);
            bytes.resize(lang + 40, 0);
            put(&mut bytes, lang + 12, 1 << 16);
            put(&mut bytes, lang + 20, (lang + 24) as u32);
            put(&mut bytes, lang + 24, (lang + 40) as u32 + 0x1000);
            put(&mut bytes, lang + 28, payload.len() as u32);
            bytes.extend(payload);
        }
    }
    let mut file = vec![0; 512];
    file[..2].copy_from_slice(b"MZ");
    put(&mut file, 60, 64);
    file[64..66].copy_from_slice(b"PE");
    put(&mut file, 68, 0x0001_8664);
    put(&mut file, 84, 240);
    put(&mut file, 88, 0x20b);
    put(&mut file, 88 + 56, 0x1000 + bytes.len() as u32);
    put(&mut file, 88 + 108, 16);
    put(&mut file, 88 + 128, 0x1000);
    put(&mut file, 88 + 132, bytes.len() as u32);
    put(&mut file, 328 + 12, 0x1000);
    put(&mut file, 328 + 16, bytes.len() as u32);
    put(&mut file, 328 + 20, 512);
    file.extend(bytes);
    Resources::from_bytes(&file).unwrap()
}

const INI: &str = r#"
[Globals]
TextColor = 127 85 68
[SysMetrics]
FlatMenus=False
MinColorDepth=24
CssName=Skin
Alias=SkyBlue
ScrollBarWidth=19
CaptionFont=Tahoma, 12, bold
Window=1 2 3
[Button]
Text=Status
Font=Tahoma, 9, bold, italic
[Button.Pushbutton]
BgType=BorderFill
BorderSize=1
BorderColor=34 68 102
FillColor=48 64 80
EdgeLightColor=1 2 3
EdgeFillColor=65 66 67
ContentMargins=1,2,3,4
MinSize=5,6
DefaultPaneSize=10,20,30,40
TransitionDurations=2,0,121,82,0
BorderOnly=False
[App::Button.Pushbutton]
BorderSize=2
[Button.Pushbutton(Hot)]
TextColor=96 80 64
IconEffect=Glow
[Button.Pushbutton(Pressed)]
IconEffect=Shadow
[Button.Checkbox]
BgType=ImageFile
ImageFile=assets\check.bmp
ImageCount=2
ImageLayout=Vertical
SizingType=Stretch
MirrorImage=True
[Button.Groupbox]
BgType=None
TransitionDurations=2147483647,4
"#;

fn selection() -> Selection {
    Selection {
        file: "fixture.msstyles".into(),
        color: "sky".into(),
        size: String::new(),
    }
}

pub(super) fn style() -> Arc<Style> {
    Arc::new(Style::parse(fixture(INI, 3), &selection()).unwrap())
}

fn button() -> usize {
    register(Class::find(style(), "Unknown;bUtToN", None, 96).unwrap())
}

#[test]
fn selection_metadata_and_override_order() {
    let mut sel = selection();
    assert_eq!(Style::parse(fixture(INI, 4), &sel).err(), Some(BAD_FORMAT));
    assert_eq!(
        Style::parse(fixture("no section", 3), &sel).err(),
        Some(BAD_FORMAT)
    );
    sel.size = "wrong".into();
    assert_eq!(
        Style::parse(fixture(INI, 3), &sel).err(),
        Some(E_PROP_ID_UNSUPPORTED)
    );
    sel.size = "large".into();
    let large = Arc::new(Style::parse(fixture(INI, 3), &sel).unwrap());
    assert_eq!(large.selected.size, "Large");
    assert_eq!(large.selected.color, "Sky");
    assert_eq!(
        Class::find(large.clone(), "Edit", None, 96)
            .unwrap()
            .number(1, 1, 2403),
        Some(8)
    );
    assert!(Class::find(large, "Button", None, 96).is_none());
    let base = style();
    assert_eq!(
        documentation(&base.resources, "displayname").as_deref(),
        Some("Blue Sky")
    );
    assert_eq!(
        documentation(&base.resources, "AUTHOR").as_deref(),
        Some("Author name")
    );
    assert!(Class::find(base.clone(), "other::Button", Some("app"), 96).is_none());
    let c = Class::find(base, "button", Some("app"), 96).unwrap();
    assert_eq!(c.number(1, 1, 2403), Some(2)); // application override
    assert_eq!(c.number(1, 2, 3803), Some(0x405060)); // base state
    assert_eq!(c.number(1, 1, 3803), Some(0x44557f)); // global
    assert_eq!(c.metric(1001), Some(0));
    assert_eq!(c.metric(1202), Some(19));
    assert_eq!(c.metric(1606), Some(0x030201));
    assert_eq!(c.system_font(801).unwrap()[..4], (-16i32).to_le_bytes());
}

#[test]
fn typed_properties_use_unaligned_outputs_and_reject_stale_handles() {
    unsafe {
        let h = button();
        let mut bytes = [0xa5u8; 96];
        let p = bytes.as_mut_ptr().add(1);
        let number = p.cast::<i32>();
        assert_eq!(super::super::GetThemeSysColor(h, 5), 0x030201);
        assert_eq!(super::super::GetThemeSysColor(h, 1606), 0x030201);
        assert_eq!(IsThemePartDefined(h, 1, 0), TRUE);
        assert_eq!(IsThemePartDefined(h, 1, 2), FALSE);
        assert_eq!(crate::teb::last_error(), 0);
        assert_eq!(GetThemeColor(h, 1, 2, 3803, p.cast()), S_OK);
        assert_eq!(number.read_unaligned(), 0x405060);
        assert_eq!(GetThemeBool(h, 1, 2, 2203, number), S_OK);
        assert_eq!(number.read_unaligned(), FALSE);
        assert_eq!(GetThemeEnumValue(h, 1, 1, 4001, number), S_OK);
        assert_eq!(number.read_unaligned(), 1);
        assert_eq!(GetThemeInt(h, 1, 2, 3803, number), E_PROP_ID_UNSUPPORTED);
        assert_eq!(number.read_unaligned(), 1);
        assert_eq!(GetThemeInt(h, 1, 1, 2403, null_mut()), E_POINTER);
        assert_eq!(GetThemeInt(h, 1, 1, 2403, number), S_OK);
        assert_eq!(number.read_unaligned(), 1);
        assert_eq!(GetThemeMetric(h, 0, 1, 1, 3403, number), S_OK);
        assert_eq!(number.read_unaligned(), 5);
        assert_eq!(GetThemePosition(h, 1, 1, 3403, p.cast()), S_OK);
        assert_eq!(p.cast::<[i32; 2]>().read_unaligned(), [5, 6]);
        assert_eq!(GetThemeRect(h, 1, 1, 5002, p.cast()), S_OK);
        assert_eq!(p.cast::<RECT>().read_unaligned(), RECT::new(10, 20, 30, 40));
        assert_eq!(GetThemeMargins(h, 0, 1, 1, 3602, null(), p.cast()), S_OK);
        assert_eq!(p.cast::<[i32; 4]>().read_unaligned(), [1, 2, 3, 4]);
        assert_eq!(
            GetThemeMargins(h, 0, 1, 1, 3601, null(), p.cast()),
            E_PROP_ID_UNSUPPORTED
        );
        assert_eq!(p.cast::<[i32; 4]>().read_unaligned(), [0; 4]);
        for (state, prop, origin) in [
            (2, 3803, 0),
            (1, 2403, 1),
            (1, 3201, 2),
            (1, 3803, 3),
            (1, -1, 4),
        ] {
            assert_eq!(GetThemePropertyOrigin(h, 1, state, prop, number), S_OK);
            assert_eq!(number.read_unaligned(), origin);
        }
        assert_eq!(GetThemeString(h, 1, 1, 3201, p.cast(), 4), S_OK);
        assert_eq!(read_string(p.cast(), 4).unwrap(), "Sta");
        assert_eq!(GetThemeFilename(h, 3, 1, 3001, p.cast(), 24), S_OK);
        assert_eq!(read_string(p.cast(), 24).unwrap(), r"assets\check.bmp");
        assert_eq!(GetThemeSysString(h, 1401, p.cast(), 5), S_OK);
        assert_eq!(read_string(p.cast(), 5).unwrap(), "Skin");
        assert_eq!(GetThemeSysString(h, 1404, p.cast(), 12), S_OK);
        assert_eq!(read_string(p.cast(), 12).unwrap(), "SkyBlue");
        assert_eq!(GetThemeSysInt(h, 1301, number), S_OK);
        assert_eq!(number.read_unaligned(), 24);
        assert_eq!(GetThemeSysInt(h, 2403, number), STG_E_INVALIDPARAMETER);
        assert_eq!(GetThemeFont(h, 0, 1, 1, 210, p), S_OK);
        assert_eq!(number.read_unaligned(), -12);
        assert_eq!(number.add(4).read_unaligned(), 700);
        assert_eq!(*p.add(20), 1);
        assert_eq!(read_string(p.add(28).cast(), 32).unwrap(), "Tahoma");
        assert_eq!((bytes[0], bytes[93]), (0xa5, 0xa5));
        assert_eq!(CloseThemeData(h), S_OK);
        assert_eq!(CloseThemeData(h), E_HANDLE);
        assert_eq!(IsThemePartDefined(h, 1, 0), FALSE);
        assert_eq!(crate::teb::last_error(), E_HANDLE as u32);
        assert_eq!(GetThemeInt(h, 1, 1, 2403, number), E_HANDLE);
    }
}

#[test]
fn transition_matrix_validates_bounds_without_overwriting_unused_entries() {
    unsafe {
        let h = button();
        let mut bytes = [0xa5u8; 30];
        let p = bytes.as_mut_ptr().add(1).cast::<i32>();
        assert_eq!(GetThemeIntList(h, 1, 2, 6000, p), S_OK);
        assert_eq!(p.cast::<[i32; 6]>().read_unaligned(), [5, 2, 0, 121, 82, 0]);
        assert_eq!(bytes[25], 0xa5);
        let duration = p.cast::<u32>();
        assert_eq!(GetThemeTransitionDuration(h, 1, 1, 2, 6000, duration), S_OK);
        assert_eq!(duration.read_unaligned(), 121);
        assert_eq!(GetThemeTransitionDuration(h, 1, 2, 1, 6000, duration), S_OK);
        assert_eq!(duration.read_unaligned(), 82);
        assert_eq!(
            GetThemeTransitionDuration(h, 1, 0, 1, 6000, duration),
            E_INVALIDARG
        );
        assert_eq!(duration.read_unaligned(), 82);
        assert_eq!(
            GetThemeTransitionDuration(h, 1, 3, 1, 6000, duration),
            E_INVALIDARG
        );
        assert_eq!(duration.read_unaligned(), 0);
        assert_eq!(
            GetThemeTransitionDuration(h, 4, 1, 1, 6000, duration),
            E_INVALIDARG
        );
        assert_eq!(
            GetThemeTransitionDuration(h, 3, 1, 1, 6000, duration),
            E_PROP_ID_UNSUPPORTED
        );
        assert_eq!(
            GetThemeTransitionDuration(h, 1, 1, 1, 6000, null_mut()),
            E_INVALIDARG
        );
        assert_eq!(CloseThemeData(h), S_OK);
    }
}

#[test]
fn content_extent_and_frame_size_round_trip() {
    unsafe {
        let h = button();
        let mut bytes = [0xccu8; 18];
        let rect = bytes.as_mut_ptr().add(1).cast::<RECT>();
        let full = RECT::new(-2, 4, 10, 30);
        rect.write_unaligned(full);
        assert_eq!(GetThemeBackgroundContentRect(h, 0, 1, 0, rect, rect), S_OK);
        assert_eq!(rect.read_unaligned(), RECT::new(-1, 7, 8, 26));
        assert_eq!(GetThemeBackgroundExtent(h, 0, 1, 0, rect, rect), S_OK);
        assert_eq!(rect.read_unaligned(), full);
        assert_eq!(
            GetThemeBackgroundContentRect(h, 0, 1, 0, &RECT::new(i32::MAX, 0, 1, 2), rect),
            E_INVALIDARG
        );
        assert_eq!(rect.read_unaligned(), full);
        assert_eq!(
            GetThemeBackgroundExtent(h, 0, 1, 0, null(), rect),
            E_POINTER
        );
        assert_eq!(GetThemePartSize(h, 0, 1, 0, null(), 0, rect.cast()), S_OK);
        assert_eq!(rect.cast::<[i32; 2]>().read_unaligned(), [2, 2]);
        assert_eq!(GetThemePartSize(h, 0, 3, 1, null(), 1, rect.cast()), S_OK);
        assert_eq!(rect.cast::<[i32; 2]>().read_unaligned(), [2, 1]);
        assert_eq!(GetThemePartSize(h, 0, 3, 1, &full, 2, rect.cast()), S_OK);
        assert_eq!(rect.cast::<[i32; 2]>().read_unaligned(), [12, 26]);
        assert_eq!(IsThemeBackgroundPartiallyTransparent(h, 3, 1), TRUE);
        assert_eq!(IsThemeBackgroundPartiallyTransparent(h, 1, 1), FALSE);
        assert_eq!((bytes[0], bytes[17]), (0xcc, 0xcc));
        assert_eq!(CloseThemeData(h), S_OK);
    }
}

unsafe fn canvas() -> (usize, usize) {
    let dc = gdi::CreateCompatibleDC(0);
    let mut bmi = [0u8; 40];
    put(&mut bmi, 0, 40);
    put(&mut bmi, 4, 8);
    put(&mut bmi, 8, (-8i32) as u32);
    put(&mut bmi, 12, 0x0020_0001);
    let mut bits = null_mut();
    let bitmap = gdi::CreateDIBSection(dc, bmi.as_ptr(), 0, &mut bits, null_mut(), 0);
    assert!(!bits.is_null());
    std::ptr::write_bytes(bits.cast::<u8>(), 0, 8 * 8 * 4);
    gdi::SelectObject(dc, bitmap);
    assert_eq!(gdi::GetCurrentObject(dc, 7), bitmap);
    (dc, bitmap)
}

#[test]
fn ordinal_47_draws_with_clip_restoration_and_omission_flags() {
    let draw: unsafe extern "win64" fn(usize, usize, i32, i32, *const RECT, *const u8) -> HRESULT =
        DrawThemeBackgroundEx;
    assert_eq!(
        crate::lookup_ordinal("uxtheme.dll", 47),
        Some(draw as *const ())
    );
    assert_eq!(
        crate::lookup("uxtheme.dll", "DrawThemeBackgroundEx"),
        Some(draw as *const ())
    );
    unsafe {
        assert_eq!(draw(0x1234, 0, 1, 1, null(), null()), E_HANDLE);
        let h = button();
        let (dc, bitmap) = canvas();
        let mut raw = [0xa5u8; 44];
        let rect = raw.as_mut_ptr().add(1).cast::<RECT>();
        let options = raw.as_mut_ptr().add(19);
        rect.write_unaligned(RECT::new(0, 0, 8, 8));
        options
            .cast::<[u32; 6]>()
            .write_unaligned([24, 1, 0, 0, 4, 8]);
        assert_ne!(gdi::IntersectClipRect(dc, 0, 0, 7, 7), 0);
        assert_eq!(draw(h, dc, 1, 1, rect, options), S_OK);
        assert_eq!(gdi::GetPixel(dc, 0, 2), 0x664422);
        assert_eq!(gdi::GetPixel(dc, 2, 2), 0x504030);
        assert_eq!(gdi::GetPixel(dc, 4, 2), 0);
        assert_ne!(gdi::PtVisible(dc, 5, 1), FALSE);
        assert_eq!(gdi::PtVisible(dc, 7, 1), FALSE);
        options.cast::<[u32; 2]>().write_unaligned([24, 8]);
        assert_eq!(draw(h, dc, 1, 1, rect, options), S_OK);
        assert_eq!(gdi::GetPixel(dc, 5, 0), 0x664422);
        assert_eq!(gdi::GetPixel(dc, 5, 1), 0);
        options.cast::<[u32; 2]>().write_unaligned([24, 4]);
        assert_eq!(draw(h, dc, 1, 1, rect, options), S_OK);
        assert_eq!(gdi::GetPixel(dc, 5, 1), 0x504030);
        options.cast::<u32>().write_unaligned(8);
        assert_eq!(draw(h, dc, 1, 1, rect, options), E_INVALIDARG);
        assert_eq!(draw(h, dc, 1, 1, null(), null()), E_POINTER);
        assert_eq!(draw(h, 0, 1, 1, rect, null()), E_HANDLE);
        assert_eq!(draw(h, dc, 4, 1, rect, null()), S_OK);
        assert_eq!(gdi::GetPixel(dc, 2, 2), 0x504030);
        assert_eq!(CloseThemeData(h), S_OK);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn bitmap_frame_selection_alpha_and_region_ownership() {
    unsafe {
        let h = button();
        let (dc, bitmap) = canvas();
        let rect = RECT::new(1, 1, 7, 5);
        assert_eq!(
            DrawThemeBackground(h, dc, 3, 1, (&rect as *const RECT).cast(), null()),
            S_OK
        );
        assert_eq!(gdi::GetPixel(dc, 1, 1), 0xff);
        assert_eq!(gdi::GetPixel(dc, 5, 3), 0xff00);
        assert_eq!(DrawThemeBackgroundEx(h, dc, 3, 2, &rect, null()), S_OK);
        assert_eq!(gdi::GetPixel(dc, 1, 1), 0xff0000);
        assert_eq!(gdi::GetPixel(dc, 5, 3), 0xff00);
        let draw = |state, flags| {
            let opts = [24u32, flags, 0, 0, 0, 0];
            DrawThemeBackgroundEx(h, dc, 3, state, &rect, opts.as_ptr().cast())
        };
        assert_eq!(draw(1, 0x20), S_OK);
        assert_eq!(gdi::GetPixel(dc, 1, 1), 0xff00);
        assert_eq!(gdi::GetPixel(dc, 5, 3), 0xff);
        assert_eq!(draw(1, 0x60), S_OK);
        assert_eq!(gdi::GetPixel(dc, 1, 1), 0xff);
        assert_eq!(gdi::GetPixel(dc, 5, 3), 0xff00);
        assert_eq!(draw(2, 2), S_OK);
        assert_eq!(gdi::GetPixel(dc, 5, 3), 0);
        assert_eq!(draw(1, 0x10), E_NOTIMPL);
        assert_eq!(draw(1, 0x80), E_INVALIDARG);
        assert_eq!(gdi::GetPixel(dc, 5, 3), 0);
        let mut buf = [0xa5u8; 10];
        let region = buf.as_mut_ptr().add(1).cast::<usize>();
        assert_eq!(GetThemeBackgroundRegion(h, dc, 3, 2, &rect, region), S_OK);
        let r = region.read_unaligned();
        assert_ne!(gdi::PtInRegion(r, 1, 1), FALSE);
        assert_eq!(gdi::PtInRegion(r, 5, 3), FALSE);
        assert_eq!(CloseThemeData(h), S_OK);
        assert_ne!(gdi::DeleteObject(r), FALSE);
        assert_eq!((buf[0], buf[9]), (0xa5, 0xa5));
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn image_mirroring_honors_theme_and_nomirror_on_real_rtl_dcs() {
    unsafe {
        let h = button();
        let ini = INI.replace("MirrorImage=True", "MirrorImage=False");
        let style = Arc::new(Style::parse(fixture(&ini, 3), &selection()).unwrap());
        let plain = register(Class::find(style, "Button", None, 96).unwrap());
        let (dc, bitmap) = canvas();
        // Draw off center. A mirrored destination DC maps [0, 6) to
        // [2, 8) physically. Check physical pixels on the restored LTR DC.
        let rect = RECT::new(0, 1, 6, 5);
        for (theme, layout, flags, mirrored) in [
            (h, 1, 0, true),
            (h, 1, 0x40, false),
            (h, 1, 0x20, true),
            (h, 1, 0x60, false),
            (h, 9, 0x20, true),
            (h, 9, 0x40, false),
            (plain, 1, 0, false),
            (plain, 1, 0x20, false),
        ] {
            assert_eq!(gdi::SetLayout(dc, layout), 0);
            let opts = [24u32, flags, 0, 0, 0, 0];
            assert_eq!(
                DrawThemeBackgroundEx(theme, dc, 3, 1, &rect, opts.as_ptr().cast()),
                S_OK
            );
            assert_eq!(gdi::SetLayout(dc, 0), layout);
            let colors = [gdi::GetPixel(dc, 2, 2), gdi::GetPixel(dc, 7, 2)];
            let expected = if mirrored {
                [0xff00, 0xff]
            } else {
                [0xff, 0xff00]
            };
            assert_eq!(colors, expected, "layout={layout} flags={flags}");
            assert_eq!(gdi::GetPixel(dc, 1, 2), 0);
        }
        assert_eq!(CloseThemeData(h), S_OK);
        assert_eq!(CloseThemeData(plain), S_OK);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn themed_edges_override_individual_colors_only() {
    unsafe {
        let (dc, bitmap) = canvas();
        let h = button();
        let full = RECT::new(0, 0, 8, 8);
        let mut bounds = [0x52u8; 18];
        let out = bounds.as_mut_ptr().add(1).cast::<RECT>();
        assert_eq!(DrawThemeEdge(h, dc, 1, 1, &full, 5, 0x280f, out), S_OK);
        assert_eq!(out.read_unaligned(), RECT::new(2, 2, 6, 6));
        assert_eq!(gdi::GetPixel(dc, 0, 2), 0x030201);
        assert_eq!(gdi::GetPixel(dc, 3, 3), 0x434241);
        assert_eq!(
            gdi::GetPixel(dc, 7, 2),
            crate::user32::misc::GetSysColor(21)
        );
        assert_eq!(DrawThemeEdge(h, dc, 1, 1, &full, 3, 0xf, out), E_FAIL);
        assert_eq!(out.read_unaligned(), RECT::new(2, 2, 6, 6));
        assert_eq!((bounds[0], bounds[17]), (0x52, 0x52));
        assert_eq!(CloseThemeData(h), S_OK);
        assert_eq!(DrawThemeEdge(h, dc, 1, 1, &full, 5, 0xf, out), E_HANDLE);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn text_measurement_restores_font_color_and_background_mode() {
    unsafe {
        let (dc, bitmap) = canvas();
        let h = button();
        let mut raw = [0xccu8; 62];
        let metrics = raw.as_mut_ptr().add(1).cast::<gdi::TEXTMETRICW>();
        let before = || {
            (
                gdi::GetCurrentObject(dc, 6),
                gdi::GetTextColor(dc),
                gdi::GetBkMode(dc),
            )
        };
        let old = before();
        assert_eq!(GetThemeTextMetrics(h, dc, 1, 1, metrics), S_OK);
        let metric = metrics.read_unaligned();
        assert_eq!((raw[0], raw[61]), (0xcc, 0xcc));
        let text = to_wide_z("Status");
        // Compare against the actual selected face. A requested bold
        // LOGFONT can resolve to a physical font with a different weight.
        let mut requested = [0u8; 92];
        assert_eq!(GetThemeFont(h, dc, 1, 1, 210, requested.as_mut_ptr()), S_OK);
        assert_eq!(
            i32::from_le_bytes(requested[16..20].try_into().unwrap()),
            700
        );
        assert_eq!(requested[20], 1);
        let reference = gdi::CreateCompatibleDC(dc);
        let font = gdi::CreateFontIndirectW(requested.as_ptr());
        assert_ne!(font, 0);
        let previous = gdi::SelectObject(reference, font);
        assert_ne!(previous, 0);
        let mut expected = gdi::TEXTMETRICW::default();
        assert_ne!(gdi::GetTextMetricsW(reference, &mut expected), FALSE);
        let mut extent = gdi::SIZE { cx: 0, cy: 0 };
        assert_ne!(
            gdi::GetTextExtentPoint32W(reference, text.as_ptr(), 6, &mut extent),
            FALSE
        );
        assert_eq!(gdi::SelectObject(reference, previous), font);
        assert_ne!(gdi::DeleteObject(font), FALSE);
        assert_ne!(gdi::DeleteDC(reference), FALSE);
        assert_eq!(metric, expected);
        let mut measured = RECT::default();
        assert_eq!(
            GetThemeTextExtent(h, dc, 1, 1, text.as_ptr(), -1, 0x20, null(), &mut measured),
            S_OK
        );
        assert!(extent.cx > 0);
        assert_eq!(measured.right - measured.left, extent.cx);
        assert_eq!(measured.bottom - measured.top, metric.tmHeight);
        let mut bounds = RECT::new(0, 0, 0xffff, 0xffff);
        let mut opts = [0u8; 73];
        let options = opts.as_mut_ptr().add(1);
        options
            .cast::<[u32; 3]>()
            .write_unaligned([72, 0x201, 0x654321]);
        assert_eq!(
            DrawThemeTextEx(h, dc, 1, 1, text.as_ptr(), 6, 0x20, &mut bounds, options),
            S_OK
        );
        assert_eq!(bounds, measured);
        assert_eq!(gdi::GetPixel(dc, 1, 1), 0);
        options.cast::<u32>().write_unaligned(8);
        assert_eq!(
            DrawThemeTextEx(h, dc, 1, 1, text.as_ptr(), 6, 0, &mut bounds, options),
            E_INVALIDARG
        );
        assert_eq!(
            DrawThemeText(h, dc, 1, 1, null(), 1, 0, 0, &bounds),
            E_POINTER
        );
        assert_eq!(before(), old);
        assert_eq!(CloseThemeData(h), S_OK);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn icon_draws_from_list_and_rejects_bad_indices() {
    use crate::misc::comctl32_v6 as images;
    unsafe {
        let h = button();
        let (dc, bitmap) = canvas();
        let full = RECT::new(0, 0, 8, 8);
        let list = images::ImageList_Create(8, 8, 0x20, 1, 1);
        assert!(!list.is_null());
        assert_eq!(DrawThemeBackgroundEx(h, dc, 1, 1, &full, null()), S_OK);
        assert_eq!(images::ImageList_Add(list, bitmap, 0), 0);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
        let (dc, bitmap) = canvas();
        assert_eq!(DrawThemeIcon(h, dc, 1, 1, &full, list, 1), E_FAIL);
        for state in [2, 3] {
            assert_eq!(DrawThemeIcon(h, dc, 1, state, &full, list, 0), E_NOTIMPL);
        }
        assert_eq!(gdi::GetPixel(dc, 3, 3), 0);
        assert_eq!(DrawThemeIcon(h, dc, 1, 1, &full, list, 0), S_OK);
        assert_eq!(gdi::GetPixel(dc, 3, 3), 0x504030);
        assert_eq!(gdi::GetPixel(dc, 0, 3), 0x664422);
        assert_ne!(images::ImageList_Destroy(list), FALSE);
        assert_eq!(CloseThemeData(h), S_OK);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn hit_test_classifies_segments_regions_and_transparent_pixels() {
    use crate::user32::POINT;
    unsafe {
        let h = button();
        let rect = RECT::new(-1, -1, 19, 19);
        let mut raw = [0xbbu8; 4];
        let code = raw.as_mut_ptr().add(1).cast::<u16>();
        let test = |id, options, region, x, y, expected| {
            assert_eq!(
                HitTestThemeBackground(h, 0, id, 2, options, &rect, region, POINT { x, y }, code),
                S_OK
            );
            assert_eq!(
                code.read_unaligned(),
                expected,
                "id {id}, options {options}, point ({x}, {y})"
            );
        };
        for (x, y, expected) in [
            (-1, -1, 13),
            (0, 1, 12),
            (18, 0, 14),
            (-1, 4, 10),
            (15, 10, 1),
            (17, 2, 11),
            (-1, 15, 16),
            (0, 15, 15),
            (17, 15, 17),
            (19, 9, 0),
        ] {
            test(1, 0, 0, x, y, expected);
        }
        test(1, 4, 0, -1, 1, 2);
        test(1, 2, 0, -1, 1, 18);
        test(1, 0x20, 0, 18, 1, 12);
        test(1, 0x20, 0, 17, 8, 18);
        test(1, 0xf0, 0, 18, 18, 17);
        test(3, 0, 0, 8, 8, 1);
        test(3, 0, 0, 9, 8, 0);
        test(4, 0, 0, 3, 3, 0);
        let region = gdi::CreateRectRgn(1, 2, 6, 6);
        test(1, 0, region, 5, 3, 1);
        test(1, 0, region, 6, 3, 0);
        assert_ne!(gdi::DeleteObject(region), FALSE);
        assert_eq!(
            HitTestThemeBackground(h, 0, 1, 2, 0, &rect, region, POINT::default(), code),
            E_HANDLE
        );
        assert_eq!(
            HitTestThemeBackground(h, 0, 1, 2, 0x300, &rect, 0, POINT::default(), code),
            E_NOTIMPL
        );
        assert_eq!((raw[0], raw[3]), (0xbb, 0xbb));
        assert_eq!(CloseThemeData(h), S_OK);
    }
}

#[test]
fn borrowed_bitmap_is_cached_and_copy_outlives_handle() {
    unsafe {
        let h = button();
        let mut raw = [0x66u8; 10];
        let out = raw.as_mut_ptr().add(1).cast::<usize>();
        assert_eq!(GetThemeBitmap(h, 3, 1, 2, 1, out), S_OK);
        let borrowed = out.read_unaligned();
        assert_eq!(gdi::GetObjectType(borrowed), 7);
        assert_ne!(gdi::DeleteObject(borrowed), FALSE);
        assert_eq!(gdi::GetObjectType(borrowed), 7);
        assert_eq!(GetThemeBitmap(h, 3, 2, 0, 1, out), S_OK);
        assert_eq!(borrowed, out.read_unaligned());
        assert_eq!(GetThemeBitmap(h, 3, 1, 8, 1, out), E_PROP_ID_UNSUPPORTED);
        assert_eq!(GetThemeBitmap(h, 3, 1, 2, 4, out), E_INVALIDARG);
        assert_eq!(GetThemeBitmap(h, 3, 1, 2, 2, null_mut()), E_POINTER);
        assert_eq!(borrowed, out.read_unaligned());
        assert_eq!(GetThemeBitmap(h, 3, 2, 2, 2, out), S_OK);
        let copy = out.read_unaligned();
        assert_ne!(borrowed, copy);
        assert_eq!((raw[0], raw[9]), (0x66, 0x66));
        assert_eq!(CloseThemeData(h), S_OK);
        assert_eq!(gdi::GetObjectType(borrowed), 0);
        assert_eq!(gdi::GetObjectType(copy), 7);
        let dc = gdi::CreateCompatibleDC(0);
        gdi::SelectObject(dc, copy);
        assert_eq!(gdi::GetPixel(dc, 0, 0), 0xff);
        assert_eq!(gdi::GetPixel(dc, 1, 0), 0xff00);
        assert_eq!(gdi::GetPixel(dc, 0, 1), 0xff0000);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(copy), FALSE);
    }
}

#[test]
fn force_rect_sizing_overrides_true_size_only_for_draw_size() {
    let ini = INI.replace("SizingType=Stretch", "SizingType=TrueSize");
    let style = Arc::new(Style::parse(fixture(&ini, 3), &selection()).unwrap());
    let rect = RECT::new(0, 0, 12, 9);
    for force in [false, true] {
        let mut class = Class::find(style.clone(), "Button", None, 96).unwrap();
        class.force_rect = force;
        let h = register(class);
        let mut size = [0i32; 2];
        unsafe {
            assert_eq!(GetThemePartSize(h, 0, 3, 1, &rect, 1, &mut size), S_OK);
            assert_eq!(size, [2, 1]);
            assert_eq!(GetThemePartSize(h, 0, 3, 1, &rect, 2, &mut size), S_OK);
            assert_eq!(size, if force { [12, 9] } else { [2, 1] });
            assert_eq!(CloseThemeData(h), S_OK);
        }
    }
}

#[test]
fn dark_mode_ordinals_preserve_last_error() {
    let queries: [(u16, unsafe extern "win64" fn() -> BOOLEAN); 2] =
        [(132, ShouldAppsUseDarkMode), (138, ShouldSystemUseDarkMode)];
    for (slot, query) in queries {
        assert_eq!(
            crate::lookup_ordinal("uxtheme.dll", slot),
            Some(query as *const ())
        );
        crate::teb::set_last_error(0xdeadbeef);
        let value = unsafe { query() };
        assert!(matches!(value, 0 | 1));
        assert_eq!(crate::teb::last_error(), 0xdeadbeef);
    }
}

#[test]
fn text_callback_receives_staged_units_and_uses_caller_rect_and_color() {
    unsafe extern "win64" fn measure(
        dc: u64,
        text: u64,
        count: u64,
        rect: u64,
        format: u64,
        param: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let src = text as *mut u16;
        let dst = rect as *mut RECT;
        let passed = count == 3
            && src.read_unaligned() == b'X' as u16
            && src.add(3).read_unaligned() == 0
            && format == 0x420
            && gdi::GetTextColor(dc as usize) == 0x10aabc
            && dst.read_unaligned().left == 2;
        (param as *mut bool).write_unaligned(passed);
        src.write_unaligned(b'Y' as u16);
        dst.write_unaligned(RECT::new(2, 3, 22, 33));
        30
    }
    unsafe {
        let h = button();
        let (dc, bitmap) = canvas();
        let color = gdi::GetTextColor(dc);
        let mut opts = [0xa5u8; 74];
        let p = opts.as_mut_ptr().add(1);
        p.cast::<[u32; 3]>().write_unaligned([72, 0x1201, 0x10aabc]);
        p.add(56).cast::<usize>().write_unaligned(0);
        let mut passed = false;
        p.add(64).cast::<*mut bool>().write_unaligned(&mut passed);
        let text = [b'X' as u16, 45, 70];
        let mut r = RECT::new(2, 3, 10, 10);
        let draw = |rect: &mut RECT| DrawThemeTextEx(h, dc, 1, 1, text.as_ptr(), 3, 0x20, rect, p);
        assert_eq!(draw(&mut r), E_INVALIDARG);
        assert!(!passed);
        p.add(56)
            .cast::<usize>()
            .write_unaligned(measure as *const () as usize);
        assert_eq!(draw(&mut r), S_OK);
        assert!(passed);
        assert_eq!(r, RECT::new(2, 3, 22, 33));
        assert_eq!(text[0], b'X' as u16);
        assert_eq!(gdi::GetTextColor(dc), color);
        assert_eq!((opts[0], opts[73]), (0xa5, 0xa5));
        assert_eq!(CloseThemeData(h), S_OK);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn composited_text_requires_a_top_down_dib_and_writes_real_coverage() {
    unsafe {
        let h = button();
        let dc = gdi::CreateCompatibleDC(0);
        let ddb = gdi::CreateCompatibleBitmap(dc, 96, 40);
        gdi::SelectObject(dc, ddb);
        let mut opts = [0u32; 18];
        opts[..3].copy_from_slice(&[72, 0x2001, 0xff]);
        let text = to_wide_z("Antialias");
        let draw = |opts: &[u32; 18]| {
            let mut r = RECT::new(1, 1, 95, 39);
            DrawThemeTextEx(
                h,
                dc,
                1,
                1,
                text.as_ptr(),
                -1,
                0x20,
                &mut r,
                opts.as_ptr().cast(),
            )
        };
        assert_eq!(draw(&opts), E_INVALIDARG);
        let mut bmi = [0u8; 40];
        put(&mut bmi, 0, 40);
        put(&mut bmi, 4, 96);
        put(&mut bmi, 8, (-40i32) as u32);
        put(&mut bmi, 12, 0x0020_0001);
        let mut bits = null_mut();
        let dib = gdi::CreateDIBSection(dc, bmi.as_ptr(), 0, &mut bits, null_mut(), 0);
        assert_eq!(gdi::SelectObject(dc, dib), ddb);
        std::ptr::write_bytes(bits.cast::<u8>(), 0, 96 * 40 * 4);
        assert_eq!(draw(&opts), S_OK);
        let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), 96 * 40 * 4);
        assert!(pixels
            .chunks_exact(4)
            .any(|px| px[3] != 0 && px[2] == px[3]));
        assert!(pixels.chunks_exact(4).any(|px| px[3] == 0));
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(ddb), FALSE);
        assert_ne!(gdi::DeleteObject(dib), FALSE);
        assert_eq!(CloseThemeData(h), S_OK);
    }
}

fn custom_button(ini: &str) -> usize {
    let base = format!("[Button.Pushbutton]\nBgType=BorderFill\n{ini}");
    let style = Arc::new(Style::parse(fixture(&base, 3), &selection()).unwrap());
    register(Class::find(style, "Button", None, 96).unwrap())
}

#[test]
fn shaped_fills_weighted_gradients_and_border_only_regions() {
    unsafe {
        let (dc, bitmap) = canvas();
        let rect = RECT::new(0, 0, 7, 7);
        let draw = |theme| DrawThemeBackgroundEx(theme, dc, 1, 1, &rect, null());
        let theme = custom_button("BorderSize=0\nBorderType=Ellipse\nFillType=RadialGradient\nGradientColor1=240 0 5\nGradientColor2=0 32 0\nGradientColor3=0 0 240\n");
        assert_eq!(draw(theme), S_OK);
        assert_eq!(gdi::GetPixel(dc, 0, 0), 0);
        assert_eq!(gdi::GetPixel(dc, 3, 3), 0x0500f0);
        assert_eq!(gdi::GetPixel(dc, 3, 0), 0xf00000);
        assert_eq!(CloseThemeData(theme), S_OK);
        let theme = custom_button("BorderSize=0\nFillType=HorzGradient\nGradientColor1=255 0 0\nGradientColor2=0 255 0\nGradientRatio1=0\nGradientRatio2=255");
        assert_eq!(draw(theme), S_OK);
        for x in 0..7 {
            assert_eq!(gdi::GetPixel(dc, x, 2), 0xff00);
        }
        assert_eq!(CloseThemeData(theme), S_OK);
        let theme = custom_button(
            "BorderSize=1\nBorderColor=255 255 255\nFillType=VertGradient\nGradientRatio1=254\n",
        );
        assert_eq!(draw(theme), BAD_FORMAT);
        assert_eq!(gdi::GetPixel(dc, 0, 2), 0xff00);
        assert_eq!(CloseThemeData(theme), S_OK);
        let theme = custom_button("BorderSize=1\nBorderColor=64 0 0\nFillType=TileImage\nImageFile=assets\\check.bmp\nImageCount=2\nImageLayout=Vertical");
        assert_eq!(draw(theme), S_OK);
        assert_eq!(gdi::GetPixel(dc, 0, 1), 0x40);
        for x in 1..6 {
            assert_eq!(
                gdi::GetPixel(dc, x, 2),
                if x % 2 == 1 { 0xff } else { 0xff00 }
            );
        }
        assert_eq!(CloseThemeData(theme), S_OK);
        let theme = custom_button("BorderSize=1\nBorderOnly=True\nBorderType=Ellipse");
        let mut region = 0;
        assert_eq!(
            GetThemeBackgroundRegion(theme, dc, 1, 1, &rect, &mut region),
            S_OK
        );
        assert_eq!(gdi::PtInRegion(region, 0, 0), FALSE);
        assert_eq!(gdi::PtInRegion(region, 3, 3), FALSE);
        assert_ne!(gdi::PtInRegion(region, 3, 0), FALSE);
        assert_ne!(gdi::DeleteObject(region), FALSE);
        assert_eq!(CloseThemeData(theme), S_OK);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn font_glyph_uses_indexed_output_and_restores_font_and_alignment() {
    unsafe {
        let dc = gdi::CreateCompatibleDC(0);
        let bitmap = gdi::CreateCompatibleBitmap(dc, 32, 32);
        gdi::SelectObject(dc, bitmap);
        let definition = "GlyphOnly=True\nFillColor=0 255 0\nGlyphType=FontGlyph\nGlyphFont=Arial, 14\nGlyphTextColor=255 0 0";
        let initial = custom_button(definition);
        let mut data = [0u8; 92];
        assert_eq!(
            GetThemeFont(initial, dc, 1, 1, 2601, data.as_mut_ptr()),
            S_OK
        );
        let font = gdi::CreateFontIndirectW(data.as_ptr());
        let old_font = gdi::SelectObject(dc, font);
        let mut glyph = 0u16;
        assert_eq!(
            gdi::GetGlyphIndicesW(dc, &(b'W' as u16), 1, &mut glyph, 1),
            1
        );
        assert_ne!(glyph, 0xffff);
        gdi::SelectObject(dc, old_font);
        gdi::DeleteObject(font);
        let bounds = RECT::new(0, 0, 32, 32);
        assert_eq!(
            DrawThemeBackgroundEx(initial, dc, 1, 1, &bounds, null()),
            E_PROP_ID_UNSUPPORTED
        );
        assert_eq!(CloseThemeData(initial), S_OK);
        let theme = custom_button(&format!("{definition}\nGlyphIndex={glyph}"));
        gdi::SetTextAlign(dc, 24);
        assert_eq!(
            DrawThemeBackgroundEx(theme, dc, 1, 1, &bounds, null()),
            S_OK
        );
        assert_eq!(gdi::GetCurrentObject(dc, 6), old_font);
        assert_eq!(gdi::GetTextAlign(dc), 24);
        assert!((0..32).any(|y| (0..32).any(|x| gdi::GetPixel(dc, x, y) & 255 != 0)));
        assert_eq!(gdi::GetPixel(dc, 0, 0), 0);
        assert_eq!(CloseThemeData(theme), S_OK);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn text_effects_outline_glow_and_blurred_shadow_follow_callback_coverage() {
    unsafe extern "win64" fn stamp(
        dc: u64,
        _: u64,
        _: u64,
        rect: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let r = (rect as *const RECT).read_unaligned();
        (gdi::SetPixel(dc as usize, r.left + 3, r.top + 3, 0xffffff) != u32::MAX) as u64
    }
    unsafe {
        let h = custom_button("GlowColor=0 0 255");
        let (dc, bitmap) = canvas();
        let mut opts = [0u32; 18];
        opts[0] = 72;
        opts[1] = 0x1422; // CALLBACK | APPLYOVERLAY(FALSE) | BORDERSIZE | BORDERCOLOR
        opts[3] = 0xff;
        opts[8] = 1;
        opts.as_mut_ptr()
            .add(14)
            .cast::<usize>()
            .write_unaligned(stamp as *const () as usize);
        let text = [b'X' as u16, 0];
        let draw = |opts: &[u32; 18]| {
            let mut r = RECT::new(0, 0, 8, 8);
            DrawThemeTextEx(
                h,
                dc,
                1,
                1,
                text.as_ptr(),
                1,
                0,
                &mut r,
                opts.as_ptr().cast(),
            )
        };
        assert_eq!(draw(&opts), S_OK);
        assert_eq!(gdi::GetPixel(dc, 3, 2), 0xff);
        assert_eq!(gdi::GetPixel(dc, 2, 3), 0xff);
        assert_eq!(gdi::GetPixel(dc, 2, 2), 0);
        assert_eq!(gdi::GetPixel(dc, 3, 3), 0);
        opts[8] = u32::MAX;
        assert_eq!(draw(&opts), E_INVALIDARG);
        opts[1] = 0x1c00; // CALLBACK | APPLYOVERLAY(FALSE) | GLOWSIZE
        opts[13] = 2;
        assert_eq!(draw(&opts), S_OK);
        let center = gdi::GetPixel(dc, 3, 3) >> 16;
        let edge = gdi::GetPixel(dc, 3, 5) >> 16;
        assert!(center > edge && edge > 0);
        opts[1] = 0x141c; // CALLBACK | APPLYOVERLAY(FALSE) | SHADOWTYPE, OFFSET, COLOR
        opts[4] = 0xff00;
        opts[5] = 2;
        opts[6] = 2;
        opts[7] = 1;
        assert_eq!(draw(&opts), S_OK);
        assert!(gdi::GetPixel(dc, 5, 4) & 0xff00 != 0);
        assert_eq!(gdi::GetPixel(dc, 3, 4) & 0xff00, 0);
        opts[5] = 3;
        assert_eq!(draw(&opts), E_INVALIDARG);
        opts[1] = 0x4000;
        assert_eq!(draw(&opts), E_INVALIDARG);
        assert_eq!(CloseThemeData(h), S_OK);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(bitmap), FALSE);
    }
}

#[test]
fn compressed_and_bitfield_strips_draw_pixels_and_reuse_their_direct_handle() {
    unsafe {
        let ini = "[Button.PushButton]\nBgType=ImageFile\nImageFile=rle.bmp\n[Button.CheckBox]\nBgType=ImageFile\nImageFile=fields.bmp";
        let style = Arc::new(Style::parse(fixture(ini, 3), &selection()).unwrap());
        let h = register(Class::find(style, "Button", None, 96).unwrap());
        let (dc, target) = canvas();
        let rect = RECT::new(0, 0, 2, 1);
        let mut original = 0;
        for (part, left) in [(1, 0xff), (3, 0xff0000)] {
            assert_eq!(DrawThemeBackgroundEx(h, dc, part, 1, &rect, null()), S_OK);
            assert_eq!(gdi::GetPixel(dc, 0, 0), left);
            assert_eq!(gdi::GetPixel(dc, 1, 0), 0x00ff00);
            let mut first = 0;
            let mut second = 0;
            assert_eq!(GetThemeBitmap(h, part, 1, 0, 1, &mut first), S_OK);
            assert_eq!(GetThemeBitmap(h, part, 1, 0, 1, &mut second), S_OK);
            assert_eq!(first, second);
            assert_ne!(first, original);
            original = first;
        }
        assert_eq!(CloseThemeData(h), S_OK);
        assert_eq!(gdi::GetObjectType(original), 0);
        assert_ne!(gdi::DeleteDC(dc), FALSE);
        assert_ne!(gdi::DeleteObject(target), FALSE);
    }
}

#[test]
fn streams_borrow_the_selected_pe_resource_and_keep_failed_outputs_intact() {
    let ini = "[Button]\nStream=#17\n[Button.Pushbutton]\nAtlasImage=17\nAtlasRect=1,2,3,4\n\
        [Button.Pushbutton(Hot)]\nStream=65536\n[Button.Checkbox]\nStream=18\n";
    let style = Arc::new(Style::parse(fixture(ini, 3), &selection()).unwrap());
    let direct = style.resources.get(Text("STREAM"), Id(17)).unwrap();
    let theme = register(Class::find(style.clone(), "Button", None, 96).unwrap());
    let mut odd = [0xceu8; 15];
    let stream = odd.as_mut_ptr().wrapping_add(1).cast();
    let len = odd.as_mut_ptr().wrapping_add(9).cast();
    assert_eq!(
        crate::lookup("uxtheme.dll", "GetThemeStream"),
        Some(GetThemeStream as *const ())
    );
    unsafe {
        assert_eq!(
            GetThemeStream(theme, 1, 1, 214, stream, len, null_mut()),
            S_OK
        );
        assert_eq!(stream.read_unaligned(), direct.as_ptr().cast());
        assert_eq!(len.read_unaligned(), 5);
        assert_eq!((odd[0], odd[13], odd[14]), (0xce, 0xce, 0xce));
        let before = odd;
        assert_eq!(
            GetThemeStream(theme, 1, 1, 214, stream, null_mut(), null_mut()),
            E_POINTER
        );
        assert_eq!(
            GetThemeStream(theme, 1, 1, 214, stream, stream.cast(), null_mut()),
            E_INVALIDARG
        );
        assert_eq!(
            GetThemeStream(theme, 1, 1, 214, stream, len, 1usize as HMODULE),
            E_INVALIDARG
        );
        assert_eq!(
            GetThemeStream(theme, 1, 2, 214, stream, len, null_mut()),
            BAD_FORMAT
        );
        assert_eq!(
            GetThemeStream(theme, 3, 1, 214, stream, len, null_mut()),
            E_PROP_ID_UNSUPPORTED
        );
        assert_eq!(
            GetThemeStream(theme, 1, 0, 8000, stream, len, null_mut()),
            E_INVALIDARG
        );
        assert_eq!(
            GetThemeStream(theme, 1, 0, 8000, stream, len, 1usize as HMODULE),
            E_HANDLE
        );
        assert_eq!(
            GetThemeStream(theme, 1, 0, 8002, stream, len, null_mut()),
            E_PROP_ID_UNSUPPORTED
        );
        let mut rect = RECT::new(0, 0, 0, 0);
        assert_eq!(GetThemeRect(theme, 1, 0, 8002, &mut rect), S_OK);
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (1, 2, 3, 4));
        assert_eq!(CloseThemeData(theme), S_OK);
        assert_eq!(
            GetThemeStream(theme, 1, 1, 214, stream, len, null_mut()),
            E_HANDLE
        );
        assert_eq!(before, odd);
    }
}
