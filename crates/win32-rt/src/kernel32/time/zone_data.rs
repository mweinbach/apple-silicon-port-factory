// Time zone values adapted from Wine 12.0-rc2, dlls/kernelbase/kernelbase.rgs
// (a2dbe4e6354dfa797077a08d9674ddd274530a98), extracted 2026-12-13 UTC.
// Source SHA-256 c17e9153df9654ce6da1ef1058915a59171fc039d7e3e802d179ef22c130e69f.
// Generated upstream by tools/make_unicode (CLDR 49, IANA tzdata 2026f).
// Copyright 2000 Alexandre Julliard and 1993-2026 the Wine project authors.
// LGPL-2.1-or-later. The Unicode data notice from Wine NOTICES.md follows.
//
// Deduplicate REG_TZI_FORMAT records and transition dates in order of
// appearance (static rule, then ascending years). Store each Dynamic DST
// range as a list of changes beginning at FirstEntry and ending at LastEntry.
// The resource ID identifies the matching three strings in misc::tzres.
// The key UTC uses the standard name Coordinated Universal Time.
//
// Copyright © 1991-2022 Unicode, Inc. All rights reserved.
// Distributed under the Terms of Use in https://www.unicode.org/copyright.html.
//
// Permission is hereby granted, free of charge, to any person obtaining
// a copy of the Unicode data files and any associated documentation
// (the "Data Files") or Unicode software and any associated documentation
// (the "Software") to deal in the Data Files or Software
// without restriction, including without limitation the rights to use,
// copy, modify, merge, publish, distribute, and/or sell copies of
// the Data Files or Software, and to permit persons to whom the Data Files
// or Software are furnished to do so, provided that either
// (a) this copyright and permission notice appear with all copies
// of the Data Files or Software, or
// (b) this copyright and permission notice appear in associated
// Documentation.
//
// THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF
// ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
// WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
// NONINFRINGEMENT OF THIRD PARTY RIGHTS.
//
// IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS
// NOTICE BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL
// DAMAGES, OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE,
// DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER
// TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR
// PERFORMANCE OF THE DATA FILES OR SOFTWARE.
//
// Except as contained in this notice, the name of a copyright holder
// shall not be used in advertising or otherwise to promote the sale,
// use or other dealings in these Data Files or Software without prior
// written authorization of the copyright holder.

