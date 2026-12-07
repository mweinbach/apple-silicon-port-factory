// In-memory workload for the caller's SQLite amalgamation. Table creation
// and preparation happen on the first untimed invocation. Every repetition
// binds a parameter, consumes the entire result and resets its statement.
#include "loop_driver.h"
#include "sqlite3.h"
#define STRINGIFY_(x) #x
#define STRINGIFY(x) STRINGIFY_(x)
#define N STRINGIFY(ELEMENTS)
#define CHECK_OK(x) do { if ((x) != SQLITE_OK) __builtin_trap(); } while (0)

static sqlite3 *db;
static sqlite3_stmt *queries[3];
// Use SQLite's own allocator with a fixed initial layout. Address-dependent
// allocator paths in the OS would make the per-tier step audit ambiguous.
static _Alignas(64) u8 heap[32 << 20];

static void prepare(void) {
    static const char *sql[] = {
        "SELECT sum(v) FROM t WHERE (id & ?1) != 0",
        "SELECT sum((t.v * 17 + u.v) & 65535) FROM t JOIN t AS u "
        "ON u.id=((t.id * 313 + ?1) & (" N "-1))",
        "SELECT sum(hi*23+lo*19+n) FROM (SELECT v&63 k,max(v) hi,min(v) lo,count(*) n "
        "FROM t WHERE id>?1 GROUP BY k)"
    };
    CHECK_OK(sqlite3_config(SQLITE_CONFIG_HEAP, heap, (int)sizeof(heap), 64));
    CHECK_OK(sqlite3_open(":memory:", &db));
    CHECK_OK(sqlite3_exec(db,
        "CREATE TABLE t(id INTEGER PRIMARY KEY,v INTEGER NOT NULL);"
        "WITH RECURSIVE r(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM r WHERE i<" N "-1)"
        "INSERT INTO t SELECT i,((i*7919+31)+(i*641)%65521)&65535 FROM r;", 0, 0, 0));
    for (int i = 0; i < 3; ++i)
        CHECK_OK(sqlite3_prepare_v2(db, sql[i], -1, &queries[i], 0));
}

void bench_sqlite_close(void) {
    for (int i = 0; i < 3; ++i)
        CHECK_OK(sqlite3_finalize(queries[i]));
    CHECK_OK(sqlite3_close(db));
    CHECK_OK(sqlite3_shutdown());
}

static NOINLINE u64 execute(int index, int parameter) {
    if (!db)
        prepare();
    sqlite3_stmt *st = queries[index];
    CHECK_OK(sqlite3_bind_int(st, 1, parameter));
    if (sqlite3_step(st) != SQLITE_ROW || sqlite3_column_type(st, 0) != SQLITE_INTEGER)
        __builtin_trap();
    u64 result = (u64)sqlite3_column_int64(st, 0);
    if (sqlite3_step(st) != SQLITE_DONE)
        __builtin_trap();
    CHECK_OK(sqlite3_reset(st));
    return result;
}

static u64 sql_scan(const u8 *p, u32 n, u64 salt) {
    (void)p;
    (void)n;
    return execute(0, (int)(salt & 255) | 1);
}
static u64 sql_join(const u8 *p, u32 n, u64 salt) {
    (void)p;
    return execute(1, (int)(salt & (n - 1)));
}
static u64 sql_group(const u8 *p, u32 n, u64 salt) {
    (void)p;
    return execute(2, (int)(salt & (n / 4 - 1)));
}
WORKLOAD(sql_scan)
WORKLOAD(sql_join)
WORKLOAD(sql_group)
