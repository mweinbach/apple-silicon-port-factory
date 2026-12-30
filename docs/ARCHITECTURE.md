# Find the code for a change

The runtime maps a Windows PE image, resolves its imports and executes translated
x86-64 instructions on Apple Silicon. Handles and callbacks cross the guest ABI
in the runner. Graphics and audio packages send work to the device. The factory
CLI audits inputs and packages the result. Game manifests select these services.

| If you are changing | Start here | First check |
|---|---|---|
| DLL routing or import lookup | [Manifest](../blood/packages/port-manifest/) → [Win32 registry](../blood/packages/win32-abi-core/registry.blood) → [PE mapper](../blood/packages/port-mapper/) | `./dev test win32-abi-core` |
| Implemented exports or provider limits | [Export ownership](../db/README.md) · [shard definitions](../blood/data/win32_shards.json) | `./dev catalogs check` and a focused provider test |
| Interpreter, JIT or AOT | [IR](../blood/packages/x86-ir/) → [execution](../blood/packages/x86-exec/) → [JIT](../blood/packages/x86-jit/) | `./dev test x86-ir` |
| Guest execution, host calls or process state | [Runner guide](../blood/packages/port-runner/README.md) | `./dev test port-runner-config` for config only. Test the full runner for dispatch. |
| D3D12, mapping and shader conversion | [D3D12](D3D12.md) · [Shaders](SHADERS.md) | Test the touched layer, then run the appropriate replay or guest gate |
| Static evidence and SDK contents | [Catalogs](../db/README.md) · [release process](RELEASE.md) | `./dev test factory-catalogs` and `./dev test port-factory` |

## Navigate without moving packages

`./dev packages win32-ntdll-c` shows a package, its dependencies, and its immediate
consumers. `./dev packages --reverse x86-cpu` follows callers. Use `--json` for
tooling, or `./dev packages --html out/reports/workspace.html` for local search.
The HTML file is self-contained. Choose a new filename for each saved snapshot.

The compiler discovers `blood/packages/*`. Paths also participate in the build
scripts, shard ABI, iOS shadow workspace, code generators and source links.
Preserve those directories. Small focused libraries can be tested in isolation.
A change to a generated shard belongs in the manifest or its generator.

<!-- workspace:begin -->

The workspace has **321 packages** and 1,791 declared direct dependencies.
The domain columns below follow the Win32 shard manifest. Other groups use package prefixes.

| Subsystem | Packages | Examples |
|---|---:|---|
| CPU and translation | 20 | [port-guest-mem](../blood/packages/port-guest-mem/), [x86-ir](../blood/packages/x86-ir/), [x86-eh](../blood/packages/x86-eh/) |
| Factory and reports | 8 | [factory-catalogs](../blood/packages/factory-catalogs/), [factory-doctor](../blood/packages/factory-doctor/), [factory-bundle](../blood/packages/factory-bundle/) |
| GPU backends | 19 | [metal-core](../blood/packages/metal-core/), [port-metal4](../blood/packages/port-metal4/), [d3d12-types](../blood/packages/d3d12-types/) |
| Media | 6 | [bink2-vt](../blood/packages/bink2-vt/), [bink2-codec](../blood/packages/bink2-codec/), [wwise-format](../blood/packages/wwise-format/) |
| PE loading, runtime and utilities | 15 | [port-bytes](../blood/packages/port-bytes/), [pe-image](../blood/packages/pe-image/), [port-manifest](../blood/packages/port-manifest/) |
| Shaders | 20 | [shader-types](../blood/packages/shader-types/), [dxbc-core](../blood/packages/dxbc-core/), [shader-tools](../blood/packages/shader-tools/) |
| Win32 APIs | 214 | [win32-abi-core](../blood/packages/win32-abi-core/), [win32-rt-base](../blood/packages/win32-rt-base/), [win32-bcrypt](../blood/packages/win32-bcrypt/) |
| Win32 domain archives | 19 | [win32-shard-audio](../blood/packages/win32-shard-audio/), [win32-shard-codecs](../blood/packages/win32-shard-codecs/), [win32-shard-combase](../blood/packages/win32-shard-combase/) |

**19 domain archives** compile 149 leaf packages. The runner also links direct providers.

| Domain | Static library package | Leaves |
|---|---|---:|
| audio | [win32-shard-audio](../blood/packages/win32-shard-audio/) | 7 |
| codecs | [win32-shard-codecs](../blood/packages/win32-shard-codecs/) | 6 |
| combase | [win32-shard-combase](../blood/packages/win32-shard-combase/) | 8 |
| data | [win32-shard-data](../blood/packages/win32-shard-data/) | 6 |
| diag | [win32-shard-diag](../blood/packages/win32-shard-diag/) | 7 |
| dotnet | [win32-shard-dotnet](../blood/packages/win32-shard-dotnet/) | 7 |
| gdi-d2d | [win32-shard-gdi-d2d](../blood/packages/win32-shard-gdi-d2d/) | 10 |
| gfx | [win32-shard-gfx](../blood/packages/win32-shard-gfx/) | 6 |
| kernel | [win32-shard-kernel](../blood/packages/win32-shard-kernel/) | 7 |
| mf | [win32-shard-mf](../blood/packages/win32-shard-mf/) | 7 |
| net | [win32-shard-net](../blood/packages/win32-shard-net/) | 8 |
| netras | [win32-shard-netras](../blood/packages/win32-shard-netras/) | 9 |
| ntdll | [win32-shard-ntdll](../blood/packages/win32-shard-ntdll/) | 10 |
| ole | [win32-shard-ole](../blood/packages/win32-shard-ole/) | 8 |
| shell | [win32-shard-shell](../blood/packages/win32-shard-shell/) | 10 |
| sysadmin | [win32-shard-sysadmin](../blood/packages/win32-shard-sysadmin/) | 8 |
| user32 | [win32-shard-user32](../blood/packages/win32-shard-user32/) | 9 |
| win32u | [win32-shard-win32u](../blood/packages/win32-shard-win32u/) | 8 |
| winstor | [win32-shard-winstor](../blood/packages/win32-shard-winstor/) | 8 |

<!-- workspace:end -->

Rebuild the table with `./dev packages --write`. CI runs `./dev packages --check`.
Historical verification counts live with their original test records.
