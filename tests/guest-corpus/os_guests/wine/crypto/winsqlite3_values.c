// UTF-16, unsigned lengths, destructor and scalar result behavior against an
// in-memory SQLite connection. Signatures from Wine 12 include/winsqlite/winsqlite3.h.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(result, symbol, ...)                                               \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol)
#define HOOK(symbol)                               \
    symbol = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol)
typedef void(WINAPI *Destructor)(void *);
typedef void(WINAPI *Scalar)(void *, int, void **);
#define TRANSIENT ((Destructor)(intptr_t)-1)
static int(WINAPI *sqlite3_value_int)(void *);
static void(WINAPI *sqlite3_result_text64)(void *, const char *, uint64_t, Destructor, unsigned char);
static void(WINAPI *sqlite3_result_text16)(void *, const void *, int, Destructor);
static void(WINAPI *sqlite3_result_blob64)(void *, const void *, uint64_t, Destructor);
static void(WINAPI *sqlite3_result_error16)(void *, const void *, int);
static int calls, callbacks, wrong_pointer;
static const BYTE le[] = {0x81, 'A', 0, 0, 0, 'B', 0, 0, 0};
static const BYTE be[] = {0x82, 0, 'A', 3, 0xa9, 0, 0};
static void WINAPI release(void *input) {
    if (input != le + 1 && input != be + 1)
        wrong_pointer = 1;
    callbacks++;
}
static void WINAPI value(void *context, int argc, void **argv) {
    calls++;
    switch (argc == 1 ? sqlite3_value_int(argv[0]) : -1) {
    case 1:
        sqlite3_result_text16(context, le + 1, 7, release);
        break;
    case 2:
        sqlite3_result_text64(context, (const char *)be + 1, 5, release, 3);
        break;
    case 3:
        sqlite3_result_blob64(context, be + 1, 0, TRANSIENT);
        break;
    case 4:
        sqlite3_result_text64(context, (const char *)le + 1, UINT64_MAX, release, 4);
        break;
    case 5:
        sqlite3_result_blob64(context, be + 1, UINT64_MAX, release);
        break;
    default:
        sqlite3_result_error16(context, le + 1, -1);
        break;
    }
}
int main(void) {
    HMODULE dll = LoadLibraryW(L"winsqlite3.dll");
    CHECK(dll);
    BIND(int, sqlite3_open, const char *, void **);
    BIND(int, sqlite3_close, void *);
    BIND(int, sqlite3_prepare_v2, void *, const char *, int, void **, const char **);
    BIND(int, sqlite3_prepare16_v2, void *, const void *, int, void **, const void **);
    BIND(int, sqlite3_create_function_v2, void *, const char *, int, int, void *, Scalar, Scalar, Destructor,
         Destructor);
    BIND(int, sqlite3_step, void *);
    BIND(int, sqlite3_reset, void *);
    BIND(int, sqlite3_finalize, void *);
    BIND(int, sqlite3_bind_text16, void *, int, const void *, int, Destructor);
    BIND(int, sqlite3_bind_text64, void *, int, const char *, uint64_t, Destructor, unsigned char);
    BIND(int, sqlite3_bind_blob64, void *, int, const void *, uint64_t, Destructor);
    BIND(int, sqlite3_bind_int, void *, int, int);
    BIND(int, sqlite3_column_bytes, void *, int);
    BIND(int, sqlite3_column_type, void *, int);
    BIND(const BYTE *, sqlite3_column_text, void *, int);
    BIND(const char *, sqlite3_errmsg, void *);
    HOOK(sqlite3_value_int);
    HOOK(sqlite3_result_text64);
    HOOK(sqlite3_result_text16);
    HOOK(sqlite3_result_blob64);
    HOOK(sqlite3_result_error16);
    void *db = NULL, *stmt = NULL;
    CHECK(!sqlite3_open(":memory:", &db));
    CHECK(!sqlite3_create_function_v2(db, "guest_result", 1, 1, NULL, value, NULL, NULL, NULL));
    static const WCHAR query[] =
        L"SELECT ?1,?2,?3,?4,guest_result(1),guest_result(2),guest_result(3); SELECT 2";
    BYTE sql[sizeof(query) + 2];
    memcpy(sql + 1, query, sizeof query);
    const void *tail = NULL;
    CHECK(!sqlite3_prepare16_v2(db, sql + 1, -1, &stmt, &tail));
    CHECK(tail && !memcmp(tail, L" SELECT 2", sizeof L" SELECT 2"));
    CHECK(!sqlite3_bind_text16(stmt, 1, le + 1, -1, release));
    CHECK(!sqlite3_bind_text64(stmt, 2, "ABC", 3, TRANSIENT, 16));
    CHECK(sqlite3_bind_text64(stmt, 3, (const char *)be + 1, UINT64_MAX, release, 3) == 18);
    CHECK(sqlite3_bind_blob64(stmt, 4, le + 1, 1ULL << 32, release) == 18);
    CHECK(sqlite3_step(stmt) == 100);
    CHECK(!strcmp((const char *)sqlite3_column_text(stmt, 0), "A"));
    CHECK(!strcmp((const char *)sqlite3_column_text(stmt, 1), "ABC"));
    CHECK(sqlite3_column_type(stmt, 2) == 5 && sqlite3_column_type(stmt, 3) == 5);
    CHECK(sqlite3_column_bytes(stmt, 4) == 3 && !memcmp(sqlite3_column_text(stmt, 4), "A\0B", 3));
    CHECK(!strcmp((const char *)sqlite3_column_text(stmt, 5), "A\xce\xa9"));
    CHECK(sqlite3_column_type(stmt, 6) == 4 && !sqlite3_column_bytes(stmt, 6));
    CHECK(!sqlite3_finalize(stmt));
    CHECK(!sqlite3_prepare_v2(db, "SELECT guest_result(?1)", -1, &stmt, NULL));
    for (int i = 4; i <= 6; i++) {
        CHECK(!sqlite3_bind_int(stmt, 1, i));
        int expected = i == 6 ? 1 : 18;
        CHECK(sqlite3_step(stmt) == expected);
        if (i == 6)
            CHECK(!strcmp(sqlite3_errmsg(db), "A"));
        CHECK(sqlite3_reset(stmt) == expected);
    }
    CHECK(!sqlite3_finalize(stmt));
    CHECK(!sqlite3_close(db));
    CHECK(calls == 6 && callbacks == 7 && !wrong_pointer);
    puts("PASS winsqlite3_values");
    return 0;
}