// Recurring SYSTEMTIME fields after wYear (always zero), including seconds and milliseconds.
#[rustfmt::skip]
pub(super) const TRANSITIONS: &[[u16; 7]] = &[
    [0, 0, 0, 0, 0, 0, 0],
    [11, 0, 1, 2, 0, 0, 0],
    [3, 0, 2, 2, 0, 0, 0],
    [10, 0, 5, 2, 0, 0, 0],
    [4, 0, 1, 2, 0, 0, 0],
    [6, 4, 3, 0, 0, 0, 0],
    [10, 0, 5, 3, 0, 0, 0],
    [3, 0, 5, 2, 0, 0, 0],
    [1, 6, 1, 0, 0, 0, 0],
    [1, 3, 1, 0, 0, 0, 0],
    [1, 5, 1, 0, 0, 0, 0],
    [10, 0, 1, 4, 0, 0, 0],
    [4, 6, 1, 3, 0, 0, 0],
    [10, 1, 1, 4, 0, 0, 0],
    [4, 0, 1, 3, 0, 0, 0],
    [10, 2, 1, 4, 0, 0, 0],
    [4, 1, 1, 3, 0, 0, 0],
    [10, 3, 1, 4, 0, 0, 0],
    [4, 2, 1, 3, 0, 0, 0],
    [10, 5, 1, 4, 0, 0, 0],
    [4, 4, 1, 3, 0, 0, 0],
    [10, 6, 1, 4, 0, 0, 0],
    [4, 5, 1, 3, 0, 0, 0],
    [3, 5, 1, 0, 0, 0, 0],
    [1, 1, 1, 0, 0, 0, 0],
    [12, 0, 5, 0, 0, 0, 0],
    [3, 0, 3, 0, 0, 0, 0],
    [10, 0, 3, 0, 0, 0, 0],
    [1, 4, 1, 0, 0, 0, 0],
    [1, 0, 1, 0, 0, 0, 0],
    [12, 0, 1, 2, 0, 0, 0],
    [3, 0, 5, 3, 0, 0, 0],
    [10, 0, 1, 2, 0, 0, 0],
    [8, 0, 5, 2, 0, 0, 0],
    [10, 0, 5, 5, 0, 0, 0],
    [3, 0, 5, 4, 0, 0, 0],
    [10, 0, 5, 1, 0, 0, 0],
    [3, 0, 5, 0, 0, 0, 0],
    [2, 0, 5, 0, 0, 0, 0],
    [10, 0, 2, 0, 0, 0, 0],
    [2, 0, 3, 0, 0, 0, 0],
    [11, 0, 1, 0, 0, 0, 0],
    [2, 0, 4, 0, 0, 0, 0],
    [12, 4, 5, 23, 59, 59, 999],
    [6, 5, 3, 23, 0, 0, 0],
    [12, 0, 5, 2, 0, 0, 0],
    [3, 1, 2, 0, 0, 0, 0],
    [10, 0, 1, 0, 0, 0, 0],
    [4, 0, 5, 0, 0, 0, 0],
    [10, 0, 5, 2, 30, 0, 0],
    [3, 0, 5, 2, 30, 0, 0],
    [11, 2, 1, 0, 0, 0, 0],
    [1, 2, 1, 0, 0, 0, 0],
    [9, 0, 5, 2, 0, 0, 0],
    [5, 0, 1, 2, 0, 0, 0],
    [4, 0, 1, 3, 45, 0, 0],
    [9, 0, 5, 2, 45, 0, 0],
    [3, 0, 3, 3, 45, 0, 0],
    [10, 0, 1, 2, 45, 0, 0],
    [11, 0, 1, 1, 0, 0, 0],
    [3, 0, 2, 0, 0, 0, 0],
    [4, 0, 1, 0, 0, 0, 0],
    [11, 0, 2, 1, 0, 0, 0],
    [10, 0, 5, 4, 0, 0, 0],
    [4, 6, 1, 22, 0, 0, 0],
    [9, 6, 1, 22, 0, 0, 0],
    [3, 6, 2, 22, 0, 0, 0],
    [10, 6, 2, 22, 0, 0, 0],
    [3, 6, 5, 22, 0, 0, 0],
    [5, 6, 1, 22, 0, 0, 0],
    [8, 6, 3, 22, 0, 0, 0],
    [4, 6, 5, 22, 0, 0, 0],
    [4, 6, 4, 22, 0, 0, 0],
    [5, 6, 2, 22, 0, 0, 0],
    [8, 6, 2, 22, 0, 0, 0],
    [9, 6, 2, 22, 0, 0, 0],
    [2, 0, 1, 2, 0, 0, 0],
    [10, 4, 5, 23, 59, 59, 999],
    [4, 5, 5, 0, 0, 0, 0],
    [9, 4, 5, 23, 59, 59, 999],
    [9, 4, 3, 23, 59, 59, 999],
    [9, 4, 1, 23, 59, 59, 999],
    [8, 4, 5, 23, 59, 59, 999],
    [8, 4, 3, 23, 59, 59, 999],
    [5, 4, 3, 23, 59, 59, 999],
    [2, 0, 5, 3, 0, 0, 0],
    [11, 0, 5, 2, 0, 0, 0],
    [10, 0, 4, 2, 0, 0, 0],
    [3, 0, 1, 3, 0, 0, 0],
    [1, 0, 4, 3, 0, 0, 0],
    [10, 0, 3, 2, 0, 0, 0],
    [1, 0, 3, 3, 0, 0, 0],
    [1, 0, 3, 2, 0, 0, 0],
    [1, 0, 2, 3, 0, 0, 0],
    [11, 0, 2, 2, 0, 0, 0],
    [12, 0, 3, 2, 0, 0, 0],
    [10, 0, 5, 0, 0, 0, 0],
    [3, 0, 5, 1, 0, 0, 0],
    [10, 6, 5, 23, 0, 0, 0],
    [3, 6, 4, 22, 0, 0, 0],
    [10, 6, 4, 23, 0, 0, 0],
    [3, 6, 5, 23, 0, 0, 0],
    [3, 6, 4, 23, 0, 0, 0],
    [9, 3, 3, 23, 59, 59, 999],
    [3, 1, 3, 23, 59, 59, 999],
    [9, 5, 3, 23, 59, 59, 999],
    [3, 3, 3, 23, 59, 59, 999],
    [9, 6, 3, 23, 59, 59, 999],
    [3, 4, 3, 23, 59, 59, 999],
    [9, 0, 3, 23, 59, 59, 999],
    [3, 5, 3, 23, 59, 59, 999],
    [9, 1, 3, 23, 59, 59, 999],
    [3, 6, 3, 23, 59, 59, 999],
    [9, 2, 3, 23, 59, 59, 999],
    [3, 0, 3, 23, 59, 59, 999],
    [3, 2, 3, 23, 59, 59, 999],
    [3, 5, 5, 2, 0, 0, 0],
    [10, 5, 1, 1, 0, 0, 0],
    [4, 5, 2, 2, 0, 0, 0],
    [9, 1, 4, 1, 0, 0, 0],
    [4, 1, 2, 1, 0, 0, 0],
    [10, 1, 1, 1, 0, 0, 0],
    [3, 5, 5, 1, 0, 0, 0],
    [9, 3, 4, 1, 0, 0, 0],
    [4, 3, 1, 1, 0, 0, 0],
    [10, 0, 2, 2, 0, 0, 0],
    [4, 5, 1, 2, 0, 0, 0],
    [9, 0, 3, 2, 0, 0, 0],
    [9, 0, 2, 2, 0, 0, 0],
    [9, 0, 4, 2, 0, 0, 0],
    [3, 5, 4, 2, 0, 0, 0],
    [9, 5, 5, 1, 0, 0, 0],
    [3, 4, 5, 0, 0, 0, 0],
    [3, 4, 5, 23, 59, 59, 999],
    [10, 5, 4, 1, 0, 0, 0],
    [10, 5, 3, 1, 0, 0, 0],
    [10, 5, 5, 1, 0, 0, 0],
    [12, 5, 3, 0, 0, 0, 0],
    [2, 4, 5, 23, 59, 59, 999],
    [11, 6, 2, 2, 0, 0, 0],
    [4, 0, 4, 2, 0, 0, 0],
    [5, 0, 2, 0, 0, 0, 0],
    [8, 0, 3, 0, 0, 0, 0],
    [9, 0, 1, 0, 0, 0, 0],
    [4, 0, 4, 0, 0, 0, 0],
    [9, 0, 2, 0, 0, 0, 0],
    [5, 0, 3, 0, 0, 0, 0],
    [8, 0, 2, 0, 0, 0, 0],
    [10, 6, 5, 0, 0, 0, 0],
    [9, 0, 3, 0, 0, 0, 0],
    [9, 1, 1, 0, 0, 0, 0],
    [6, 0, 1, 0, 0, 0, 0],
    [8, 5, 3, 0, 0, 0, 0],
    [6, 1, 1, 0, 0, 0, 0],
    [5, 0, 1, 0, 0, 0, 0],
    [7, 0, 5, 0, 0, 0, 0],
    [9, 0, 5, 3, 0, 0, 0],
    [4, 0, 5, 2, 0, 0, 0],
    [5, 0, 1, 3, 0, 0, 0],
    [6, 0, 2, 2, 0, 0, 0],
    [4, 0, 3, 3, 0, 0, 0],
    [5, 0, 5, 2, 0, 0, 0],
    [4, 0, 2, 3, 0, 0, 0],
    [5, 0, 3, 2, 0, 0, 0],
    [5, 0, 2, 2, 0, 0, 0],
    [3, 0, 3, 3, 0, 0, 0],
    [3, 0, 2, 3, 0, 0, 0],
    [4, 0, 2, 2, 0, 0, 0],
    [2, 0, 4, 3, 0, 0, 0],
    [2, 0, 3, 3, 0, 0, 0],
    [3, 0, 4, 2, 0, 0, 0],
    [7, 0, 4, 2, 0, 0, 0],
    [9, 0, 1, 2, 0, 0, 0],
    [10, 0, 5, 0, 1, 0, 0],
    [4, 0, 1, 0, 1, 0, 0],
    [11, 0, 1, 0, 1, 0, 0],
    [3, 0, 2, 0, 1, 0, 0],
    [8, 6, 3, 0, 0, 0, 0],
    [5, 5, 1, 23, 30, 0, 0],
    [4, 0, 2, 0, 0, 0, 0],
    [11, 6, 1, 0, 0, 0, 0],
    [4, 3, 3, 0, 0, 0, 0],
    [3, 0, 1, 0, 0, 0, 0],
    [3, 0, 4, 0, 0, 0, 0],
    [9, 0, 5, 0, 0, 0, 0],
    [4, 6, 1, 4, 0, 0, 0],
    [9, 6, 5, 3, 0, 0, 0],
    [4, 0, 1, 4, 0, 0, 0],
    [1, 1, 1, 1, 0, 0, 0],
    [1, 2, 1, 2, 0, 0, 0],
    [1, 6, 3, 12, 0, 0, 0],
    [2, 1, 1, 0, 0, 0, 0],
    [4, 6, 3, 0, 30, 0, 0],
    [11, 3, 1, 0, 0, 0, 0],
    [4, 6, 1, 0, 0, 0, 0],
    [10, 1, 1, 0, 0, 0, 0],
    [10, 2, 1, 0, 0, 0, 0],
    [4, 1, 1, 0, 0, 0, 0],
    [10, 3, 1, 0, 0, 0, 0],
    [4, 2, 1, 0, 0, 0, 0],
    [10, 5, 1, 0, 0, 0, 0],
    [4, 4, 1, 0, 0, 0, 0],
    [10, 6, 1, 0, 0, 0, 0],
    [4, 5, 1, 0, 0, 0, 0],
    [9, 5, 4, 0, 0, 0, 0],
    [11, 5, 1, 0, 0, 0, 0],
    [3, 5, 5, 0, 0, 0, 0],
    [10, 5, 5, 0, 0, 0, 0],
    [1, 0, 5, 2, 0, 0, 0],
    [11, 0, 2, 4, 0, 0, 0],
    [9, 6, 5, 2, 0, 0, 0],
    [4, 6, 5, 2, 0, 0, 0],
    [3, 6, 5, 2, 0, 0, 0],
    [9, 6, 5, 0, 0, 0, 0],
    [12, 0, 2, 3, 0, 0, 0],
    [5, 0, 1, 2, 30, 0, 0],
    [10, 6, 4, 2, 0, 0, 0],
    [10, 5, 3, 0, 0, 0, 0],
    [4, 5, 3, 0, 0, 0, 0],
    [10, 2, 1, 2, 0, 0, 0],
    [9, 4, 2, 2, 0, 0, 0],
    [9, 5, 1, 1, 0, 0, 0],
    [8, 3, 2, 0, 0, 0, 0],
    [9, 5, 5, 0, 0, 0, 0],
    [4, 5, 1, 0, 1, 0, 0],
    [9, 5, 3, 1, 0, 0, 0],
    [10, 5, 4, 0, 0, 0, 0],
    [3, 6, 5, 0, 0, 0, 0],
    [10, 6, 5, 1, 0, 0, 0],
    [3, 6, 4, 1, 0, 0, 0],
    [10, 6, 4, 1, 0, 0, 0],
    [10, 6, 4, 0, 0, 0, 0],
    [3, 6, 4, 0, 0, 0, 0],
    [10, 6, 5, 2, 0, 0, 0],
    [4, 6, 3, 2, 0, 0, 0],
    [4, 6, 2, 2, 0, 0, 0],
    [3, 6, 4, 2, 0, 0, 0],
];

