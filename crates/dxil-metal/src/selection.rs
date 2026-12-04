//! Immutable build-time approvals for whole portable pipeline recipes.
//!
//! A missing list means exploratory prefer-native. An empty list explicitly
//! keeps every recipe on the reference compiler. Players need only the selected
//! namespace and its artifacts. They never rerun translation to choose a route.
use crate::{hash::KeyHasher, CompilerPolicy, Error};
use std::{collections::BTreeSet, fmt::Write};

const HEADER: &str = "port-shader-selection-v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Selection {
    compiler: String,
    recipes: BTreeSet<u128>,
}

impl Selection {
    // Check the host's requested approvals even when a launcher changes the
    // worker environment. Only the compiler itself has to discover tools.
    pub(crate) fn requested(policy: CompilerPolicy) -> Result<Option<Self>, Error> {
        let Some(file) = std::env::var_os("PORT_SHADER_SELECTION") else {
            return Ok(None);
        };
        if policy != CompilerPolicy::PreferNative {
            return Err(Error::InvalidInput(
                "PORT_SHADER_SELECTION requires PORT_SHADER_COMPILER=prefer-native".into(),
            ));
        }
        let input = std::fs::read_to_string(&file)
            .map_err(|e| Error::Io(format!("reading shader selection {file:?}: {e}")))?;
        Self::parse(&input).map(Some)
    }

    pub(crate) fn load(policy: CompilerPolicy, compiler: &str) -> Result<Option<Self>, Error> {
        let Some(selected) = Self::requested(policy)? else {
            return Ok(None);
        };
        if selected.compiler != compiler {
            return Err(Error::InvalidInput(format!(
                "shader selection targets {}, this compiler is {compiler}",
                selected.compiler
            )));
        }
        Ok(Some(selected))
    }

    pub(crate) fn parse(input: &str) -> Result<Self, Error> {
        let mut lines = input.lines();
        if lines.next() != Some(HEADER) {
            return Err(Error::InvalidInput(
                "invalid shader selection version".into(),
            ));
        }
        let compiler = lines
            .next()
            .and_then(|v| v.strip_prefix("compiler "))
            .filter(|s| CompilerPolicy::from_namespace(s) == Some(CompilerPolicy::PreferNative))
            .ok_or_else(|| {
                Error::InvalidInput(
                    "missing exact mixed compiler identity in shader selection".into(),
                )
            })?;
        let mut recipes = BTreeSet::new();
        for (i, line) in lines.enumerate() {
            let invalid = || {
                Error::InvalidInput(format!(
                    "invalid or duplicate shader selection on line {}",
                    i + 3
                ))
            };
            let raw = line.strip_prefix("native ").ok_or_else(invalid)?;
            let id = u128::from_str_radix(raw, 16).map_err(|_| invalid())?;
            if format!("{id:032x}") != raw || !recipes.insert(id) {
                return Err(invalid());
            }
        }
        Ok(Self {
            compiler: compiler.to_owned(),
            recipes,
        })
    }

    pub(crate) fn encode(&self) -> String {
        let mut s = format!("{HEADER}\ncompiler {}\n", self.compiler);
        for key in &self.recipes {
            writeln!(s, "native {key:032x}").unwrap();
        }
        s
    }

    pub(crate) fn fingerprint(&self) -> String {
        let mut key = KeyHasher::new("port-factory/selected-compiler/v1");
        key.bytes(self.encode().as_bytes());
        format!("pf2-mixed-{:032x}", key.finish())
    }

    pub(crate) fn contains(&self, recipe: u128) -> bool {
        self.recipes.contains(&recipe)
    }
}

/// Only the linked pipeline owner can request a specific producer inside a
/// mixed namespace. Keep this private so callers can't poison standalone keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Route {
    Default = 0,
    Native = 1,
    Reference = 2,
}

impl Route {
    pub(crate) fn decode(v: u8) -> Result<Self, Error> {
        match v {
            0 => Ok(Self::Default),
            1 => Ok(Self::Native),
            2 => Ok(Self::Reference),
            _ => Err(Error::Helper(format!("invalid compiler route {v}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_have_a_single_canonical_identity() {
        let header = format!("{HEADER}\ncompiler pf2-mixed-{:032x}\n", 1);
        let a = format!("native {:032x}\n", 21);
        let b = format!("native {:032x}\n", 22);
        let list = Selection::parse(&format!("{header}{b}{a}")).unwrap();
        assert_eq!(list.encode(), format!("{header}{a}{b}"));
        assert_eq!(Selection::parse(&list.encode()).unwrap(), list);
        assert!(list.contains(21));
        assert!(!list.contains(23));
        assert_ne!(
            list.fingerprint(),
            Selection::parse(&header).unwrap().fingerprint()
        );
        assert_ne!(list.fingerprint(), list.compiler);
        for bad in [
            format!("{header}{a}{a}"),
            format!("{header}native 15"),
            format!("{header}other {0:032x}", 0),
            format!("{header}{a}").to_uppercase(),
            header.replace("mixed", "native"),
            header.replace("v1", "v2"),
            String::new(),
        ] {
            assert!(Selection::parse(&bad).is_err(), "{bad:?}");
        }
    }
}
