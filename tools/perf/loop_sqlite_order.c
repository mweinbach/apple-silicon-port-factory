// Exercise one SQLite statement with the same integer values and exactly
// half the CASE outcomes on each arm. Only the order of the values changes.
#include "loop_driver.h"
#include "sqlite3.h"
#define STRINGIFY_(x) #x
#define STRINGIFY(x) STRINGIFY_(x)
#define N STRINGIFY(ELEMENTS)
#define START 262144
#define FIRST STRINGIFY(START)
#define CHECK_OK(x) do { if ((x) != SQLITE_OK) __builtin_trap(); } while (0)

static _Alignas(64) u8 heap[32 << 20];
static sqlite3 *db;
static sqlite3_stmt *query;

static void prepare(void) {
    CHECK_OK(sqlite3_config(SQLITE_CONFIG_HEAP, heap, (int)sizeof(heap), 64));
    CHECK_OK(sqlite3_open(":memory:", &db));
    // Three contiguous rowid ranges. Keep every rowid and every value in
    // the same respective encoding width, even at 65,536 rows per range.
    CHECK_OK(sqlite3_exec(db,
        "CREATE TABLE t(k INTEGER PRIMARY KEY, v INTEGER NOT NULL);"
        "WITH RECURSIVE r(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM r WHERE i<" N "-1)"
        "INSERT INTO t SELECT " FIRST "+i,65536+i FROM r"
        " UNION ALL SELECT " FIRST "+" N "+i,65536+i/2+(i&1)*(" N "/2) FROM r"
        " UNION ALL SELECT " FIRST "+2*" N "+i,65536+((2*i*i+i)&(" N "-1)) FROM r;",
        0, 0, 0));
    // Weight the result by position so binding the wrong range fails even
    // though all three multisets match. No sort or setup in the timed loop.
    CHECK_OK(sqlite3_prepare_v2(db,
        "SELECT sum((k-?1+1)*CASE WHEN v<65536+" N "/2 THEN v*17 ELSE v*23 END)"
        " FROM (SELECT k,v FROM t WHERE k>=?1 ORDER BY k LIMIT " N ")",
        -1, &query, 0));
}

void bench_sqlite_close(void) {
    if (sqlite3_stmt_status(query, SQLITE_STMTSTATUS_SORT, 0) != 0)
        __builtin_trap();
    CHECK_OK(sqlite3_finalize(query));
    CHECK_OK(sqlite3_close(db));
    CHECK_OK(sqlite3_shutdown());
}

static NOINLINE u64 scan(int start) {
    if (!db)
        prepare();
    CHECK_OK(sqlite3_bind_int(query, 1, START + start));
    if (sqlite3_step(query) != SQLITE_ROW || sqlite3_column_type(query, 0) != SQLITE_INTEGER)
        __builtin_trap();
    u64 result = (u64)sqlite3_column_int64(query, 0);
    if (sqlite3_step(query) != SQLITE_DONE)
        __builtin_trap();
    CHECK_OK(sqlite3_reset(query));
    return result;
}

static u64 sql_ordered(const u8 *p, u32 n, u64 salt) {
    (void)p;
    (void)n;
    (void)salt;
    return scan(0);
}

static u64 sql_alternating(const u8 *p, u32 n, u64 salt) {
    (void)p;
    (void)salt;
    return scan((int)n);
}

static u64 sql_permuted(const u8 *p, u32 n, u64 salt) {
    (void)p;
    (void)salt;
    return scan((int)(2 * n));
}

WORKLOAD(sql_ordered)
WORKLOAD(sql_alternating)
WORKLOAD(sql_permuted)
