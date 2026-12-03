use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::*;

/// A chunk holding `data`, at `offset` in its file.
fn chunk(data: &[u8], offset: u64) -> ChunkData {
    ChunkData {
        chunk_id: Sha1::digest(data).to_vec(),
        checksum: 0,
        offset,
        compressed_length: data.len() as u32 + 1,
        uncompressed_length: data.len() as u32,
    }
}

/// A file named `name` made of `parts`, one chunk each.
fn file(name: &str, parts: &[&[u8]]) -> FileData {
    let mut chunks = Vec::new();
    let mut offset = 0;
    for part in parts {
        chunks.push(chunk(part, offset));
        offset += part.len() as u64;
    }
    FileData {
        file_name: name.into(),
        chunks,
        total_size: offset,
        file_hash: Sha1::digest(parts.concat()).to_vec(),
        ..Default::default()
    }
}

fn directory(name: &str) -> FileData {
    FileData { file_name: name.into(), flags: EDepotFileFlag::Directory, ..Default::default() }
}

fn manifest(files: Vec<FileData>) -> DepotManifest {
    DepotManifest { files, depot_id: 7, ..Default::default() }
}

const A: &[u8] = b"aaaaaaaa";
const B: &[u8] = b"bbbbbb";
const C: &[u8] = b"cccc";
const D: &[u8] = b"dddddddddd";
const E: &[u8] = b"eeeee";
const F: &[u8] = b"ff";

/// Chunks from memory, counting what's asked (the parts sort as their order);
/// fails for those in `failing`.
#[derive(Default)]
struct Memory {
    chunks: HashMap<Vec<u8>, Vec<u8>>,
    asked: Mutex<Vec<Vec<u8>>>,
    failing: Mutex<HashSet<Vec<u8>>>,
    corrupt: bool,
    calls: AtomicUsize,
}

impl Memory {
    fn with(parts: &[&[u8]]) -> Self {
        let chunks = parts.iter().map(|p| (Sha1::digest(p).to_vec(), p.to_vec())).collect();
        Self { chunks, ..Default::default() }
    }

    /// The contents of the chunks asked for, sorted.
    fn asked(&self) -> Vec<Vec<u8>> {
        let mut asked: Vec<_> = self.asked.lock().unwrap().iter().map(|id| self.chunks[id].clone()).collect();
        asked.sort();
        asked
    }
}

impl ChunkSource for Memory {
    async fn chunk(&self, chunk: &ChunkData) -> Result<Vec<u8>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.failing.lock().unwrap().contains(&chunk.chunk_id) {
            return Err(Error::HttpStatus(503));
        }
        self.asked.lock().unwrap().push(chunk.chunk_id.clone());
        let mut data = self.chunks.get(&chunk.chunk_id).cloned().ok_or(Error::HttpStatus(404))?;
        if self.corrupt {
            data[0] ^= 1;
        }
        Ok(data)
    }
}

/// An empty directory of its own.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("steamwire-depot-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn names(plan: &DepotPlan, change: FileChange) -> Vec<&str> {
    plan.files.iter().filter(|f| f.change == change).map(|f| f.file.file_name.as_str()).collect()
}

fn version_1() -> DepotManifest {
    manifest(vec![directory("bin"), file("bin/a.dll", &[A, B]), file("b.txt", &[C]), file("gone.txt", &[D])])
}

fn version_2() -> DepotManifest {
    manifest(vec![
        directory("bin"),
        file("bin/a.dll", &[A, B]),
        // changed: C stays, E is new
        file("b.txt", &[C, E]),
        // added: B is in bin/a.dll already
        file("new.txt", &[F, B]),
    ])
}

#[test]
fn plans_a_first_download() {
    let new = version_1();
    let plan = DepotPlan::new(None, &new, |_| true);
    assert_eq!(names(&plan, FileChange::Added), ["bin/a.dll", "b.txt", "gone.txt"]);
    assert_eq!(plan.directories, ["bin"]);
    assert!(plan.removed.is_empty());
    assert!(plan.files.iter().all(|f| f.reused.is_empty()));
    assert_eq!(plan.files_to_write().count(), 3);
    assert_eq!(plan.download_size(), (A.len() + B.len() + C.len() + D.len() + 4) as u64);
    assert_eq!(plan.total_size(), (A.len() + B.len() + C.len() + D.len()) as u64);
}

