//! Downloading a whole depot into a directory, like DepotDownloader, and
//! updating it in place.
//!
//! Two steps: a [`DepotPlan`] compares the manifest of the last download
//! (if any) with the new one, for the files a filter keeps, without touching
//! the disk: which files are new, changed or gone, and which of their chunks
//! the old version has. It's the dry run. Then [`DepotDownloader::download`]
//! carries it out: files that already match on disk are skipped, chunks
//! already on disk (in the file at the same place, in the old version of any
//! file, or in a download that was cut off) are copied rather than
//! downloaded, the rest comes from the CDN several at a time, every file is
//! checked by SHA-1, and files no longer in the depot are deleted. Then
//! [`manifest_on_disk`] is the manifest to keep for the next update.
//!
//! ```no_run
//! # async fn run(client: steamwire::SteamClient, manifest: steamwire::cdn::DepotManifest,
//! #     old: Option<steamwire::cdn::DepotManifest>, key: Vec<u8>) -> steamwire::Result<()> {
//! use std::path::Path;
//! use steamwire::cdn::{CdnClient, DepotDownloader, DepotPlan, Progress};
//!
//! let plan = DepotPlan::new(old.as_ref(), &manifest, |name| name.ends_with(".dll"));
//! println!("{} files to write, {} bytes to download", plan.files_to_write().count(), plan.download_size());
//!
//! let servers = client.get_servers_for_steam_pipe(None, None).await?;
//! let downloader = DepotDownloader::new(CdnClient::new(), servers, manifest.depot_id, key);
//! let summary = downloader
//!     .download(Path::new("depot"), &plan, |progress| {
//!         if let Progress::FileWritten { name, .. } = progress {
//!             println!("{name}");
//!         }
//!     })
//!     .await?;
//! println!("{} bytes downloaded", summary.downloaded_bytes);
//! # Ok(())
//! # }
//! ```

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use futures_util::stream::{self, StreamExt};
use sha1::{Digest, Sha1};

use super::{CdnClient, ChunkData, DepotManifest, FileData, Server};
use crate::enums::EDepotFileFlag;
use crate::error::{Error, Result};

/// The extension added to a file's name while it's written; it's renamed
/// once its SHA-1 matches, and its chunks are reused if the download is cut
/// off.
pub const PARTIAL_EXTENSION: &str = "steamwire-partial";

/// What happens to a file of the new manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileChange {
    /// Not in the old manifest (or there's none).
    Added,
    /// In the old manifest with other contents.
    Changed,
    /// In the old manifest with the same contents: kept if the file on disk
    /// still matches.
    Unchanged,
}

/// A file of the new manifest, in a [`DepotPlan`].
#[derive(Clone, Debug)]
pub struct FilePlan {
    /// The file.
    pub file: FileData,
    /// How it differs from the old manifest.
    pub change: FileChange,
    /// Its chunks that the old version of the depot has (in any file),
    /// copied from disk if they're still there.
    pub reused: Vec<ReusedChunk>,
    /// Its chunks that come from the CDN.
    pub downloaded: Vec<ChunkData>,
}

/// A chunk the old version of the depot has.
#[derive(Clone, Debug)]
pub struct ReusedChunk {
    /// The chunk, as the new file has it.
    pub chunk: ChunkData,
    /// The old file that has it.
    pub from: String,
    /// Where in that file.
    pub offset: u64,
}

/// What updating a depot from one manifest to another takes, for the files
/// a filter keeps: computed from the manifests alone, so it's also the dry
/// run. [`DepotDownloader::download`] carries it out.
#[derive(Clone, Debug, Default)]
pub struct DepotPlan {
    /// The regular files of the new manifest, in its order.
    pub files: Vec<FilePlan>,
    /// The directories of the new manifest.
    pub directories: Vec<String>,
    /// The symlinks of the new manifest: their names and targets. Not
    /// created.
    pub symlinks: Vec<(String, String)>,
    /// The files of the old manifest that the new one doesn't have.
    pub removed: Vec<String>,
}

