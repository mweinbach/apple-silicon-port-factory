// Ported from Wine 11.23 dlls/tzres/ (LGPL-2.1-or-later)
//! `tzres.dll`: Windows Time Zone Resource DLL.
//!
//! Data-only resource DLL carrying the canonical Windows time zone Standard,
//! Daylight, and Display name STRINGTABLE (426 entries across 142 time zones),
//! MUI indirect resource lookup (`@tzres.dll,-<id>`), and standard DLL metadata
//! entry points (`DllCanUnloadNow`, `DllGetClassObject`, `DllGetVersion`).

use crate::com::{write_null_out, Guid};
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

/// Sorted `(resource_id, english_text)` string table matching Wine 11.23 `dlls/tzres/tzres.rc`.
///
/// Each Windows time zone occupies three consecutive IDs:
/// - `base + 0`: Standard Time name (max 31 characters)
/// - `base + 1`: Daylight Time name (max 31 characters)
/// - `base + 2`: Display name (e.g. `(UTC-08:00) Pacific Time (US & Canada)`)
pub static STRING_TABLE: &[(u16, &str)] = &[
    (160, "China Standard Time"),
    (161, "China Daylight Time"),
    (162, "(UTC+08:00) Beijing, Chongqing, Hong Kong, Urumqi"),
    (304, "North Asia Standard Time"),
    (305, "North Asia Daylight Time"),
    (306, "(UTC+07:00) Krasnoyarsk"),
    (416, "Georgian Standard Time"),
    (417, "Georgian Daylight Time"),
    (418, "(UTC+04:00) Tbilisi"),
    (1200, "UTC+12"),
    (1201, "UTC+12"),
    (1202, "(UTC+12:00) Coordinated Universal Time+12"),
    (1216, "Nepal Standard Time"),
    (1217, "Nepal Daylight Time"),
    (1218, "(UTC+05:45) Kathmandu"),
    (2000, "Cape Verde Standard Time"),
    (2001, "Cape Verde Daylight Time"),
    (2002, "(UTC-01:00) Cabo Verde Is."),
    (2896, "Haiti Standard Time"),
    (2897, "Haiti Daylight Time"),
    (2898, "(UTC-05:00) Haiti"),
    (2976, "Central European Standard Time"),
    (2977, "Central European Daylight Time"),
    (2978, "(UTC+01:00) Sarajevo, Skopje, Warsaw, Zagreb"),
    (2992, "Morocco Standard Time"),
    (2993, "Morocco Daylight Time"),
    (2994, "(UTC+01:00) Casablanca"),
    (3344, "UTC-08"),
    (3345, "UTC-08"),
    (3346, "(UTC-08:00) Coordinated Universal Time-08"),
    (4464, "Altai Standard Time"),
    (4465, "Altai Daylight Time"),
    (4466, "(UTC+07:00) Barnaul, Gorno-Altaysk"),
    (4896, "Central Europe Standard Time"),
    (4897, "Central Europe Daylight Time"),
    (4898, "(UTC+01:00) Belgrade, Bratislava, Budapest, Ljubljana, Prague"),
    (5568, "Iran Standard Time"),
    (5569, "Iran Daylight Time"),
    (5570, "(UTC+03:30) Tehran"),
    (5584, "Saint Pierre Standard Time"),
    (5585, "Saint Pierre Daylight Time"),
    (5586, "(UTC-03:00) Saint Pierre and Miquelon"),
    (5984, "Sao Tome Standard Time"),
    (5985, "Sao Tome Daylight Time"),
    (5986, "(UTC+00:00) Sao Tome"),
    (6208, "Namibia Standard Time"),
    (6209, "Namibia Daylight Time"),
    (6210, "(UTC+02:00) Windhoek"),
    (7216, "Tonga Standard Time"),
    (7217, "Tonga Daylight Time"),
    (7218, "(UTC+13:00) Nuku'alofa"),
    (7248, "Mountain Standard Time (Mexico)"),
    (7249, "Mountain Daylight Time (Mexico)"),
    (7250, "(UTC-07:00) Chihuahua, La Paz, Mazatlan"),
    (7408, "GMT Standard Time"),
    (7409, "GMT Daylight Time"),
    (7410, "(UTC+00:00) Dublin, Edinburgh, Lisbon, London"),
    (7664, "South Sudan Standard Time"),
    (7665, "South Sudan Daylight Time"),
    (7666, "(UTC+02:00) Juba"),
    (8176, "Central Asia Standard Time"),
    (8177, "Central Asia Daylight Time"),
    (8178, "(UTC+06:00) Astana"),
    (8656, "Lord Howe Standard Time"),
    (8657, "Lord Howe Daylight Time"),
    (8658, "(UTC+10:30) Lord Howe Island"),
    (8768, "Arabic Standard Time"),
    (8769, "Arabic Daylight Time"),
    (8770, "(UTC+03:00) Baghdad"),
    (8784, "UTC+13"),
    (8785, "UTC+13"),
    (8786, "(UTC+13:00) Coordinated Universal Time+13"),
    (8832, "Magadan Standard Time"),
    (8833, "Magadan Daylight Time"),
    (8834, "(UTC+11:00) Magadan"),
    (9504, "Newfoundland Standard Time"),
    (9505, "Newfoundland Daylight Time"),
    (9506, "(UTC-03:30) Newfoundland"),
    (9792, "Sudan Standard Time"),
    (9793, "Sudan Daylight Time"),
    (9794, "(UTC+02:00) Khartoum"),
    (10224, "West Pacific Standard Time"),
    (10225, "West Pacific Daylight Time"),
    (10226, "(UTC+10:00) Guam, Port Moresby"),
    (11232, "Pacific Standard Time"),
    (11233, "Pacific Daylight Time"),
    (11234, "(UTC-08:00) Pacific Time (US & Canada)"),
    (11312, "Azerbaijan Standard Time"),
    (11313, "Azerbaijan Daylight Time"),
    (11314, "(UTC+04:00) Baku"),
    (13120, "Magallanes Standard Time"),
    (13121, "Magallanes Daylight Time"),
    (13122, "(UTC-03:00) Punta Arenas"),
    (14592, "Samoa Standard Time"),
    (14593, "Samoa Daylight Time"),
    (14594, "(UTC+13:00) Samoa"),
    (14720, "Kaliningrad Standard Time"),
    (14721, "Kaliningrad Daylight Time"),
    (14722, "(UTC+02:00) Kaliningrad"),
    (15584, "Pacific Standard Time (Mexico)"),
    (15585, "Pacific Daylight Time (Mexico)"),
    (15586, "(UTC-08:00) Baja California"),
    (15968, "Middle East Standard Time"),
    (15969, "Middle East Daylight Time"),
    (15970, "(UTC+02:00) Beirut"),
    (16240, "Tokyo Standard Time"),
    (16241, "Tokyo Daylight Time"),
    (16242, "(UTC+09:00) Osaka, Sapporo, Tokyo"),
    (16768, "Line Islands Standard Time"),
    (16769, "Line Islands Daylight Time"),
    (16770, "(UTC+14:00) Kiritimati Island"),
    (17136, "Cuba Standard Time"),
    (17137, "Cuba Daylight Time"),
    (17138, "(UTC-05:00) Havana"),
    (17232, "Jordan Standard Time"),
    (17233, "Jordan Daylight Time"),
    (17234, "(UTC+02:00) Amman"),
    (17456, "Central Standard Time"),
    (17457, "Central Daylight Time"),
    (17458, "(UTC-06:00) Central Time (US & Canada)"),
    (17920, "Russia Time Zone 3"),
    (17921, "Russia Time Zone 3"),
    (17922, "(UTC+04:00) Izhevsk, Samara"),
    (18048, "Volgograd Standard Time"),
    (18049, "Volgograd Daylight Time"),
    (18050, "(UTC+04:00) Volgograd"),
    (18832, "Azores Standard Time"),
    (18833, "Azores Daylight Time"),
    (18834, "(UTC-01:00) Azores"),
    (19056, "North Asia East Standard Time"),
    (19057, "North Asia East Daylight Time"),
    (19058, "(UTC+08:00) Irkutsk"),
    (19408, "UTC-11"),
    (19409, "UTC-11"),
    (19410, "(UTC-11:00) Coordinated Universal Time-11"),
    (19584, "Argentina Standard Time"),
    (19585, "Argentina Daylight Time"),
    (19586, "(UTC-03:00) City of Buenos Aires"),
    (20560, "Turks And Caicos Standard Time"),
    (20561, "Turks And Caicos Daylight Time"),
    (20562, "(UTC-05:00) Turks and Caicos"),
    (20736, "Marquesas Standard Time"),
    (20737, "Marquesas Daylight Time"),
    (20738, "(UTC-09:30) Marquesas Islands"),
    (21104, "Myanmar Standard Time"),
    (21105, "Myanmar Daylight Time"),
    (21106, "(UTC+06:30) Yangon (Rangoon)"),
    (22000, "Coordinated Universal Time"),
    (22001, "Coordinated Universal Time"),
    (22002, "(UTC) Coordinated Universal Time"),
    (22400, "India Standard Time"),
    (22401, "India Daylight Time"),
    (22402, "(UTC+05:30) Chennai, Kolkata, Mumbai, New Delhi"),
    (24192, "GTB Standard Time"),
    (24193, "GTB Daylight Time"),
    (24194, "(UTC+02:00) Athens, Bucharest"),
    (24848, "Turkey Standard Time"),
    (24849, "Turkey Daylight Time"),
    (24850, "(UTC+03:00) Istanbul"),
    (25104, "Astrakhan Standard Time"),
    (25105, "Astrakhan Daylight Time"),
    (25106, "(UTC+04:00) Astrakhan, Ulyanovsk"),
    (25680, "Fiji Standard Time"),
    (25681, "Fiji Daylight Time"),
    (25682, "(UTC+12:00) Fiji"),
    (25712, "Canada Central Standard Time"),
    (25713, "Canada Central Daylight Time"),
    (25714, "(UTC-06:00) Saskatchewan"),
    (26288, "Yukon Standard Time"),
    (26289, "Yukon Daylight Time"),
    (26290, "(UTC-07:00) Yukon"),
    (26432, "Taipei Standard Time"),
    (26433, "Taipei Daylight Time"),
    (26434, "(UTC+08:00) Taipei"),
    (27696, "W. Europe Standard Time"),
    (27697, "W. Europe Daylight Time"),
    (27698, "(UTC+01:00) Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna"),
    (27968, "Montevideo Standard Time"),
    (27969, "Montevideo Daylight Time"),
    (27970, "(UTC-03:00) Montevideo"),
    (28752, "Pakistan Standard Time"),
    (28753, "Pakistan Daylight Time"),
    (28754, "(UTC+05:00) Islamabad, Karachi"),
    (29136, "Tomsk Standard Time"),
    (29137, "Tomsk Daylight Time"),
    (29138, "(UTC+07:00) Tomsk"),
    (29408, "British Columbia Standard Time"),
    (29409, "British Columbia Daylight Time"),
    (29410, "(UTC-07:00) British Columbia"),
    (29872, "Caucasus Standard Time"),
    (29873, "Caucasus Daylight Time"),
    (29874, "(UTC+04:00) Yerevan"),
    (30368, "AUS Eastern Standard Time"),
    (30369, "AUS Eastern Daylight Time"),
    (30370, "(UTC+10:00) Canberra, Melbourne, Sydney"),
    (30704, "N. Central Asia Standard Time"),
    (30705, "N. Central Asia Daylight Time"),
    (30706, "(UTC+07:00) Novosibirsk"),
    (30800, "Eastern Standard Time"),
    (30801, "Eastern Daylight Time"),
    (30802, "(UTC-05:00) Eastern Time (US & Canada)"),
    (31472, "Transbaikal Standard Time"),
    (31473, "Transbaikal Daylight Time"),
    (31474, "(UTC+09:00) Chita"),
    (32128, "E. Europe Standard Time"),
    (32129, "E. Europe Daylight Time"),
    (32130, "(UTC+02:00) Chisinau"),
    (32800, "Central Standard Time (Mexico)"),
    (32801, "Central Daylight Time (Mexico)"),
    (32802, "(UTC-06:00) Guadalajara, Mexico City, Monterrey"),
    (33008, "Manitoba Standard Time"),
    (33009, "Manitoba Daylight Time"),
    (33010, "(UTC-05:00) Manitoba"),
    (33808, "Saratov Standard Time"),
    (33809, "Saratov Daylight Time"),
    (33810, "(UTC+04:00) Saratov"),
    (34224, "Atlantic Standard Time"),
    (34225, "Atlantic Daylight Time"),
    (34226, "(UTC-04:00) Atlantic Time (Canada)"),
    (34352, "Mountain Standard Time"),
    (34353, "Mountain Daylight Time"),
    (34354, "(UTC-07:00) Mountain Time (US & Canada)"),
    (34928, "US Eastern Standard Time"),
    (34929, "US Eastern Daylight Time"),
    (34930, "(UTC-05:00) Indiana (East)"),
    (35104, "Sakhalin Standard Time"),
    (35105, "Sakhalin Daylight Time"),
    (35106, "(UTC+11:00) Sakhalin"),
    (35888, "North Korea Standard Time"),
    (35889, "North Korea Daylight Time"),
    (35890, "(UTC+09:00) Pyongyang"),
    (36016, "Tasmania Standard Time"),
    (36017, "Tasmania Daylight Time"),
    (36018, "(UTC+10:00) Hobart"),
    (36656, "Central America Standard Time"),
    (36657, "Central America Daylight Time"),
    (36658, "(UTC-06:00) Central America"),
    (37328, "UTC-02"),
    (37329, "UTC-02"),
    (37330, "(UTC-02:00) Coordinated Universal Time-02"),
    (37472, "US Mountain Standard Time"),
    (37473, "US Mountain Daylight Time"),
    (37474, "(UTC-07:00) Arizona"),
    (38896, "South Africa Standard Time"),
    (38897, "South Africa Daylight Time"),
    (38898, "(UTC+02:00) Harare, Pretoria"),
    (38928, "Cen. Australia Standard Time"),
    (38929, "Cen. Australia Daylight Time"),
    (38930, "(UTC+09:30) Adelaide"),
    (39152, "UTC-09"),
    (39153, "UTC-09"),
    (39154, "(UTC-09:00) Coordinated Universal Time-09"),
    (39408, "Sri Lanka Standard Time"),
    (39409, "Sri Lanka Daylight Time"),
    (39410, "(UTC+05:30) Sri Jayawardenepura"),
    (39616, "Afghanistan Standard Time"),
    (39617, "Afghanistan Daylight Time"),
    (39618, "(UTC+04:30) Kabul"),
    (40576, "Yakutsk Standard Time"),
    (40577, "Yakutsk Daylight Time"),
    (40578, "(UTC+09:00) Yakutsk"),
    (40656, "SA Eastern Standard Time"),
    (40657, "SA Eastern Daylight Time"),
    (40658, "(UTC-03:00) Cayenne, Fortaleza"),
    (41968, "Arab Standard Time"),
    (41969, "Arab Daylight Time"),
    (41970, "(UTC+03:00) Kuwait, Riyadh"),
    (42704, "Arabian Standard Time"),
    (42705, "Arabian Daylight Time"),
    (42706, "(UTC+04:00) Abu Dhabi, Muscat"),
    (43072, "Tocantins Standard Time"),
    (43073, "Tocantins Daylight Time"),
    (43074, "(UTC-03:00) Araguaina"),
    (44560, "Russian Standard Time"),
    (44561, "Russian Daylight Time"),
    (44562, "(UTC+03:00) Moscow, St. Petersburg"),
    (44672, "Aus Central W. Standard Time"),
    (44673, "Aus Central W. Daylight Time"),
    (44674, "(UTC+08:45) Eucla"),
    (45104, "Romance Standard Time"),
    (45105, "Romance Daylight Time"),
    (45106, "(UTC+01:00) Brussels, Copenhagen, Madrid, Paris"),
    (45952, "Ekaterinburg Standard Time"),
    (45953, "Ekaterinburg Daylight Time"),
    (45954, "(UTC+05:00) Ekaterinburg"),
    (46000, "Russia Time Zone 11"),
    (46001, "Russia Time Zone 11"),
    (46002, "(UTC+12:00) Anadyr, Petropavlovsk-Kamchatsky"),
    (46160, "West Bank Standard Time"),
    (46161, "West Bank Daylight Time"),
    (46162, "(UTC+02:00) Gaza, Hebron"),
    (46576, "Syria Standard Time"),
    (46577, "Syria Daylight Time"),
    (46578, "(UTC+02:00) Damascus"),
    (47024, "AUS Central Standard Time"),
    (47025, "AUS Central Daylight Time"),
    (47026, "(UTC+09:30) Darwin"),
    (47168, "Greenwich Standard Time"),
    (47169, "Greenwich Daylight Time"),
    (47170, "(UTC+00:00) Monrovia, Reykjavik"),
    (47200, "Ulaanbaatar Standard Time"),
    (47201, "Ulaanbaatar Daylight Time"),
    (47202, "(UTC+08:00) Ulaanbaatar"),
    (47440, "Norfolk Standard Time"),
    (47441, "Norfolk Daylight Time"),
    (47442, "(UTC+11:00) Norfolk Island"),
    (47968, "Israel Standard Time"),
    (47969, "Israel Daylight Time"),
    (47970, "(UTC+02:00) Jerusalem"),
    (48720, "Bangladesh Standard Time"),
    (48721, "Bangladesh Daylight Time"),
    (48722, "(UTC+06:00) Dhaka"),
    (49424, "SA Pacific Standard Time"),
    (49425, "SA Pacific Daylight Time"),
    (49426, "(UTC-05:00) Bogota, Lima, Quito, Rio Branco"),
    (49664, "West Asia Standard Time"),
    (49665, "West Asia Daylight Time"),
    (49666, "(UTC+05:00) Ashgabat, Tashkent"),
    (50000, "Alberta Standard Time"),
    (50001, "Alberta Daylight Time"),
    (50002, "(UTC-07:00) Alberta"),
    (50192, "Alaskan Standard Time"),
    (50193, "Alaskan Daylight Time"),
    (50194, "(UTC-09:00) Alaska"),
    (50224, "Paraguay Standard Time"),
    (50225, "Paraguay Daylight Time"),
    (50226, "(UTC-04:00) Asuncion"),
    (50384, "Dateline Standard Time"),
    (50385, "Dateline Daylight Time"),
    (50386, "(UTC-12:00) International Date Line West"),
    (50768, "Libya Standard Time"),
    (50769, "Libya Daylight Time"),
    (50770, "(UTC+02:00) Tripoli"),
    (50896, "Bahia Standard Time"),
    (50897, "Bahia Daylight Time"),
    (50898, "(UTC-03:00) Salvador"),
    (51472, "Venezuela Standard Time"),
    (51473, "Venezuela Daylight Time"),
    (51474, "(UTC-04:00) Caracas"),
    (51968, "Bougainville Standard Time"),
    (51969, "Bougainville Daylight Time"),
    (51970, "(UTC+11:00) Bougainville Island"),
    (53376, "Hawaiian Standard Time"),
    (53377, "Hawaiian Daylight Time"),
    (53378, "(UTC-10:00) Hawaii"),
    (53728, "SE Asia Standard Time"),
    (53729, "SE Asia Daylight Time"),
    (53730, "(UTC+07:00) Bangkok, Hanoi, Jakarta"),
    (53760, "Qyzylorda Standard Time"),
    (53761, "Qyzylorda Daylight Time"),
    (53762, "(UTC+05:00) Qyzylorda"),
    (53952, "W. Mongolia Standard Time"),
    (53953, "W. Mongolia Daylight Time"),
    (53954, "(UTC+07:00) Hovd"),
    (54896, "New Zealand Standard Time"),
    (54897, "New Zealand Daylight Time"),
    (54898, "(UTC+12:00) Auckland, Wellington"),
    (55200, "Aleutian Standard Time"),
    (55201, "Aleutian Daylight Time"),
    (55202, "(UTC-10:00) Aleutian Islands"),
    (55952, "Omsk Standard Time"),
    (55953, "Omsk Daylight Time"),
    (55954, "(UTC+06:00) Omsk"),
    (56336, "Central Brazilian Standard Time"),
    (56337, "Central Brazilian Daylight Time"),
    (56338, "(UTC-04:00) Cuiaba"),
    (56576, "Belarus Standard Time"),
    (56577, "Belarus Daylight Time"),
    (56578, "(UTC+03:00) Minsk"),
    (57120, "SA Western Standard Time"),
    (57121, "SA Western Daylight Time"),
    (57122, "(UTC-04:00) Georgetown, La Paz, Manaus, San Juan"),
    (58096, "Greenland Standard Time"),
    (58097, "Greenland Daylight Time"),
    (58098, "(UTC-03:00) Greenland"),
    (58592, "Easter Island Standard Time"),
    (58593, "Easter Island Daylight Time"),
    (58594, "(UTC-06:00) Easter Island"),
    (59264, "Russia Time Zone 10"),
    (59265, "Russia Time Zone 10"),
    (59266, "(UTC+11:00) Chokurdakh"),
    (59424, "Egypt Standard Time"),
    (59425, "Egypt Daylight Time"),
    (59426, "(UTC+02:00) Cairo"),
    (59536, "Eastern Standard Time (Mexico)"),
    (59537, "Eastern Daylight Time (Mexico)"),
    (59538, "(UTC-05:00) Chetumal"),
    (60896, "Mauritius Standard Time"),
    (60897, "Mauritius Daylight Time"),
    (60898, "(UTC+04:00) Port Louis"),
    (61376, "Vladivostok Standard Time"),
    (61377, "Vladivostok Daylight Time"),
    (61378, "(UTC+10:00) Vladivostok"),
    (61840, "Singapore Standard Time"),
    (61841, "Singapore Daylight Time"),
    (61842, "(UTC+08:00) Kuala Lumpur, Singapore"),
    (62048, "Korea Standard Time"),
    (62049, "Korea Daylight Time"),
    (62050, "(UTC+09:00) Seoul"),
    (62304, "Chatham Islands Standard Time"),
    (62305, "Chatham Islands Daylight Time"),
    (62306, "(UTC+12:45) Chatham Islands"),
    (62720, "E. Africa Standard Time"),
    (62721, "E. Africa Daylight Time"),
    (62722, "(UTC+03:00) Nairobi"),
    (63264, "FLE Standard Time"),
    (63265, "FLE Daylight Time"),
    (63266, "(UTC+02:00) Helsinki, Kyiv, Riga, Sofia, Tallinn, Vilnius"),
    (64096, "E. South America Standard Time"),
    (64097, "E. South America Daylight Time"),
    (64098, "(UTC-03:00) Brasilia"),
    (64416, "Central Pacific Standard Time"),
    (64417, "Central Pacific Daylight Time"),
    (64418, "(UTC+11:00) Solomon Is., New Caledonia"),
    (64976, "W. Central Africa Standard Time"),
    (64977, "W. Central Africa Daylight Time"),
    (64978, "(UTC+01:00) West Central Africa"),
    (65008, "Pacific SA Standard Time"),
    (65009, "Pacific SA Daylight Time"),
    (65010, "(UTC-04:00) Santiago"),
    (65264, "E. Australia Standard Time"),
    (65265, "E. Australia Daylight Time"),
    (65266, "(UTC+10:00) Brisbane"),
    (65376, "W. Australia Standard Time"),
    (65377, "W. Australia Daylight Time"),
    (65378, "(UTC+08:00) Perth"),
];