#[test]
fn plans_an_update() {
    let (old, new) = (version_1(), version_2());
    let plan = DepotPlan::new(Some(&old), &new, |_| true);
    assert_eq!(names(&plan, FileChange::Unchanged), ["bin/a.dll"]);
    assert_eq!(names(&plan, FileChange::Changed), ["b.txt"]);
    assert_eq!(names(&plan, FileChange::Added), ["new.txt"]);
    assert_eq!(plan.removed, ["gone.txt"]);
    assert_eq!(plan.files_to_write().count(), 2);

    let new_txt = &plan.files[2];
    assert_eq!(new_txt.downloaded, [chunk(F, 0)]);
    assert_eq!(new_txt.reused.len(), 1);
    assert_eq!((new_txt.reused[0].from.as_str(), new_txt.reused[0].offset), ("bin/a.dll", A.len() as u64));
    // E and F only
    assert_eq!(plan.download_size(), (E.len() + F.len() + 2) as u64);
}

#[test]
fn plans_only_the_files_kept() {
    let (old, new) = (version_1(), version_2());
    let plan = DepotPlan::new(Some(&old), &new, |name| name.ends_with(".txt") && name != "gone.txt");
    assert_eq!(names(&plan, FileChange::Changed), ["b.txt"]);
    assert_eq!(names(&plan, FileChange::Added), ["new.txt"]);
    // gone.txt isn't kept, so it isn't deleted either
    assert!(plan.removed.is_empty());
    assert!(plan.directories.is_empty());
    // B is still found in the old bin/a.dll
    assert_eq!(plan.download_size(), (E.len() + F.len() + 2) as u64);
}

