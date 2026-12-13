// SPDX-License-Identifier: LGPL-2.1-or-later
// Locale metadata adapted from Wine 12.0-rc2 dlls/kernelbase/kernelbase.rgs,
// dlls/kernelbase/kernelbase.rc and tools/make_unicode (nls/locale.nls).
// Copyright 2000, 2020 Alexandre Julliard. See LICENSE-LGPL-2.1.

// The LCID index maps neutral entries via SSORTLOCALE to ILANGUAGE.
// Keep sort IDs and unknown LCIDs intact, including the invariant locale.
pub(super) fn specific_lcid(id: u32) -> u32 {
    match id {
        0x0001..=0x0003
        | 0x0005..=0x0009
        | 0x000b..=0x003b
        | 0x003e..=0x0044
        | 0x0046..=0x0058
        | 0x005b..=0x005c
        | 0x005e
        | 0x0061..=0x0066
        | 0x0068
        | 0x006a..=0x0072
        | 0x0074..=0x0078
        | 0x007a
        | 0x007c
        | 0x007e
        | 0x0080..=0x0083
        | 0x0085..=0x0088
        | 0x008c
        | 0x0091..=0x0092 => id + 0x0400,
        0x0004 | 0x7804 => 0x0804,
        0x000a => 0x0c0a,
        0x003c => 0x083c,
        0x003d | 0x005a | 0x0060 | 0x0079 | 0x0084 | 0x0460 => 0x1000,
        0x0045 => 0x0845,
        0x0059 | 0x7c59 => 0x0859,
        0x005d | 0x7c5d => 0x085d,
        0x005f | 0x7c5f => 0x085f,
        0x0067 | 0x7c67 => 0x0867,
        0x0073 => 0x0873,
        0x641a => 0x201a,
        0x681a | 0x781a => 0x141a,
        0x6c1a => 0x281a,
        0x701a | 0x7c1a => 0x241a,
        0x703b => 0x243b,
        0x742c => 0x082c,
        0x743b => 0x203b,
        0x7814 => 0x0814,
        0x782c => 0x042c,
        0x783b => 0x1c3b,
        0x7843 => 0x0843,
        0x7850 => 0x0450,
        0x785d => 0x045d,
        0x7c04 => 0x0c04,
        0x7c14 => 0x0414,
        0x7c28 => 0x0428,
        0x7c2e => 0x082e,
        0x7c3b => 0x143b,
        0x7c43 => 0x0443,
        0x7c46 => 0x0846,
        0x7c50 => 0x0850,
        0x7c5c => 0x045c,
        0x7c68 => 0x0468,
        0x7c86 => 0x0486,
        0x7c92 => 0x0492,
        _ => id,
    }
}

// Registry Locale and Alternate Sorts entries, grouped by one-based LGRPID.
// The duplicate Spanish traditional-sort entry is listed once.
pub(super) const LANGUAGE_GROUPS: &[(&str, &[u32])] = &[
    (
        "Western Europe and United States",
        &[
            0x0403, 0x0406, 0x0407, 0x0409, 0x040a, 0x040b, 0x040c, 0x040f, 0x0410, 0x0413, 0x0414, 0x0416, 0x0417, 0x041d,
            0x0421, 0x042d, 0x042e, 0x0430, 0x0431, 0x0432, 0x0433, 0x0434, 0x0435, 0x0436, 0x0438, 0x043a, 0x043b, 0x043d,
            0x043e, 0x0441, 0x0452, 0x0455, 0x0456, 0x0458, 0x045c, 0x045d, 0x045e, 0x0462, 0x0464, 0x0466, 0x0467, 0x0468,
            0x046a, 0x046b, 0x046c, 0x046e, 0x046f, 0x0470, 0x0471, 0x0472, 0x0473, 0x0474, 0x0475, 0x0476, 0x0477, 0x0479,
            0x047a, 0x047c, 0x047e, 0x0481, 0x0482, 0x0483, 0x0484, 0x0486, 0x0487, 0x0488, 0x0491, 0x0803, 0x0807, 0x0809,
            0x080a, 0x080c, 0x0810, 0x0813, 0x0814, 0x0816, 0x0818, 0x0819, 0x081d, 0x0820, 0x082e, 0x0832, 0x083b, 0x083c,
            0x083e, 0x085d, 0x085f, 0x0861, 0x0867, 0x086b, 0x0873, 0x0c07, 0x0c09, 0x0c0a, 0x0c0c, 0x0c3b, 0x0c51, 0x0c6b,
            0x1007, 0x1009, 0x100a, 0x100c, 0x103b, 0x1407, 0x1409, 0x140a, 0x140c, 0x143b, 0x1809, 0x180a, 0x180c, 0x183b,
            0x1c09, 0x1c0a, 0x1c0c, 0x1c3b, 0x2009, 0x200a, 0x200c, 0x203b, 0x2409, 0x240a, 0x240c, 0x243b, 0x2809, 0x280a,
            0x280c, 0x2c09, 0x2c0a, 0x2c0c, 0x3009, 0x300a, 0x300c, 0x3409, 0x340a, 0x340c, 0x3809, 0x380a, 0x380c, 0x3c09,
            0x3c0a, 0x3c0c, 0x4009, 0x400a, 0x4409, 0x440a, 0x4809, 0x480a, 0x4c09, 0x4c0a, 0x500a, 0x540a, 0x580a, 0x5c0a,
            0x1007f, 0x10407,
        ],
    ),
    (
        "Central Europe",
        &[
            0x0405, 0x040e, 0x0415, 0x0418, 0x041a, 0x041b, 0x041c, 0x0424, 0x042c, 0x0442, 0x0443, 0x101a, 0x141a, 0x181a,
            0x241a, 0x2c1a, 0x1040e,
        ],
    ),
    ("Baltic", &[0x0425, 0x0426, 0x0427]),
    ("Greek", &[0x0408]),
    (
        "Cyrillic",
        &[
            0x0402, 0x0419, 0x0422, 0x0423, 0x0428, 0x042f, 0x043f, 0x0440, 0x0444, 0x0450, 0x046d, 0x0485, 0x082c, 0x0843,
            0x1c1a, 0x201a, 0x281a, 0x301a,
        ],
    ),
    ("Turkic", &[0x041f]),
    ("Japanese", &[0x0411, 0x40411]),
    ("Korean", &[0x0412]),
    (
        "Traditional Chinese",
        &[0x0404, 0x0478, 0x0c04, 0x1404, 0x21404, 0x30404, 0x40404, 0x40c04, 0x41404],
    ),
    ("Simplified Chinese", &[0x0804, 0x1004, 0x20804, 0x21004, 0x50804, 0x51004]),
    ("Thai", &[0x041e]),
    ("Hebrew", &[0x040d]),
    (
        "Arabic",
        &[
            0x0401, 0x0420, 0x0429, 0x045a, 0x0463, 0x0465, 0x0480, 0x048c, 0x0492, 0x0801, 0x0846, 0x0859, 0x0c01, 0x1001,
            0x1401, 0x1801, 0x1c01, 0x2001, 0x2401, 0x2801, 0x2c01, 0x3001, 0x3401, 0x3801, 0x3c01, 0x4001,
        ],
    ),
    ("Vietnamese", &[0x042a]),
    (
        "Indic",
        &[
            0x0439, 0x0445, 0x0446, 0x0447, 0x0448, 0x0449, 0x044a, 0x044b, 0x044c, 0x044d, 0x044e, 0x044f, 0x0451, 0x0453,
            0x0454, 0x0457, 0x0459, 0x045b, 0x0461, 0x0845, 0x0849, 0x0850, 0x0860, 0x0c50,
        ],
    ),
    ("Georgian", &[0x0437, 0x10437]),
    ("Armenian", &[0x042b]),
];

