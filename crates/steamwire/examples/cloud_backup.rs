//! Backs up an app's Steam Cloud files of your own account: logs on by QR
//! code, lists the files (`Cloud.EnumerateUserFiles`), asks where each one
//! is (`Cloud.ClientFileDownload`) and downloads it into a directory,
//! unzipping the files Steam stores compressed and checking each one's SHA-1.
//! Read-only: nothing in the cloud is changed. Encrypted files are listed and
//! skipped. Prints file names and sizes only: no tokens.
//!
//! Not yet run against Steam: that the compressed files are the ones whose
//! `file_size` and `raw_file_size` differ, and that they are zip archives,
//! is unverified.
//!
//! ```sh
//! cargo run -p steamwire --example cloud_backup -- <app id> [<dir>] [--list]
//! ```

use std::path::{Component, Path, PathBuf};

use qrcode::render::unicode;
use qrcode::QrCode;
use sha1::{Digest, Sha1};
use steamwire::handlers::auth::AuthSessionDetails;
use steamwire::handlers::user::LogOnDetails;
use steamwire::protos::steam::{CCloudClientFileDownloadRequest, CCloudEnumerateUserFilesRequest, CCloudUserFile};
use steamwire::services::Cloud;
use steamwire::util::compression::zip_decompress;
use steamwire::{Config, SteamClient};

fn print_qr(url: &str) {
    match QrCode::new(url) {
        Ok(code) => println!("{}", code.render::<unicode::Dense1x2>().quiet_zone(true).build()),
        Err(_) => println!("{url}"),
    }
}

/// Where `name` goes under `dir`: cloud names use `/`, and nothing may leave
/// the directory.
fn target(dir: &Path, name: &str) -> Option<PathBuf> {
    let relative = Path::new(name);
    let normal = relative.components().all(|c| matches!(c, Component::Normal(_)));
    (normal && !name.is_empty()).then(|| dir.join(relative))
}

/// Every file of the app, page by page.
async fn list(cloud: &Cloud<'_, SteamClient>, app_id: u32) -> steamwire::Result<Vec<CCloudUserFile>> {
    let mut files = Vec::new();
    loop {
        let page = cloud
            .enumerate_user_files(CCloudEnumerateUserFilesRequest {
                appid: Some(app_id),
                extended_details: Some(true),
                count: Some(500),
                start_index: Some(files.len() as u32),
            })
            .await?;
        let (got, total) = (page.files.len(), page.total_files() as usize);
        files.extend(page.files);
        if got == 0 || files.len() >= total {
            return Ok(files);
        }
    }
}

async fn download(
    cloud: &Cloud<'_, SteamClient>,
    http: &reqwest::Client,
    app_id: u32,
    file: &CCloudUserFile,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let place = cloud
        .client_file_download(CCloudClientFileDownloadRequest {
            appid: Some(app_id),
            filename: Some(file.filename().to_string()),
            ..Default::default()
        })
        .await?;
    if place.encrypted() {
        return Err("encrypted: skipped".into());
    }
    let scheme = if place.use_https() { "https" } else { "http" };
    let mut request = http.get(format!("{scheme}://{}{}", place.url_host(), place.url_path()));
    for header in &place.request_headers {
        request = request.header(header.name(), header.value());
    }
    let response = request.send().await?.error_for_status()?;
    let body = response.bytes().await?;
    // stored compressed when the sizes differ
    let data = if place.file_size() != place.raw_file_size() { zip_decompress(&body, true)? } else { body.to_vec() };
    if data.len() != place.raw_file_size() as usize {
        return Err(format!("{} bytes instead of {}", data.len(), place.raw_file_size()).into());
    }
    if !place.sha_file().is_empty() && Sha1::digest(&data).as_slice() != place.sha_file() {
        return Err("SHA-1 mismatch".into());
    }
    Ok(data)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let list_only = args.iter().any(|a| a == "--list");
    let mut positional = args.iter().filter(|a| *a != "--list");
    let app_id: u32 = positional.next().ok_or("usage: cloud_backup <app id> [<dir>] [--list]")?.parse()?;
    let dir = PathBuf::from(positional.next().cloned().unwrap_or_else(|| format!("cloud-{app_id}")));

    let (client, _events) = SteamClient::connect(Config::default()).await?;
    let mut qr = client.begin_auth_session_via_qr(&AuthSessionDetails::default()).await?;
    print_qr(qr.challenge_url());
    println!("Scan it with the Steam mobile app.");
    let tokens = qr.wait(print_qr).await?;
    client
        .log_on(LogOnDetails {
            username: tokens.account_name.clone(),
            access_token: Some(tokens.refresh_token.clone()),
            ..LogOnDetails::default()
        })
        .await?;

    let cloud = Cloud::new(&client);
    let files = list(&cloud, app_id).await?;
    println!("{} files in app {app_id}'s cloud", files.len());
    let http = reqwest::Client::new();
    let (mut saved, mut failed) = (0, 0);
    for file in &files {
        println!("  {} ({} bytes)", file.filename(), file.file_size());
        if list_only {
            continue;
        }
        let Some(path) = target(&dir, file.filename()) else {
            println!("    skipped: the name leaves the directory");
            failed += 1;
            continue;
        };
        match download(&cloud, &http, app_id, file).await {
            Ok(data) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&path, data)?;
                saved += 1;
            }
            Err(e) => {
                println!("    failed: {e}");
                failed += 1;
            }
        }
    }
    if !list_only {
        println!("{saved} saved to {}, {failed} not", dir.display());
    }
    client.log_off()?;
    Ok(())
}