impl DepotPlan {
    /// Compares `old`, the manifest of the files on disk (`None` for an empty
    /// directory), with `new`, for the names `keep` returns true for. Names
    /// are as in the manifest, with the OS separator.
    pub fn new(old: Option<&DepotManifest>, new: &DepotManifest, keep: impl Fn(&str) -> bool) -> Self {
        let mut plan = Self::default();
        let old_files: HashMap<&str, &FileData> = old
            .into_iter()
            .flat_map(|m| &m.files)
            .filter(|f| !f.flags.contains(EDepotFileFlag::Directory) && keep(&f.file_name))
            .map(|f| (f.file_name.as_str(), f))
            .collect();
        // where each chunk of the old version is, by chunk ID
        let mut old_chunks: HashMap<&[u8], (&str, u64)> = HashMap::new();
        for file in old.into_iter().flat_map(|m| &m.files) {
            for chunk in &file.chunks {
                old_chunks.entry(chunk.chunk_id.as_slice()).or_insert((file.file_name.as_str(), chunk.offset));
            }
        }

        let mut names = HashSet::new();
        for file in new.files.iter().filter(|f| keep(&f.file_name)) {
            names.insert(file.file_name.as_str());
            if file.flags.contains(EDepotFileFlag::Directory) {
                plan.directories.push(file.file_name.clone());
                continue;
            }
            if file.flags.contains(EDepotFileFlag::Symlink) {
                plan.symlinks.push((file.file_name.clone(), file.link_target.clone().unwrap_or_default()));
                continue;
            }
            let change = match old_files.get(file.file_name.as_str()) {
                None => FileChange::Added,
                Some(old) if old.file_hash == file.file_hash && old.total_size == file.total_size => {
                    FileChange::Unchanged
                }
                Some(_) => FileChange::Changed,
            };
            let (mut reused, mut downloaded) = (Vec::new(), Vec::new());
            for chunk in &file.chunks {
                let from = match change {
                    FileChange::Unchanged => Some((file.file_name.as_str(), chunk.offset)),
                    _ => old_chunks.get(chunk.chunk_id.as_slice()).copied(),
                };
                match from {
                    Some((from, offset)) => {
                        reused.push(ReusedChunk { chunk: chunk.clone(), from: from.to_string(), offset });
                    }
                    None => downloaded.push(chunk.clone()),
                }
            }
            plan.files.push(FilePlan { file: file.clone(), change, reused, downloaded });
        }
        plan.removed = old_files.keys().filter(|name| !names.contains(*name)).map(|name| name.to_string()).collect();
        plan.removed.sort();
        plan
    }

    /// The files that are added or changed.
    pub fn files_to_write(&self) -> impl Iterator<Item = &FilePlan> {
        self.files.iter().filter(|f| f.change != FileChange::Unchanged)
    }

    /// The bytes to download from the CDN (compressed), if the files on
    /// disk are what the old manifest says; files damaged on disk take more.
    /// A chunk new in several files is downloaded for each.
    pub fn download_size(&self) -> u64 {
        self.files.iter().flat_map(|f| &f.downloaded).map(|c| u64::from(c.compressed_length)).sum()
    }

    /// The size of the files the new manifest has, for the names kept.
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.file.total_size).sum()
    }
}

/// Where chunks come from: the CDN, or anything else (a cache, a test).
pub trait ChunkSource: Sync {
    /// The chunk's data, decrypted, decompressed and checked.
    fn chunk(&self, chunk: &ChunkData) -> impl Future<Output = Result<Vec<u8>>> + Send;
}

