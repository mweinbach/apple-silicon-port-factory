# Wine 12 binding coverage

The previous pass used [Wine 11.23](https://github.com/wine-mirror/wine/tree/wine-11.23).
This refresh uses [12.0-rc2](https://github.com/wine-mirror/wine/tree/wine-12.0-rc2)
as a source and ABI reference. The runtime implements the bindings in Rust and runs without
a Wine installation. The [fetch and audit commands](THIRD_PARTY.md#wine-reference-and-export-audit)
pin both revisions and keep the optional reference checkout outside version control.

## What reached zero

The original workspace comparison counted **4,179 added DLL/name pairs** and
**99 runtime slots missing from the catalog**. Both sets are covered now. The
numbers describe two different checks.

| Original set | Entries | Missing after the follow-up |
|---|---:|---:|
| Names that previously failed lookup | 4,115 | 0 |
| Names previously available only through an alias or fallback | 64 | 0 |
| MAPISTUB ordinals omitted by the scanner | 98 | 0 |
| USER32 ordinal 2582 | 1 | 0 |

The original TSV counted 1,687 slots in a workspace with other changes. The
clean baseline had 1,685. Commit `a86fef9a2` covered 4,170 of the original
pairs and the 98 MAPISTUB slots. This follow-up adds the other eight RPCRT4
entries and SHLWAPI's `DelayLoadFailureHook` independently. It also binds
USER32 #2582 to `NtUserScheduleDispatchNotification` in WIN32U. The USER32
entry has no public name. The spelling `#2582` is a catalog key only.

[Wine's input tests](https://github.com/wine-mirror/wine/blob/a2dbe4e6354dfa797077a08d9674ddd274530a98/dlls/user32/tests/input.c#L6852-L6873)
check return values 0 for a null handle and 2 for a live window. The
[Windows guest test](../crates/port-loader/tests/os_guests/wine/desktop/dispatch_notification.c)
also checks a destroyed window and confirms that pending messages and queue
flags survive dispatch notification. The local dispatcher wakes existing
waiters. Windows scheduling and notification coalescing still need comparison.

## Follow-up since `a86fef9a2`

| Catalog measure | First pass | Follow-up |
|---|---:|---:|
| Rows including repeated names and ordinal-only entries | 23,944 | 48,702 |
| Distinct DLL/name keys excluding ordinal-only entries | 23,849 | 48,405 |
| DLLs with direct tables | 537 | 602 |
| Fixed DLL and ordinal pairs | 3,015 | 4,137 |
| Fixed runtime slots missing from the TSV | 0 | 0 |

There are 24,562 additional named keys. Of these, 20,164 previously failed
lookup and 4,398 used a fallback or an alias. Across versions they introduce
9,708 distinct new spellings. The 202 ordinal-only keys are separate. The
1,122 new fixed slots leave all previous direct assignments intact.

Six direct keys moved to their declaring DLLs. `D3DXCpuOptimizations` belongs
to D3DX9 versions 24 through 30. The file protection query belongs to SFC and
SFC_OS, and four TPM calls belong to TBS. None of these moves loses a declared
x64 name. Version-specific tables limit the exports seen by callers. Narrowing
64 routes removed 4,599 accidental name lookups and 107 inherited ordinal
lookups. For example, ODBCCU32 #6 formerly called ODBC32's `SQLColAttributes`.
Wine lists an untyped `ReleaseCLStmtResources` stub there. The slot stays vacant.

The runtime now shares selected implementations across versions, including
6,570 D3DX forwards and 5,627 versioned CRT forwards. The loader reserves the
declared ordinal ranges before assigning automatic exports, keeps ordinal-only
symbols out of PE name tables, and exposes the same selected forwards to import
resolution and callers that inspect the synthesized PE image.

## Remaining Wine declarations

The wider check uses the same 594 x64 DLL specs for both revisions. It omits
31 modules excluded by the x64 build and counts the API-set namespace separately.
Each public DLL/name declaration counts once even when several names share code.
The first-pass report below used a narrower set of literal DLL matches.

| Public Wine x64 declarations | First pass rescanned | Follow-up |
|---|---:|---:|
| Named declarations | 71,805 | 71,805 |
| Names resolved directly | 18,780 | 43,147 |
| Names resolved through other routes | 15,745 | 17,445 |
| Total resolved | 34,525 | 60,592 |
| Unresolved names | 37,280 | 11,213 |
| Exact named ordinal matches | 2,320 | 3,001 |
| Occupied anonymous slots | 446 | 648 |
| Vacant anonymous slots | 1,029 | 827 |

For 3,497 public named declarations with a fixed number, 2,987 match directly
and 14 more match through aliases. There are **zero missing or conflicting
ordinals for bound names**. Another 495 named declarations remain unbound.
The last entry is a spelling difference. [Wine's ODBC32 spec](https://github.com/wine-mirror/wine/blob/a2dbe4e6354dfa797077a08d9674ddd274530a98/dlls/odbc32/odbc32.spec)
lists `ODBSetTryWaitValue` at #86. The [Windows export list](https://www.jesusninoc.com/dll/odbc32/)
uses `ODBCSetTryWaitValue`. Only the Windows spelling resolves. The audit
reports this difference and includes the Wine spelling among unresolved names.
The 495 vacant named slots are also part of the 11,213 unresolved names.

An occupied anonymous slot proves that an address exists. It cannot establish
the function signature or behavior. The same limit applies to a successful
name lookup. The [implementation notes](stub-backlog.d/wine12.md) describe
partial operations, backend requirements and the next checks by API family.

## First pass on main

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

### First-pass compatibility boundaries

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

1. Regenerate the TSV with `cargo opsdb -- win32-sync` and run `cargo opsdb -- doctor`.
   Its implementation label records source markers only.
2. Run the [reference audit](THIRD_PARTY.md#wine-reference-and-export-audit).
   The Python scanner checks literal DLL tables. The
   [registry test](../crates/win32-rt/tests/export_catalog.rs) checks the catalog
   in both directions. The optional [Wine test](../crates/win32-rt/tests/wine_reference.rs)
   follows aliases, compares name and ordinal targets and checks the set of PE exports.
3. To list the remaining public gaps, run the following pipeline from the root
   with the pinned reference checkout installed. The TSV includes each source
   declaration and any existing owner of its ordinal.

   ```sh
   mkdir -p out
   python3 -B tools/wine_exports.py --all-dlls | cargo run --quiet -p win32-rt --example wine_gaps > out/wine-gaps.tsv
   ```

4. Exercise the [Windows guests](../crates/port-loader/tests/wine_guest_corpus.rs)
   and [compiler-generated ABI fixtures](../crates/port-loader/tests/wine_abi_guests.rs).
   They check selected results, ownership, callbacks, error paths and calling
   conventions through the loader. Differential results on Windows, hardware
   behavior and game boots require separate evidence.