// Ordinary LCIDs whose Windows name or ID differs from the system ICU
// alias. The third column is the corresponding ICU data locale. Keep
// Windows-visible names separate from the backend used for formatting.
pub(super) const WINDOWS_NAMES: &[(u32, &str, &str)] = &[
    (0x4c09, "en-AE", "en_AE"),
    (0x0467, "ff-Latn-NG", "ff_Latn_NG"),
    (0x0471, "kr-Latn-NG", "kr_Latn_NG"),
    (0x0460, "ks-Arab", "ks_Arab"),
    (0x0092, "ku", "ckb"),
    (0x7c92, "ku-Arab", "ckb_Arab"),
    (0x0492, "ku-Arab-IQ", "ckb_Arab_IQ"),
    (0x0476, "la-VA", "la_VA"),
    (0x7c46, "pa-Arab", "pa_Arab"),
    (0x008c, "prs", "fa_AF"),
    (0x048c, "prs-AF", "fa_AF"),
    (0x0086, "quc", "quc"),
    (0x7c86, "quc-Latn", "quc_Latn"),
    (0x0486, "quc-Latn-GT", "quc_Latn_GT"),
    (0x006b, "quz", "qu"),
    (0x046b, "quz-BO", "qu_BO"),
    (0x086b, "quz-EC", "qu_EC"),
    (0x0c6b, "quz-PE", "qu_PE"),
    (0x0804, "zh-CN", "zh_Hans_CN"),
    (0x0c04, "zh-HK", "zh_Hant_HK"),
    (0x1404, "zh-MO", "zh_Hant_MO"),
    (0x1004, "zh-SG", "zh_Hans_SG"),
    (0x0404, "zh-TW", "zh_Hant_TW"),
];

// These neutral locales have a specific Windows default with the shared
// LOCALE_CUSTOM_UNSPECIFIED ID. It cannot be converted back by ID alone.
pub(super) fn specific_name(id: u32) -> Option<&'static str> {
    Some(match id {
        0x003d => "yi-UA",
        0x005a => "syr-IQ",
        0x0060 | 0x0460 => "ks-Arab-IN",
        0x0079 => "pap-CW",
        0x0084 => "gsw-CH",
        _ => return None,
    })
}

pub(super) fn same_name(first: &str, second: &str) -> bool {
    first.len() == second.len()
        && first
            .bytes()
            .zip(second.bytes())
            .all(|(a, b)| a.eq_ignore_ascii_case(&b) || matches!((a, b), (b'-', b'_') | (b'_', b'-')))
}

// Windows sort names with matching ICU collation keywords. The aliases
// in the locale.nls name index identify "unihan" and "stroke" explicitly.
// Check ICU's actual data locale before advertising these entries.
pub(super) const ALTERNATE_SORTS: &[(u32, &str, &str)] = &[
    (0x10407, "de-DE_phoneb", "de_DE@collation=phonebook"),
    (0x040a, "es-ES_tradnl", "es_ES@collation=traditional"),
    (0x20804, "zh-CN_stroke", "zh_Hans_CN@collation=stroke"),
    (0x40411, "ja-JP_radstr", "ja_JP@collation=unihan"),
    (0x40c04, "zh-HK_radstr", "zh_Hant_HK@collation=unihan"),
    (0x41404, "zh-MO_radstr", "zh_Hant_MO@collation=unihan"),
    (0x40404, "zh-TW_radstr", "zh_Hant_TW@collation=unihan"),
    (0x21004, "zh-SG_stroke", "zh_Hans_SG@collation=stroke"),
    (0x21404, "zh-MO_stroke", "zh_Hant_MO@collation=stroke"),
    // SORT_CHINESE_BOPOMOFO (3) is the Zhuyin order. The Windows
    // "phonetic" keyword alone falls back to stroke order in ICU.
    (0x30404, "zh-TW_pronun", "zh_Hant_TW@collation=zhuyin"),
];

// HKLM\\System\\CurrentControlSet\\Control\\Nls\\Sorting\\Ids in kernelbase.rgs.
// Try the complete locale (including a sort suffix), then its language
// parents, then the default Windows sort. Each value is GUID.Data1.
pub(super) fn sort_id(tag: &str) -> u32 {
    let lower = tag.to_ascii_lowercase();
    let mut name = lower.as_str();
    loop {
        match name {
            "haw" => return 0x02,
            "fr" | "oc" | "wo" => return 0x03,
            "hu" => return 0x04,
            "lv" => return 0x05,
            "lv-lv_tradnl" => return 0x06,
            "pa-arab" | "sd" => return 0x07,
            "tk" => return 0x08,
            "sah" => return 0x09,
            "mk" => return 0x0a,
            "kk" => return 0x0b,
            "km" => return 0x0c,
            "tzm" => return 0x0d,
            "co" => return 0x0e,
            "br" => return 0x0f,
            "moh" => return 0x10,
            "rm" => return 0x11,
            "arn" => return 0x12,
            "hsb" => return 0x13,
            "mi" => return 0x14,
            "ur" => return 0x15,
            "fa-af" | "prs" | "ps" => return 0x16,
            "ug" => return 0x17,
            "sq" => return 0x18,
            "bs" | "hr" | "sr" => return 0x19,
            "fi" | "sv" => return 0x1a,
            "se-fi" | "se-se" | "sma" | "smj" | "smn" | "sms" => return 0x1b,
            "cs" => return 0x1c,
            "pl" => return 0x1d,
            "sl" => return 0x1e,
            "da" | "kl" => return 0x1f,
            "nb" | "nn" | "no" => return 0x20,
            "se" | "sma-no" | "smj-no" => return 0x21,
            "tr" => return 0x22,
            "az" => return 0x23,
            "ro" => return 0x24,
            "is" => return 0x25,
            "hu-hu_technl" => return 0x26,
            "et" => return 0x27,
            "lt" => return 0x28,
            "sk" => return 0x29,
            "es-es_tradnl" => return 0x2a,
            "es" | "quc" | "qut" => return 0x2b,
            "cy" => return 0x2c,
            "mt" => return 0x2d,
            "lo" => return 0x2e,
            "th" => return 0x2f,
            "vi" => return 0x30,
            "as" => return 0x31,
            "bn" | "gu" | "hi" | "kn" | "kok" | "ml" | "mr" | "or" | "pa" | "sa" | "si" | "ta" | "te" => return 0x32,
            "ne" => return 0x33,
            "bo" => return 0x34,
            "x-iv_mathan" => return 0x35,
            "ja-jp_radstr" => return 0x36,
            "zh-hk" | "zh-hant" | "zh-mo" | "zh-tw" => return 0x37,
            "zh-tw_pronun" => return 0x38,
            "zh-cn_stroke" | "zh-sg_stroke" => return 0x39,
            "zh" => return 0x3a,
            "zh-hk_radstr" | "zh-mo_radstr" | "zh-tw_radstr" => return 0x3b,
            "ti" => return 0x3c,
            "ba" => return 0x3d,
            "fy" => return 0x3e,
            "de-de_phoneb" => return 0x3f,
            "uk" => return 0x40,
            "fa" => return 0x41,
            "tt" => return 0x43,
            "syr" => return 0x44,
            "dv" => return 0x45,
            "ja" => return 0x46,
            "ko" => return 0x47,
            "ka-ge_modern" => return 0x48,
            "bg" | "ky" | "mn" | "ru" | "tg" | "uz-cyrl" => return 0x4a,
            "zh-cn_phoneb" | "zh-sg_phoneb" => return 0x4b,
            _ if name.contains('_') => name = name.split('_').next().unwrap_or_default(),
            _ => match name.rsplit_once('-') {
                Some((parent, _)) => name = parent,
                None => return 1,
            },
        }
    }
}

