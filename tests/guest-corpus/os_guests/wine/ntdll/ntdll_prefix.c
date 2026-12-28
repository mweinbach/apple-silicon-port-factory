#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    USHORT len, max;
    char *buf;
} counted;
typedef void(WINAPI *init_fn)(void *);
typedef BOOLEAN(WINAPI *insert_fn)(void *, const counted *, void *);
typedef void *(WINAPI *find_fn)(void *, const counted *);
typedef void(WINAPI *remove_fn)(void *, void *);
_Static_assert(sizeof(counted) == 16, "STRING");

static void *readp(unsigned char *at) {
    void *value;
    memcpy(&value, at, sizeof value);
    return value;
}

#define EXPECT(text, ptr)                                                     \
    do {                                                                      \
        counted query = {sizeof(text) - 1, sizeof(text) - 1, (char *)(text)}; \
        CHECK(find(table, &query) == (ptr));                                  \
    } while (0)

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    init_fn init = (init_fn)(void *)GetProcAddress(ntdll, "PfxInitialize");
    insert_fn insert = (insert_fn)(void *)GetProcAddress(ntdll, "PfxInsertPrefix");
    find_fn find = (find_fn)(void *)GetProcAddress(ntdll, "PfxFindPrefix");
    remove_fn erase = (remove_fn)(void *)GetProcAddress(ntdll, "PfxRemovePrefix");
    CHECK(init && insert && find && erase);
    unsigned char storage[18], records[7][50], strings[7][18];
    unsigned char *table = storage + 1;
    void *entry[7];
    const counted *key[7];
    char *names[7] = {"\\alpha", "\\alpha\\beta",      "\\alpha\\delta", "\\alpha\\beta\\child", "\\Alpha",
                      "\\",      "\\alpha\\beta-extra"};
    memset(storage, 0xa5, sizeof storage);
    memset(records, 0xa5, sizeof records);
    memset(strings, 0xa5, sizeof strings);
    SetLastError(0x1881);
    init(table);
    EXPECT("\\alpha", NULL);
    for (int i = 0; i < 7; ++i) {
        entry[i] = records[i] + 1;
        USHORT length = (USHORT)strlen(names[i]);
        if (i == 6)
            length -= 6; /* A counted duplicate with extra bytes. */
        counted input = {length, length, names[i]};
        memcpy(strings[i] + 1, &input, sizeof input);
        key[i] = (const counted *)(strings[i] + 1);
        if (i < 5) {
            CHECK(insert(table, key[i], entry[i]) == 1);
            CHECK(readp(records[i] + 41) == key[i]);
        }
    }
    CHECK(!insert(table, key[6], entry[6]));
    EXPECT("\\alpha", entry[0]);
    EXPECT("\\alph", NULL);
    EXPECT("\\alphabet", NULL);
    EXPECT("\\ALPHA", NULL);
    EXPECT("\\Alpha\\beta", entry[4]);
    EXPECT("\\alpha\\betamax", entry[0]);
    EXPECT("\\alpha\\beta", entry[1]);
    EXPECT("\\alpha\\beta\\child\\a", entry[3]);
    EXPECT("\\alpha\\delta\\more", entry[2]);
    erase(table, entry[3]);
    EXPECT("\\alpha\\beta\\child\\a", entry[1]);
    erase(table, entry[1]);
    EXPECT("\\alpha\\beta\\child\\a", entry[0]);
    CHECK(insert(table, key[6], entry[6]));
    EXPECT("\\alpha\\beta\\new", entry[6]);
    CHECK(insert(table, key[5], entry[5]));
    EXPECT("\\other", entry[5]);
    EXPECT("\\", entry[5]);
    for (int i = 0; i < 7; ++i) {
        if (i != 1 && i != 3)
            erase(table, entry[i]);
        CHECK(records[i][0] == 0xa5 && records[i][49] == 0xa5);
        CHECK(strings[i][0] == 0xa5 && strings[i][17] == 0xa5);
    }
    EXPECT("\\alpha\\delta", NULL);
    CHECK(storage[0] == 0xa5 && storage[17] == 0xa5);
    CHECK(GetLastError() == 0x1881);
    puts("PASS ntdll_prefix");
    return 0;
}
