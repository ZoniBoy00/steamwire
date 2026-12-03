//! Downloads a whole depot, like DepotDownloader, with
//! `steamwire::cdn::depot`: the files of a branch's manifest, several chunks
//! at a time, every file checked by SHA-1.
//!
//! Run again on the same directory, it updates in place: files that already
//! match are skipped, chunks found in the old files (by the manifest saved
//! last time, or at the same place in the file) are reused rather than
//! downloaded, files no longer in the depot are deleted, and a download that
//! was cut off goes on. `steamwire-tools depot` adds file filters and a dry
//! run.
//!
//! Anonymous accounts can download free depots such as Spacewar's (the
//! default).
//!
//! ```sh
//! cargo run --release -p steamwire --example depot_download -- [app] [depot] [dir] [--branch name] [--parallel n]
//! ```

use std::fs;
use std::path::PathBuf;

use steamwire::cdn::depot::{manifest_on_disk, CdnChunks};
use steamwire::cdn::{CdnClient, DepotDownloader, DepotManifest, DepotPlan, Progress, Server};
use steamwire::{Config, Error, SteamClient};

struct Options {
    app_id: u32,
    depot_id: u32,
    dir: PathBuf,
    branch: String,
    parallel: usize,
}

fn options() -> Options {
    let mut positional = Vec::new();
    let mut branch = "public".to_string();
    let mut parallel = 8;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--branch" => branch = args.next().expect("--branch needs a name"),
            "--parallel" => parallel = args.next().and_then(|n| n.parse().ok()).expect("--parallel needs a number"),
            _ => positional.push(arg),
        }
    }
    let app_id = positional.first().map_or(480, |a| a.parse().expect("app ID"));
    let depot_id = positional.get(1).map_or(481, |d| d.parse().expect("depot ID"));
    let dir = positional.get(2).map_or_else(|| PathBuf::from(format!("depot_{depot_id}")), PathBuf::from);
    Options { app_id, depot_id, dir, branch, parallel: parallel.max(1) }
}

#[tokio::main]
async fn main() -> steamwire::Result<()> {
    let options = options();
    let (client, _events) = SteamClient::connect(Config::default()).await?;
    client.log_on_anonymous().await?;

    let info = client.pics_get_product_info(&[options.app_id.into()], &[]).await?;
    let app = info.apps.get(&options.app_id).ok_or(Error::Other("no product info for the app".into()))?;
    let branch = &app.key_values["depots"][&*options.depot_id.to_string()]["manifests"][&*options.branch];
    let manifest_id: u64 = branch["gid"]
        .as_str()
        .or_else(|| branch.as_str())
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error::Other(format!("depot {} has no '{}' manifest", options.depot_id, options.branch)))?;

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
    println!(
        "depot {} manifest {manifest_id}: {} files, {} bytes",
        options.depot_id,
        manifest.files.len(),
        manifest.total_uncompressed_size
    );

    // The manifest of the last download: what's on disk
    let saved = options.dir.join(".steamwire").join(format!("{}.manifest", options.depot_id));
    let old = DepotManifest::load_from_file(&saved).ok();
    let plan = DepotPlan::new(old.as_ref(), &manifest, |_| true);

    let started = std::time::Instant::now();
    let downloader = DepotDownloader::with_source(chunks).with_parallel(options.parallel);
    let summary = downloader
        .download(&options.dir, &plan, |progress| {
            if let Progress::FileWritten { name, downloaded } = progress {
                println!("{name} ({downloaded} bytes downloaded)");
            }
        })
        .await?;
    fs::create_dir_all(saved.parent().expect("a parent"))?;
    manifest_on_disk(old.as_ref(), &manifest, |_| true).save_to_file(&saved)?;

    println!(
        "done in {:.1?}: {} files written ({} bytes downloaded), {} up to date, {} deleted",
        started.elapsed(),
        summary.written,
        summary.downloaded_bytes,
        summary.up_to_date,
        summary.deleted
    );
    Ok(())
}