// NLS_LOCALE_DATA, offsets 0x6e..0x74. These are locale metadata, so
// reporting an EBCDIC page number does not install that converter. Wine
// exposes the selectors ACP, OEMCP and MACCP for Unicode-only fields.
// The array order is ANSI, OEM, Macintosh, EBCDIC.
pub(super) fn code_pages(tag: &str) -> [u32; 4] {
    const UNICODE: [u32; 4] = [0, 1, 2, 500];
    const WESTERN: [u32; 4] = [1252, 850, 10000, 500];
    const US: [u32; 4] = [1252, 437, 10000, 37];
    const ARABIC: [u32; 4] = [1256, 720, 10004, 20420];
    const CYRILLIC: [u32; 4] = [1251, 866, 10007, 20880];
    const FRENCH: [u32; 4] = [1252, 850, 10000, 20297];
    let tag = tag.split('_').next().unwrap_or_default().to_ascii_lowercase();
    let normalized;
    let name = if let Some(canonical) = alias(&tag) {
        normalized = canonical.to_ascii_lowercase();
        normalized.as_str()
    } else {
        tag.as_str()
    };
    match name {
        "" | "en" | "en-us" | "en-in" | "en-my" | "en-sg" => return US,
        "en-ca" => return [1252, 850, 10000, 37],
        "en-gb" => return [1252, 850, 10000, 20285],
        "en-ph" | "en-za" | "en-zw" | "ha-latn-gh" | "ha-latn-ne" | "yo-bj" => return [1252, 437, 10000, 500],
        "zh-hant" | "zh-hant-my" | "zh-hk" | "zh-mo" | "zh-tw" => return [950, 950, 10002, 500],
        "pa-arab" | "pa-arab-pk" => return ARABIC,
        "ur-in" => return [1256, 720, 2, 500],
        "az-cyrl" | "az-cyrl-az" | "ru" | "ru-ru" | "uz-cyrl" | "uz-cyrl-uz" => return CYRILLIC,
        "bs-cyrl" | "bs-cyrl-ba" => return [1251, 855, 10082, 870],
        "hr-ba" | "sr-latn-ba" => return [1250, 852, 10082, 870],
        "sr-cyrl" | "sr-cyrl-ba" | "sr-cyrl-me" | "sr-cyrl-rs" | "sr-cyrl-xk" => return [1251, 855, 10007, 21025],
        "ro-md" => return [1250, 852, 2, 500],
        "se-fi" | "se-se" => return [1252, 850, 10000, 20278],
        "sma-no" | "smj-no" => return [1252, 850, 10000, 20277],
        "ca-ad" | "ca-fr" | "ca-it" | "da-gl" => return [1252, 850, 2, 500],
        "ff" | "ff-latn" | "ff-latn-cm" | "ff-latn-gn" | "ff-latn-mr" | "ff-latn-ng" | "ff-latn-sn" => return FRENCH,
        "it-ch" => return WESTERN,
        "de-it" | "en-150" | "en-ae" | "en-at" | "en-bi" | "en-ch" | "en-cy" | "en-de" | "en-dk" | "en-fi" | "en-il"
        | "en-jp" | "en-nl" | "en-se" | "en-si" | "es-br" | "es-bz" | "ff-adlm" | "ff-latn-bf" | "ff-latn-gh"
        | "ff-latn-gm" | "ff-latn-gw" | "ff-latn-lr" | "ff-latn-ne" | "ff-latn-sl" | "fo-dk" | "ga-gb" | "it-va"
        | "iu-cans" | "iu-cans-ca" | "ko-kp" | "ku-arab-ir" | "mn-mong" | "mn-mong-cn" | "mn-mong-mn" | "pt-ch"
        | "pt-gq" | "pt-lu" | "sd-deva" | "sd-deva-in" | "tzm-latn-ma" | "uz-arab" | "uz-arab-af" => return UNICODE,
        _ => {}
    }
    match name.split('-').next().unwrap_or_default() {
        "af" | "bin" | "ca" | "en" | "fy" | "ga" | "gl" | "id" | "jv" | "kr" | "ms" | "nl" | "nso" | "pap" | "pt" | "tn"
        | "wa" | "xh" | "zu" => WESTERN,
        "ha" | "haw" | "ig" | "iu" | "la" | "rw" | "yo" => US,
        "br" | "co" | "fr" | "gsw" | "lb" | "oc" | "tzm" | "wo" => FRENCH,
        "ar" | "fa" | "ku" | "prs" | "sd" | "ug" | "ur" => ARABIC,
        "ba" | "ky" | "mn" | "sah" | "tg" | "tt" => CYRILLIC,
        "da" | "kl" | "nb" | "nn" | "no" | "se" => [1252, 850, 10000, 20277],
        "fi" | "sma" | "smj" | "smn" | "sms" | "sv" => [1252, 850, 10000, 20278],
        "pl" | "ro" | "sk" | "sl" | "sq" | "tk" => [1250, 852, 10029, 20880],
        "arn" | "es" | "gn" | "quc" | "quz" => [1252, 850, 10000, 20284],
        "cs" | "hu" | "sr" => [1250, 852, 10029, 500],
        "et" | "lt" | "lv" => [1257, 775, 10029, 500],
        "az" | "tr" => [1254, 857, 10081, 20905],
        "be" | "mk" => [1251, 866, 10007, 500],
        "cy" | "gd" => [1252, 850, 10000, 20285],
        "de" | "rm" => [1252, 850, 10000, 20273],
        "dsb" | "hsb" => [1252, 850, 10000, 870],
        "fil" | "sw" => [1252, 437, 10000, 500],
        "bg" => [1251, 866, 10007, 21025],
        "bs" => [1250, 852, 10082, 870],
        "el" => [1253, 737, 10006, 20273],
        "eu" => [1252, 850, 2, 500],
        "ff" => [0, 1, 2, 20297],
        "fo" => [1252, 850, 10079, 20277],
        "he" | "iw" => [1255, 862, 10005, 500],
        "hr" => [1250, 852, 10082, 500],
        "is" => [1252, 850, 10079, 20871],
        "it" => [1252, 850, 10000, 20280],
        "ja" => [932, 932, 10001, 20290],
        "ko" => [949, 949, 10003, 20833],
        "moh" => [1252, 850, 10000, 37],
        "ru" => [1251, 866, 2, 500],
        "th" => [874, 874, 10021, 20838],
        "uk" => [1251, 866, 10017, 500],
        "uz" => [1254, 857, 10029, 500],
        "vi" => [1258, 1258, 10000, 500],
        "zh" => [936, 936, 10008, 500],
        _ => UNICODE,
    }
}