#[tokio::test]
async fn downloads_then_updates_in_place() {
    let dir = temp_dir("update");
    let (old, new) = (version_1(), version_2());

    let source = Memory::with(&[A, B, C, D, E, F]);
    let downloader = DepotDownloader::with_source(source).with_parallel(2);
    let plan = DepotPlan::new(None, &old, |_| true);
    let mut written = Vec::new();
    let summary = downloader
        .download(&dir, &plan, |p| {
            if let Progress::FileWritten { name, .. } = p {
                written.push(name.to_string());
            }
        })
        .await
        .unwrap();
    assert_eq!(written, ["bin/a.dll", "b.txt", "gone.txt"]);
    assert_eq!((summary.written, summary.up_to_date, summary.deleted), (3, 0, 0));
    assert_eq!(fs::read(dir.join("bin/a.dll")).unwrap(), [A, B].concat());
    assert_eq!(downloader.source().asked(), [A, B, C, D].map(<[u8]>::to_vec));

    // the update downloads E and F only, and copies the rest
    let downloader = DepotDownloader::with_source(Memory::with(&[A, B, C, D, E, F]));
    let plan = DepotPlan::new(Some(&old), &new, |_| true);
    let summary = downloader.download(&dir, &plan, |_| {}).await.unwrap();
    assert_eq!(downloader.source().asked(), [E.to_vec(), F.to_vec()]);
    assert_eq!((summary.written, summary.up_to_date, summary.deleted), (2, 1, 1));
    assert_eq!(summary.downloaded_bytes, (E.len() + F.len() + 2) as u64);
    assert_eq!(summary.reused_bytes, (C.len() + B.len()) as u64);
    assert_eq!(fs::read(dir.join("b.txt")).unwrap(), [C, E].concat());
    assert_eq!(fs::read(dir.join("new.txt")).unwrap(), [F, B].concat());
    assert!(!dir.join("gone.txt").exists());

    // run again: nothing to do
    let downloader = DepotDownloader::with_source(Memory::with(&[]));
    let summary = downloader.download(&dir, &plan, |_| {}).await.unwrap();
    assert_eq!((summary.written, summary.up_to_date), (0, 3));
    assert_eq!(downloader.source().calls.load(Ordering::SeqCst), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn resumes_a_file_cut_off() {
    let dir = temp_dir("resume");
    let new = manifest(vec![file("big.bin", &[A, B, C, D])]);
    let plan = DepotPlan::new(None, &new, |_| true);

    let source = Memory::with(&[A, B, C, D]);
    source.failing.lock().unwrap().insert(Sha1::digest(D).to_vec());
    let downloader = DepotDownloader::with_source(source).with_parallel(1);
    assert!(matches!(downloader.download(&dir, &plan, |_| {}).await, Err(Error::HttpStatus(503))));
    assert!(!dir.join("big.bin").exists());
    assert!(dir.join(format!("big.bin.{PARTIAL_EXTENSION}")).exists());

    // the next run takes what the cut-off one wrote
    let downloader = DepotDownloader::with_source(Memory::with(&[A, B, C, D]));
    let summary = downloader.download(&dir, &plan, |_| {}).await.unwrap();
    assert_eq!(downloader.source().asked(), [D.to_vec()]);
    assert_eq!(summary.reused_bytes, (A.len() + B.len() + C.len()) as u64);
    assert_eq!(fs::read(dir.join("big.bin")).unwrap(), [A, B, C, D].concat());
    assert!(!dir.join(format!("big.bin.{PARTIAL_EXTENSION}")).exists());
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn downloads_again_what_was_damaged_on_disk() {
    let dir = temp_dir("damaged");
    let version = version_1();
    let plan = DepotPlan::new(None, &version, |_| true);
    DepotDownloader::with_source(Memory::with(&[A, B, C, D])).download(&dir, &plan, |_| {}).await.unwrap();

    // a byte of B changed: the plan has nothing to write, but the file doesn't match
    let path = dir.join("bin/a.dll");
    let mut data = fs::read(&path).unwrap();
    data[A.len()] = b'x';
    fs::write(&path, data).unwrap();
    let plan = DepotPlan::new(Some(&version), &version, |_| true);
    assert_eq!(plan.files_to_write().count(), 0);
    let downloader = DepotDownloader::with_source(Memory::with(&[A, B, C, D]));
    let summary = downloader.download(&dir, &plan, |_| {}).await.unwrap();
    assert_eq!(downloader.source().asked(), [B.to_vec()]);
    assert_eq!((summary.written, summary.up_to_date), (1, 2));
    assert_eq!(fs::read(&path).unwrap(), [A, B].concat());
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_file_that_doesnt_match_its_hash_is_dropped() {
    let dir = temp_dir("corrupt");
    let new = manifest(vec![file("x.bin", &[A])]);
    let plan = DepotPlan::new(None, &new, |_| true);
    let downloader = DepotDownloader::with_source(Memory { corrupt: true, ..Memory::with(&[A]) });
    assert!(matches!(downloader.download(&dir, &plan, |_| {}).await, Err(Error::InvalidData(_))));
    assert!(!dir.join("x.bin").exists());
    assert!(!dir.join(format!("x.bin.{PARTIAL_EXTENSION}")).exists());
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_filtered_update_keeps_the_rest_for_the_next_one() {
    let dir = temp_dir("filtered");
    let (v1, v2) = (version_1(), version_2());
    let all = |_: &str| true;
    let plan = DepotPlan::new(None, &v1, all);
    DepotDownloader::with_source(Memory::with(&[A, B, C, D])).download(&dir, &plan, |_| {}).await.unwrap();
    let on_disk = manifest_on_disk(None, &v1, all);
    assert_eq!(on_disk.files, v1.files);

    // only b.txt is updated: the rest stays as v1 had it
    let only_b = |name: &str| name == "b.txt";
    let plan = DepotPlan::new(Some(&on_disk), &v2, only_b);
    DepotDownloader::with_source(Memory::with(&[C, E])).download(&dir, &plan, |_| {}).await.unwrap();
    let on_disk = manifest_on_disk(Some(&on_disk), &v2, only_b);
    let names: Vec<_> = on_disk.files.iter().map(|f| f.file_name.as_str()).collect();
    assert_eq!(names, ["b.txt", "bin", "bin/a.dll", "gone.txt"]);
    assert!(dir.join("gone.txt").exists());

    // the next full update still deletes gone.txt and writes new.txt
    let plan = DepotPlan::new(Some(&on_disk), &v2, all);
    assert_eq!(plan.removed, ["gone.txt"]);
    assert_eq!(names_of(plan.files_to_write()), ["new.txt"]);
    let summary = DepotDownloader::with_source(Memory::with(&[F, B])).download(&dir, &plan, |_| {}).await.unwrap();
    assert_eq!((summary.written, summary.deleted), (1, 1));
    assert!(!dir.join("gone.txt").exists());
    let _ = fs::remove_dir_all(&dir);
}

fn names_of<'a>(files: impl Iterator<Item = &'a FilePlan>) -> Vec<&'a str> {
    files.map(|f| f.file.file_name.as_str()).collect()
}

#[test]
fn refuses_names_that_leave_the_directory() {
    let dir = Path::new("depot");
    assert_eq!(local_path(dir, "bin\\a.dll").unwrap(), dir.join("bin").join("a.dll"));
    for name in ["../x", "bin/../../x", "/etc/passwd", "", "./a"] {
        assert!(local_path(dir, name).is_err(), "{name}");
    }
    #[cfg(windows)]
    assert!(local_path(dir, "C:\\Windows\\x").is_err());
}
