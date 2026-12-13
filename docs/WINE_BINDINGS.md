# Wine 12 binding coverage

The previous pass used [Wine 11.23](https://github.com/wine-mirror/wine/tree/wine-11.23).
This refresh uses [12.0-rc2](https://github.com/wine-mirror/wine/tree/wine-12.0-rc2)
as a source and ABI reference. The runtime implements the bindings in Rust and runs without
a Wine installation. The [fetch and audit commands](THIRD_PARTY.md#wine-reference-and-export-audit)
pin both revisions and keep the optional reference checkout outside version control.

## What changed

The upstream x64 declaration comparison found 16 changes across GDI+, six VCOMP versions
and FWPUCLNT. The much larger project change fills existing gaps, adds forwards to shared
implementations and corrects DLL routing. Examples include COM automation and RPC marshalling,
CRT and NT helpers, shell registry views, common controls, GDI+ regions, image lists, input,
file operations and resource enumeration.

The baseline is the committed tree at `990730d3a`. It excludes unrelated local changes.

| Measure | Before | After |
|---|---:|---:|
| Catalog rows, including repeated names at different ordinals | 19,710 | 23,944 |
| Distinct DLL and name pairs | 19,615 | 23,849 |
| DLLs with direct tables | 527 | 537 |
| Fixed DLL and ordinal pairs in the runtime | 1,783 | 3,015 |
| Fixed runtime slots missing from the TSV | 98 | 0 |

Of the 4,234 additional DLL and name pairs, 4,116 did not resolve before this change.
The remaining 118 used an alias or fallback. **All 4,234 now have direct entries.**
The additions include 3,005 distinct new symbol spellings. Counts include forwards,
A/W variants and repeated names across versions. A successful lookup alone says
nothing about which operations the function supports.

The previous catalog recorded 1,685 ordinal slots. The scanner now detects all 98
existing MAPISTUB slots it missed, as well as inline USER32 ordinals. The runtime
gained 1,240 slots and dropped eight incorrect assignments. It retains all previously
bound names. USER32 #2521 resolves to `GetProcessUIContextInformation` and UXTHEME
#61 to `OpenThemeDataEx`. The MSI query and record APIs use #110 through #125.
MSI #126 and #127 no longer invoke record setters. The other six retired numbers
belong to common controls and remain available from COMCTL32. Ten WLDAP32 slots
now use Wine's undecorated spellings. The ANSI names remain available.

Across 453 catalog DLLs with a matching Wine spec, the audit found 2,275 bound
public names with explicit ordinals and **zero missing or conflicting slots**.
Another 84 DLLs have no corresponding literal spec. This check does not assign
numbers to automatic exports or prove alias behavior. For scale, 20,063 of the
36,523 public named x64 declarations in those specs have direct entries. A name
outside that count may still resolve through a forward or a fallback.

## Compatibility boundaries

SHCore, SHLWAPI, WinINet, Userenv, Comctl32 and five XInput variants now have
their own tables. This removes 585 accidental name lookups and 19 ordinal lookups
inherited through broad aliases. None of those 585 names appears in the corresponding
Wine x64 export list. For example, an older XInput version no longer acquires all the
functions of XInput 1.4. Legacy CRTs route `wcstok` to the two-argument implementation
with thread-local continuation. UCRT keeps its explicit third context argument.
API-set contract presence and resolution of an individual export are separate checks.

An available export may reject an unsupported operation. Socket security requests cannot
install IPsec policy through the POSIX backend. The local installer and device queries do
not install drivers or execute MSI patches. Resource enumeration reads the mapped PE and
does not search satellite MUI packages. Buffered painting requires a readable GDI surface.
The file loader supports static ICO and CUR frames through the guest filesystem, including
DIB and PNG payloads. Animated RIFF cursors and forced monochrome conversion from files
return an error. Tests on a memory DC do not establish display driver or hardware behavior.

## How to check a change

1. Run the [reference audit](THIRD_PARTY.md#wine-reference-and-export-audit) to compare
   x64 declarations and explicit ordinals. The static report uses literal DLL names.
   Use `python3 tools/wine_exports.py --check-bound-ordinals` to flag missing
   or conflicting fixed slots for public named exports across all matching DLLs.
2. Regenerate the TSV with `cargo opsdb -- win32-sync`, then run `cargo opsdb -- doctor`.
   The scanner's implementation label describes source markers only.
3. Run [export_catalog](../crates/win32-rt/tests/export_catalog.rs) to check the built
   registry against the catalog in both directions, including ordinal target addresses.
4. Run the serial Win32 suite and both Windows guest programs. [win32_bindings.c](../crates/port-loader/tests/os_guests/win32_bindings.c)
   and [win32_services.c](../crates/port-loader/tests/os_guests/win32_services.c) check
   selected function results, callbacks, ownership, error paths, versioned names and
   ordinals through the loader. The optional interpreter run complements JIT and prewarmed AOT.
   These programs are targeted regression tests. A Windows differential run and a game boot
   require separate evidence.