// Windows aliases in the nls/locale.nls name index have the top LCID
// bit set. Keep the canonical spelling for enumeration and include sort
// aliases only when their alternate collator is available here.
pub(super) fn alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "arn-latn" => "arn",
        "arn-latn-cl" => "arn-CL",
        "ba-cyrl" => "ba",
        "ba-cyrl-ru" => "ba-RU",
        "bgc-in" => "bgc-Deva-IN",
        "bho-in" => "bho-Deva-IN",
        "bm-ml" => "bm-Latn-ML",
        "bo-tibt" => "bo",
        "bo-tibt-cn" => "bo-CN",
        "bo-tibt-in" => "bo-IN",
        "br-latn" => "br",
        "br-latn-fr" => "br-FR",
        "ccp-bd" => "ccp-Cakm-BD",
        "ccp-in" => "ccp-Cakm-IN",
        "ceb-ph" => "ceb-Latn-PH",
        "chr-us" => "chr-Cher-US",
        "ckb" => "ku",
        "ckb-iq" => "ku-Arab-IQ",
        "ckb-ir" => "ku-Arab-IR",
        "co-latn" => "co",
        "co-latn-fr" => "co-FR",
        "cv-ru" => "cv-Cyrl-RU",
        "de-de-u-co-phonebk" => "de-DE_phoneb",
        "doi-in" => "doi-Deva-IN",
        "es-es-u-co-trad" => "es-ES_tradnl",
        "fa-af" => "prs-AF",
        "ff-cm" => "ff-Latn-CM",
        "ff-gn" => "ff-Latn-GN",
        "ff-mr" => "ff-Latn-MR",
        "ff-ng" => "ff-Latn-NG",
        "ff-sn" => "ff-Latn-SN",
        "fil-latn" => "fil",
        "fil-latn-ph" => "fil-PH",
        "fuv-ng" => "ff-Latn-NG",
        "gd-latn" => "gd",
        "ha-gh" => "ha-Latn-GH",
        "ha-ne" => "ha-Latn-NE",
        "ha-ng" => "ha-Latn-NG",
        "haw-latn" => "haw",
        "haw-latn-us" => "haw-US",
        "ig-latn" => "ig",
        "ig-latn-ng" => "ig-NG",
        "ja-jp-u-co-unihan" => "ja-JP_radstr",
        "ii-yiii" => "ii",
        "ii-yiii-cn" => "ii-CN",
        "jv-id" => "jv-Latn-ID",
        "kaa-uz" => "kaa-Cyrl-UZ",
        "kgp-br" => "kgp-Latn-BR",
        "kk-cyrl" => "kk",
        "kk-cyrl-kz" => "kk-KZ",
        "kok-deva-in" => "kok-IN",
        "kr-ng" => "kr-Latn-NG",
        "ks-in" => "ks-Arab-IN",
        "ky-cyrl" => "ky",
        "ky-cyrl-kg" => "ky-KG",
        "la-001" => "la-VA",
        "mi-latn" => "mi",
        "mi-latn-nz" => "mi-NZ",
        "mn-cyrl-mn" => "mn-MN",
        "mni-beng-in" => "mni-IN",
        "moh-latn" => "moh",
        "moh-latn-ca" => "moh-CA",
        "ms-latn" => "ms",
        "ms-latn-bn" => "ms-BN",
        "ms-latn-my" => "ms-MY",
        "ms-latn-sg" => "ms-SG",
        "nus-sd" => "nus-SS",
        "oc-latn" => "oc",
        "oc-latn-es" => "oc-ES",
        "oc-latn-fr" => "oc-FR",
        "pa-guru-in" => "pa-IN",
        "pcm-ng" => "pcm-Latn-NG",
        "prs-arab" => "prs",
        "prs-arab-af" => "prs-AF",
        "qu" => "quz",
        "qu-bo" => "quz-BO",
        "qu-ec" => "quz-EC",
        "qu-pe" => "quz-PE",
        "qut" => "quc",
        "qut-gt" => "quc-Latn-GT",
        "quz-latn" => "quz",
        "quz-latn-bo" => "quz-BO",
        "quz-latn-ec" => "quz-EC",
        "quz-latn-pe" => "quz-PE",
        "raj-in" => "raj-Deva-IN",
        "sa-deva" => "sa",
        "sa-deva-in" => "sa-IN",
        "sah-cyrl" => "sah",
        "sah-cyrl-ru" => "sah-RU",
        "sc-it" => "sc-Latn-IT",
        "sd-in" => "sd-Deva-IN",
        "sd-pk" => "sd-Arab-PK",
        "se-latn" => "se",
        "se-latn-fi" => "se-FI",
        "se-latn-no" => "se-NO",
        "se-latn-se" => "se-SE",
        "sma-latn" => "sma",
        "sma-latn-no" => "sma-NO",
        "sma-latn-se" => "sma-SE",
        "smj-latn" => "smj",
        "smj-latn-no" => "smj-NO",
        "smj-latn-se" => "smj-SE",
        "smn-latn" => "smn",
        "smn-latn-fi" => "smn-FI",
        "sms-latn" => "sms",
        "sms-latn-fi" => "sms-FI",
        "sn-zw" => "sn-Latn-ZW",
        "swc-cd" => "sw-CD",
        "syr-syrc" => "syr",
        "syr-syrc-iq" => "syr-IQ",
        "syr-syrc-sy" => "syr-SY",
        "tg-tj" => "tg-Cyrl-TJ",
        "tig-ethi-er" => "tig-ER",
        "tk-latn" => "tk",
        "tk-latn-tm" => "tk-TM",
        "tt-cyrl" => "tt",
        "tt-cyrl-ru" => "tt-RU",
        "tzm-dz" => "tzm-Latn-DZ",
        "tzm-ma" => "tzm-Latn-MA",
        "ug-arab" => "ug",
        "ug-arab-cn" => "ug-CN",
        "wo-latn" => "wo",
        "wo-latn-sn" => "wo-SN",
        "yo-latn" => "yo",
        "yo-latn-ng" => "yo-NG",
        "yrl-br" => "yrl-Latn-BR",
        "yrl-co" => "yrl-Latn-CO",
        "yrl-ve" => "yrl-Latn-VE",
        "zgh-ma" => "zgh-Tfng-MA",
        "zh-hans-cn" => "zh-CN",
        "zh-hans-cn-u-co-stroke" => "zh-CN_stroke",
        "zh-hans-sg" => "zh-SG",
        "zh-hans-sg-u-co-stroke" => "zh-SG_stroke",
        "zh-hant-hk" => "zh-HK",
        "zh-hant-hk-u-co-unihan" => "zh-HK_radstr",
        "zh-hant-mo" => "zh-MO",
        "zh-hant-mo-u-co-unihan" => "zh-MO_radstr",
        "zh-hant-mo-u-co-stroke" => "zh-MO_stroke",
        "zh-hant-tw" => "zh-TW",
        "zh-hant-tw-u-co-phonetic" => "zh-TW_pronun",
        "zh-hant-tw-u-co-unihan" => "zh-TW_radstr",
        _ => return None,
    })
}

