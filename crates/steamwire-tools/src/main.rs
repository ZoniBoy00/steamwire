//! `steamwire-tools`: the NetHook analyzer, the protobuf dumper, the depot
//! downloader, the CS2 tools and the protocol updater.

mod cs2;
mod depot;
mod login;
mod update_protocol;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use steamwire_tools::nethook::{job_ids, Analyzer, Dump, RedactOptions};
use steamwire_tools::protodump;

const USAGE: &str = "\
usage:
  steamwire-tools nethook <dump dir> [--tree] [--json] [--seq N] [--emsg NAME] [--job ID]
      Lists the messages of a NetHook dump; --tree decodes each one,
      --seq / --emsg / --job (a source or target job ID) pick messages and
      imply --tree; --json prints JSON.
  steamwire-tools nethook-redact <dump dir> <out dir> [--steam-ids] [--keep-unknown]
      Copies a dump without IP addresses, tokens, tickets, passwords, codes,
      keys, the machine ID and name, the account name and email (and with
      --steam-ids, Steam, account and session IDs). Messages that can't be
      checked are left out unless --keep-unknown. Look the copy over before
      sharing it: game coordinator payloads are kept as they are.
  steamwire-tools dump-protos <binary>... [-o <out dir>]
      Finds protobuf descriptors in binaries (like steamclient64.dll) and
      writes them as .proto files, by default to a directory named after
      the first binary.";

fn usage() -> String {
    format!("{USAGE}\n{}\n{}\n{}\n{}", depot::USAGE, update_protocol::USAGE, cs2::USAGE, login::USAGE)
}

/// Runs an async command on a new runtime.
fn block_on(future: impl std::future::Future<Output = Result<(), String>>) -> Result<(), String> {
    tokio::runtime::Runtime::new().map_err(|e| e.to_string())?.block_on(future)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("nethook") => nethook(&args[1..]),
        Some("nethook-redact") => nethook_redact(&args[1..]),
        Some("dump-protos") => dump_protos(&args[1..]),
        Some("depot") => depot::run(&args[1..]),
        Some("cs2") => block_on(cs2::run(&args[1..])),
        Some("update-protocol") => update_protocol::run(&args[1..]),
        _ => Err(usage()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn nethook(args: &[String]) -> Result<(), String> {
    let (mut dir, mut tree, mut json, mut seq, mut emsg, mut job) = (None, false, false, None, None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--tree" => tree = true,
            "--json" => json = true,
            "--seq" => seq = Some(it.next().and_then(|s| s.parse::<u32>().ok()).ok_or("--seq needs a number")?),
            "--emsg" => emsg = Some(it.next().ok_or("--emsg needs a name")?.to_ascii_lowercase()),
            "--job" => job = Some(it.next().and_then(|s| s.parse::<u64>().ok()).ok_or("--job needs a number")?),
            _ if dir.is_none() => dir = Some(PathBuf::from(arg)),
            _ => return Err(USAGE.to_owned()),
        }
    }
    let dir = dir.ok_or(USAGE)?;
    let dump = Dump::load(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if dump.items.is_empty() {
        return Err(format!("no NetHook messages in {}", dir.display()));
    }
    let analyzer = Analyzer::new();
    let tree = tree || seq.is_some() || emsg.is_some() || job.is_some();
    let mut out = Vec::new();
    for item in &dump.items {
        if seq.is_some_and(|s| s != item.sequence) {
            continue;
        }
        if emsg.as_ref().is_some_and(|e| !item.emsg.to_string().to_ascii_lowercase().contains(e)) {
            continue;
        }
        let data =
            if tree || json { Some(item.read().map_err(|e| format!("{}: {e}", item.path.display()))?) } else { None };
        let jobs = data.as_deref().map(job_ids).unwrap_or_default();
        if job.is_some_and(|j| !jobs.contains(&j)) {
            continue;
        }
        let dir = item.direction.as_str();
        if json {
            let mut entry = serde_json::json!({
                "sequence": item.sequence,
                "direction": dir,
                "emsg": item.emsg.to_string(),
                "emsg_id": item.emsg.0,
                "jobs": jobs.iter().map(u64::to_string).collect::<Vec<_>>(),
            });
            if tree {
                entry["tree"] = analyzer.message(data.as_deref().unwrap_or_default()).to_json();
            }
            out.push(entry);
        } else if tree {
            print!("#{} {dir} ", item.sequence);
            println!("{}", analyzer.message(data.as_deref().unwrap_or_default()));
        } else {
            println!("{:>4} {dir:<3} {} ({})", item.sequence, item.emsg, item.emsg.0);
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&out).expect("JSON"));
    }
    Ok(())
}

fn nethook_redact(args: &[String]) -> Result<(), String> {
    let (mut dirs, mut options, mut keep_unknown) = (Vec::new(), RedactOptions::default(), false);
    for arg in args {
        match arg.as_str() {
            "--steam-ids" => options.steam_ids = true,
            "--keep-unknown" => keep_unknown = true,
            _ => dirs.push(PathBuf::from(arg)),
        }
    }
    let [from, to] = &dirs[..] else { return Err(USAGE.to_owned()) };
    let dump = Dump::load(from).map_err(|e| format!("{}: {e}", from.display()))?;
    if dump.items.is_empty() {
        return Err(format!("no NetHook messages in {}", from.display()));
    }
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let analyzer = Analyzer::new();
    let (mut written, mut skipped) = (0, 0);
    for item in &dump.items {
        let data = item.read().map_err(|e| format!("{}: {e}", item.path.display()))?;
        let name = item.path.file_name().expect("a file");
        let redacted = match analyzer.redact(&data, options) {
            Ok(redacted) => redacted,
            Err(e) if keep_unknown => {
                eprintln!("kept unchecked: #{} {}: {e}", item.sequence, item.emsg);
                data
            }
            Err(e) => {
                eprintln!("left out: #{} {}: {e}", item.sequence, item.emsg);
                skipped += 1;
                continue;
            }
        };
        let path = to.join(name);
        std::fs::write(&path, redacted).map_err(|e| format!("{}: {e}", path.display()))?;
        written += 1;
    }
    eprintln!("{written} messages written to {}, {skipped} left out", to.display());
    Ok(())
}

fn dump_protos(args: &[String]) -> Result<(), String> {
    let (mut inputs, mut output) = (Vec::new(), None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-o" => output = Some(PathBuf::from(it.next().ok_or("-o needs a directory")?)),
            _ => inputs.push(PathBuf::from(arg)),
        }
    }
    let first = inputs.first().ok_or(USAGE)?;
    let output = output.unwrap_or_else(|| PathBuf::from(first.file_stem().unwrap_or_default()));

    let mut files = Vec::new();
    for input in &inputs {
        println!("Loading binary '{}'...", input.display());
        let data = std::fs::read(input).map_err(|e| format!("{}: {e}", input.display()))?;
        let found = protodump::scan(&data);
        println!("  found {} descriptors", found.len());
        files.extend(found);
    }
    let collected = protodump::build_pool(files);
    for (name, reason) in &collected.failed {
        println!("  skipped {name}: {reason}");
    }
    for name in &collected.files {
        let file = collected.pool.get_file_by_name(name).expect("added");
        let path = output.join(Path::new(name));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, protodump::render_file(&file)).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("  wrote {}", path.display());
    }
    println!("{} files written to {}", collected.files.len(), output.display());
    Ok(())
}
