#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <stddef.h>

// Legacy _iobuf is 48 bytes on Win64, including the inline stream counter.
typedef struct {
    char *ptr;
    int cnt;
    char *base;
    int flag;
    int file;
    int charbuf;
    int bufsiz;
    char *tmpfname;
} LegacyFile;
_Static_assert(sizeof(LegacyFile) == 48 && offsetof(LegacyFile, file) == 28, "Win64 stream layout");

typedef LegacyFile *(__cdecl *Iob)(void);
typedef int(__cdecl *Temp)(LegacyFile **);
typedef int(__cdecl *FileFn)(LegacyFile *);
typedef void(__cdecl *Clear)(LegacyFile *);
typedef int(__cdecl *Flsbuf)(int, LegacyFile *);
typedef void(__cdecl *Setbuf)(LegacyFile *, char *);
typedef int(__cdecl *Seek)(LegacyFile *, int64_t, int);
typedef int64_t(__cdecl *Tell)(LegacyFile *);
typedef size_t(__cdecl *Read)(void *, size_t, size_t, size_t, LegacyFile *);
typedef int(__cdecl *WidePrint)(LegacyFile *, const wchar_t *, ...);
typedef int(__cdecl *Setmode)(int, int);

static int exercise(const char *name) {
    HMODULE mod = LoadLibraryA(name);
    CHECK(mod);
    Iob iob = (Iob)GetProcAddress(mod, "__iob_func");
    Temp make = (Temp)GetProcAddress(mod, "tmpfile_s");
    FileFn close_file = (FileFn)GetProcAddress(mod, "fclose");
    FileFn read_byte = (FileFn)GetProcAddress(mod, "_filbuf");
    FileFn descriptor = (FileFn)GetProcAddress(mod, "_fileno");
    Flsbuf write_byte = (Flsbuf)GetProcAddress(mod, "_flsbuf");
    Flsbuf unget = (Flsbuf)GetProcAddress(mod, "ungetc");
    Clear clear = (Clear)GetProcAddress(mod, "clearerr");
    FileFn failed = (FileFn)GetProcAddress(mod, "ferror");
    FileFn eof = (FileFn)GetProcAddress(mod, "feof");
    Setbuf buffer = (Setbuf)GetProcAddress(mod, "setbuf");
    Seek seek = (Seek)GetProcAddress(mod, "_fseeki64");
    Tell tell = (Tell)GetProcAddress(mod, "_ftelli64");
    Read read_secure = (Read)GetProcAddress(mod, "fread_s");
    WidePrint write_wide = (WidePrint)GetProcAddress(mod, "fwprintf_s");
    Setmode setmode = (Setmode)GetProcAddress(mod, "_setmode");
    CHECK(iob && make && close_file && read_byte && descriptor && write_byte);
    CHECK(buffer && seek && tell && read_secure && write_wide && setmode);
    CHECK(unget && clear && failed && eof);
    LegacyFile *standard = iob();
    CHECK(standard && (void *)standard == (void *)GetProcAddress(mod, "_iob"));
    CHECK(standard[0].file == 0 && standard[1].file == 1 && standard[2].file == 2);

    LegacyFile *fp = NULL;
    CHECK(make(&fp) == 0 && fp);
    CHECK(setmode(descriptor(fp), 0x8000) != -1);
    buffer(fp, NULL);
    fp->cnt = 1234;
    CHECK(write_byte(0x1ff, fp) == 255 && fp->cnt == 0);
    CHECK(fp->bufsiz == 2 && fp->base == (char *)&fp->charbuf);
    fp->cnt = -1;
    CHECK(write_byte(0x141, fp) == 'A' && fp->cnt == 0);
    CHECK(seek(fp, 0, SEEK_SET) == 0);
    CHECK(read_byte(fp) == 255);
    CHECK(write_byte('!', fp) == -1 && failed(fp) && (fp->flag & 0x20));
    clear(fp);
    CHECK(!failed(fp) && !(fp->flag & 0x20));
    CHECK(read_byte(fp) == 'A');
    CHECK(read_byte(fp) == -1 && eof(fp) && (fp->flag & 0x10));
    CHECK(unget('z', fp) == 'z' && !eof(fp) && !(fp->flag & 0x10));
    CHECK(read_byte(fp) == 'z' && read_byte(fp) == -1);
    CHECK(write_byte('!', fp) == '!' && !eof(fp));
    CHECK(close_file(fp) == 0);

    fp = NULL;
    CHECK(make(&fp) == 0 && fp);
    CHECK(setmode(descriptor(fp), 0x8000) != -1);
    CHECK(write_wide(fp, L"<%s:%u>", L"Hi", 7u) == 6);
    CHECK(tell(fp) == 12);
    CHECK(seek(fp, 0, SEEK_SET) == 0);
    uint64_t unaligned[2];
    memset(unaligned, 0xcc, sizeof(unaligned));
    unsigned char *bytes = (unsigned char *)unaligned;
    CHECK(read_secure(bytes + 1, 12, 2, 6, fp) == 6);
    CHECK(bytes[0] == 0xcc && bytes[13] == 0xcc);
    CHECK(!memcmp(bytes + 1, L"<Hi:7>", 12));
    CHECK(close_file(fp) == 0);
    CHECK(FreeLibrary(mod));
    return 0;
}

int main(void) {
    CHECK(!exercise("msvcr80.dll"));
    CHECK(!exercise("msvcr90.dll"));
    CHECK(!exercise("msvcr100.dll"));
    CHECK(!exercise("msvcr110.dll"));
    CHECK(!exercise("msvcr120.dll"));
    puts("PASS legacy_stdio");
    return 0;
}
