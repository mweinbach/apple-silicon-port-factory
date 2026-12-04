use anyhow::{anyhow, bail, Context, Result};
use d3d12_replay::{
    dispatch::Snapshot,
    measure::{measure, Options, SCHEMA},
};
use std::collections::HashSet;

fn parse(mut args: impl Iterator<Item = String>) -> Result<(String, Options)> {
    let file = args.next().context("--measure-dispatch needs a trusted PFCDSP snapshot")?;
    let mut opts = Options::default();
    let mut seen = HashSet::new();
    while let Some(flag) = args.next() {
        if !seen.insert(flag.clone()) {
            bail!("repeated measurement option {flag}");
        }
        let mut value = || args.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--linear-msc" => opts.linear_msc = true,
            "--warmup" => opts.warmup = value()?.parse().context("bad --warmup")?,
            "--trials" => opts.trials = value()?.parse().context("bad --trials")?,
            "--seed" => opts.seed = value()?.parse().context("bad --seed")?,
            "--label" => opts.label = Some(value()?),
            _ => bail!("unknown measurement option {flag}"),
        }
    }
    Ok((file, opts))
}

pub fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let result = parse(args).and_then(|(file, opts)| {
        let snapshot = Snapshot::load(file).map_err(|e| anyhow!(e))?;
        measure(&snapshot, &opts).map_err(|e| anyhow!(e))
    });
    let report = match result {
        Ok(report) => report,
        Err(e) => {
            println!(
                "{}",
                serde_json::json!({"schema": SCHEMA, "complete": false, "error": format!("{e:#}")})
            );
            return Err(e);
        }
    };
    println!("{}", serde_json::to_string(&report)?);
    if let Some(error) = report.error {
        bail!("{error}");
    }
    if !report.complete {
        bail!("incomplete measurement, see JSON declines: {:?}", report.declines);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_only_explicit_measurement_options() {
        let parse_args = |s: &str| parse(s.split_whitespace().map(String::from));
        let (_, o) = parse_args("file --trials 17 --seed 0 --warmup 2 --linear-msc --label busy").unwrap();
        assert_eq!((o.trials, o.seed, o.warmup), (17, 0, 2));
        assert!(o.linear_msc);
        assert_eq!(o.label.as_deref(), Some("busy"));
        for bad in ["", "file --native", "file --seed", "file --trials -1", "file --warmup 1 --warmup 2"] {
            assert!(parse_args(bad).is_err());
        }
    }
}
