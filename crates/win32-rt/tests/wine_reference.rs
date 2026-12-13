//! Optional upstream consistency test. Only the pinned local specs are read.
//! Run with `cargo test -p win32-rt --test wine_reference -- --ignored --nocapture --test-threads=1`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use win32_rt::{builtin_dlls, canonical_dll, lookup, lookup_ordinal};

fn report(option: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new("python3")
        .current_dir(root)
        .args(["-B", "tools/wine_exports.py", option])
        .output()
        .expect("start Python Wine reference reader");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("UTF-8 Wine export report")
}

#[test]
#[ignore = "requires optional Wine 12.0-rc2 source and Python 3"]
fn synthetic_ordinal_limits_cover_exactly_the_declared_ranges() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../port-loader/src/builtin_image/ordinal_limits.rs");
    assert_eq!(
        report("--ordinal-limits"),
        std::fs::read_to_string(file).unwrap()
    );
}

#[derive(Default, Debug)]
struct Counts {
    direct: usize,
    redirected: usize,
    missing: usize,
    named_slots: usize,
    missing_named_slots: usize,
    windows_spelling_differences: usize,
    occupied_unnamed_slots: usize,
    missing_unnamed_slots: usize,
}

#[test]
#[ignore = "requires optional Wine 12.0-rc2 source and Python 3"]
fn wine_declared_names_and_numbers_agree_through_runtime_routes() {
    // Inspect the compiled registry independently of the scanner's catalog
    // labels. A forwarded DLL must agree with the original request as well.
    let mut names = BTreeSet::new();
    let mut images = BTreeMap::new();
    let mut slots = BTreeMap::new();
    for provider in builtin_dlls() {
        for export in provider.image_exports() {
            if !provider.is_ordinal_only(export.name) {
                let key = (provider.name, export.name);
                let old = images.insert(key, export.ptr.0);
                assert!(old.is_none(), "duplicate PE export {key:?}");
            }
        }
        for export in provider.exports {
            if !provider.is_ordinal_only(export.name) {
                names.insert((provider.name, export.name));
            }
        }
        for &(slot, name) in provider.ordinals {
            let old = slots.insert((provider.name, slot), name);
            assert!(old.is_none(), "duplicate slot {}!#{slot}", provider.name);
        }
    }
    let source = report("--all-dlls");
    let mut lines = source.lines();
    assert!(lines
        .next()
        .unwrap()
        .starts_with("dll\tsymbol\tordinal\twine_kind\tvisibility\t"));
    let mut public = Counts::default();
    let mut private = Counts::default();
    let mut errors = BTreeSet::new();
    for line in lines {
        let fields: Vec<_> = line.split('\t').collect();
        assert_eq!(fields.len(), 10, "{line}");
        let (dll, name, number) = (fields[0], fields[1], fields[2]);
        let stats = match fields[4] {
            "public" => &mut public,
            "private" => &mut private,
            other => panic!("bad visibility {other}"),
        };
        let provider = canonical_dll(dll);
        let named = if name == "-" {
            None
        } else {
            let ptr = lookup(dll, name);
            // A name that the runtime resolves should also be visible to
            // static PE walkers. This checks the inputs to the image builder.
            // The loader separately exercises the actual mapped image and
            // checks for out-of-range data RVAs.
            let in_image = images.get(&(provider.as_str(), name)).copied();
            if ptr != in_image {
                errors.insert(format!(
                    "{dll}!{name} via {provider}, lookup {ptr:?}, image {in_image:?}"
                ));
            }
            if ptr.is_none() {
                stats.missing += 1;
            } else if names.contains(&(dll, name)) {
                stats.direct += 1;
            } else {
                stats.redirected += 1;
            }
            ptr
        };
        if number == "@" {
            assert_ne!(name, "-");
            continue;
        }
        let slot: u16 = number.parse().unwrap();
        let owner = slots.get(&(provider.as_str(), slot)).copied();
        let ordinal = lookup_ordinal(dll, slot);
        if name == "-" {
            // Presence is measurable. The declaration alone cannot prove
            // that an anonymous slot implements its intended semantics.
            if ordinal.is_some() {
                stats.occupied_unnamed_slots += 1;
            } else {
                stats.missing_unnamed_slots += 1;
            }
        } else if dll == "odbc32.dll" && fields[9] == "86 stub ODBSetTryWaitValue" {
            // Windows exports the four-letter ODBC prefix (see WINE_BINDINGS.md).
            // Count the literal Wine spelling as unavailable, never as a match.
            assert!(named.is_none());
            assert_eq!(owner, Some("ODBCSetTryWaitValue"));
            assert!(ordinal.is_some());
            assert_eq!(ordinal, lookup(dll, "ODBCSetTryWaitValue"));
            stats.windows_spelling_differences += 1;
        } else if named.is_none() && ordinal.is_none() && owner.is_none() {
            stats.missing_named_slots += 1;
        } else if named.is_some() && named == ordinal && owner == Some(name) {
            stats.named_slots += 1;
        } else {
            errors.insert(format!(
                "{dll}!{name} #{slot} via {provider}, owner {owner:?}, by name {}, by slot {}",
                named.is_some(),
                ordinal.is_some()
            ));
        }
    }
    eprintln!("Public {public:?}\nPrivate {private:?}");
    assert!(public.direct > 0 && public.named_slots > 0 && public.redirected > 0);
    assert!(
        errors.is_empty(),
        "{} conflicts\n{}",
        errors.len(),
        errors.into_iter().collect::<Vec<_>>().join("\n")
    );
}