/// What [`DepotDownloader::download`] is doing, for a progress display.
#[derive(Debug)]
#[non_exhaustive]
pub enum Progress<'a> {
    /// A file is about to be written.
    FileStarted {
        /// Its name.
        name: &'a str,
        /// Its size.
        size: u64,
    },
    /// A chunk is in place: `bytes` (uncompressed) of the file.
    Chunk {
        /// The file.
        name: &'a str,
        /// Its size in the file.
        bytes: u64,
        /// Whether it was downloaded, rather than copied from disk.
        downloaded: bool,
    },
    /// A file was written and checked.
    FileWritten {
        /// Its name.
        name: &'a str,
        /// The bytes downloaded for it (compressed).
        downloaded: u64,
    },
    /// A file on disk already matched.
    UpToDate {
        /// Its name.
        name: &'a str,
        /// Its size.
        size: u64,
    },
    /// A file no longer in the depot was deleted.
    Deleted {
        /// Its name.
        name: &'a str,
    },
}

/// What [`DepotDownloader::download`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DownloadSummary {
    /// Files written.
    pub written: usize,
    /// Files that already matched.
    pub up_to_date: usize,
    /// Files deleted.
    pub deleted: usize,
    /// Symlinks not created.
    pub symlinks_skipped: usize,
    /// Bytes downloaded (compressed).
    pub downloaded_bytes: u64,
    /// Bytes copied from disk.
    pub reused_bytes: u64,
}

/// Chunks from the CDN: each from the first of the servers that gives it.
#[derive(Debug)]
pub struct CdnChunks {
    cdn: CdnClient,
    servers: Vec<Server>,
    depot_id: u32,
    depot_key: Vec<u8>,
    tries: usize,
}

impl CdnChunks {
    /// Asks `servers` (in order, up to 3 per chunk) for `depot_id`'s
    /// chunks, decrypted with `depot_key`.
    pub fn new(cdn: CdnClient, servers: Vec<Server>, depot_id: u32, depot_key: Vec<u8>) -> Self {
        Self { cdn, servers, depot_id, depot_key, tries: 3 }
    }