// Bias, DaylightBias (minutes), StandardDate and DaylightDate indices. StandardBias is always zero.
#[rustfmt::skip]
pub(super) const RULES: &[(i16, i16, u16, u16)] = &[
    (-270, -60, 0, 0),
    (540, -60, 1, 2),
    (540, -60, 3, 4),
    (360, -60, 0, 0),
    (420, -60, 3, 4),
    (420, -60, 1, 2),
    (420, -60, 5, 2),
    (600, -60, 1, 2),
    (600, -60, 3, 4),
    (-420, -60, 0, 0),
    (-360, -60, 6, 7),
    (-360, -60, 8, 7),
    (-360, -60, 3, 9),
    (-360, -60, 0, 0),
    (-420, 60, 7, 10),
    (-180, -60, 0, 0),
    (-240, -60, 0, 0),
    (-180, -60, 11, 12),
    (-180, -60, 13, 14),
    (-180, -60, 15, 16),
    (-180, -60, 17, 18),
    (-180, -60, 19, 20),
    (-180, -60, 21, 22),
    (180, -60, 0, 0),
    (180, -60, 23, 8),
    (180, -60, 24, 25),
    (180, -60, 26, 27),
    (180, -60, 26, 28),
    (-180, -60, 6, 7),
    (-180, -60, 8, 7),
    (-180, -60, 3, 9),
    (-240, 60, 7, 10),
    (240, -60, 1, 2),
    (240, -60, 3, 4),
    (-570, -60, 0, 0),
    (-525, -60, 0, 0),
    (-525, -60, 29, 30),
    (-525, -60, 31, 3),
    (-525, -60, 31, 28),
    (-600, -60, 14, 32),
    (-600, -60, 31, 33),
    (-600, -60, 31, 3),
    (-600, -60, 14, 3),
    (-240, -60, 34, 35),
    (60, -60, 36, 37),
    (180, -60, 38, 39),
    (180, -60, 40, 39),
    (180, -60, 40, 41),
    (180, -60, 40, 9),
    (180, -60, 8, 27),
    (180, -60, 42, 29),
    (-360, -60, 43, 44),
    (-120, -60, 6, 7),
    (-120, -60, 8, 7),
    (-660, -60, 0, 0),
    (-600, -60, 0, 0),
    (-600, -60, 9, 45),
    (420, -60, 0, 0),
    (480, -60, 3, 4),
    (480, -60, 1, 2),
    (480, -60, 46, 2),
    (60, -60, 0, 0),
    (-240, -60, 6, 7),
    (-570, -60, 14, 32),
    (-570, -60, 31, 3),
    (-570, -60, 14, 3),
    (360, -60, 47, 48),
    (-300, -60, 49, 50),
    (-300, -60, 8, 50),
    (240, -60, 0, 0),
    (240, -60, 38, 39),
    (240, -60, 40, 39),
    (240, -60, 40, 41),
    (240, -60, 40, 9),
    (240, -60, 28, 51),
    (240, -60, 40, 27),
    (240, -60, 42, 27),
    (240, -60, 40, 52),
    (-60, -60, 6, 7),
    (360, -60, 1, 2),
    (360, -60, 3, 4),
    (360, -60, 53, 54),
    (-765, -60, 55, 56),
    (-765, -60, 57, 58),
    (-765, -60, 57, 56),
    (-480, -60, 0, 0),
    (300, -60, 59, 60),
    (300, -60, 36, 61),
    (300, -60, 28, 37),
    (300, -60, 36, 29),
    (300, -60, 36, 60),
    (300, -60, 36, 26),
    (300, -60, 62, 26),
    (300, -60, 59, 61),
    (300, -60, 28, 60),
    (300, -60, 59, 10),
    (720, -60, 0, 0),
    (-120, -60, 63, 31),
    (180, -60, 40, 27),
    (180, -60, 40, 51),
    (180, -60, 42, 27),
    (180, -60, 40, 52),
    (360, -60, 64, 65),
    (360, -60, 66, 67),
    (360, -60, 68, 67),
    (360, -60, 64, 67),
    (360, -60, 69, 70),
    (360, -60, 71, 65),
    (360, -60, 72, 65),
    (300, -60, 0, 0),
    (360, -60, 73, 74),
    (360, -60, 64, 75),
    (300, -60, 1, 2),
    (300, -60, 3, 4),
    (360, -60, 28, 76),
    (-120, -60, 77, 78),
    (-120, -60, 79, 78),
    (-120, -60, 80, 78),
    (-120, -60, 81, 78),
    (-120, -60, 82, 78),
    (-120, -60, 83, 78),
    (-120, -60, 0, 0),
    (-120, -60, 79, 84),
    (-300, -60, 0, 0),
    (-300, -60, 6, 7),
    (-300, -60, 8, 7),
    (-300, -60, 3, 9),
    (-720, -60, 0, 0),
    (-720, -60, 85, 8),
    (-720, -60, 28, 86),
    (-720, -60, 31, 87),
    (-720, -60, 88, 87),
    (-720, -60, 89, 90),
    (-720, -60, 91, 87),
    (-720, -60, 92, 1),
    (-720, -60, 91, 1),
    (-720, -60, 93, 1),
    (-720, -60, 93, 94),
    (-720, -60, 93, 95),
    (-720, -60, 91, 10),
    (-240, -60, 96, 37),
    (-240, 60, 6, 37),
    (0, -60, 3, 97),
    (120, -60, 96, 52),
    (180, -60, 98, 68),
    (180, -60, 98, 99),
    (180, -60, 100, 68),
    (180, -60, 96, 68),
    (120, -60, 96, 101),
    (120, -60, 96, 102),
    (0, -60, 0, 0),
    (300, -60, 96, 61),
    (600, -60, 0, 0),
    (-330, -60, 0, 0),
    (-210, -60, 0, 0),
    (-210, -60, 103, 104),
    (-210, -60, 105, 106),
    (-210, -60, 107, 108),
    (-210, -60, 109, 110),
    (-210, -60, 111, 112),
    (-210, -60, 113, 114),
    (-210, -60, 80, 115),
    (-120, -60, 3, 116),
    (-120, -60, 117, 118),
    (-120, -60, 119, 120),
    (-120, -60, 121, 122),
    (-120, -60, 117, 122),
    (-120, -60, 123, 124),
    (-120, -60, 125, 126),
    (-120, -60, 32, 116),
    (-120, -60, 127, 116),
    (-120, -60, 53, 116),
    (-120, -60, 128, 116),
    (-120, -60, 32, 126),
    (-120, -60, 129, 116),
    (-120, -60, 3, 130),
    (-120, -60, 131, 132),
    (-120, -60, 131, 133),
    (-120, -60, 134, 133),
    (-120, -60, 135, 133),
    (-120, -60, 136, 133),
    (-120, -60, 29, 133),
    (-120, -60, 137, 52),
    (-120, -60, 8, 138),
    (-120, -60, 3, 9),
    (-540, -60, 0, 0),
    (-60, -60, 139, 29),
    (-60, -60, 52, 122),
    (-840, -60, 0, 0),
    (-630, -30, 4, 32),
    (-630, -30, 7, 33),
    (-630, -30, 7, 3),
    (-630, -30, 4, 3),
    (-660, -60, 6, 7),
    (-660, -60, 8, 7),
    (-600, -120, 3, 9),
    (-660, 60, 140, 10),
    (240, -60, 60, 27),
    (240, -60, 60, 39),
    (240, -60, 37, 39),
    (240, -60, 26, 39),
    (240, -60, 61, 39),
    (240, -60, 141, 142),
    (240, -60, 48, 143),
    (240, -60, 144, 145),
    (240, -60, 144, 143),
    (180, 60, 146, 147),
    (360, -60, 6, 4),
    (360, -60, 148, 2),
    (570, -60, 0, 0),
    (-240, -60, 52, 3),
    (-240, -60, 7, 28),
    (-120, -60, 96, 37),
    (180, -60, 28, 149),
    (180, -60, 7, 125),
    (180, -60, 2, 32),
    (180, -60, 2, 28),
    (0, -60, 150, 151),
    (0, -60, 152, 153),
    (0, -60, 147, 154),
    (0, -60, 155, 61),
    (0, -60, 156, 157),
    (0, -60, 6, 157),
    (0, -60, 6, 7),
    (0, -60, 158, 159),
    (0, -60, 160, 161),
    (0, -60, 162, 163),
    (0, -60, 31, 164),
    (0, -60, 165, 140),
    (0, -60, 166, 167),
    (0, -60, 168, 4),
    (-60, 60, 169, 170),
    (420, -60, 53, 54),
    (-390, -60, 0, 0),
    (-420, 60, 171, 10),
    (-60, -60, 4, 172),
    (-345, -60, 0, 0),
    (-720, -60, 14, 53),
    (-720, -60, 165, 32),
    (-720, -60, 165, 53),
    (210, -60, 1, 2),
    (210, -60, 173, 174),
    (210, -60, 175, 176),
    (210, -60, 51, 176),
    (-660, -60, 14, 32),
    (-690, -60, 0, 0),
    (-660, -30, 32, 28),
    (-660, -60, 52, 32),
    (-480, -60, 6, 7),
    (-480, -60, 8, 7),
    (-480, -60, 3, 9),
    (-420, -60, 6, 7),
    (-420, -60, 8, 7),
    (-420, -60, 3, 9),
    (-510, -30, 177, 28),
    (-510, -60, 0, 0),
    (-540, 30, 178, 24),
    (240, -60, 61, 145),
    (240, -60, 146, 147),
    (240, -60, 141, 147),
    (240, -60, 61, 143),
    (240, -60, 179, 143),
    (-300, -60, 47, 61),
    (-300, -60, 180, 151),
    (-300, -60, 41, 181),
    (240, -60, 182, 47),
    (240, -60, 61, 27),
    (240, -60, 179, 47),
    (240, -60, 183, 47),
    (-300, -60, 28, 7),
    (-300, -60, 137, 24),
    (-660, -60, 3, 9),
    (-720, -60, 6, 7),
    (180, -60, 1, 2),
    (180, -60, 3, 4),
    (-600, -60, 6, 7),
    (-600, -60, 8, 7),
    (-600, -60, 3, 9),
    (-660, 60, 7, 10),
    (-780, -60, 0, 0),
    (660, -60, 0, 0),
    (660, -60, 10, 184),
    (660, -60, 185, 186),
    (-780, -60, 187, 156),
    (-780, -60, 187, 10),
    (0, -60, 24, 188),
    (-60, 60, 52, 189),
    (-240, 60, 30, 10),
    (-120, -60, 8, 190),
    (-120, -60, 191, 10),
    (-330, -30, 192, 29),
    (-120, -60, 193, 29),
    (-120, -60, 47, 194),
    (-120, -60, 195, 61),
    (-120, -60, 196, 197),
    (-120, -60, 198, 199),
    (-120, -60, 200, 201),
    (-120, -60, 202, 203),
    (-120, -60, 204, 194),
    (-120, -60, 205, 206),
    (-120, -60, 180, 203),
    (-120, -60, 207, 206),
    (-120, -60, 207, 203),
    (-120, -60, 8, 206),
    (-600, -60, 31, 32),
    (180, -60, 29, 27),
    (-420, 60, 6, 7),
    (-420, 60, 161, 10),
    (-780, -60, 165, 1),
    (-780, -60, 208, 1),
    (-780, -60, 208, 52),
    (-780, -60, 10, 1),
    (-780, -60, 91, 29),
    (-540, -60, 6, 7),
    (-540, -60, 8, 7),
    (-480, -120, 3, 9),
    (-540, 60, 7, 10),
    (-120, -60, 3, 97),
    (-120, -60, 209, 31),
    (-120, -60, 10, 31),
    (300, -60, 28, 2),
    (300, -60, 1, 24),
    (-480, -60, 210, 211),
    (-480, -60, 210, 212),
    (-480, -60, 213, 212),
    (0, 0, 0, 0),
    (-720, 0, 0, 0),
    (-780, 0, 0, 0),
    (120, 0, 0, 0),
    (480, 0, 0, 0),
    (540, 0, 0, 0),
    (660, 0, 0, 0),
    (270, -30, 214, 24),
    (270, -60, 0, 0),
    (240, 30, 215, 10),
    (-240, 60, 3, 24),
    (-180, -60, 45, 9),
    (-480, -60, 29, 30),
    (-480, -60, 31, 3),
    (-480, -60, 31, 28),
    (-60, -60, 0, 0),
    (-420, -60, 210, 211),
    (-420, -60, 210, 212),
    (-420, -60, 213, 212),
    (-120, -60, 216, 212),
    (-120, -60, 217, 218),
    (-120, -60, 117, 218),
    (-120, -60, 219, 218),
    (-120, -60, 220, 61),
    (-120, -60, 150, 206),
    (-120, -60, 221, 206),
    (-120, -60, 222, 206),
    (-120, -60, 223, 224),
    (-120, -60, 225, 133),
    (-120, -60, 223, 133),
    (-120, -60, 226, 133),
    (-120, -60, 134, 227),
    (-120, -60, 228, 229),
    (-120, -60, 230, 229),
    (-120, -60, 231, 206),
    (-120, -60, 230, 232),
    (-120, -60, 136, 232),
    (-120, -60, 233, 37),
    (-120, -60, 216, 211),
    (-120, -60, 216, 234),
    (-120, -60, 216, 235),
    (-120, -60, 216, 236),
    (-120, -60, 233, 236),
    (-540, -60, 3, 9),
    (480, -60, 9, 2),
];

