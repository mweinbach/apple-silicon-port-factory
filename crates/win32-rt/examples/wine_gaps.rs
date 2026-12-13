//! Filter the public rows of tools/wine_exports.py through the built registry.
//! Reads a current report from stdin. Output is a TSV worklist on stdout.
//! The separate wine_reference test checks the synthesized image inputs.
//! See docs/WINE_BINDINGS.md for the reference revision and invocation.

use std::io::{self, BufRead, Write};
use win32_rt::{find_builtin, lookup, lookup_ordinal};

const INPUT: &str = "dll\tsymbol\tordinal\twine_kind\tvisibility\tcatalog_kind\tordinal_status\tnamed_ordinals\tslot\tspec";
const OUTPUT: &str = "dll\tsymbol\tordinal\twine_kind\tgap\tslot_owner\tspec";

#[derive(Debug, Default, PartialEq)]
struct Counts {
    named: usize,
    unresolved: usize,
    anonymous: usize,
    vacant: usize,
    discrepancies: usize,
    named_stubs: usize,
    anonymous_stubs: usize,
}

fn gaps(input: impl BufRead, mut output: impl Write, include_stubs: bool) -> io::Result<Counts> {
    let mut lines = input.lines();
    if lines.next().transpose()?.as_deref() != Some(INPUT) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a current Wine export report",
        ));
    }
    let mut counts = Counts::default();
    writeln!(output, "{OUTPUT}")?;
    for (index, row) in lines.enumerate() {
        let line = row?;
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid Wine export row {}", index + 2),
            )
        };
        let fields: Vec<_> = line.split('\t').collect();
        let [dll, name, number, kind, visibility, _, _, _, _, spec] = fields[..] else {
            return Err(invalid());
        };
        if visibility == "private" {
            continue;
        }
        if visibility != "public" || name.is_empty() || dll.is_empty() {
            return Err(invalid());
        }
        let slot = match number {
            "@" if name != "-" => None,
            _ => Some(
                number
                    .parse::<u16>()
                    .ok()
                    .filter(|&n| n != 0)
                    .ok_or_else(invalid)?,
            ),
        };
        let ordinal = slot.and_then(|n| lookup_ordinal(dll, n));
        let owner = slot.and_then(|n| {
            find_builtin(dll)?
                .ordinals
                .iter()
                .find(|(k, _)| *k == n)
                .map(|(_, s)| *s)
        });
        let gap = if name == "-" {
            counts.anonymous += 1;
            if ordinal.is_some_and(win32_rt::is_wine_stub) {
                counts.anonymous_stubs += 1;
                if !include_stubs { continue; }
                "wine-stub"
            } else if ordinal.is_none() {
                counts.vacant += 1;
                "missing-ordinal"
            } else {
                continue;
            }
        } else {
            counts.named += 1;
            let named = lookup(dll, name);
            if named.is_none() {
                counts.unresolved += 1;
                if owner.is_some() {
                    "unresolved-name-with-occupied-slot"
                } else {
                    "unresolved-name"
                }
            } else if slot.is_some()
                && (ordinal != named
                    || !(owner == Some(name)
                        || (dll, name, slot, owner)
                            == (
                                "odbc32.dll",
                                "ODBSetTryWaitValue",
                                Some(86),
                                Some("ODBCSetTryWaitValue"),
                            )))
            {
                counts.discrepancies += 1;
                "bound-ordinal-mismatch"
            } else if named.is_some_and(win32_rt::is_wine_stub) {
                counts.named_stubs += 1;
                if !include_stubs { continue; }
                "wine-stub"
            } else {
                continue;
            }
        };
        writeln!(
            output,
            "{dll}\t{name}\t{number}\t{kind}\t{gap}\t{}\t{spec}",
            owner.unwrap_or("-")
        )?;
    }
    if counts.named + counts.anonymous == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "no public declarations in report",
        ));
    }
    output.flush()?;
    Ok(counts)
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let include = match args.as_slice() {
        [] => false,
        [arg] if arg == "--include-stubs" => true,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected [--include-stubs]")),
    };
    let counts = gaps(io::stdin().lock(), io::BufWriter::new(io::stdout().lock()), include)?;
    eprintln!("Explicit Wine exception targets: {} named, {} unnamed.", counts.named_stubs, counts.anonymous_stubs);
    eprintln!(
        "Public names unresolved {}/{}. Unnamed slots vacant {}/{}. Bound ordinal mismatches {}.",
        counts.unresolved, counts.named, counts.vacant, counts.anonymous, counts.discrepancies
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_only_unresolved_public_names_and_slot_differences() {
        // The literal catalog column deliberately says missing for a D3DX forward.
        let data = format!(
            "{INPUT}\n\
            d3dx9_42.dll\tD3DXVec3Normalize\t@\tfunction\tpublic\tmissing\t-\t-\t-\tforward\n\
            test.dll\tPrivate\t@\tfunction\tprivate\tmissing\t-\t-\t-\tprivate\n\
            shell32.dll\t-\t78\tfunction\tpublic\tmissing\t-\t-\t-\toccupied\n\
            test.dll\t-\t123\tstub\tpublic\tmissing\t-\t-\t-\tfree\n\
            uxtheme.dll\tOpenThemeDataEx\t62\tfunction\tpublic\treal\t-\t-\t-\twrong\n\
            odbc32.dll\tODBSetTryWaitValue\t86\tstub\tpublic\tmissing\t-\t-\t-\tspelling\n\
            odbc32.dll\tNotTheSpelling\t86\tstub\tpublic\tmissing\t-\t-\t-\tunknown\n"
        );
        let mut out = Vec::new();
        let counts = gaps(data.as_bytes(), &mut out, false).unwrap();
        assert_eq!(
            counts,
            Counts {
                named: 4,
                unresolved: 1,
                anonymous: 2,
                vacant: 1,
                discrepancies: 1,
                ..Counts::default()
            }
        );
        let report = String::from_utf8(out).unwrap();
        assert_eq!(report.lines().count(), 4);
        assert!(report.contains("missing-ordinal\t-\tfree"));
        assert!(report.contains("bound-ordinal-mismatch"));
        assert!(report.contains("unresolved-name-with-occupied-slot\tODBCSetTryWaitValue\tunknown"));
    }

    #[test]
    fn truncated_input_cannot_pass_as_complete() {
        for input in [
            String::new(),
            format!("{INPUT}\n"),
            format!("{INPUT}\nshort\n"),
            format!("{INPUT}\ntest.dll\t-\t@\tstub\tpublic\tmissing\t-\t-\t-\tbad\n"),
            format!("{INPUT}\ntest.dll\tName\t65536\tstub\tpublic\tmissing\t-\t-\t-\tbad\n"),
        ] {
            assert_eq!(
                gaps(input.as_bytes(), io::sink(), false).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
