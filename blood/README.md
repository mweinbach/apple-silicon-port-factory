# Apple Silicon Port Factory — Blood Workspace (`0.0.19`)

Incremental Blood `0.0.19` rewrite workspace living alongside the existing Rust `crates/`.
Target toolchain: **`blood 0.0.19`** (`PATH="$HOME/.blood/bin:$PATH"`), with Clang 16+ on macOS arm64 (default codegen targets `apple-m1`, macOS 15.0 deployment target).

```text
blood/
  workspace.blood          # members: ["packages/*"] — adding a package needs no edit here
  README.md                # these conventions
  packages/
    port-bytes/            # package "port_bytes" (shared bounds-checked binary primitives)
    <name>/                # one directory per universal Blood library or app
  native/                  # shared reference/companion C, ObjC, and ARM64 ASM shims (see below)
```

---

## 1. Workflow & Store Rules

Run all workspace commands **from `blood/`** (the directory containing `workspace.blood`):

```sh
cd blood
PATH="$HOME/.blood/bin:$PATH" blood check
PATH="$HOME/.blood/bin:$PATH" blood lint
PATH="$HOME/.blood/bin:$PATH" blood test
```

- **Never run `blood check`, `blood test`, or `blood load` inside a member directory** (`blood/packages/<name>`). Blood `0.0.19` writes `.blood/store-main/` into the current working directory instead of ascending to `blood/.blood/`, leaving a stray `<member>/.blood/` and causing cold recompiles. Scope a single package from `blood/` with its path (`blood test packages/port-bytes`) or unique name (`blood test port_bytes` — prefer the path if a short name collides with a `std` method such as `sub`).
- **No concurrent cold `blood` commands against the same `.blood/` store.** Warm read-only checks succeed concurrently, but concurrent cold `check` / `test` runs abort with exit `2` (`source was superseded by a newer owner` / `superseded K2 test selection`), and `--store-branch` does not work for parallel tests. Give every parallel worker its own **git worktree**, or pass a distinct `--db <dir>` for concurrent read-only tests. (`BLOOD_DAEMON=1` serializes calls via a `slots=1` resident daemon if desired.)
- **Inner loop vs. finish gate:** iterate with `blood test`; finish with `blood check`, `blood lint`, and `blood build` (for binaries/archives). Note `--frozen` fails if disk edits differ from the accepted store head.
- **Avoid test-name / function-name collisions:** `test "foo"` shares the enclosing namespace's symbol table with `fn foo` (`duplicate_definition`). Use descriptive multi-word test titles (e.g. `test "foo handles empty input"`).
- **Keep pure tests cacheable:** `str.clear()` demotes pure tests to uncacheable `HostEffectful`; use a fresh `let s: str = ""` or reuse `std.bytes.Bytes.clear()`. Put tests in sibling `*_tests.blood` files.
- **Package & namespace naming:** library manifests use `snake_case` `name` matching their `namespace` (for example, `blood/packages/port-bytes/package.blood` declares `name: "port_bytes"` for `namespace port_bytes`). App packages use `kebab-case` (for example, `port-runner`).
- **External `pkg/*` packages are not bundled offline.** `std-store` contains only `std`, `bind`, `cli`, and `ws` (offline signature indexes live under `~/.blood/default/share/skill/{std,pkg}.sig`). `blood pkg add <name>` fetches lazily from `anomalyco/blood` tag `v0.0.19` into `$XDG_CACHE_HOME/blood/pkgs` (default `~/.cache/blood/pkgs`). Note `core` is reserved (`blood_core` is the package name). Reuse `std.hash.{fnv1a, xxh64, crc32c}` and `std.compress.{deflate, gzip, zstd}` instead of rewriting them.

---

## 2. `package.blood` Templates

Note: Blood has no `no_ffi` manifest field. A pure, sandboxed library sets `caps: []` and omits `ffi:`.

### Pure library (zero FFI, zero host capabilities)

```blood
Package {
    name: "ms_cfb"
    version: "0.1.0"
    src: "."
    caps: []
    deps: [
        Dep { name: "port_bytes" }
    ]
}
```

### FFI library (libc, `@indirect` JIT, companion `.c`/`.m`/`.S`, frameworks)

```blood
Package {
    name: "x86_runtime"
    version: "0.1.0"
    src: "."
    deps: [
        Dep { name: "port_bytes" }
    ]
    ffi: Ffi {
        symbols: [
            "mmap"
            "munmap"
            "mprotect"
            "pthread_jit_write_protect_np"
            "sys_icache_invalidate"
            "@indirect"
            "aspf_rt_*"
            "blood_rt_*"
        ]
        common: Link {
            include_dirs: ["native"]
        }
        macos: Link {
            c_sources: ["native/mem.c", "native/trampoline.S", "native/darwin_bridge.m"]
            c_flags: ["-O2", "-fobjc-arc", "-Wall", "-Wextra"]
            frameworks: ["Foundation", "Metal"]
        }
    }
}
```

