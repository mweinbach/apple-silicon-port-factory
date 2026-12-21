# Storefronts in the Runtime SDK

Storefront builds default to `PORT_SHADER_COMPILER=native`. Use Xcode’s Metal tools
for macOS and iOS. No Apple MSC download is needed. The `msc` and `prefer-native`
policies are optional macOS reference paths. See [packaging](OPS_DB.md).

Use `bin/port-factory store` from the SDK or `cargo opsdb -- store` in a checkout.
The Rust command needs neither a checkout nor a system Python interpreter.
Only acquire games you own. Store tools enforce entitlement. Login must be completed by the account owner.

## Install the tools

```sh
port-factory store install-tool depot-downloader --progress-json
port-factory store install-tool legendary --progress-json
port-factory store status --store all --offline --json
```

The Apple Silicon downloads are pinned to these GitHub releases.

| Release and asset | SHA-256 |
| --- | --- |
| [DepotDownloader_3.4.0](https://github.com/SteamRE/DepotDownloader/releases/tag/DepotDownloader_3.4.0) `DepotDownloader-macos-arm64.zip` | `60e80c7c496f3f9a079cd3c62036b35d088c27bc0149baf38f009eb57a52f6a5` |
| [Legendary 0.21.1](https://github.com/legendary-gl/legendary/releases/tag/0.21.1) `legendary_macOS_arm64` | `d87978321dba9cb731fab40c72f0a30bed55baca8b5341ab21024c5733cd837e` |

Both hashes were measured on the tagged assets. GitHub also published the matching Legendary digest.
DepotDownloader had no digest in its release metadata. Legendary is the standalone ARM64 executable.
For offline installation use `--archive FILE --sha256 HEX` with the corresponding ZIP or standalone binary.
For a different tag use `--version TAG --sha256 HEX`. Only supply independently trusted hashes.
The installer checks the bytes before writing to `~/.local/opt/{depotdownloader,legendary}`
and creates links under `~/.local/bin`. Override discovery with `PORT_DEPOT_DOWNLOADER` or `PORT_LEGENDARY`.

## Swift client contract

Pass the operation first. Use `--store steam` or `--store epic`. The four read operations
`status`, `accounts`, `list-owned`, and `list-installed` also accept `all` (the default)
and return an array under `data.stores`. Inspect each store's warnings separately.
The CLI writes one schema-v1 envelope with `command` set to `store`, `ok`, `exit_code`,
`data`, and `error`. With `--progress-json` read newline-delimited JSON until the final
`complete` or `error` envelope. Intermediate events carry `schema_version` and `event`.

* `progress` reports `phase`, `message`, `percent`, `bytes_done`, and `bytes_total`.
  Null means unknown. Percentages may restart for the next depot. Tool installs report phases and final byte count.
* `qr_challenge` with `reset: true` starts a new image. Append subsequent `line` strings
  verbatim including spaces in a monospaced view. DepotDownloader renders text instead of exposing a URL.
* `login_url` contains the Epic login URL. Open it for the user, then write a line
  containing the code or the JSON with `authorizationCode` to stdin. Never log input,
  QR lines or a fresh launch response. Send SIGTERM or SIGINT to cancel a running transfer.

```sh
port-factory store login --store steam --qr --progress-json
port-factory store login --store steam --user ACCOUNT --password-stdin --progress-json
port-factory store login --store epic --account PROFILE --code-stdin --progress-json
port-factory store accounts --store all --json
port-factory store switch-account PROFILE --store epic --json
port-factory store logout --store epic --account PROFILE --json
```

Steam password login expects a pipe with password and Steam Guard code on separate lines if required.
Complete mobile approvals on the device. DepotDownloader's SteamKit handles QR creation and polling.
Each profile gets a dedicated .NET home. The native helper stores its own authentication state
in `Library/Application Support/IsolatedStorage/*/*/*/AssemFiles/account.config` there.
ASPF reads the [LoginTokens map](https://github.com/SteamRE/DepotDownloader/blob/DepotDownloader_3.4.0/DepotDownloader/AccountSettingsStore.cs)
in that profile to request a short-lived access token. The [GenerateAccessTokenForApp request](https://github.com/SteamDatabase/Protobufs/blob/master/steam/steammessages_auth.steamclient.proto)
uses field 1 for the refresh token and fixed64 field 2 for the Steam ID.
This exchange and authenticated [GetOwnedGames](https://partner.steamgames.com/doc/webapi/IPlayerService#GetOwnedGames)
still require verification with a real owner account. No account is needed for fixture tests.

Profile metadata is mode 0600 under `~/Library/Application Support/PortFactory/Stores`
(override with `PORT_STORE_DIR`). Named Epic profiles have separate Legendary directories.
The default Epic profile uses `PORT_LEGENDARY_CONFIG` or `~/.config/legendary`.
Logout deletes the selected profile's local credentials, including the default Legendary
login when selected. It leaves other stores, external DepotDownloader caches and saves alone.
`--user` overrides `PORT_STEAM_USER`, then `STEAM_USER`, then the active profile.
Use a separate profile for another account. Steam login can take an explicit `--steam-id ID64`.
A remembered desktop user alone never authenticates downloads.

## Libraries and transfers

```sh
port-factory store list-owned --store steam --steam-id ID64 --json
port-factory store list-installed --store all --limit 100 --offset 0 --json
port-factory store info APPID --store steam --json
port-factory store dlc APPID --store epic --json
port-factory store download APPID --store steam --branch public --dlc DLCID --progress-json
port-factory store download APPID --store epic --platform windows --with-eos-overlay --progress-json
port-factory store verify APPID --store steam --progress-json
port-factory store update APPID --store epic --check-only --json
port-factory store launch-args APPID --store epic --json
port-factory store uninstall APPID --store steam --json
```

Lists include `games`, `total`, `offset`, `source`, `is_complete`, and `warnings`.
Pagination applies per store. Use store plus app ID as identity and installation path
to distinguish copies. A platform list can be empty. Epic lists the selected platform
(default Windows) through Legendary, including non-installable entries.
Steam first uses the active profile, then `PORT_STEAM_WEB_API_KEY` (legacy `PORT_STEAM_API_KEY`)
with a SteamID64. On failure it reports an incomplete account-scoped cache. ACF manifests
identify installations and can supply titles but cannot establish ownership.
`PORT_STEAM_HOME` overrides the local client directory. Steam app metadata uses the
public third-party steamcmd.net mirror with only a numeric AppID and falls back to local
appinfo. Build IDs can be missing or stale. Update checks compare actual depot manifest
GIDs from a separate `-manifest-only` run. Epic compares the installed and catalog versions.
Omit `--check-only` to apply an available update. Steam verification runs `-validate` and may repair files.

New installations default to `~/Games/PortFactory/{steam,epic}/APPID`. Pass `--out DIR` to
choose the game directory. Supply that same path for Steam maintenance outside the managed library.
Steam uninstall requires a matching manifest in a direct child of the managed directory.
A distinct legacy `Steam` directory remains discoverable. Epic maintenance requires a game
registered with the active Legendary profile. Discovery also reads Heroic and other Legendary profiles.
Repeat `--dlc ID` for more DLC. Explicit Steam selection requires known matching depots.
DepotDownloader 3.4.0 takes branch passwords only via `-branchpassword` or `-betapassword`
in argv. The Rust CLI rejects `--branch-password-stdin` until a secure transport exists.

The schema-v1 acquisition manifest feeds the shared macOS and iOS build plan.
Epic overlay installation records Legendary's overlay path. There is no overlay loader here.
`launch-args` defaults to sanitized offline output. Only `--fresh-auth` on Epic
returns a transient exchange code to stdout. Never save that response or pass it to packaging.
Games requiring Legendary to write an ownership token are rejected in this mode.

## Compatibility and runtime access

```sh
port-factory compatibility APPID --store steam --json
port-factory compatibility /path/to/Game --capture /path/to/ShaderCache --boot-report /path/to/Game.boot.json --json
port-factory compatibility /path/to/Game.exe --runtime-sdk /path/to/Runtime --json
```

The schema-v1 response carries `data.macos` and `data.ios`. In both library lists and
`audit-game`, read the same objects under `compatibility`. Each platform has a lowercase
`tier`, user-facing `reasons`, typed `blockers`, detected `graphics_apis`, optional
`import_coverage` counts and optional `evidence`. A successful command can report a
blocked game. Library listings use catalog data and at most a header probe per known
executable. Run the detail command for CPU, dependency, protection and shader inspection.

| Tier | Meaning |
| --- | --- |
| `untested` | No matching observation or static inspection yet |
| `blocked` | A known obstacle prevents launch or packaging |
| `experimental` | Static candidate or a run with skipped instructions |
| `boots` | A recorded run reached startup or a menu |
| `playable` | Gameplay was observed within the listed limits |
| `verified` | Explicit verification evidence with zero skipped instructions and no known blockers |

The curated records in `db/compatibility.tsv` describe historical tests on Apple Silicon.
For the initial records, `aspf_version` identifies the repository snapshot documenting
the observation. The exact runtime binary and chip model were not recorded. Epic rows
use the repository profile ID and can also match an Epic catalog title. Blank counts
mean unknown. The macOS results do not establish iOS support.

A packaged runner writes a sibling `*.boot.json` beside its log on exit. An explicit
`--report-json` path takes precedence and enables full translated instruction accounting.
When the interpreter continues after an unsupported instruction, `unimplemented_instructions`
counts all hits and retains up to 64 distinct samples. `unique_count` counts retained
samples and `truncated` indicates additional sites. Reports with no platform field
are treated as macOS. A clean report alone cannot promote a game.

Offline Steam calls return no verified user, license or DLC. Configure a real AppID
and start Steam for native IPC. For certificate-signed development apps, `steam-port`
and `steam-convert` accept `--allow-steam-ipc`. This disables library validation for
the runner process, allowing other third-party libraries too. The launcher, helpers
and libraries keep their usual signing rules. Sealed and non-Steam builds reject the
flag. In `bundle-verify --json`, each report's `steam_ipc` describes signing policy
(`allowed`, `blocked_by_library_validation`, `adhoc` or `not_applicable`). A live
client connection and ownership still require runtime checks.
