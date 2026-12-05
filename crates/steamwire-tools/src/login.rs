//! Logging on for the tools that need an account: by QR code, or with a
//! refresh token kept in a file the user names (`--token-file`).

use std::path::{Path, PathBuf};

use qrcode::render::unicode;
use qrcode::QrCode;
use steamwire::handlers::auth::AuthSessionDetails;
use steamwire::handlers::user::LogOnDetails;
use steamwire::{Config, Events, SteamClient};

pub const USAGE: &str = "\
      --token-file F logs on with the refresh token kept in F, or by QR code
      if F doesn't exist yet, keeping the token there. F logs on to the
      account: keep it private, delete it to forget the account.";

/// Takes `--token-file <path>` out of `args`.
pub fn take_token_file(args: &mut Vec<String>) -> Result<Option<PathBuf>, String> {
    let Some(i) = args.iter().position(|a| a == "--token-file") else { return Ok(None) };
    if i + 1 >= args.len() {
        return Err("--token-file needs a path".into());
    }
    let path = args.remove(i + 1);
    args.remove(i);
    Ok(Some(PathBuf::from(path)))
}

fn print_qr(url: &str) {
    // stderr: stdout is the tool's output
    match QrCode::new(url) {
        Ok(code) => eprintln!("{}", code.render::<unicode::Dense1x2>().quiet_zone(true).build()),
        Err(_) => eprintln!("{url}"),
    }
}

/// The account name and refresh token of a token file: two lines.
fn read_token_file(path: &Path) -> Result<Option<(String, String)>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let mut lines = text.lines().map(str::trim);
            match (lines.next(), lines.next()) {
                (Some(name), Some(token)) if !name.is_empty() && !token.is_empty() => {
                    Ok(Some((name.to_string(), token.to_string())))
                }
                _ => Err(format!("{}: not a token file (the account name, then the token)", path.display())),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Connects and logs on. The events must be kept (and may be ignored)
/// while the client is used.
pub async fn log_on(token_file: Option<&Path>) -> Result<(SteamClient, Events), String> {
    let (client, events) = SteamClient::connect(Config::default()).await.map_err(|e| format!("connecting: {e}"))?;
    let saved = token_file.map(read_token_file).transpose()?.flatten();
    let (username, token) = match saved {
        Some(saved) => saved,
        None => {
            let mut qr = client
                .begin_auth_session_via_qr(&AuthSessionDetails::default())
                .await
                .map_err(|e| format!("starting a QR login: {e}"))?;
            print_qr(qr.challenge_url());
            eprintln!("Scan it with the Steam mobile app.");
            let tokens = qr.wait(print_qr).await.map_err(|e| format!("QR login: {e}"))?;
            if let Some(path) = token_file {
                write_private(path, &format!("{}\n{}\n", tokens.account_name, tokens.refresh_token))
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                eprintln!("the token is kept in {}", path.display());
            }
            (tokens.account_name, tokens.refresh_token)
        }
    };
    client
        .log_on(LogOnDetails { username, access_token: Some(token), ..LogOnDetails::default() })
        .await
        .map_err(|e| format!("logging on: {e}"))?;
    Ok((client, events))
}

/// Writes `text` to `path` readable by the owner only (on Unix; elsewhere the
/// directory's permissions apply): it holds a refresh token.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    // `mode` applies only to a new file: tighten one written before too
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    file.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_file_argument() {
        let mut args: Vec<String> = ["a", "--token-file", "t.txt", "b"].map(String::from).to_vec();
        assert_eq!(take_token_file(&mut args).unwrap(), Some(PathBuf::from("t.txt")));
        assert_eq!(args, ["a", "b"]);
        assert_eq!(take_token_file(&mut args).unwrap(), None);
        assert!(take_token_file(&mut vec!["--token-file".into()]).is_err());
    }
}
