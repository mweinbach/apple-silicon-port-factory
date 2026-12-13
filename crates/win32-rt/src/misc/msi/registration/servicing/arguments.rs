// SPDX-License-Identifier: LGPL-2.1-or-later
//! Decode complete property assignments, not options or executable command
//! lines. The PATCH property on MsiApplyMultiplePatches is overwritten by
//! the caller-supplied package list. Never expand a shell or log user data.

use super::*;

const ERROR_INVALID_COMMAND_LINE: u32 = 1639;

pub(super) fn list(raw: &str, single: bool) -> Result<Vec<&str>, u32> {
    if raw.is_empty() || single && raw.contains(';') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut result = Vec::new();
    for item in raw.split(';') {
        let item = item.trim_matches(' ');
        if item.is_empty() {
            return Err(123);
        } // ERROR_INVALID_NAME
        if result.len() >= MAX_PATCHES {
            return Err(ERROR_OUTOFMEMORY);
        }
        result.push(item);
    }
    Ok(result)
}

fn assignments(line: &str) -> Result<BTreeMap<String, String>, u32> {
    let mut values = BTreeMap::new();
    let mut chars = line.chars().peekable();
    while chars.peek().is_some() {
        while chars.next_if(|c| c.is_ascii_whitespace()).is_some() {}
        if chars.peek().is_none() {
            break;
        }
        let mut name = String::new();
        while let Some(c) = chars.next_if(|c| *c == '_' || c.is_ascii_alphanumeric() || *c == '.') {
            name.push(c.to_ascii_uppercase());
        }
        if name.is_empty() || name.len() > 72 || !matches!(name.as_bytes()[0], b'_' | b'A'..=b'Z') {
            return Err(ERROR_INVALID_COMMAND_LINE);
        }
        while chars.next_if(|c| c.is_ascii_whitespace()).is_some() {}
        if chars.next() != Some('=') {
            return Err(ERROR_INVALID_COMMAND_LINE);
        }
        while chars.next_if(|c| c.is_ascii_whitespace()).is_some() {}
        let mut value = String::new();
        let mut quoted = false;
        while let Some(c) = chars.next() {
            if c == '"' {
                if quoted && chars.next_if_eq(&'"').is_some() {
                    value.push('"');
                } else {
                    quoted = !quoted;
                }
            } else if c.is_ascii_whitespace() && !quoted {
                break;
            } else {
                value.push(c);
            }
        }
        if quoted {
            return Err(ERROR_INVALID_COMMAND_LINE);
        }
        values.insert(name, value);
    }
    Ok(values)
}

pub(super) fn properties(
    input: Option<String>,
    multiple: bool,
) -> Result<BTreeMap<String, String>, u32> {
    let Some(line) = input else {
        return Ok(BTreeMap::new());
    };
    if multiple && line.trim().is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut values = assignments(&line)?;
    if multiple {
        // MsiApplyMultiplePatches replaces any PATCH supplied by the caller.
        values.remove("PATCH");
    }
    for (key, value) in &values {
        match key.as_str() {
            "REINSTALL" if value == "ALL" => (),
            "REINSTALLMODE"
                if !value.is_empty()
                    && value
                        .chars()
                        .all(|c| "poedcums".contains(c.to_ascii_lowercase())) =>
            {
                ()
            }
            "REBOOT"
                if matches!(
                    value.to_ascii_uppercase().as_str(),
                    "R" | "S" | "REALLYSUPPRESS" | "SUPPRESS"
                ) =>
            {
                ()
            }
            "REINSTALL"
            | "REINSTALLMODE"
            | "REBOOT"
            | "PATCH"
            | "MSIPATCHREMOVE"
            | "TRANSFORMS"
            | "ADDLOCAL"
            | "ADDSOURCE"
            | "ADDDEFAULT"
            | "ADVERTISE"
            | "REMOVE"
            | "ACTION"
            | "ALLUSERS"
            | "MSIINSTALLPERUSER"
            | "TARGETDIR"
            | "ROOTDRIVE"
            | "INSTALLLEVEL"
            | "DISABLEADVTSHORTCUTS" => return Err(ERROR_PATCH_PACKAGE_UNSUPPORTED),
            // Package-specific public properties are checked against the
            // transformed database before an action receives their values.
            _ => (),
        }
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_delimited_paths_and_quoted_properties_without_executing_them() {
        assert_eq!(list("  A B ; C  ", false).unwrap(), ["A B", "C"]);
        assert_eq!(list("a;  ;b", false), Err(123));
        assert_eq!(list("a;b", true), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(
            properties(Some(String::new()), true),
            Err(ERROR_INVALID_PARAMETER)
        );
        assert_eq!(
            properties(
                Some("PATCH=\"ignored; list\" REINSTALL=ALL REINSTALLMODE=\"omus\"".into()),
                true
            ),
            Ok(BTreeMap::from([
                ("REINSTALL".into(), "ALL".into()),
                ("REINSTALLMODE".into(), "omus".into())
            ]))
        );
        assert_eq!(
            properties(Some("REBOOT=\"R".into()), true),
            Err(ERROR_INVALID_COMMAND_LINE)
        );
        assert_eq!(assignments("a=\"b\"\" c\"  B=2").unwrap()["A"], "b\" c");
        assert_eq!(assignments("/help"), Err(ERROR_INVALID_COMMAND_LINE));
        assert_eq!(
            properties(Some("REINSTALL=Partial".into()), true),
            Err(ERROR_PATCH_PACKAGE_UNSUPPORTED)
        );
    }
}