// SSORTLOCALE for unnumbered neutral tags with multiple regional children
// or a default whose Windows name omits the script. Other unnumbered
// neutral locales use the sole available regional child.
pub(super) fn custom_specific_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "ccp" | "ccp-Cakm" => "ccp-Cakm-BD",
        "ee" => "ee-GH",
        "ff-Adlm" => "ff-Adlm-GN",
        "kok-Deva" => "kok-IN",
        "kpe" => "kpe-LR",
        "ku-Latn" => "ku-Latn-TR",
        "kxv" => "kxv-Latn-IN",
        "ln" => "ln-CD",
        "lrc" => "lrc-IR",
        "mas" => "mas-KE",
        "mni-Beng" => "mni-IN",
        "ms-Arab" => "ms-Arab-MY",
        "nds" => "nds-DE",
        "os" => "os-GE",
        "pa-Guru" => "pa-IN",
        "rhg" | "rhg-Rohg" => "rhg-Rohg-MM",
        "sat" => "sat-Olck-IN",
        "shi" => "shi-Tfng-MA",
        "shn" => "shn-MM",
        "ss" => "ss-ZA",
        "teo" => "teo-UG",
        "vai" => "vai-Vaii-LR",
        "yrl" | "yrl-Latn" => "yrl-Latn-BR",
        "yue" | "yue-Hant" => "yue-Hant-HK",
        _ => return None,
    })
}

pub(super) fn parent(tag: &str) -> &str {
    let tag = tag.split('_').next().unwrap_or_default();
    match tag {
        "dsb" => "hsb",
        "mn-MN" => "mn-Cyrl",
        "nb" | "nn" => "no",
        "pa-IN" => "pa-Guru",
        "sma" | "smj" | "smn" | "sms" => "se",
        "zh-CN" | "zh-SG" => "zh-Hans",
        "zh-HK" | "zh-MO" | "zh-TW" => "zh-Hant",
        _ => tag.rsplit_once('-').map_or("", |(parent, _)| parent),
    }
}

// In locale.nls the Windows three-letter abbreviations are regional
// (SABBREVLANGNAME at +0x80), unlike ISO 639-2. Unnumbered entries use
// ZZZ, and numbered neutral locales normally follow their sort locale.
// The sparse list below omits values equal to uppercase ISO 639-2.
pub(super) fn abbreviated_language(id: u32, iso3: &str) -> String {
    let id = id & 0xffff;
    let id = match id {
        0x000a | 0x0050 | 0x005a | 0x0079 | 0x7c1a | 0x7c04 => id,
        _ => specific_lcid(id),
    };
    match id {
        0x000a => "ESP", // es
        0x0402 => "BGR", // bg-BG
        0x0404 => "CHT", // zh-TW
        0x0405 => "CSY", // cs-CZ
        0x0409 => "ENU", // en-US
        0x040a => "ESP", // es-ES_tradnl
        0x0414 => "NOR", // nb-NO
        0x0415 => "PLK", // pl-PL
        0x0416 => "PTB", // pt-BR
        0x0417 => "RMC", // rm-CH
        0x0418 => "ROM", // ro-RO
        0x041b => "SKY", // sk-SK
        0x041d => "SVE", // sv-SE
        0x041f => "TRK", // tr-TR
        0x0425 => "ETI", // et-EE
        0x0426 => "LVI", // lv-LV
        0x0427 => "LTH", // lt-LT
        0x0428 => "TAJ", // tg-Cyrl-TJ
        0x0429 => "FAR", // fa-IR
        0x042a => "VIT", // vi-VN
        0x042d => "EUQ", // eu-ES
        0x042f => "MKI", // mk-MK
        0x0433 => "ZZZ", // ve-ZA
        0x0436 => "AFK", // af-ZA
        0x0438 => "FOS", // fo-FO
        0x043d => "ZZZ", // yi-001
        0x043e => "MSL", // ms-MY
        0x043f => "KKZ", // kk-KZ
        0x0440 => "KYR", // ky-KG
        0x0441 => "SWK", // sw-KE
        0x0444 => "TTT", // tt-RU
        0x0445 => "BNG", // bn-IN
        0x0449 => "TAI", // ta-IN
        0x044b => "KDI", // kn-IN
        0x044c => "MYM", // ml-IN
        0x0450 => "MNN", // mn-MN
        0x0451 => "BOB", // bo-CN
        0x0456 => "GLC", // gl-ES
        0x0457 => "KNK", // kok-IN
        0x0458 => "ZZZ", // mni-IN
        0x0459 => "ZZZ", // sd-Deva-IN
        0x045c => "CRE", // chr-Cher-US
        0x045d => "IUS", // iu-Cans-CA
        0x0462 => "FYN", // fy-NL
        0x0463 => "PAS", // ps-AF
        0x0464 => "FPO", // fil-PH
        0x0466 => "ZZZ", // bin-NG
        0x0467 => "ZZZ", // ff-Latn-NG
        0x046d => "BAS", // ba-RU
        0x046e => "LBX", // lb-LU
        0x0471 => "ZZZ", // kr-Latn-NG
        0x0473 => "TIE", // ti-ET
        0x0476 => "ZZZ", // la-VA
        0x047a => "MPD", // arn-CL
        0x047c => "MWK", // moh-CA
        0x0801 => "ARI", // ar-IQ
        0x0803 => "VAL", // ca-ES-valencia
        0x0804 => "CHS", // zh-CN
        0x0807 => "DES", // de-CH
        0x080a => "ESM", // es-MX
        0x080c => "FRB", // fr-BE
        0x0810 => "ITS", // it-CH
        0x0813 => "NLB", // nl-BE
        0x0814 => "NON", // nn-NO
        0x0816 => "PTG", // pt-PT
        0x0818 => "ROD", // ro-MD
        0x0819 => "RUM", // ru-MD
        0x081d => "SVF", // sv-FI
        0x0820 => "URI", // ur-IN
        0x082c => "AZC", // az-Cyrl-AZ
        0x0832 => "TSB", // tn-BW
        0x083b => "SMF", // se-SE
        0x083c => "IRE", // ga-IE
        0x083e => "MSB", // ms-BN
        0x0843 => "UZC", // uz-Cyrl-UZ
        0x0845 => "BNB", // bn-BD
        0x0846 => "PAP", // pa-Arab-PK
        0x0850 => "MNG", // mn-Mong-CN
        0x0859 => "SIP", // sd-Arab-PK
        0x085d => "IUK", // iu-Latn-CA
        0x085f => "TZA", // tzm-Latn-DZ
        0x0860 => "ZZZ", // ks-Deva-IN
        0x0861 => "NEI", // ne-IN
        0x0c01 => "ARE", // ar-EG
        0x0c04 => "ZHH", // zh-HK
        0x0c07 => "DEA", // de-AT
        0x0c09 => "ENA", // en-AU
        0x0c0a => "ESN", // es-ES
        0x0c0c => "FRC", // fr-CA
        0x0c3b => "SMG", // se-FI
        0x0c50 => "MNM", // mn-Mong-MN
        0x0c51 => "ZZZ", // dz-BT
        0x1000 => "ZZZ",
        0x1001 => "ARL", // ar-LY
        0x1004 => "ZHI", // zh-SG
        0x1007 => "DEL", // de-LU
        0x1009 => "ENC", // en-CA
        0x100a => "ESG", // es-GT
        0x100c => "FRS", // fr-CH
        0x101a => "HRB", // hr-BA
        0x1401 => "ARG", // ar-DZ
        0x1404 => "ZHM", // zh-MO
        0x1407 => "DEC", // de-LI
        0x1409 => "ENZ", // en-NZ
        0x140a => "ESC", // es-CR
        0x140c => "FRL", // fr-LU
        0x141a => "BSB", // bs-Latn-BA
        0x143b => "SMK", // smj-SE
        0x1801 => "ARM", // ar-MA
        0x1809 => "ENI", // en-IE
        0x180a => "ESA", // es-PA
        0x180c => "FRM", // fr-MC
        0x181a => "SRS", // sr-Latn-BA
        0x1c01 => "ART", // ar-TN
        0x1c09 => "ENS", // en-ZA
        0x1c0a => "ESD", // es-DO
        0x1c0c => "ZZZ", // fr-029
        0x1c1a => "SRN", // sr-Cyrl-BA
        0x1c3b => "SMB", // sma-SE
        0x2001 => "ARO", // ar-OM
        0x2009 => "ENJ", // en-JM
        0x200a => "ESV", // es-VE
        0x200c => "FRR", // fr-RE
        0x201a => "BSC", // bs-Cyrl-BA
        0x2401 => "ARY", // ar-YE
        0x2409 => "ENB", // en-029
        0x240a => "ESO", // es-CO
        0x240c => "FRD", // fr-CD
        0x241a => "SRM", // sr-Latn-RS
        0x2801 => "ARS", // ar-SY
        0x2809 => "ENL", // en-BZ
        0x280a => "ESR", // es-PE
        0x280c => "FRN", // fr-SN
        0x281a => "SRO", // sr-Cyrl-RS
        0x2c01 => "ARJ", // ar-JO
        0x2c09 => "ENT", // en-TT
        0x2c0a => "ESS", // es-AR
        0x2c0c => "FRE", // fr-CM
        0x3001 => "ARB", // ar-LB
        0x3009 => "ENW", // en-ZW
        0x300a => "ESF", // es-EC
        0x300c => "FRI", // fr-CI
        0x301a => "SRQ", // sr-Cyrl-ME
        0x3401 => "ARK", // ar-KW
        0x3409 => "ENP", // en-PH
        0x340a => "ESL", // es-CL
        0x340c => "FRF", // fr-ML
        0x3801 => "ARU", // ar-AE
        0x3809 => "ZZZ", // en-ID
        0x380a => "ESY", // es-UY
        0x380c => "FRO", // fr-MA
        0x3c01 => "ARH", // ar-BH
        0x3c09 => "ENH", // en-HK
        0x3c0a => "ESZ", // es-PY
        0x3c0c => "FRH", // fr-HT
        0x4001 => "ARQ", // ar-QA
        0x4009 => "ENN", // en-IN
        0x400a => "ESB", // es-BO
        0x4409 => "ENM", // en-MY
        0x440a => "ESE", // es-SV
        0x4809 => "ENE", // en-SG
        0x480a => "ESH", // es-HN
        0x4c09 => "ZZZ", // en-AE
        0x4c0a => "ESI", // es-NI
        0x500a => "ESU", // es-PR
        0x540a => "EST", // es-US
        0x580a => "ESJ", // es-419
        0x5c0a => "ESK", // es-CU
        0x7c04 => "CHT", // zh-Hant
        0x7c1a => "SRB", // sr
        _ => return iso3.to_ascii_uppercase(),
    }
    .into()
}

