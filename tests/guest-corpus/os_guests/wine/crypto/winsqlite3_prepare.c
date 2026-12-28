// UTF-8 and UTF-16 prepare contracts, guest-only :memory: database.
// Wine 12.0-rc2 include/winsqlite/winsqlite3.h and SQLite C API prepare.html.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(result, symbol, ...)                                               \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol)
typedef int(WINAPI *Authorizer)(void *, int, const char *, const char *, const char *, const char *);
static int(WINAPI *sqlite3_close_v2)(void *);
static int seen, closed;
static int WINAPI check_prepare(void *db, int code, const char *a, const char *b, const char *c,
                                const char *d) {
    (void)code;
    (void)a;
    (void)b;
    (void)c;
    (void)d;
    seen++;
    closed = sqlite3_close_v2(db);
    return 0;
}
int main(void) {
    HMODULE dll = LoadLibraryW(L"winsqlite3.dll");
    CHECK(dll);
    BIND(int, sqlite3_open, const char *, void **);
    BIND(int, sqlite3_close, void *);
    sqlite3_close_v2 = (void *)GetProcAddress(dll, "sqlite3_close_v2");
    CHECK(sqlite3_close_v2);
    BIND(int, sqlite3_prepare, void *, const char *, int, void **, const char **);
    BIND(int, sqlite3_prepare_v2, void *, const char *, int, void **, const char **);
    BIND(int, sqlite3_prepare_v3, void *, const char *, int, unsigned, void **, const char **);
    BIND(int, sqlite3_prepare16, void *, const void *, int, void **, const void **);
    BIND(int, sqlite3_prepare16_v2, void *, const void *, int, void **, const void **);
    BIND(int, sqlite3_prepare16_v3, void *, const void *, int, unsigned, void **, const void **);
    BIND(int, sqlite3_set_authorizer, void *, Authorizer, void *);
    BIND(int, sqlite3_step, void *);
    BIND(int, sqlite3_finalize, void *);
    BIND(int, sqlite3_column_int, void *, int);
    BIND(int, sqlite3_limit, void *, int, int);
    BIND(void *, sqlite3_next_stmt, void *, void *);
    void *db = NULL;
    CHECK(!sqlite3_open(":memory:", &db) && db);
    static const char narrow[] = "SELECT 7; SELECT 8;";
    static const WCHAR wide[] = L"SELECT 7; SELECT 8;";
    BYTE raw[66], slots[19];
    for (int mode = 0; mode < 6; mode++) {
        memset(raw, 0xa5, sizeof(raw));
        memcpy(raw + 1, mode < 3 ? (const void *)narrow : (const void *)wide,
               mode < 3 ? sizeof(narrow) : sizeof(wide));
        const char *sql = (const char *)raw + 1;
        for (int step = 0; step < 4; step++) {
            int stop = mode < 3 ? 9 : 18;
            int bytes = step == 0 ? 0 : step == 1 ? stop : step == 2 ? -1 : 64;
            memset(slots, 0xaa, sizeof(slots));
            void **stmt = (void **)(slots + 1);
            const char **tail = (const char **)(slots + 10);
            int rc = -1;
            switch (mode) {
            case 0:
                rc = sqlite3_prepare(db, sql, bytes, stmt, tail);
                break;
            case 1:
                rc = sqlite3_prepare_v2(db, sql, bytes, stmt, tail);
                break;
            case 2:
                rc = sqlite3_prepare_v3(db, sql, bytes, 1, stmt, tail);
                break;
            case 3:
                rc = sqlite3_prepare16(db, sql, bytes, stmt, (const void **)tail);
                break;
            case 4:
                rc = sqlite3_prepare16_v2(db, sql, bytes, stmt, (const void **)tail);
                break;
            case 5:
                rc = sqlite3_prepare16_v3(db, sql, bytes, 1, stmt, (const void **)tail);
                break;
            }
            CHECK(!rc && slots[0] == 0xaa && slots[9] == 0xaa && slots[18] == 0xaa);
            void *compiled = NULL;
            const char *next = NULL;
            memcpy(&compiled, slots + 1, 8);
            memcpy(&next, slots + 10, 8);
            CHECK(next == sql + (bytes == 0 ? 0 : stop));
            if (!bytes) {
                CHECK(!compiled);
                continue;
            }
            CHECK(compiled && sqlite3_step(compiled) == 100 && sqlite3_column_int(compiled, 0) == 7);
            CHECK(!sqlite3_finalize(compiled));
        }
    }
    memset(slots, 0x7a, sizeof(slots));
    CHECK(sqlite3_prepare_v2(db, narrow, -1, (void **)(slots + 1), (const char **)(slots + 7)) == 21);
    for (int i = 0; i < 19; i++)
        CHECK(slots[i] == 0x7a);
    CHECK(!sqlite3_next_stmt(db, NULL));
    CHECK(!sqlite3_set_authorizer(db, check_prepare, db));
    void *compiled = NULL;
    CHECK(!sqlite3_prepare_v2(db, narrow, -1, &compiled, NULL));
    CHECK(seen && closed == 5);
    CHECK(!sqlite3_set_authorizer(db, NULL, NULL));
    CHECK(sqlite3_step(compiled) == 100 && sqlite3_column_int(compiled, 0) == 7);
    CHECK(!sqlite3_finalize(compiled));
    char batch[2201];
    memset(batch, ' ', sizeof(batch));
    memcpy(batch, narrow, sizeof(narrow) - 1);
    batch[2200] = 0;
    int prev = sqlite3_limit(db, 1, 2048);
    CHECK(prev > 2048);
    const char *tail = NULL;
    CHECK(!sqlite3_prepare_v2(db, batch, -1, &compiled, &tail));
    CHECK(tail == batch + 9 && compiled && !sqlite3_finalize(compiled));
    CHECK(sqlite3_prepare_v2(db, batch, 2200, &compiled, &tail) == 18 && !compiled);
    CHECK(sqlite3_limit(db, 1, prev) == 2048);
    CHECK(!sqlite3_close(db));
    puts("PASS winsqlite3_prepare");
    return 0;
}
