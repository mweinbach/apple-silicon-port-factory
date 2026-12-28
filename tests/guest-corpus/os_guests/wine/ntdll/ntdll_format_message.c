#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stdarg.h>

/* Win64 cases adapted from Wine 12.0-rc2 dlls/ntdll/tests/rtlstr.c.
 * Copyright 2002 Robert Shearman, 2003 Thomas Mertes.
 * SPDX-License-Identifier: LGPL-2.1-or-later */
typedef LONG(WINAPI *MessageFn)(LPCWSTR, ULONG, BOOLEAN, BOOLEAN, BOOLEAN, va_list *, LPWSTR, ULONG, ULONG *);
typedef LONG(WINAPI *MessageExFn)(LPCWSTR, ULONG, BOOLEAN, BOOLEAN, BOOLEAN, va_list *, LPWSTR, ULONG,
                                  ULONG *, ULONG);

static int star_list(MessageFn format, LPCWSTR src, ...) {
    const WCHAR expect[] = L"  00000000000000d 19 11 17";
    WCHAR buf[64];
    ULONG length = 0xdeadbeef;
    va_list va;
    va_start(va, src);
    LONG status = format(src, 0, FALSE, FALSE, FALSE, &va, buf, sizeof(buf), &length);
    ULONG_PTR next = va_arg(va, ULONG_PTR);
    va_end(va);
    CHECK(!status && next == 9);
    CHECK(length == sizeof(expect) && !memcmp(expect, buf, sizeof(expect)));
    return 0;
}

static int overflow_list(MessageFn format, LPCWSTR src, ...) {
    WCHAR buf[5] = {L'x', L'x', L'x', L'x', L'x'};
    ULONG length = 0xdeadbeef;
    va_list va;
    va_start(va, src);
    LONG status = format(src, 0, FALSE, FALSE, FALSE, &va, buf, 9, &length);
    LPCWSTR next = va_arg(va, LPCWSTR);
    va_end(va);
    CHECK((ULONG)status == 0x80000005UL && length == 0xdeadbeef);
    CHECK(!memcmp(buf, L"tes\0x", sizeof(buf)));
    CHECK(!wcscmp(next, L"unused"));
    return 0;
}

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    MessageFn format = (void *)GetProcAddress(ntdll, "RtlFormatMessage");
    MessageExFn extended = (void *)GetProcAddress(ntdll, "RtlFormatMessageEx");
    CHECK(format && extended);

    const WCHAR stars[] = L"%2!*.*I64x! %1!u! %4!u! %2!u!";
    CHECK(star_list(format, stars, (ULONG_PTR)19, (ULONG_PTR)17, (ULONG_PTR)15, (ULONG_PTR)13, (ULONG_PTR)11,
                    (ULONG_PTR)9) == 0);
    CHECK(overflow_list(format, L"%1!s! %2!s!", L"testing", L"unused") == 0);

    WCHAR buf[64];
    ULONG length = 0xdeadbeef;
    ULONG_PTR args[] = {19, 17, 15, 13, 11, 9};
    CHECK(!extended(stars, 0, FALSE, FALSE, TRUE, (va_list *)args, buf, sizeof(buf), &length, 0));
    CHECK(!wcscmp(buf, L"  00000000000000d 19 13 17") && args[0] == 19);
    CHECK(length == sizeof(L"  00000000000000d 19 13 17"));
    args[0] = (ULONG_PTR) "hello";
    args[1] = (ULONG_PTR)L"wide";
    CHECK(!extended(L"%1 %2!S! %1!hs! %2!ls!", 0, FALSE, TRUE, TRUE, (va_list *)args, buf, sizeof(buf),
                    &length, 0));
    CHECK(!wcscmp(buf, L"hello wide hello wide"));
    CHECK(!format(L"te st    ab    d\nfoo", 7, FALSE, FALSE, FALSE, NULL, buf, sizeof(buf), &length));
    CHECK(!wcscmp(buf, L"te st\r\n  ab\r\n d foo"));
    CHECK(!format(L"%1!x!%r%%%n%t%0ignored", 0, TRUE, FALSE, FALSE, NULL, buf, sizeof(buf), &length));
    CHECK(!wcscmp(buf, L"%1!x!\r%%\r\n\t"));

    length = 0xdeadbeef;
    memset(buf, 0xcc, sizeof(buf));
    CHECK((ULONG)format(L"abc%1", 0, FALSE, FALSE, TRUE, NULL, buf, sizeof(buf), &length) == 0xc000000dUL);
    CHECK(!memcmp(buf, L"abc", 6) && buf[3] == 0xcccc && length == 0xdeadbeef);
    CHECK((ULONG)extended(L"%1!***u!", 0, FALSE, FALSE, TRUE, (va_list *)args, buf, sizeof(buf), &length,
                          0) == 0xc000000dUL);
    CHECK(length == 0xdeadbeef);
    puts("PASS ntdll_format_message");
    return 0;
}