    /// Downloads a manifest, from the first server that gives it.
    pub async fn manifest(&self, manifest_id: u64, request_code: u64) -> Result<DepotManifest> {
        let mut last = None;
        for server in self.servers.iter().take(self.tries) {
            let manifest = self.cdn.download_manifest(
                self.depot_id,
                manifest_id,
                request_code,
                server,
                Some(&self.depot_key),
                None,
                None,
            );
            match manifest.await {
                Ok(manifest) => return Ok(manifest),
                Err(e) => {
                    tracing::debug!(%server, "manifest: {e}");
                    last = Some(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| Error::Other("no content server".into())))
    }
}

impl ChunkSource for CdnChunks {
    async fn chunk(&self, chunk: &ChunkData) -> Result<Vec<u8>> {
        let mut last = None;
        for server in self.servers.iter().take(self.tries) {
            match self.cdn.download_depot_chunk(self.depot_id, chunk, server, Some(&self.depot_key), None, None).await {
                Ok(data) => return Ok(data),
                Err(e) => {
                    tracing::debug!(%server, "chunk: {e}");
                    last = Some(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| Error::Other("no content server".into())))
    }
}

/// Carries out a [`DepotPlan`] in a directory.
#[derive(Debug)]
pub struct DepotDownloader<S = CdnChunks> {
    source: S,
    parallel: usize,
}

impl DepotDownloader {
    /// Downloads `depot_id`'s chunks from `servers` (see [`CdnChunks`]).
    pub fn new(cdn: CdnClient, servers: Vec<Server>, depot_id: u32, depot_key: Vec<u8>) -> Self {
        Self::with_source(CdnChunks::new(cdn, servers, depot_id, depot_key))
    }
}

impl<S: ChunkSource> DepotDownloader<S> {
    /// Takes the chunks from `source`.
    pub fn with_source(source: S) -> Self {
        Self { source, parallel: 8 }
    }

    /// Downloads up to `parallel` chunks at a time (8 by default).
    pub fn with_parallel(mut self, parallel: usize) -> Self {
        self.parallel = parallel.max(1);
        self
    }

    /// Where the chunks come from.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Brings `dir` to the plan's new manifest: see the [module](self). The
    /// files of the plan's old manifest are expected in `dir`. Stops at the
    /// first error; run it again to go on: what was written is kept, and a
    /// file cut off is resumed.
    pub async fn download(
        &self,
        dir: &Path,
        plan: &DepotPlan,
        mut progress: impl FnMut(Progress<'_>),
    ) -> Result<DownloadSummary> {
        let mut summary = DownloadSummary { symlinks_skipped: plan.symlinks.len(), ..Default::default() };
        fs::create_dir_all(dir)?;
        for name in &plan.directories {
            fs::create_dir_all(local_path(dir, name)?)?;
        }

        for planned in &plan.files {
            let file = &planned.file;
            let path = local_path(dir, &file.file_name)?;
            if is_file_current(&path, file).await {
                summary.up_to_date += 1;
                progress(Progress::UpToDate { name: &file.file_name, size: file.total_size });
                continue;
            }
            progress(Progress::FileStarted { name: &file.file_name, size: file.total_size });
            let (downloaded, reused) = self.write_file(dir, planned, &path, &mut progress).await?;
            summary.written += 1;
            summary.downloaded_bytes += downloaded;
            summary.reused_bytes += reused;
            progress(Progress::FileWritten { name: &file.file_name, downloaded });
        }

        for name in &plan.removed {
            let Ok(path) = local_path(dir, name) else { continue };
            if fs::remove_file(&path).is_ok() {
                summary.deleted += 1;
                progress(Progress::Deleted { name });
            }
        }
        Ok(summary)
    }

    /// Writes `file` to `path`, from the chunks on disk and the source.
    /// Returns the bytes downloaded and copied.
    async fn write_file(
        &self,
        dir: &Path,
        planned: &FilePlan,
        path: &Path,
        progress: &mut impl FnMut(Progress<'_>),
    ) -> Result<(u64, u64)> {
        let file = &planned.file;
        let old: HashMap<&[u8], &ReusedChunk> =
            planned.reused.iter().map(|r| (r.chunk.chunk_id.as_slice(), r)).collect();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let partial = partial_path(path);
        let mut out = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&partial)?;
        out.set_len(file.total_size)?;

        // Chunks already on disk: in a download that was cut off, in the
        // file at the same place, or anywhere in the old version.
        let mut missing = Vec::new();
        let mut reused = 0;
        for chunk in &file.chunks {
            if read_chunk(&mut out, chunk.offset, chunk).is_some() {
                reused += u64::from(chunk.uncompressed_length);
                progress(Progress::Chunk {
                    name: &file.file_name,
                    bytes: chunk.uncompressed_length.into(),
                    downloaded: false,
                });
                continue;
            }
            let found = read_chunk_at(path, chunk.offset, chunk).or_else(|| {
                let reused = old.get(chunk.chunk_id.as_slice())?;
                read_chunk_at(&local_path(dir, &reused.from).ok()?, reused.offset, chunk)
            });
            match found {
                Some(data) => {
                    out.seek(SeekFrom::Start(chunk.offset))?;
                    out.write_all(&data)?;
                    reused += data.len() as u64;
                    progress(Progress::Chunk { name: &file.file_name, bytes: data.len() as u64, downloaded: false });
                }
                None => missing.push(chunk),
            }
        }

        let mut downloaded = 0;
        let mut results = stream::iter(missing)
            .map(|chunk| async move { self.source.chunk(chunk).await.map(|data| (chunk, data)) })
            .buffer_unordered(self.parallel);
        while let Some(result) = results.next().await {
            let (chunk, data) = result?;
            if data.len() != chunk.uncompressed_length as usize {
                return Err(Error::InvalidData(format!("{}: a chunk of the wrong size", file.file_name)));
            }
            out.seek(SeekFrom::Start(chunk.offset))?;
            out.write_all(&data)?;
            downloaded += u64::from(chunk.compressed_length);
            progress(Progress::Chunk { name: &file.file_name, bytes: data.len() as u64, downloaded: true });
        }
        out.flush()?;
        drop(out);

        if sha1_of_file(partial.clone()).await.as_deref() != Some(file.file_hash.as_slice()) {
            let _ = fs::remove_file(&partial);
            return Err(Error::InvalidData(format!("{}: SHA-1 mismatch after download", file.file_name)));
        }
        fs::rename(&partial, path)?;
        Ok((downloaded, reused))
    }
}

/// The manifest of what's in the directory once a plan made with `keep` was
/// carried out: `new`'s files that `keep` keeps, and `old`'s others, left as
/// they were. Save it as the next plan's `old`: saving `new` after a
/// filtered download would claim files that weren't written, and the files
/// they replace would never be deleted.
pub fn manifest_on_disk(
    old: Option<&DepotManifest>,
    new: &DepotManifest,
    keep: impl Fn(&str) -> bool,
) -> DepotManifest {
    let mut files: Vec<FileData> = new.files.iter().filter(|f| keep(&f.file_name)).cloned().collect();
    files.extend(old.into_iter().flat_map(|m| &m.files).filter(|f| !keep(&f.file_name)).cloned());
    DepotManifest {
        total_uncompressed_size: files.iter().map(|f| f.total_size).sum(),
        total_compressed_size: files.iter().flat_map(|f| &f.chunks).map(|c| u64::from(c.compressed_length)).sum(),
        files,
        filenames_encrypted: false,
        depot_id: new.depot_id,
        manifest_gid: new.manifest_gid,
        creation_time: new.creation_time,
        encrypted_crc: 0,
    }
}

/// Where `path` is written before it's checked: `path` with
/// [`PARTIAL_EXTENSION`] added (not replacing its own, so that `a.dll` and
/// `a.pdb` don't share one).
fn partial_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(PARTIAL_EXTENSION);
    PathBuf::from(name)
}

/// The local path of a manifest file name, refusing names that would leave
/// `dir` (absolute paths, `..`).
pub fn local_path(dir: &Path, name: &str) -> Result<PathBuf> {
    let relative = PathBuf::from(name.replace('\\', "/"));
    if relative.as_os_str().is_empty() || relative.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(Error::InvalidData(format!("unsafe file name in the manifest: {name}")));
    }
    Ok(dir.join(relative))
}

/// Whether the file at `path` has `file`'s size and SHA-1.
async fn is_file_current(path: &Path, file: &FileData) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == file.total_size)
        && sha1_of_file(path.to_path_buf()).await.as_deref() == Some(file.file_hash.as_slice())
}

/// The SHA-1 of a file, hashed off the async threads.
async fn sha1_of_file(path: PathBuf) -> Option<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        let mut file = File::open(path).ok()?;
        let mut hasher = Sha1::new();
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let n = file.read(&mut buffer).ok()?;
            if n == 0 {
                return Some(hasher.finalize().to_vec());
            }
            hasher.update(&buffer[..n]);
        }
    })
    .await
    .ok()
    .flatten()
}

/// The chunk at `offset` in `file`, if its SHA-1 is the chunk's ID.
fn read_chunk(file: &mut File, offset: u64, chunk: &ChunkData) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut data = vec![0u8; chunk.uncompressed_length as usize];
    file.read_exact(&mut data).ok()?;
    (Sha1::digest(&data).as_slice() == chunk.chunk_id.as_slice()).then_some(data)
}

fn read_chunk_at(path: &Path, offset: u64, chunk: &ChunkData) -> Option<Vec<u8>> {
    read_chunk(&mut File::open(path).ok()?, offset, chunk)
}

#[cfg(test)]
mod tests;
