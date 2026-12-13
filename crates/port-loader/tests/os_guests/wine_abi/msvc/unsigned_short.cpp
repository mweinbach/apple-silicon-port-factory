// MSVC x64 generated VC6 char_traits<unsigned short> member vs non-member names.
// Calls through the same object and same destination type. The member consumes
// the whole number. The free function extracts one character.
using Dword = unsigned long;
#define IMPORT __declspec(dllimport)
extern "C" {
IMPORT void *LoadLibraryA(const char *);
IMPORT void *GetProcAddress(void *, const char *);
IMPORT void *GetStdHandle(Dword);
IMPORT int WriteFile(void *, const void *, Dword, Dword *, void *);
IMPORT __declspec(noreturn) void ExitProcess(Dword);
}
template <unsigned N> static void say(const char (&text)[N]) {
    Dword written;
    WriteFile(GetStdHandle(Dword(-11)), text, N - 1, &written, nullptr);
}
[[noreturn]] __declspec(noinline) static void fail(unsigned line) {
    char text[] = "FAIL msvcp_unsigned_short 000\n";
    constexpr unsigned i = sizeof(text) - 5;
    text[i] = char('0' + line / 100 % 10);
    text[i + 1] = char('0' + line / 10 % 10);
    text[i + 2] = char('0' + line % 10);
    say(text);
    ExitProcess(line);
}
#define CHECK(expr)         \
    do {                    \
        if (!(expr))        \
            fail(__LINE__); \
    } while (0)
template <class T> static T load(void *dll, const char *name) {
    void *ptr = GetProcAddress(dll, name);
    CHECK(ptr);
    return reinterpret_cast<T>(ptr);
}

namespace std {
template <class T> struct char_traits {};
template <class T, class Traits = char_traits<T>> class basic_istream {
    alignas(8) unsigned char state[112];

  public:
    IMPORT basic_istream &operator>>(unsigned short &);
    unsigned char *bytes() {
        return state;
    }
};
template <class T, class Traits> IMPORT basic_istream<T, Traits> &operator>>(basic_istream<T, Traits> &, T &);
} // namespace std
using Input = std::basic_istream<unsigned short>;
static_assert(sizeof(Input) == 112);
#define BUF "?$basic_streambuf@GU?$char_traits@G@std@@"
#define IN "?$basic_istream@GU?$char_traits@G@std@@@std@@"
extern "C" void entry() {
    void *dll = LoadLibraryA("msvcp60.dll");
    CHECK(dll);
    auto buf_ctor = load<void *(*)(void *)>(dll, "??0" BUF "@std@@IEAA@XZ");
    auto buf_dtor = load<void (*)(void *)>(dll, "??1" BUF "@std@@UEAA@XZ");
    auto setg = load<void (*)(void *, unsigned short *, unsigned short *, unsigned short *)>(
        dll, "?setg@" BUF "@std@@IEAAXPEAG00@Z");
    auto gptr = load<unsigned short *(*)(void *)>(dll, "?gptr@" BUF "@std@@IEBAPEAGXZ");
    auto ctor = load<void *(*)(void *, void *, unsigned char, int)>(dll, "??0" IN "QEAA@PEAV" BUF "@1@_N@Z");
    auto dtor = load<void (*)(void *)>(dll, "??_D" IN "QEAAXXZ");
    unsigned short source[] = {' ', '6', '5', '5', '3', '5', ' ', '1', '2', '3', '!'};
    alignas(8) unsigned char storage[106];
    storage[0] = storage[105] = 0x77;
    void *buf = storage + 1;
    Input in;
    CHECK(buf_ctor(buf) == buf);
    setg(buf, source, source, source + 11);
    CHECK(ctor(in.bytes(), buf, 0, 1) == &in);
    unsigned short value = 0;
    CHECK(&in.operator>>(value) == &in && value == 65535 && gptr(buf) == source + 6);
    CHECK(&std::operator>>(in, value) == &in && value == '1' && gptr(buf) == source + 8);
    CHECK(&in.operator>>(value) == &in && value == 23 && gptr(buf) == source + 10);
    CHECK(&std::operator>>(in, value) == &in && value == '!' && gptr(buf) == source + 11);
    dtor(&in);
    buf_dtor(buf);
    CHECK(storage[0] == 0x77 && storage[105] == 0x77);
    say("PASS msvcp_unsigned_short\n");
    ExitProcess(0);
}