pub(super) struct Zone {
    pub resource: u16,
    pub default: u16,
    pub changes: &'static [(u16, u16)], // first year using this rule, rule index
}

#[rustfmt::skip]
pub(super) const ZONES: &[Zone] = &[
    Zone { resource: 39616, default: 0, changes: &[] }, // Afghanistan Standard Time
    Zone { resource: 50192, default: 1, changes: &[(2000, 2), (2007, 1)] }, // Alaskan Standard Time
    Zone { resource: 50000, default: 3, changes: &[
        (2000, 4), (2007, 5), (2026, 6), (2027, 3),
    ] }, // Alberta Standard Time
    Zone { resource: 55200, default: 7, changes: &[(2000, 8), (2007, 7)] }, // Aleutian Standard Time
    Zone { resource: 4464, default: 9, changes: &[
        (2000, 10), (2011, 11), (2012, 9), (2014, 12), (2015, 13), (2016, 14), (2017, 9),
    ] }, // Altai Standard Time
    Zone { resource: 41968, default: 15, changes: &[] }, // Arab Standard Time
    Zone { resource: 42704, default: 16, changes: &[] }, // Arabian Standard Time
    Zone { resource: 8768, default: 15, changes: &[
        (2000, 17), (2001, 18), (2002, 19), (2003, 20), (2004, 21), (2005, 22), (2006, 17),
        (2007, 18), (2008, 15),
    ] }, // Arabic Standard Time
    Zone { resource: 19584, default: 23, changes: &[
        (2000, 24), (2001, 23), (2007, 25), (2008, 26), (2009, 27), (2010, 23),
    ] }, // Argentina Standard Time
    Zone { resource: 25104, default: 16, changes: &[
        (2000, 28), (2011, 29), (2012, 16), (2014, 30), (2015, 15), (2016, 31), (2017, 16),
    ] }, // Astrakhan Standard Time
    Zone { resource: 34224, default: 32, changes: &[(2000, 33), (2007, 32)] }, // Atlantic Standard Time
    Zone { resource: 47024, default: 34, changes: &[] }, // AUS Central Standard Time
    Zone { resource: 44672, default: 35, changes: &[
        (2006, 36), (2007, 37), (2009, 38), (2010, 35),
    ] }, // Aus Central W. Standard Time
    Zone { resource: 30368, default: 39, changes: &[
        (2000, 40), (2001, 41), (2006, 42), (2007, 41), (2008, 39),
    ] }, // AUS Eastern Standard Time
    Zone { resource: 11312, default: 16, changes: &[(2000, 43), (2016, 16)] }, // Azerbaijan Standard Time
    Zone { resource: 18832, default: 44, changes: &[] }, // Azores Standard Time
    Zone { resource: 50896, default: 23, changes: &[
        (2000, 45), (2001, 46), (2002, 47), (2003, 48), (2004, 23), (2011, 49), (2012, 50),
        (2013, 23),
    ] }, // Bahia Standard Time
    Zone { resource: 48720, default: 13, changes: &[(2009, 51), (2010, 13)] }, // Bangladesh Standard Time
    Zone { resource: 56576, default: 15, changes: &[(2000, 52), (2011, 53), (2012, 15)] }, // Belarus Standard Time
    Zone { resource: 51968, default: 54, changes: &[(2000, 55), (2014, 56), (2015, 54)] }, // Bougainville Standard Time
    Zone { resource: 29408, default: 57, changes: &[
        (2000, 58), (2007, 59), (2026, 60), (2027, 57),
    ] }, // British Columbia Standard Time
    Zone { resource: 25712, default: 3, changes: &[] }, // Canada Central Standard Time
    Zone { resource: 2000, default: 61, changes: &[] }, // Cape Verde Standard Time
    Zone { resource: 29872, default: 16, changes: &[(2000, 62), (2012, 16)] }, // Caucasus Standard Time
    Zone { resource: 38928, default: 63, changes: &[
        (2000, 64), (2006, 65), (2007, 64), (2008, 63),
    ] }, // Cen. Australia Standard Time
    Zone { resource: 36656, default: 3, changes: &[(2006, 66), (2007, 3)] }, // Central America Standard Time
    Zone { resource: 8176, default: 13, changes: &[(2000, 67), (2005, 68), (2006, 13)] }, // Central Asia Standard Time
    Zone { resource: 56336, default: 69, changes: &[
        (2000, 70), (2001, 71), (2002, 72), (2003, 73), (2004, 74), (2005, 75), (2006, 72),
        (2007, 70), (2008, 75), (2012, 76), (2013, 75), (2015, 76), (2016, 75), (2018, 72),
        (2019, 77), (2020, 69),
    ] }, // Central Brazilian Standard Time
    Zone { resource: 4896, default: 78, changes: &[] }, // Central Europe Standard Time
    Zone { resource: 2976, default: 78, changes: &[] }, // Central European Standard Time
    Zone { resource: 64416, default: 54, changes: &[] }, // Central Pacific Standard Time
    Zone { resource: 17456, default: 79, changes: &[(2000, 80), (2007, 79)] }, // Central Standard Time
    Zone { resource: 32800, default: 3, changes: &[
        (2000, 80), (2001, 81), (2002, 80), (2023, 3),
    ] }, // Central Standard Time (Mexico)
    Zone { resource: 62304, default: 82, changes: &[
        (2000, 83), (2007, 84), (2008, 82),
    ] }, // Chatham Islands Standard Time
    Zone { resource: 160, default: 85, changes: &[] }, // China Standard Time
    Zone { resource: 17136, default: 86, changes: &[
        (2000, 87), (2004, 88), (2005, 69), (2006, 89), (2007, 90), (2008, 91), (2009, 90),
        (2011, 92), (2012, 93), (2013, 86), (2026, 94), (2027, 95), (2028, 86),
    ] }, // Cuba Standard Time
    Zone { resource: 50384, default: 96, changes: &[] }, // Dateline Standard Time
    Zone { resource: 62720, default: 15, changes: &[] }, // E. Africa Standard Time
    Zone { resource: 65264, default: 55, changes: &[] }, // E. Australia Standard Time
    Zone { resource: 32128, default: 97, changes: &[(2000, 52), (2022, 97)] }, // E. Europe Standard Time
    Zone { resource: 64096, default: 23, changes: &[
        (2000, 45), (2001, 46), (2002, 47), (2003, 98), (2004, 99), (2005, 98), (2006, 47),
        (2007, 45), (2008, 98), (2012, 100), (2013, 98), (2015, 100), (2016, 98), (2018, 47),
        (2019, 101), (2020, 23),
    ] }, // E. South America Standard Time
    Zone { resource: 58592, default: 102, changes: &[
        (2000, 103), (2008, 104), (2009, 103), (2010, 105), (2011, 106), (2012, 107), (2013, 108),
        (2015, 109), (2016, 110), (2019, 102), (2022, 111), (2023, 102),
    ] }, // Easter Island Standard Time
    Zone { resource: 30800, default: 112, changes: &[(2000, 113), (2007, 112)] }, // Eastern Standard Time
    Zone { resource: 59536, default: 109, changes: &[
        (2000, 80), (2001, 81), (2002, 80), (2015, 114), (2016, 109),
    ] }, // Eastern Standard Time (Mexico)
    Zone { resource: 59424, default: 115, changes: &[
        (2000, 116), (2006, 117), (2007, 118), (2008, 119), (2009, 120), (2010, 116), (2011, 121),
        (2014, 122), (2015, 121), (2023, 115),
    ] }, // Egypt Standard Time
    Zone { resource: 45952, default: 123, changes: &[
        (2000, 124), (2011, 125), (2012, 13), (2014, 126), (2015, 123),
    ] }, // Ekaterinburg Standard Time
    Zone { resource: 25680, default: 127, changes: &[
        (2000, 128), (2001, 127), (2009, 129), (2010, 130), (2011, 131), (2012, 132), (2013, 133),
        (2014, 134), (2015, 135), (2018, 136), (2019, 137), (2020, 138), (2021, 139), (2022, 127),
    ] }, // Fiji Standard Time
    Zone { resource: 63264, default: 97, changes: &[] }, // FLE Standard Time
    Zone { resource: 416, default: 16, changes: &[
        (2000, 140), (2004, 141), (2005, 29), (2006, 16),
    ] }, // Georgian Standard Time
    Zone { resource: 7408, default: 142, changes: &[] }, // GMT Standard Time
    Zone { resource: 58096, default: 143, changes: &[
        (2000, 144), (2001, 145), (2002, 144), (2007, 145), (2008, 144), (2009, 146), (2010, 144),
        (2012, 145), (2013, 144), (2015, 146), (2016, 144), (2018, 145), (2019, 144), (2020, 146),
        (2021, 144), (2023, 147), (2024, 148), (2029, 149), (2030, 143),
    ] }, // Greenland Standard Time
    Zone { resource: 47168, default: 150, changes: &[] }, // Greenwich Standard Time
    Zone { resource: 24192, default: 97, changes: &[] }, // GTB Standard Time
    Zone { resource: 2896, default: 112, changes: &[
        (2000, 109), (2005, 151), (2007, 109), (2012, 112), (2016, 109), (2017, 112),
    ] }, // Haiti Standard Time
    Zone { resource: 53376, default: 152, changes: &[] }, // Hawaiian Standard Time
    Zone { resource: 22400, default: 153, changes: &[] }, // India Standard Time
    Zone { resource: 5568, default: 154, changes: &[
        (2000, 155), (2001, 156), (2002, 157), (2003, 158), (2004, 159), (2005, 155), (2006, 154),
        (2008, 157), (2009, 159), (2010, 160), (2011, 155), (2012, 161), (2013, 157), (2014, 158),
        (2015, 159), (2016, 160), (2017, 161), (2018, 156), (2019, 157), (2020, 158), (2021, 160),
        (2022, 155), (2023, 154),
    ] }, // Iran Standard Time
    Zone { resource: 47968, default: 162, changes: &[
        (2000, 163), (2001, 164), (2002, 165), (2003, 166), (2004, 167), (2005, 168), (2006, 169),
        (2007, 170), (2008, 169), (2009, 171), (2010, 172), (2011, 173), (2012, 174), (2013, 162),
        (2014, 175), (2019, 162), (2020, 175), (2024, 162), (2025, 175), (2030, 162),
    ] }, // Israel Standard Time
    Zone { resource: 17232, default: 15, changes: &[
        (2000, 176), (2002, 177), (2003, 178), (2004, 179), (2005, 177), (2006, 180), (2012, 181),
        (2013, 182), (2014, 180), (2022, 183), (2023, 15),
    ] }, // Jordan Standard Time
    Zone { resource: 14720, default: 121, changes: &[
        (2000, 52), (2011, 53), (2012, 15), (2014, 184), (2015, 121),
    ] }, // Kaliningrad Standard Time
    Zone { resource: 62048, default: 185, changes: &[] }, // Korea Standard Time
    Zone { resource: 50768, default: 121, changes: &[(2012, 186), (2013, 187), (2014, 121)] }, // Libya Standard Time
    Zone { resource: 16768, default: 188, changes: &[] }, // Line Islands Standard Time
    Zone { resource: 8656, default: 189, changes: &[
        (2000, 190), (2001, 191), (2006, 192), (2007, 191), (2008, 189),
    ] }, // Lord Howe Standard Time
    Zone { resource: 8832, default: 54, changes: &[
        (2000, 193), (2011, 194), (2012, 127), (2014, 195), (2015, 55), (2016, 196), (2017, 54),
    ] }, // Magadan Standard Time
    Zone { resource: 13120, default: 23, changes: &[
        (2000, 197), (2001, 198), (2006, 197), (2007, 198), (2008, 199), (2009, 200), (2010, 201),
        (2011, 202), (2012, 203), (2013, 204), (2014, 205), (2015, 23), (2016, 206), (2017, 23),
    ] }, // Magallanes Standard Time
    Zone { resource: 33008, default: 109, changes: &[
        (2000, 207), (2006, 80), (2007, 79), (2026, 208), (2027, 109),
    ] }, // Manitoba Standard Time
    Zone { resource: 20736, default: 209, changes: &[] }, // Marquesas Standard Time
    Zone { resource: 60896, default: 16, changes: &[(2008, 210), (2009, 211), (2010, 16)] }, // Mauritius Standard Time
    Zone { resource: 15968, default: 212, changes: &[] }, // Middle East Standard Time
    Zone { resource: 27968, default: 23, changes: &[
        (2004, 213), (2005, 214), (2006, 215), (2015, 216), (2016, 23),
    ] }, // Montevideo Standard Time
    Zone { resource: 2992, default: 150, changes: &[
        (2008, 217), (2009, 218), (2010, 219), (2011, 220), (2012, 221), (2013, 222), (2014, 223),
        (2019, 224), (2020, 225), (2021, 226), (2022, 227), (2023, 228), (2024, 229), (2025, 230),
        (2026, 231), (2027, 150),
    ] }, // Morocco Standard Time
    Zone { resource: 34352, default: 5, changes: &[(2000, 4), (2007, 5)] }, // Mountain Standard Time
    Zone { resource: 7248, default: 57, changes: &[
        (2000, 4), (2001, 232), (2002, 4), (2023, 57),
    ] }, // Mountain Standard Time (Mexico)
    Zone { resource: 21104, default: 233, changes: &[] }, // Myanmar Standard Time
    Zone { resource: 30704, default: 9, changes: &[
        (2000, 10), (2011, 11), (2012, 9), (2014, 12), (2015, 13), (2016, 234), (2017, 9),
    ] }, // N. Central Asia Standard Time
    Zone { resource: 6208, default: 121, changes: &[(2000, 235), (2018, 121)] }, // Namibia Standard Time
    Zone { resource: 1216, default: 236, changes: &[] }, // Nepal Standard Time
    Zone { resource: 54896, default: 237, changes: &[
        (2000, 238), (2007, 239), (2008, 237),
    ] }, // New Zealand Standard Time
    Zone { resource: 9504, default: 240, changes: &[
        (2000, 241), (2007, 242), (2011, 243), (2012, 240),
    ] }, // Newfoundland Standard Time
    Zone { resource: 47440, default: 244, changes: &[
        (2000, 245), (2015, 246), (2016, 54), (2019, 247), (2020, 244),
    ] }, // Norfolk Standard Time
    Zone { resource: 19056, default: 85, changes: &[
        (2000, 248), (2011, 249), (2012, 185), (2014, 250), (2015, 85),
    ] }, // North Asia East Standard Time
    Zone { resource: 304, default: 9, changes: &[
        (2000, 251), (2011, 252), (2012, 85), (2014, 253), (2015, 9),
    ] }, // North Asia Standard Time
    Zone { resource: 35888, default: 185, changes: &[
        (2015, 254), (2016, 255), (2018, 256), (2019, 185),
    ] }, // North Korea Standard Time
    Zone { resource: 55952, default: 13, changes: &[
        (2000, 10), (2011, 11), (2012, 9), (2014, 12), (2015, 13),
    ] }, // Omsk Standard Time
    Zone { resource: 65008, default: 257, changes: &[
        (2000, 197), (2001, 198), (2006, 197), (2007, 198), (2008, 199), (2009, 200), (2010, 201),
        (2011, 202), (2012, 203), (2013, 204), (2014, 205), (2015, 23), (2016, 258), (2017, 259),
        (2019, 257), (2020, 260), (2022, 257), (2023, 260), (2024, 257), (2025, 260), (2029, 261),
        (2030, 257),
    ] }, // Pacific SA Standard Time
    Zone { resource: 11232, default: 59, changes: &[(2000, 58), (2007, 59)] }, // Pacific Standard Time
    Zone { resource: 15584, default: 59, changes: &[(2000, 58), (2010, 59)] }, // Pacific Standard Time (Mexico)
    Zone { resource: 28752, default: 123, changes: &[
        (2002, 262), (2003, 123), (2008, 263), (2009, 264), (2010, 123),
    ] }, // Pakistan Standard Time
    Zone { resource: 50224, default: 23, changes: &[
        (2000, 265), (2002, 260), (2004, 266), (2005, 197), (2010, 267), (2013, 268), (2025, 23),
    ] }, // Paraguay Standard Time
    Zone { resource: 53760, default: 123, changes: &[
        (2000, 124), (2004, 269), (2005, 13), (2018, 270), (2019, 123),
    ] }, // Qyzylorda Standard Time
    Zone { resource: 45104, default: 78, changes: &[] }, // Romance Standard Time
    Zone { resource: 59264, default: 54, changes: &[
        (2000, 193), (2011, 194), (2012, 127), (2014, 271), (2015, 54),
    ] }, // Russia Time Zone 10
    Zone { resource: 46000, default: 127, changes: &[
        (2000, 272), (2010, 193), (2011, 194), (2012, 127),
    ] }, // Russia Time Zone 11
    Zone { resource: 17920, default: 16, changes: &[
        (2000, 62), (2010, 28), (2011, 29), (2012, 16),
    ] }, // Russia Time Zone 3
    Zone { resource: 44560, default: 15, changes: &[
        (2000, 28), (2011, 29), (2012, 16), (2014, 30), (2015, 15),
    ] }, // Russian Standard Time
    Zone { resource: 40656, default: 23, changes: &[] }, // SA Eastern Standard Time
    Zone { resource: 49424, default: 109, changes: &[] }, // SA Pacific Standard Time
    Zone { resource: 57120, default: 69, changes: &[] }, // SA Western Standard Time
    Zone { resource: 5584, default: 273, changes: &[(2000, 274), (2007, 273)] }, // Saint Pierre Standard Time
    Zone { resource: 35104, default: 54, changes: &[
        (2000, 275), (2011, 276), (2012, 54), (2014, 277), (2015, 55), (2016, 278), (2017, 54),
    ] }, // Sakhalin Standard Time
    Zone { resource: 14592, default: 279, changes: &[
        (2000, 280), (2010, 281), (2011, 282), (2012, 283), (2021, 284), (2022, 279),
    ] }, // Samoa Standard Time
    Zone { resource: 5984, default: 150, changes: &[(2018, 285), (2019, 286), (2020, 150)] }, // Sao Tome Standard Time
    Zone { resource: 33808, default: 16, changes: &[
        (2000, 28), (2011, 29), (2012, 16), (2014, 30), (2015, 15), (2016, 287), (2017, 16),
    ] }, // Saratov Standard Time
    Zone { resource: 53728, default: 9, changes: &[] }, // SE Asia Standard Time
    Zone { resource: 61840, default: 85, changes: &[] }, // Singapore Standard Time
    Zone { resource: 38896, default: 121, changes: &[] }, // South Africa Standard Time
    Zone { resource: 7664, default: 121, changes: &[
        (2000, 288), (2001, 15), (2021, 289), (2022, 121),
    ] }, // South Sudan Standard Time
    Zone { resource: 39408, default: 153, changes: &[(2000, 13), (2006, 290), (2007, 153)] }, // Sri Lanka Standard Time
    Zone { resource: 9792, default: 121, changes: &[
        (2000, 288), (2001, 15), (2017, 291), (2018, 121),
    ] }, // Sudan Standard Time
    Zone { resource: 46576, default: 15, changes: &[
        (2000, 292), (2001, 293), (2002, 294), (2003, 295), (2004, 296), (2005, 297), (2006, 298),
        (2007, 299), (2008, 300), (2009, 301), (2010, 302), (2012, 301), (2022, 303), (2023, 15),
    ] }, // Syria Standard Time
    Zone { resource: 26432, default: 85, changes: &[] }, // Taipei Standard Time
    Zone { resource: 36016, default: 39, changes: &[
        (2000, 40), (2001, 304), (2006, 39), (2007, 304), (2008, 39),
    ] }, // Tasmania Standard Time
    Zone { resource: 43072, default: 23, changes: &[
        (2000, 45), (2001, 46), (2002, 47), (2003, 48), (2004, 23), (2012, 305), (2013, 101),
        (2014, 23),
    ] }, // Tocantins Standard Time
    Zone { resource: 16240, default: 185, changes: &[] }, // Tokyo Standard Time
    Zone { resource: 29136, default: 9, changes: &[
        (2000, 251), (2002, 306), (2003, 10), (2011, 11), (2012, 9), (2014, 12), (2015, 13),
        (2016, 307), (2017, 9),
    ] }, // Tomsk Standard Time
    Zone { resource: 7216, default: 279, changes: &[
        (2000, 308), (2001, 309), (2002, 310), (2003, 279), (2016, 311), (2017, 312), (2018, 279),
    ] }, // Tonga Standard Time
    Zone { resource: 31472, default: 185, changes: &[
        (2000, 313), (2011, 314), (2012, 55), (2014, 315), (2015, 85), (2016, 316), (2017, 185),
    ] }, // Transbaikal Standard Time
    Zone { resource: 24848, default: 15, changes: &[
        (2000, 317), (2007, 97), (2015, 318), (2016, 319), (2017, 15),
    ] }, // Turkey Standard Time
    Zone { resource: 20560, default: 112, changes: &[
        (2000, 113), (2007, 112), (2015, 320), (2016, 69), (2018, 321), (2019, 112),
    ] }, // Turks And Caicos Standard Time
    Zone { resource: 47200, default: 85, changes: &[
        (2001, 322), (2002, 323), (2007, 85), (2015, 324), (2017, 85),
    ] }, // Ulaanbaatar Standard Time
    Zone { resource: 34928, default: 112, changes: &[
        (2000, 109), (2006, 113), (2007, 112),
    ] }, // US Eastern Standard Time
    Zone { resource: 37472, default: 57, changes: &[] }, // US Mountain Standard Time
    Zone { resource: 22000, default: 325, changes: &[] }, // UTC
    Zone { resource: 1200, default: 326, changes: &[] }, // UTC+12
    Zone { resource: 8784, default: 327, changes: &[] }, // UTC+13
    Zone { resource: 37328, default: 328, changes: &[] }, // UTC-02
    Zone { resource: 3344, default: 329, changes: &[] }, // UTC-08
    Zone { resource: 39152, default: 330, changes: &[] }, // UTC-09
    Zone { resource: 19408, default: 331, changes: &[] }, // UTC-11
    Zone { resource: 51472, default: 69, changes: &[
        (2007, 332), (2008, 333), (2016, 334), (2017, 69),
    ] }, // Venezuela Standard Time
    Zone { resource: 61376, default: 55, changes: &[
        (2000, 275), (2011, 276), (2012, 54), (2014, 277), (2015, 55),
    ] }, // Vladivostok Standard Time
    Zone { resource: 18048, default: 15, changes: &[
        (2000, 28), (2011, 29), (2012, 16), (2014, 30), (2015, 15), (2018, 335), (2019, 16),
        (2020, 336), (2021, 15),
    ] }, // Volgograd Standard Time
    Zone { resource: 65376, default: 85, changes: &[
        (2006, 337), (2007, 338), (2009, 339), (2010, 85),
    ] }, // W. Australia Standard Time
    Zone { resource: 64976, default: 340, changes: &[] }, // W. Central Africa Standard Time
    Zone { resource: 27696, default: 78, changes: &[] }, // W. Europe Standard Time
    Zone { resource: 53952, default: 9, changes: &[
        (2001, 341), (2002, 342), (2007, 9), (2015, 343), (2017, 9),
    ] }, // W. Mongolia Standard Time
    Zone { resource: 49664, default: 123, changes: &[] }, // West Asia Standard Time
    Zone { resource: 46160, default: 344, changes: &[
        (2000, 345), (2004, 346), (2005, 347), (2006, 298), (2007, 348), (2008, 349), (2009, 350),
        (2010, 351), (2011, 352), (2012, 353), (2013, 354), (2014, 355), (2015, 356), (2016, 357),
        (2017, 358), (2019, 359), (2020, 360), (2021, 361), (2022, 362), (2023, 363), (2024, 364),
        (2025, 365), (2026, 366), (2027, 367), (2028, 366), (2030, 344),
    ] }, // West Bank Standard Time
    Zone { resource: 10224, default: 55, changes: &[] }, // West Pacific Standard Time
    Zone { resource: 40576, default: 185, changes: &[
        (2000, 313), (2011, 314), (2012, 55), (2014, 368), (2015, 185),
    ] }, // Yakutsk Standard Time
    Zone { resource: 26288, default: 57, changes: &[
        (2000, 58), (2007, 59), (2020, 369), (2021, 57),
    ] }, // Yukon Standard Time
];
