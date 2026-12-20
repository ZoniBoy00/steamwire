//! `steamwire-tools update-protocol`: compares steamwire's `proto/` and
//! `steamd/` with a SteamKit2 checkout, and with `--apply` takes its files.

use std::path::{Path, PathBuf};
use std::process::Command;

use steamwire_tools::protocol;

pub const USAGE: &str = "\
  steamwire-tools update-protocol <SteamKit2 checkout> [--apply] [--crate <dir>]
      Compares steamwire's proto/ and steamd/ with a SteamKit2 checkout (at
      the commit to move to, its Resources/Protobufs submodule checked out)
      and lists the messages, fields, enums and services that change; with
      --apply copies the changed files. Files steamwire doesn't have are
      listed, not taken. --crate is crates/steamwire (found from here by
      default).";

/// `git rev-parse --short HEAD` of `dir`, if it's a git checkout.
fn commit(dir: &Path) -> Option<String> {
    let output = Command::new("git").arg("-C").arg(dir).args(["rev-parse", "--short", "HEAD"]).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn run(args: &[String]) -> Result<(), String> {
    let (mut steamkit, mut apply, mut crate_dir) = (None, false, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--apply" => apply = true,
            "--crate" => crate_dir = Some(PathBuf::from(it.next().ok_or("--crate needs a directory")?)),
            _ if steamkit.is_none() => steamkit = Some(PathBuf::from(arg)),
            _ => return Err(USAGE.into()),
        }
    }
    let steamkit = steamkit.ok_or(USAGE)?;
    let crate_dir = crate_dir.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../steamwire"));
    if !steamkit.join("Resources/SteamLanguage").is_dir() {
        return Err(format!("{} is not a SteamKit2 checkout (no Resources/SteamLanguage)", steamkit.display()));
    }
    for (name, dir) in [("SteamKit2", steamkit.clone()), ("Protobufs", steamkit.join("Resources/Protobufs"))] {
        if let Some(commit) = commit(&dir) {
            println!("{name} at {commit}");
        }
    }
    let update = protocol::compare(&protocol::sources(&steamkit, &crate_dir))?;
    for changed in &update.changed {
        println!("\n{}:", changed.local.strip_prefix(&crate_dir).unwrap_or(&changed.local).display());
        if changed.changes.is_empty() {
            println!("  (comments or formatting only)");
        }
        for line in &changed.changes {
            println!("  {line}");
        }
    }
    println!("\n{} files changed, {} unchanged", update.changed.len(), update.unchanged);
    if !update.new_upstream.is_empty() {
        println!("new upstream, not taken:");
        for path in &update.new_upstream {
            println!("  {}", path.strip_prefix(&steamkit).unwrap_or(path).display());
        }
    }
    if !update.gone_upstream.is_empty() {
        println!("no longer upstream, kept:");
        for path in &update.gone_upstream {
            println!("  {}", path.strip_prefix(&crate_dir).unwrap_or(path).display());
        }
    }
    if apply {
        let kept = protocol::apply(&update)?;
        if !kept.is_empty() {
            println!("dropped upstream, kept as obsolete (#[deprecated]):");
            for name in &kept {
                println!("  {name}");
            }
        }
        println!(
            "copied. Next: cargo build and test with every feature, update the commit in the README's References, \
             and note the API changes in the CHANGELOG."
        );
    } else if !update.changed.is_empty() {
        println!("nothing copied: --apply takes the changed files");
    }
    Ok(())
}
