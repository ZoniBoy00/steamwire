//! `steamwire-tools depot`: downloads or updates a depot with
//! `steamwire::cdn::depot`, logged on anonymously (free depots only).

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use steamwire::cdn::depot::{CdnChunks, FileChange};
use steamwire::cdn::{CdnClient, DepotDownloader, DepotManifest, DepotPlan, Progress, Server};
use steamwire::{Config, SteamClient};
use steamwire_tools::glob;

pub const USAGE: &str = "\
  steamwire-tools depot <app> <depot> [dir] [--branch NAME] [--manifest ID]
                        [--filter PATTERN]... [--parallel N] [--dry-run]
      Downloads a depot into dir (depot_<depot> by default), or updates it
      in place: files that match are kept, chunks already on disk are
      copied, files gone from the depot are deleted, and a download that
      was cut off goes on. --filter keeps the files matching any pattern
      (* and ?, e.g. \"*.dll\"); --dry-run shows what would change. Logs on
      anonymously, so only free depots (such as 480 481, Spacewar).";

struct Options {
    app_id: u32,
    depot_id: u32,
    dir: PathBuf,
    branch: String,
    manifest_id: Option<u64>,
    filters: Vec<String>,
    parallel: usize,
    dry_run: bool,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut positional = Vec::new();
    let (mut branch, mut manifest_id, mut filters, mut parallel, mut dry_run) =
        ("public".to_owned(), None, Vec::new(), 8, false);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--branch" => branch = value("--branch")?,
            "--manifest" => manifest_id = Some(value("--manifest")?.parse().map_err(|_| "--manifest needs an ID")?),
            "--filter" => filters.push(value("--filter")?),
            "--parallel" => parallel = value("--parallel")?.parse().map_err(|_| "--parallel needs a number")?,
            "--dry-run" => dry_run = true,
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            _ => positional.push(arg.clone()),
        }
    }
    let number = |i: usize, what: &str| -> Result<u32, String> {
        positional
            .get(i)
            .ok_or_else(|| format!("the {what} ID is missing"))?
            .parse()
            .map_err(|_| format!("bad {what} ID"))
    };
    let (app_id, depot_id) = (number(0, "app")?, number(1, "depot")?);
    let dir = positional.get(2).map_or_else(|| PathBuf::from(format!("depot_{depot_id}")), PathBuf::from);
    Ok(Options { app_id, depot_id, dir, branch, manifest_id, filters, parallel: parallel.max(1), dry_run })
}

pub fn run(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    runtime.block_on(download(options)).map_err(|e| e.to_string())
}

async fn download(options: Options) -> steamwire::Result<()> {
    let (client, _events) = SteamClient::connect(Config::default()).await?;
    client.log_on_anonymous().await?;
    let manifest_id = match options.manifest_id {
        Some(id) => id,
        None => manifest_of_branch(&client, &options).await?,
    };
    let depot_key = client.get_depot_decryption_key(options.depot_id, options.app_id).await?;
    let request_code = client
        .get_manifest_request_code(options.depot_id, options.app_id, manifest_id, Some(&options.branch), None)
        .await?;
    let servers: Vec<Server> = client
        .get_servers_for_steam_pipe(None, None)
        .await?
        .into_iter()
        .filter(|s| s.allowed_app_ids.is_empty() || s.allowed_app_ids.contains(&options.app_id))
        .collect();
    client.log_off()?;

    let chunks = CdnChunks::new(CdnClient::new(), servers, options.depot_id, depot_key);
    let manifest = chunks.manifest(manifest_id, request_code).await?;

    // The manifest of the last download: what's on disk
    let saved = options.dir.join(".steamwire").join(format!("{}.manifest", options.depot_id));
    let old = DepotManifest::load_from_file(&saved).ok();
    let keep = |name: &str| options.filters.is_empty() || options.filters.iter().any(|p| glob::matches(p, name));
    let plan = DepotPlan::new(old.as_ref(), &manifest, keep);
    println!(
        "depot {} manifest {manifest_id}: {} files ({} kept, {} bytes); {} to write, {} to delete, up to {} bytes to download",
        options.depot_id,
        manifest.files.len(),
        plan.files.len(),
        plan.total_size(),
        plan.files_to_write().count(),
        plan.removed.len(),
        plan.download_size(),
    );

    if options.dry_run {
        for file in plan.files_to_write() {
            let change = if file.change == FileChange::Added { "add" } else { "change" };
            let size: u64 = file.downloaded.iter().map(|c| u64::from(c.compressed_length)).sum();
            println!("{change:>6} {} ({} bytes, {size} to download)", file.file.file_name, file.file.total_size);
        }
        for name in &plan.removed {
            println!("delete {name}");
        }
        for (name, target) in &plan.symlinks {
            println!("  skip {name} -> {target} (symlink)");
        }
        println!("(dry run: files already changed on disk are found while downloading)");
        return Ok(());
    }

    let started = Instant::now();
    let downloader = DepotDownloader::with_source(chunks).with_parallel(options.parallel);
    let (mut done, total) = (0u64, plan.total_size());
    let summary = downloader
        .download(&options.dir, &plan, |progress| match progress {
            Progress::Chunk { bytes, .. } => {
                done += bytes;
                print!("\r{:5.1}%", done as f64 * 100.0 / total.max(1) as f64);
                let _ = std::io::stdout().flush();
            }
            Progress::UpToDate { name } => done += plan_size(&plan, name),
            Progress::FileWritten { name, downloaded } => println!("\r{name} ({downloaded} bytes downloaded)"),
            Progress::Deleted { name } => println!("deleted {name}"),
            _ => {}
        })
        .await?;
    fs::create_dir_all(saved.parent().expect("a parent"))?;
    manifest.save_to_file(&saved)?;
    println!(
        "done in {:.1?}: {} written ({} bytes downloaded, {} copied), {} up to date, {} deleted, {} symlinks skipped",
        started.elapsed(),
        summary.written,
        summary.downloaded_bytes,
        summary.reused_bytes,
        summary.up_to_date,
        summary.deleted,
        summary.symlinks_skipped,
    );
    Ok(())
}

fn plan_size(plan: &DepotPlan, name: &str) -> u64 {
    plan.files.iter().find(|f| f.file.file_name == name).map_or(0, |f| f.file.total_size)
}

/// The branch's manifest ID, from the app's product info.
async fn manifest_of_branch(client: &SteamClient, options: &Options) -> steamwire::Result<u64> {
    let info = client.pics_get_product_info(&[options.app_id.into()], &[]).await?;
    let app = info.apps.get(&options.app_id).ok_or(steamwire::Error::Other("no product info for the app".into()))?;
    let branch = &app.key_values["depots"][&*options.depot_id.to_string()]["manifests"][&*options.branch];
    branch["gid"].as_str().or_else(|| branch.as_str()).and_then(|s| s.parse().ok()).ok_or_else(|| {
        steamwire::Error::Other(format!("depot {} has no '{}' manifest", options.depot_id, options.branch))
    })
}