// SOPENTYPELANGUAGETAG at +0x04 stores the four-byte OpenType tag,
// including any trailing space. Start with ISO 639-2 and apply only
// the language-specific differences and Chinese regional conventions.
pub(super) fn open_type_language(name: &str, iso3: &str) -> String {
    match iso3 {
        "aar" => "AFR ",
        "afr" => "AFK ",
        "aka" => "TWI ",
        "arn" => "MAP ",
        "bak" => "BSH ",
        "bam" => "BMB ",
        "bin" => "EDO ",
        "bod" => "TIB ",
        "bul" => "BGR ",
        "byn" => "BIL ",
        "ces" => "CSY ",
        "chu" => "CSL ",
        "cym" => "WEL ",
        "dje" => "DJR ",
        "doi" => "DGR ",
        "dsb" => "LSB ",
        "dzo" => "DZN ",
        "epo" => "NTO ",
        "est" => "ETI ",
        "eus" => "EUQ ",
        "fao" => "FOS ",
        "fas" => "FAR ",
        "fil" => "PIL ",
        "fry" => "FRI ",
        "fur" => "FRL ",
        "gla" => "GAE ",
        "gle" => "IRI ",
        "glg" => "GAL ",
        "glv" => "MNX ",
        "grn" => "GUA ",
        "gsw" => "ALS ",
        "heb" => "IWR ",
        "hsb" => "USB ",
        "iii" => "YIM ",
        "iku" => "INU ",
        "jpn" => "JAN ",
        "kab" => "KAB0",
        "kal" => "GRN ",
        "kam" => "KMB ",
        "kas" => "KSH ",
        "kau" => "KNR ",
        "kin" => "RUA ",
        "kln" => "KAL ",
        "ksh" => "KSH0",
        "lav" => "LVI ",
        "lit" => "LTH ",
        "luy" => "LUH ",
        "mal" => "MLR ",
        "mlt" => "MTS ",
        "mon" => "MNG ",
        "msa" => "MLY ",
        "mya" => "BRM ",
        "nbl" => "NDB ",
        "nde" => "NDB ",
        "nno" => "NYN ",
        "nob" => "NOR ",
        "nqo" => "NKO ",
        "nso" => "SOT ",
        "nyn" => "NKL ",
        "orm" => "ORO ",
        "pap" => "PAP0",
        "pol" => "PLK ",
        "por" => "PTG ",
        "prs" => "DRI ",
        "pus" => "PAS ",
        "roh" => "RMS ",
        "ron" => "ROM ",
        "sag" => "SGO ",
        "sah" => "YAK ",
        "sin" => "SNH ",
        "slk" => "SKY ",
        "sma" => "SSM ",
        "sme" => "NSM ",
        "smj" => "LSM ",
        "smn" => "ISM ",
        "sms" => "SKS ",
        "sna" => "SNA0",
        "som" => "SML ",
        "spa" => "ESP ",
        "srp" => "SRB ",
        "ssw" => "SWZ ",
        "swa" => "SWK ",
        "swe" => "SVE ",
        "tgk" => "TAJ ",
        "tig" => "TGR ",
        "tir" => "TGY ",
        "ton" => "TGN ",
        "tsn" => "TNA ",
        "tso" => "TSG ",
        "tuk" => "TKM ",
        "tur" => "TRK ",
        "uig" => "UYG ",
        "vie" => "VIT ",
        "wol" => "WLF ",
        "xho" => "XHS ",
        "yid" => "JII ",
        "yor" => "YBA ",
        "zho" => match name.split('_').next().unwrap_or_default() {
            "zh-Hant" | "zh-Hant-MY" | "zh-HK" => "ZHH ",
            "zh-MO" | "zh-TW" => "ZHT ",
            _ => "ZHS ",
        },
        _ => return format!("{} ", iso3.to_ascii_uppercase()),
    }
    .into()
}

