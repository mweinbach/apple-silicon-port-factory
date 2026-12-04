//! Prepare a build input from explicitly reviewed recipe IDs. The compiler
//! owns eligibility, routing and the resulting namespace. See
//! docs/PORTABLE_SHADER_COMPILERS.md for the build and replay commands.

use anyhow::{bail, ensure, Context, Result};
use dxil_metal::{
    native::compiler_fingerprint, precompiled::uses_dxbc_inputs, pso_manifest::PortablePsoManifest,
    CompilerPolicy,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::PathBuf,
};

fn main() -> Result<()> {
    let usage = "usage: portable_selection RECIPES --list | --emit [REVIEWED_RECIPE_ID ...]";
    let mut args = env::args_os().skip(1);
    let dir = PathBuf::from(args.next().context(usage)?);
    let mode = args.next().context(usage)?;
    let capture = PortablePsoManifest::load(dir).map_err(anyhow::Error::msg)?;
    ensure!(
        capture.clean_tail && !capture.entries.is_empty(),
        "empty or damaged recipe capture"
    );
    let recipes = capture
        .entries
        .iter()
        .map(|e| (e.key, &e.recipe))
        .collect::<BTreeMap<_, _>>();
    // Keep every recorded variant visible for review. Its primary group also
    // exists when a capture contains only the later ICB variant.
    let mut groups = BTreeMap::new();
    for (&id, recipe) in &recipes {
        if uses_dxbc_inputs(recipe) {
            groups.insert(id, recipe.renderer_key());
        }
    }
    if mode == "--list" {
        ensure!(args.next().is_none(), "{usage}");
        for (id, recipe) in recipes {
            let group = groups
                .get(&id)
                .map(|key| format!("{key:032x}"))
                .unwrap_or_else(|| "-".to_owned());
            println!("{id:032x}\t{}\t{group}", recipe.kind_name());
        }
        return Ok(());
    }
    ensure!(mode == "--emit", "{usage}");
    ensure!(
        env::var_os("PORT_SHADER_SELECTION").is_none(),
        "unset PORT_SHADER_SELECTION to identify the unselected build"
    );
    let selectable = groups.values().copied().collect::<BTreeSet<_>>();
    let mut approved = BTreeSet::new();
    for id in args {
        let raw = id.to_str().context("expected a UTF-8 recipe ID")?;
        let key = u128::from_str_radix(raw, 16).context("expected a hexadecimal recipe ID")?;
        ensure!(
            format!("{key:032x}") == raw,
            "expected 32 lowercase hex digits"
        );
        let group = if let Some(&group) = groups.get(&key) {
            group
        } else if let Some(recipe) = recipes.get(&key) {
            bail!(
                "{} stages have their own producer and need no approval",
                recipe.kind_name()
            )
        } else {
            ensure!(
                selectable.contains(&key),
                "recipe {raw} is absent from this capture"
            );
            key
        };
        ensure!(
            approved.insert(group),
            "duplicate approval for renderer group {group:032x} via {raw}"
        );
    }
    let compiler = compiler_fingerprint(CompilerPolicy::PreferNative)?;
    println!("port-shader-selection-v1\ncompiler {compiler}");
    for key in approved {
        println!("native {key:032x}");
    }
    Ok(())
}
