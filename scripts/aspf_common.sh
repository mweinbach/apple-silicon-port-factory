# Shared by the developer build and release scripts (bash).
licenses=(LICENSE-LGPL-2.1 LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.md)
fail() { echo "$*" >&2; exit 1; }
check_version() {
    python3 - "$1" <<'PY'
import re, sys
number = r"(?:0|[1-9][0-9]*)"
pre = rf"(?:{number}|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*)"
if not re.fullmatch(rf"{number}\.{number}\.{number}(?:-{pre}(?:\.{pre})*)?(?:\+[0-9a-zA-Z-]+(?:\.[0-9a-zA-Z-]+)*)?", sys.argv[1]):
    sys.exit("Expected a semantic version")
PY
}
reject_msc() {
    local found
    found=$(find "$1" -iname libmetalirconverter.dylib -print)
    [[ -z "$found" ]] || fail "Cannot distribute Apple MSC: $found"
}
verify_aspf() {
    local app=$1 runtime=$1/Contents/Resources/Runtime name
    reject_msc "$app"
    codesign --verify --deep --strict --verbose=2 "$app"
    if [[ -d "$runtime" ]]; then
        "$runtime/bin/port-factory" sdk-verify "$runtime" --json
    fi
    plutil -lint "$app/Contents/Info.plist"
    for name in "${licenses[@]}"; do
        [[ -s "$app/Contents/Resources/Licenses/$name" ]] || fail "Missing $name"
    done
    if LC_ALL=C grep -raqF -e "$root/" -e "$HOME/" "$app"; then
        fail "Local build path in product. Rebuild with scripts/build_runtime_sdk.sh."
    else
        [[ $? == 1 ]] || fail "Could not scan app"
    fi
}