// Wine 12.0-rc2 dlls/kernelbase/locale.c get_locale_sortname.
// Copyright 1995 Martin von Loewis, 1998 David Lee Lambert, 2000 Julio
// César Gázquez, 2003 Jon Griffiths, 2005 Dmitry Timoshkov, 2002, 2019
// Alexandre Julliard for CodeWeavers. The name is selected by LCID, not
// by the translated language name in the host's display locale.
pub(super) fn sort_name(id: u32) -> &'static str {
    let primary = id & 0x3ff;
    let sub = (id >> 10) & 0x3f;
    let sort = (id >> 16) & 15;
    match (primary, sub, sort) {
        (0x04, 1 | 3 | 31, 0) | (0x04, _, 2) => "Stroke Count",
        (0x04, _, 0) => "Pronunciation",
        (0x04 | 0x11 | 0x12, _, 1) => "Unicode",
        (0x04, _, 3) => "Bopomofo",
        (0x04 | 0x11, _, 4) => "Radical/Stroke",
        (0x04, _, 5) => "Surname",
        (0x37, _, 1) => "Modern",
        (0x37, _, _) | (0x0a, 1, _) => "Traditional",
        (0x07, 0 | 1, 1) => "Phone Book (DIN)",
        (0x07, 0 | 1, _) | (0x12, _, _) => "Dictionary",
        (0x0e, _, 1) => "Technical",
        (0x7f, _, 0) => "Maths Alphanumerics",
        (0x11, _, 0) => "XJIS",
        (0x0a, 0 | 3, _) => "International",
        _ => "Default",
    }
}

// Windows uses CLDR's native numbering system, which need not be the
// default decimal formatter (for example Hindi or Thai). Most systems
// have ten consecutive digits. Han decimal uses ideographs instead.
pub(super) fn native_digits(name: &str) -> String {
    let mut fields = name.split('-');
    let language = fields.next().unwrap_or_default();
    let script = fields.next().unwrap_or_default();
    if language == "yue" || matches!(name, "zh-Hans-HK" | "zh-Hans-MO" | "zh-Hans-MY") {
        return "〇一二三四五六七八九".into();
    }
    let zero = match (language, script) {
        ("ar", "DZ" | "LY" | "MA" | "TN") | ("hi" | "kok", "Latn") | ("ks" | "sd", "Deva") => '0',
        ("ar" | "ku" | "sd" | "sdh", _) | ("ha", "Arab") => '٠',
        ("bgn" | "fa" | "ks" | "lrc" | "mzn" | "prs" | "ps" | "trw" | "ur", _) | ("az" | "pa" | "uz", "Arab") => '۰',
        ("as" | "bn", _) => '০',
        ("bm", "Nkoo") | ("nqo", _) => '߀',
        ("bo" | "dz", _) => '༠',
        ("brx" | "doi" | "hi" | "kok" | "mai" | "mr" | "ne" | "sa" | "xnr", _) | ("kxv", "Deva") => '०',
        ("ccp", _) => '𑄶',
        ("ff", "Adlm") => '𞥐',
        ("gu", _) => '૦',
        ("km", _) => '០',
        ("kn", _) => '೦',
        ("or", _) | ("kxv", "Orya") => '୦',
        ("te", _) | ("kxv", "Telu") => '౦',
        ("lo", _) => '໐',
        ("ml", _) => '൦',
        ("my", _) => '၀',
        ("pa", _) => '੦',
        ("ta", _) => '௦',
        ("th", _) => '๐',
        ("vai", _) => '꘠',
        _ => '0',
    };
    (0..10).filter_map(|digit| char::from_u32(zero as u32 + digit)).collect()
}

// SSCRIPTS lists every customary script in alphabetical order, with
// explicit-script tags narrowing to a single script in most languages.
pub(super) fn scripts(name: &str) -> Option<&'static str> {
    let mut fields = name.split('-');
    let language = fields.next()?;
    let script = fields.next().unwrap_or_default();
    if language == "zh" {
        return Some(match script {
            "Hant" | "TW" | "HK" | "MO" => "Hani;Hant;",
            "Latn" => "Latn;",
            _ => "Hani;Hans;",
        });
    }
    if script.len() == 4 {
        return None;
    }
    Some(match language {
        "bgc" | "bho" | "brx" | "doi" | "mai" | "raj" | "xnr" => "Deva;",
        "bm" => "Latn;Nkoo;",
        "bs" | "sr" => "Cyrl;Latn;",
        "bua" | "ce" | "cv" | "myv" | "os" | "tyv" => "Cyrl;",
        "byn" | "tig" | "wal" => "Ethi;",
        "ccp" => "Beng;Cakm;",
        "csw" => "Cans;",
        "ha" | "ms" => "Arab;Latn;",
        "ii" => "Yiii;",
        "iu" => "Cans;Latn;",
        "ja" => "Hani;Hira;Jpan;Kana;",
        "kk" | "ug" => "Arab;Cyrl;",
        "ko" => "Hang;Hani;Kore;",
        "kok" if script.is_empty() => "Deva;Latn;",
        "ks" | "sd" => "Arab;Deva;",
        "ku" if script == "TR" => "Latn;",
        "sa" => "Latn;",
        "ky" | "tg" | "tk" | "uz" => "Arab;Cyrl;Latn;",
        "lrc" | "mzn" => "Arab;",
        "mni" => "Beng;",
        "nqo" => "Nkoo;",
        "osa" => "Osge;",
        "rhg" => "Rohg;",
        "sat" => "Olck;",
        "shi" => "Arab;Latn;Tfng;",
        "shn" => "Mymr;",
        "tzm" => "Latn;Tfng;",
        "vai" => "Latn;Vaii;",
        "yue" => "Hant;",
        "zgh" => "Tfng;",
        _ => return None,
    })
}

