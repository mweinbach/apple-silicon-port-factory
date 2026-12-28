#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef struct {
    SHORT year, month, day, hour, minute, second, milliseconds, weekday;
} TimeFields;
_Static_assert(sizeof(TimeFields) == 16, "TIME_FIELDS");
_Static_assert(offsetof(TimeFields, weekday) == 14, "TIME_FIELDS.Weekday");

typedef BOOLEAN(NTAPI *Cutover)(const TimeFields *, LONGLONG *, const LONGLONG *, BOOLEAN);

int main(void) {
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    Cutover convert = (void *)GetProcAddress(nt, "RtlCutoverTimeToSystemTime");
    CHECK(convert);
    const LONGLONG mar10 = 133545097845670000LL, mar9 = 133859593845670000LL;
    const LONGLONG feb29 = 133536457845670000LL, feb23 = 133215913845670000LL;
    TimeFields rule = {0, 3, 2, 2, 3, 4, 567, 0};
    LONGLONG when = 0, now = mar10;
    SetLastError(0x12345678);
    CHECK(convert(&rule, &when, &now, 0) == 1 && when == mar10);
    ++now;
    CHECK(convert(&rule, &when, &now, 255) == 1 && when == mar10);
    CHECK(convert(&rule, &when, &now, 0) == 1 && when == mar9);
    rule.month = 2;
    rule.weekday = 4;
    rule.day = 5;
    now = feb23;
    CHECK(convert(&rule, &when, &now, 1) == 1 && when == feb23);
    ++now;
    CHECK(convert(&rule, &when, &now, 0) == 1 && when == feb29);
    rule.year = 2024;
    rule.day = 29;
    rule.weekday = -1;
    CHECK(convert(&rule, &when, &now, 0) == 1 && when == feb29);
    now = mar10;
    when = -1;
    CHECK(!convert(&rule, &when, &now, 0) && when == feb29);
    rule.year = 1900;
    when = 123;
    CHECK(!convert(&rule, &when, &now, 0) && when == 123);
    rule.year = 0;
    rule.day = 6;
    rule.weekday = 0;
    CHECK(!convert(&rule, &when, &now, 1) && when == 123);
    CHECK(GetLastError() == 0x12345678);
    CHECK(FreeLibrary(nt));
    puts("PASS ntdll_cutover");
    return 0;
}