/// Look up a `tzres.dll` string resource by its 16-bit resource ID.
pub fn load_resource_string(id: u16) -> Option<&'static str> {
    STRING_TABLE
        .binary_search_by_key(&id, |&(k, _)| k)
        .ok()
        .map(|idx| STRING_TABLE[idx].1)
}

/// Resolve a Windows MUI indirect resource string such as `@tzres.dll,-11232` or
/// `@%SystemRoot%\System32\tzres.dll,-11232` to its localized string value.
pub fn resolve_mui_string(spec: &str) -> Option<&'static str> {
    let trimmed = spec.trim();
    let rest = trimmed.strip_prefix('@')?;
    let (module_part, id_part) = rest.rsplit_once(',')?;
    let module_lower = module_part.trim().to_ascii_lowercase();
    if !module_lower.ends_with("tzres.dll") && !module_lower.ends_with("tzres.dll.mui") {
        return None;
    }
    let id_str = id_part.trim();
    let raw_id: i32 = id_str.parse().ok()?;
    let abs_id = raw_id.unsigned_abs();
    let id = u16::try_from(abs_id).ok()?;
    load_resource_string(id)
}

/// Look up `(base_id, standard_name, daylight_name, display_name)` by exact
/// case-insensitive Windows Standard Time name (e.g. `"Pacific Standard Time"`).
pub fn lookup_timezone_by_standard_name(
    standard_name: &str,
) -> Option<(u16, &'static str, &'static str, &'static str)> {
    for &(id, text) in STRING_TABLE {
        if id % 16 == 0 && text.eq_ignore_ascii_case(standard_name) {
            let dlt = load_resource_string(id.wrapping_add(1))?;
            let display = load_resource_string(id.wrapping_add(2))?;
            return Some((id, text, dlt, display));
        }
    }
    None
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DLLVERSIONINFO {
    cb_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
}

const _: () = assert!(std::mem::size_of::<DLLVERSIONINFO>() == 20);

// ---------------------------------------------------------------------------
// Win64 DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut u8) -> HRESULT {
    if pdvi.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(pdvi as *const u32);
    if cb < std::mem::size_of::<DLLVERSIONINFO>() as u32 {
        return E_INVALIDARG;
    }
    let info = DLLVERSIONINFO {
        cb_size: cb,
        dw_major_version: 10,
        dw_minor_version: 0,
        dw_build_number: 19041,
        dw_platform_id: 2,
    };
    std::ptr::write_unaligned(pdvi as *mut DLLVERSIONINFO, info);
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;

    #[test]
    fn exports_present_in_tzres_table() {
        for sym in ["DllCanUnloadNow", "DllGetClassObject", "DllGetVersion"] {
            assert!(crate::lookup("tzres.dll", sym).is_some(), "missing tzres.dll!{sym}");
        }
    }

    #[test]
    fn tzres_string_table_sorted_and_complete() {
        assert_eq!(STRING_TABLE.len(), 426);
        for pair in STRING_TABLE.windows(2) {
            assert!(pair[0].0 < pair[1].0, "STRING_TABLE must be strictly sorted by resource ID");
        }
        assert_eq!(load_resource_string(11232), Some("Pacific Standard Time"));
        assert_eq!(load_resource_string(11233), Some("Pacific Daylight Time"));
        assert_eq!(load_resource_string(11234), Some("(UTC-08:00) Pacific Time (US & Canada)"));
        assert_eq!(load_resource_string(22000), Some("Coordinated Universal Time"));
        assert_eq!(load_resource_string(30800), Some("Eastern Standard Time"));
        assert_eq!(load_resource_string(16240), Some("Tokyo Standard Time"));
        assert_eq!(load_resource_string(65535), None);
    }

    #[test]
    fn tzres_mui_resolution_and_timezone_lookup() {
        assert_eq!(resolve_mui_string("@tzres.dll,-11232"), Some("Pacific Standard Time"));
        assert_eq!(
            resolve_mui_string("@%SystemRoot%\\System32\\tzres.dll,-30802"),
            Some("(UTC-05:00) Eastern Time (US & Canada)")
        );
        assert_eq!(resolve_mui_string("@other.dll,-11232"), None);
        assert_eq!(resolve_mui_string("not_mui"), None);

        let (id, std_n, dlt_n, disp) =
            lookup_timezone_by_standard_name("pacific standard time").expect("Pacific TZ");
        assert_eq!(id, 11232);
        assert_eq!(std_n, "Pacific Standard Time");
        assert_eq!(dlt_n, "Pacific Daylight Time");
        assert_eq!(disp, "(UTC-08:00) Pacific Time (US & Canada)");
        assert!(lookup_timezone_by_standard_name("Nonexistent Standard Time").is_none());
    }

    #[test]
    fn tzres_dll_entry_points_and_unaligned_version() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, std::ptr::null_mut()),
                E_POINTER
            );
            let mut out = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(std::ptr::null(), &IID_IClassFactory, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            let mut out2 = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out2),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out2.is_null());

            assert_eq!(DllGetVersion(std::ptr::null_mut()), E_INVALIDARG);
            // Test unaligned buffer for DLLVERSIONINFO.
            let mut raw = [0u8; 25];
            raw[1..5].copy_from_slice(&16u32.to_le_bytes());
            assert_eq!(DllGetVersion(raw.as_mut_ptr().add(1)), E_INVALIDARG);
            raw[1..5].copy_from_slice(&20u32.to_le_bytes());
            assert_eq!(DllGetVersion(raw.as_mut_ptr().add(1)), S_OK);
            let dvi = std::ptr::read_unaligned(raw.as_ptr().add(1) as *const DLLVERSIONINFO);
            assert_eq!(dvi.dw_major_version, 10);
            assert_eq!(dvi.dw_platform_id, 2);
        }
    }
}