// Regional differences between ICU accounting pictures and the CLDR
// orders used by Wine tools/make_unicode. Values index the documented
// four positive and sixteen negative currency layouts.
pub(super) fn currency_order(name: &str) -> Option<(u8, u8)> {
    Some(match name {
        "ar" | "ar-BH" | "ar-DJ" | "ar-EG" | "ar-ER" | "ar-IL" | "ar-IQ" | "ar-JO" | "ar-KM" | "ar-KW" | "ar-LB"
        | "ar-MR" | "ar-OM" | "ar-PS" | "ar-QA" | "ar-SA" | "ar-SD" | "ar-SO" | "ar-SS" | "ar-SY" | "ar-TD" | "ar-YE"
        | "eo" | "eo-001" | "kk-Arab" | "kk-Arab-CN" | "oc" | "oc-FR" | "uz" | "uz-Latn" | "uz-Latn-UZ" => (1, 4),
        "bin" | "bin-NG" | "en-AT" | "kr" | "kr-Latn" | "kr-Latn-NG" | "ku" | "ku-Arab" | "ku-Arab-IQ" | "ku-Latn"
        | "ku-Latn-IQ" | "ku-Latn-SY" | "ku-Latn-TR" | "ku-TR" | "la" | "la-VA" | "pap" | "pap-029" | "pap-CW" | "quc"
        | "quc-Latn" | "quc-Latn-GT" | "szl" | "szl-PL" => (2, 9),
        "co" | "co-FR" => (3, 0),
        "en-BE" | "en-EE" | "en-FR" | "en-LT" | "en-LV" | "en-NO" | "sma" | "sma-NO" | "sma-SE" | "smj" | "smj-NO"
        | "smj-SE" | "sms" | "sms-FI" | "tyv" | "tyv-RU" | "uz-Arab" | "uz-Arab-AF" => (3, 8),
        "en-NL" => (2, 14),
        "en-PT" | "en-SI" | "en-SK" | "fa" | "fa-IR" | "fr-CH" | "kea" | "kea-CV" | "lij" | "lij-IT" | "prs" | "pt-CV" => {
            (3, 15)
        }
        "es-BO" | "mn-Mong-MN" => (0, 1),
        "luy" | "luy-KE" | "sd" | "sd-Arab" | "sd-Arab-PK" | "tr" | "tr-TR" => (0, 0),
        "vec" | "vec-IT" => (1, 5),
        _ => return None,
    })
}

// SLIST is an inherited profile field with a semicolon default in
// Wine tools/make_unicode. It cannot be inferred from SDECIMAL alone.
pub(super) fn list_separator(name: &str) -> &'static str {
    match name {
        "ks-Deva" | "ks-Deva-IN" | "mn-Mong" | "mn-Mong-CN" | "mn-Mong-MN" | "sd-Deva" | "sd-Deva-IN" => return ",",
        "pa-Arab" | "pa-Arab-PK" | "zh-Hans-HK" | "zh-Hans-MO" | "zh-Hans-MY" => return ";",
        _ => {}
    }
    match name.split('-').next().unwrap_or_default() {
        "arn" | "as" | "bn" | "bo" | "chr" | "en" | "gn" | "gu" | "he" | "hi" | "hy" | "iu" | "ja" | "km" | "kn" | "ko"
        | "kok" | "la" | "mi" | "mni" | "moh" | "mr" | "ne" | "or" | "pa" | "quc" | "quz" | "sa" | "syr" | "ta" | "th"
        | "ug" | "vi" | "zh" => ",",
        "dv" | "nqo" => "،",
        "fa" | "ku" => "؛",
        _ => ";",
    }
}

// Differences between Apple's local symbols and the SCURRENCY field
// from the Wine 12 locale profile, including currencies of UN regions.
// Preserve the trailing directional marks for Arabic symbols.
pub(super) fn currency_symbol(name: &str, country: &str) -> Option<&'static str> {
    Some(match name {
        "ar" | "ar-SA" => "ر.س.\u{200f}",
        "arn" | "arn-CL" => "$",
        "ba" | "ba-RU" | "bua" | "bua-RU" | "myv" | "myv-RU" | "tyv" | "tyv-RU" => "₽",
        "bin" | "bin-NG" | "kr" | "kr-Latn" | "kr-Latn-NG" => "₦",
        "co" | "co-FR" => "EUR",
        "en-029" | "pap-029" => "EC$",
        "es-VE" | "yrl-Latn-VE" => "Bs.S",
        "fr-029" => "XCD",
        "fr-MA" | "shi" | "shi-Latn" | "shi-Latn-MA" | "shi-Tfng" | "shi-Tfng-MA" | "tzm-Latn-MA" | "zgh" | "zgh-Tfng"
        | "zgh-Tfng-MA" => "د.م.\u{200f}",
        "gaa" | "gaa-GH" => "GH₵",
        "ht" | "ht-HT" => "G",
        "ku-Latn" | "ku-Latn-TR" | "ku-TR" => "TRY",
        "ku-Latn-IQ" | "syr" | "syr-IQ" => "د.ع.\u{200f}",
        "ku-Latn-SY" => "ل.س.\u{200f}",
        "lrc" | "lrc-IR" | "mzn" | "mzn-IR" => "ریال",
        "mn-Mong" | "mn-Mong-CN" | "yue-Hans" | "yue-Hans-CN" => "CN¥",
        "ny" | "ny-MW" => "MK",
        "prg" | "prg-PL" => "zł",
        "quc" | "quc-Latn" | "quc-Latn-GT" => "Q",
        "rhg" | "rhg-Rohg" | "rhg-Rohg-MM" | "shn" | "shn-MM" => "K",
        "rhg-Rohg-BD" => "৳",
        "ro" | "ro-RO" => "lei",
        "sma" | "sma-SE" | "smj" | "smj-SE" => "Skr",
        "sma-NO" | "smj-NO" => "kr",
        "tzm" | "tzm-Latn" | "tzm-Latn-DZ" => "د.ج.\u{200f}",
        "ur-IN" => "₹",
        "vmw" | "vmw-MZ" => "MTn",
        "yue-Hant-MO" => "MOP$",
        "za" | "za-CN" => "¥",
        "zh-Hans-MY" | "zh-Hant-MY" => "RM",
        _ if matches!(country, "001" | "150" | "419") => "XDR",
        _ => return None,
    })
}

// Exceptions to the host's Latin decimal and grouping separators.
// The monetary variants differ separately in de-AT and fr-CH.
pub(super) fn separators(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "ar-LB" | "gn" | "gn-PY" => (",", "."),
        "ba" | "ba-RU" | "co" | "co-FR" | "es-CR" | "fr-029" | "gl" | "gl-ES" | "ht" | "ht-HT" | "la" | "la-VA" | "sma"
        | "sma-NO" | "sma-SE" | "smj" | "smj-NO" | "smj-SE" | "sms" | "sms-FI" | "tzm" | "tzm-Latn" | "tzm-Latn-DZ" => {
            (",", "\u{00a0}")
        }
        "fr-CH" => (",", "'"),
        "fr-RW" | "ku-Latn" | "ku-Latn-IQ" | "ku-Latn-SY" | "ku-Latn-TR" | "ku-TR" | "oc-ES" | "quz" | "tn" | "tn-BW"
        | "tn-ZA" => (".", ","),
        "kk-Arab" | "kk-Arab-CN" | "to" | "to-TO" => (".", "\u{00a0}"),
        _ => return None,
    })
}