- Relative `.Path { path: "../port-bytes" }` and omitted-`source` `Dep { name: "port_bytes" }` both work inside `workspace.blood`; `.Path` outside a workspace is rejected.
- `Ffi {}` alone is sufficient when a package only uses `std.os.Libc`.
- Custom `extern service`s are **not** auto-wired by `needs { ... }` on `main()`; always wire them explicitly with `provide { MyService } { ... }` inside `main()` and `test` blocks.
- Keep native source paths inside the package directory (`c_flags` / `c_sources` reject paths escaping the package root). For shared headers/shims tracked in `blood/native/`, either place the shim inside the owning FFI package's `native/` subdir (recommended) or copy/wrap it in a dedicated FFI package that other packages depend on.

### Consumer of an FFI package (app or library)

Even for a **local workspace member**, any package that calls into an FFI member must set `allow_ffi: true` on its `Dep` (it does **not** need its own `ffi:` field to `provide` the dependency's `extern service` or build an executable — **while it remains a workspace root**).

- **Non-root FFI-consuming workspace members:** once **any** other workspace member lists `P` in `deps`, Blood `0.0.19` stops treating `P` as a root; if `P`'s tests `provide` a dependency's `extern service` (e.g. `port_guest_mem.GuestMemSys`), `P` must also declare `ffi: Ffi { symbols: [] }` (keeps `caps: []`, zero C symbols, zero `libs`/`frameworks`, `--emit staticlib`-safe; `test_caps: [.Ffi]` is invalid) **and** be reachable from a workspace root via `Dep { ..., allow_ffi: true }` edges (set `allow_ffi: true` on every dependent's `Dep` to `P`).

```blood
Package {
    name: "port-runner"
    version: "0.1.0"
    entry: "port_runner.main"
    deps: [
        Dep { name: "port_bytes" }
        Dep { name: "x86_runtime", source: .Path { path: "../x86-runtime" }, allow_ffi: true }
    ]
}
```

---

## 3. Verified Blood `0.0.19` Systems & FFI Rules

1. **Unaligned `Ptr` UB hazard:** `std.ffi.Ptr.read<T>` and `std.ffi.MutPtr.write<T>` emit **naturally aligned** LLVM loads/stores (`align 2`, `align 4`, `align 8`), even though ARM64 hardware and `blood test --ubsan` may pass silently. On unaligned x86-64 guest addresses that is LLVM UB under `-O3` (and `Ptr.read(0)` traps `requires_violation` with exit `101`).
   - For slices, use **`port_bytes`** (or `std.bytes.load_*_le` / `store_*_le_slice`, verified `align 1`).
   - For raw `u64` guest pointers, use a companion C helper doing `memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v))` (or byte-by-byte `Ptr<u8>`).
   - Use `@ptr data: [u8]` on an `extern service` op to pass a single `const uint8_t *` (without `@ptr`, `[T]` passes `(ptr, size_t)`).

2. **Nested `provide` for `@indirect`:** An `extern service` containing `@indirect` operations requires `std.Unsafe` in an **enclosing** `provide` block — combining both in one `provide` fails with a misleading `service_wiring` error:
   ```blood
   provide { std.Unsafe } {
       provide { SysMem } {
           // SysMem.call_u64_u64(jit_ptr, 41)
       }
   }
   ```
   List `"@indirect"` literally in `ffi.symbols` (no `*` wildcard covers it). `@export` functions cannot declare `needs` on an `@indirect` service; `provide` it inside the `@export` body instead.

3. **Objective-C (`@objc` / `@objc_class`):**
   - Opaque handle structs passed to `@objc` or returned as `Option<Id>` **must** keep their pointer field private (`@repr(transparent) @derive(Copy) pub struct Id { priv raw: u64 }`, or use `pkg/objc`'s `Id<T>`/`Retained<T>`). A `pub raw: u64` passes `check` and fails lowering with `[lower] unsupported effects`.
   - Using `@objc` alone omits `__DATA_CONST,__objc_imageinfo`, causing `dyld` to skip selector fixups (`NSForwarding` `SIGABRT`). Always either depend on `pkg/objc` (wiring `objc.TryRuntime`) or include at least one `.m` source file in `c_sources`.

4. **`@export` dead-stripping:** In `blood test` and `--emit exe`, `@export("sym")` functions unreferenced from Blood are dead-stripped, causing undefined-symbol link errors when referenced from companion `.c` code. Anchor them via `@c_symbol("sym")` in an `extern service`. (`--emit staticlib` and `--emit cdylib` automatically root all `@export`s.)

5. **`staticlib` / `cdylib` incremental builds (linking into Rust or C):**
   - Always pass a **unique `--rt-prefix <name>`** (no trailing `_`, matches `[A-Za-z][A-Za-z0-9_]{0,31}`) to `blood build <pkg> --emit staticlib --emit-header <out.h> -o lib<name>.a`. Without `--rt-prefix`, linking two Blood archives fails with duplicate internal symbols; with distinct prefixes, Blood prelinks a single `prelink.o` exposing only `@export` functions and the 5 `<prefix>_*` runtime hooks.
   - `staticlib` **refuses** any `Link` block containing `libs`, `lib_dirs`, `frameworks`, or `ld_flags`. Omit those from the `staticlib` package manifest (`.c`/`.m`/`.S` `c_sources` and `c_flags` still compile into `.a`) and pass `-l` / `-framework` flags from Cargo `build.rs` or `clang` — or emit `--emit cdylib` (which allows `frameworks` and hides the runtime).
   - When linking from Rust (`rustc` / `cargo`), set `MACOSX_DEPLOYMENT_TARGET=15.0` to match Blood's deployment target.
   - For long-lived foreign threads calling into a Blood library, call `<prefix>_thread_enter()` (returns `i32`) on entry and `<prefix>_thread_leave()` on exit so thread-local arenas are released cleanly.

6. **`Ffi` platform keys & flag allowlists:**
   - `Ffi` accepts only `common`, `macos`, `linux`, and `windows` (**no `ios` or `darwin` field**). Put shared Apple settings under `macos:` and split macOS-only code (e.g. AppKit) into separate packages.
   - `Link.c_sources` accepts `.c`, `.m`, `.mm`, `.cpp`, `.S`, and `.s` (C++ stdlib needs `libs: ["c++"]`).
   - Allowed `c_flags` include `-O*`, `-g`, `-std=c11`/`c23`/`c++20`, `-fobjc-arc`, `-fPIC`, `-Wall`, `-Wextra`, `-Wno-*`, `-D*`, `-U*`, `-I*`, `-pthread`. Rejected: `-fno-exceptions`, `-fno-rtti`, `-fvisibility=hidden`, `-march=*`, `-mcpu=*`, `-mmacosx-version-min=*`, `-Xclang`, `-x`, `-isystem`.
   - Allowed `ld_flags` include `-pthread`, `-L<dir>`, `-Wl,-rpath,<dir>`. Rejected: `-lm` (use `libs`), `-framework` (use `frameworks`), `-ObjC`, `-Wl,-dead_strip`, `-Wl,-undefined,dynamic_lookup`, `-Wl,-exported_symbols_list,...`.

7. **Security rule (TLS & cryptography):** Blood `0.0.19` warns that `pkg/tls`, `std.crypto`, BLAKE3 in `std.hash`, and `pkg/{bls,jwt,kzg,merkle,secp256k1}` are **unaudited — never use them for Schannel, certificate validation, or any production cryptography**. Back `secur32`/`crypt32`/TLS with Apple `Security.framework` / `Network.framework` (or an audited C TLS library).

8. **Missing language features & companion shims (`blood/native/`):**
   Blood `0.0.19` does **not** have inline `asm!`, `extern "win64"`, `@repr(C, packed)` (`@repr(C, nopad)` only asserts zero padding during lowering and does **not** pack), `offset_of`, `u128`/`i128` primitives (use `pkg/uint` or `std.u64.Wide`), `Atomic.fetch_xor` (use a CAS loop), mutable `static`/`global`/`thread_local`, `const Atomic`, or detached OS threads (`scope`/`fork` are strictly scoped).
   - Keep ARM64 trampolines, Win64↔AAPCS64 thunks, `CONTEXT`/SEH capture, `cntvct_el0`, Mach exception handlers, signal-safe glue (`@c_fn("sym", signal_safe: true)` + `@c_symbol`), `_Thread_local` / `pthread_key_*` slots, `pthread_create` guest threads, and thin Metal 4 / AppKit / CoreAudio / HID / VideoToolbox bridges in small companion `.c`/`.m`/`.S` files under `native/` (named `aspf_<area>_*` to avoid symbol collisions).
   - Use `@overflow(wrap)` on functions doing wrapping arithmetic or masked shifts (division by zero and `MIN / -1` still trap).

---

## 4. Repository Rules

- **Zero personal paths or Steam64 IDs:** never put `/Users/<name>`, `/Volumes/<name>`, or personal Steam64 IDs in code, manifests, or docs. Use `$HOME` or repo-relative paths.
- **Keep `blood/packages/` strictly game-agnostic:** no game-specific virtual addresses, game names, autoplay bots, or engine-specific asset parsers. Per-game config belongs in `games/<id>/game.toml` and hook interfaces.
- **Match real specs, wire formats, and OS/hardware ABIs — NOT Rust bugs or quirks:** when porting from `crates/`, preserve only external format/ABI compatibility (PE32+, MS-CFB, DXBC, DXIL, SPIR-V, AOT, Win64, ARM64, Wwise) and fix latent bugs, unchecked overflows, silent offset truncation, unvalidated reserved bits, or upstream library quirks cleanly in Blood (documenting the fix in the commit/summary).
- **Honest errors and stubs:** never fake success or silently swallow failures. Return explicit typed errors (or documented Windows failure codes) and keep unimplemented paths visible.
- **Zero warnings & clean commits:** fix all compiler and `blood lint` findings before committing; never commit `.blood/`, build binaries, `.o`/`.a`/`.dylib` artifacts, or copyrighted game files.
- **Clean up worktrees as you go:** each parallel worker operates in its own isolated git worktree/branch and removes temporary probe directories and finished worktrees once merged.
