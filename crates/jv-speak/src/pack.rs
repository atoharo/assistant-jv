//! The voice files: which ones, are they there, and getting them.
//!
//! The archive holds more than we use, including data under other licences (`espeak-ng-data`, GPL)
//! and Chinese dictionaries. Only the five files in [`FILES`] are ever written to disk; the archive
//! itself is deleted after use.

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// Size of the download, for the progress bar. The publisher repacks the archive now and then (other
/// languages change), so its exact size and hash are not relied on: every file that is kept is checked.
pub const PACK_BYTES: u64 = 349_894_751;
const PACK_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2";

/// (name, size, SHA-256) of every file that is kept.
const FILES: [(&str, u64, &str); 5] = [
    (
        "model.onnx",
        325_560_556,
        "b40f62b166ac8164b0627ef48a0b358eda0985e272fb03ef5252e7206305da11",
    ),
    (
        "voices.bin",
        28_200_960,
        "1c5a5b983d3d50d8586d437a51f3faa2da7919ce76a013c081e65671a3447c29",
    ),
    (
        "tokens.txt",
        687,
        "6ebb6bb288f20f3ae8d004d3c2ca27697da27c037d75e81a60e2a6a663f95425",
    ),
    (
        "lexicon-gb-en.txt",
        6_366_635,
        "c4cbb37316f62210dff52718a7afcaae24f50c032cc75ab47ae67b831d1049e7",
    ),
    (
        "LICENSE",
        11_358,
        "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
    ),
];
const MARKER: &str = "voice.json";
const PART: &str = "voice.download";
const STAGING: &str = "voice.unpack";

/// Where the voice files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePack {
    dir: PathBuf,
}

impl VoicePack {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn model(&self) -> PathBuf {
        self.dir.join("model.onnx")
    }
    pub fn voices(&self) -> PathBuf {
        self.dir.join("voices.bin")
    }
    pub fn tokens(&self) -> PathBuf {
        self.dir.join("tokens.txt")
    }
    pub fn lexicon(&self) -> PathBuf {
        self.dir.join("lexicon-gb-en.txt")
    }
    /// The licence of the voice (Apache 2.0), to show in the app.
    pub fn licence(&self) -> PathBuf {
        self.dir.join("LICENSE")
    }
    pub fn status(&self) -> PackStatus {
        status_of(&self.dir, &Source::pinned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackStatus {
    Missing,
    /// A download that was interrupted, or files that are damaged: run [`install_pack`] again.
    Partial,
    Ready,
}

#[derive(Clone)]
struct Wanted {
    name: String,
    size: u64,
    sha256: String,
}

/// What to fetch (replaced in tests).
struct Source {
    url: String,
    /// About how large the download is.
    bytes: u64,
    files: Vec<Wanted>,
    /// Pause before trying again after a broken connection.
    wait: Duration,
}

impl Source {
    fn pinned() -> Self {
        Self {
            url: PACK_URL.into(),
            bytes: PACK_BYTES,
            files: FILES
                .iter()
                .map(|(n, s, h)| Wanted {
                    name: n.to_string(),
                    size: *s,
                    sha256: h.to_string(),
                })
                .collect(),
            wait: Duration::from_secs(2),
        }
    }

    /// Stands for exactly this set of files.
    fn id(&self) -> String {
        let all: Vec<&str> = self.files.iter().map(|f| f.sha256.as_str()).collect();
        hex(&Sha256::digest(all.join(" ")))
    }

    /// More than this is not the voice.
    fn most(&self) -> u64 {
        self.bytes + self.bytes / 2
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Serialize, Deserialize)]
struct Marker {
    files: String,
}

/// Quick check, no hashing: the marker written after a verified install, and every file's size.
pub fn pack_status(dir: &Path) -> PackStatus {
    status_of(dir, &Source::pinned())
}

fn status_of(dir: &Path, src: &Source) -> PackStatus {
    let marked = std::fs::read(dir.join(MARKER))
        .ok()
        .and_then(|b| serde_json::from_slice::<Marker>(&b).ok())
        .is_some_and(|m| m.files == src.id());
    let there = |f: &Wanted| {
        std::fs::metadata(dir.join(&f.name)).is_ok_and(|m| m.is_file() && m.len() == f.size)
    };
    if marked && src.files.iter().all(there) {
        PackStatus::Ready
    } else if [MARKER, PART, STAGING]
        .into_iter()
        .chain(src.files.iter().map(|f| f.name.as_str()))
        .any(|f| dir.join(f).exists())
    {
        PackStatus::Partial
    } else {
        PackStatus::Missing
    }
}

/// Download, check and unpack the voice into `dir`. Continues an interrupted download. Until the
/// very end nothing in `dir` looks installed, and a working install is never touched.
/// `progress` gets (bytes so far, total); it stays at the total while the files are unpacked.
pub async fn install_pack(dir: &Path, progress: &(dyn Fn(u64, u64) + Send + Sync)) -> Result<()> {
    install_from(dir, &Source::pinned(), progress).await
}

/// One install at a time in this program.
static INSTALLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn install_from(
    dir: &Path,
    src: &Source,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<()> {
    let _one = INSTALLING.lock().await;
    if status_of(dir, src) == PackStatus::Ready {
        progress(src.bytes, src.bytes);
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(disk)?;
    let part = dir.join(PART);
    download(&part, src, progress).await?;
    let (dir, id, files) = (dir.to_path_buf(), src.id(), src.files.clone());
    tokio::task::spawn_blocking(move || unpack(&dir, &id, &files))
        .await
        .context("The voice could not be unpacked. Please try again.")?
}

fn disk(e: std::io::Error) -> anyhow::Error {
    let what = match e.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            "There is not enough free space for the voice. Free about 1 GB and try again."
        }
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            "The voice could not be saved because this app may not write to its own folder. Check the folder's permissions and try again."
        }
        _ => "The voice could not be saved to the disk. Please try again.",
    };
    anyhow!(e).context(what)
}

const OFFLINE: &str = "The voice could not be downloaded. Check your internet connection and try again; the download continues where it stopped.";

async fn download(
    part: &Path,
    src: &Source,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<()> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        .user_agent("assistant-jv")
        .build()
        .context(OFFLINE)?;
    let mut failures = 0;
    loop {
        let have = std::fs::metadata(part).map_or(0, |m| m.len());
        match fetch(&client, part, have, src, progress).await {
            Ok(()) => {
                progress(src.bytes, src.bytes);
                return Ok(());
            }
            Err(Fetch::Fatal(e)) => return Err(e),
            Err(Fetch::Broken(e)) => {
                // Any progress earns new tries: a slow, shaky line still gets there.
                let now = std::fs::metadata(part).map_or(0, |m| m.len());
                failures = if now > have { 1 } else { failures + 1 };
                if failures >= 3 {
                    return Err(e.context(OFFLINE));
                }
                tokio::time::sleep(src.wait).await;
            }
        }
    }
}

enum Fetch {
    /// The connection failed: worth another try.
    Broken(anyhow::Error),
    Fatal(anyhow::Error),
}

async fn fetch(
    client: &reqwest::Client,
    part: &Path,
    have: u64,
    src: &Source,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> std::result::Result<(), Fetch> {
    let broken = |e: reqwest::Error| Fetch::Broken(anyhow!(e.without_url()));
    let mut req = client.get(&src.url);
    if have > 0 {
        req = req.header("Range", format!("bytes={have}-"));
    }
    let mut resp = req.send().await.map_err(broken)?;
    let status = resp.status();
    let mut at = match status.as_u16() {
        206 => have,
        // The server sends the whole file again.
        200 => 0,
        s if s >= 500 || s == 429 || s == 408 => {
            return Err(Fetch::Broken(anyhow!("the server answered {status}")));
        }
        // Everything is here already: "bytes */349894751".
        416 if resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()?.rsplit('/').next()?.parse::<u64>().ok())
            == Some(have) =>
        {
            return Ok(());
        }
        416 => {
            std::fs::remove_file(part).map_err(|e| Fetch::Fatal(disk(e)))?;
            return Err(Fetch::Broken(anyhow!("the server answered {status}")));
        }
        _ => {
            return Err(Fetch::Fatal(anyhow!(
                "The voice is not available right now (the server answered {}). Please try again later.",
                status.as_u16()
            )));
        }
    };
    let fatal = |e| Fetch::Fatal(disk(e));
    let whole = resp.content_length().map(|n| at + n);
    let shown = |at: u64| progress(at.min(src.bytes), src.bytes);
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(at == 0)
        .append(at > 0)
        .open(part)
        .await
        .map_err(fatal)?;
    shown(at);
    let result = loop {
        match resp.chunk().await {
            Ok(Some(b)) => {
                at += b.len() as u64;
                if at > src.most() {
                    drop(file);
                    let _ = std::fs::remove_file(part);
                    return Err(Fetch::Fatal(anyhow!(DAMAGED)));
                }
                file.write_all(&b).await.map_err(fatal)?;
                shown(at);
            }
            Ok(None) => break Ok(()),
            Err(e) => break Err(broken(e)),
        }
    };
    file.flush().await.map_err(fatal)?;
    file.sync_all().await.map_err(fatal)?;
    if result.is_ok() && whole.is_some_and(|w| at < w) {
        return Err(Fetch::Broken(anyhow!("the connection ended early")));
    }
    result
}

const DAMAGED: &str = "The downloaded voice is damaged, so it was deleted. Please try again.";

fn unpack(dir: &Path, id: &str, files: &[Wanted]) -> Result<()> {
    let part = dir.join(PART);
    let staging = dir.join(STAGING);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(disk)?;
    let taken = extract(&part, &staging, files);
    if taken.as_ref().is_err_and(|e| e.to_string() == DAMAGED) {
        let _ = std::fs::remove_file(&part);
    }
    let done = taken.and_then(|()| {
        let _ = std::fs::remove_file(dir.join(MARKER));
        for Wanted { name, .. } in files {
            // Windows will not rename over a file that is in use: say so plainly.
            std::fs::rename(staging.join(name), dir.join(name)).map_err(disk)?;
        }
        let marker = serde_json::to_vec(&Marker { files: id.into() })?;
        std::fs::write(staging.join(MARKER), marker).map_err(disk)?;
        std::fs::rename(staging.join(MARKER), dir.join(MARKER)).map_err(disk)
    });
    let _ = std::fs::remove_dir_all(&staging);
    done?;
    let _ = std::fs::remove_file(&part);
    Ok(())
}

/// Copy the wanted files, and nothing else, out of the archive, and check each of them. Paths inside the archive are only
/// compared, never used, so they cannot point outside the folder.
fn extract(archive: &Path, to: &Path, files: &[Wanted]) -> Result<()> {
    let f = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(archive).map_err(disk)?);
    let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(f));
    let mut left: Vec<&Wanted> = files.iter().collect();
    for entry in tar.entries().context(DAMAGED)? {
        let mut entry = entry.context(DAMAGED)?;
        let path = entry.path().context(DAMAGED)?.into_owned();
        let mut parts = path.components().skip(1);
        let (Some(name), None) = (parts.next(), parts.next()) else {
            continue;
        };
        let Some(i) = left
            .iter()
            .position(|f| name.as_os_str() == f.name.as_str())
        else {
            continue;
        };
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let want = left.remove(i);
        let mut out = std::fs::File::create(to.join(&want.name)).map_err(disk)?;
        let (mut hash, mut got, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 18]);
        loop {
            let n = entry.read(&mut buf).context(DAMAGED)?;
            got += n as u64;
            if n == 0 || got > want.size {
                break;
            }
            hash.update(&buf[..n]);
            std::io::Write::write_all(&mut out, &buf[..n]).map_err(disk)?;
        }
        out.sync_all().map_err(disk)?;
        if got != want.size || hex(&hash.finalize()) != want.sha256 {
            bail!(DAMAGED);
        }
        if left.is_empty() {
            return Ok(());
        }
    }
    bail!(DAMAGED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::AsyncReadExt;

    /// Bytes that do not compress, so the archive is big enough to be cut.
    fn model() -> Vec<u8> {
        let mut s = 1u32;
        (0..200_000)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (s >> 24) as u8
            })
            .collect()
    }

    fn wanted(name: &str, data: &[u8]) -> Wanted {
        Wanted {
            name: name.into(),
            size: data.len() as u64,
            sha256: hex(&Sha256::digest(data)),
        }
    }

    /// A small archive shaped like the real one.
    fn archive() -> Vec<u8> {
        packed(b"not needed")
    }

    fn packed(other: &[u8]) -> Vec<u8> {
        let mut tar = tar::Builder::new(bzip2::write::BzEncoder::new(
            vec![],
            bzip2::Compression::fast(),
        ));
        let mut add = |name: &str, data: &[u8]| {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            tar.append_data(&mut h, name, data).unwrap();
        };
        add("pack/espeak-ng-data/en_dict", b"must never be kept");
        add("pack/espeak-ng-data/tokens.txt", b"nor this");
        add("pack/model.onnx", &model());
        add("pack/lexicon-zh.txt", other);
        add("pack/tokens.txt", b"a 1\n");
        add("pack/LICENSE", b"Apache");
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn source(url: String, body: &[u8]) -> Source {
        Source {
            url,
            bytes: body.len() as u64,
            files: vec![
                wanted("model.onnx", &model()),
                wanted("tokens.txt", b"a 1\n"),
                wanted("LICENSE", b"Apache"),
            ],
            wait: Duration::from_millis(5),
        }
    }

    /// A tiny web server. Each connection sends at most `cut` bytes of the body and hangs up.
    /// Returns its address and the `Range` starts it was asked for.
    async fn serve(
        body: Vec<u8>,
        cut: usize,
        ranges: bool,
        status: Option<u16>,
    ) -> (String, Arc<Mutex<Vec<usize>>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/pack.tar.bz2", l.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(vec![]));
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let mut req = vec![];
                let mut b = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut b).await {
                        Ok(n) if n > 0 => req.extend_from_slice(&b[..n]),
                        _ => break,
                    }
                }
                let req = String::from_utf8_lossy(&req).to_lowercase();
                let from = req
                    .split("range: bytes=")
                    .nth(1)
                    .and_then(|r| r.split('-').next()?.parse::<usize>().ok())
                    .unwrap_or(0);
                log.lock().unwrap().push(from);
                if let Some(s) = status {
                    let _ = c
                        .write_all(
                            format!(
                                "HTTP/1.1 {s} No\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                            )
                            .as_bytes(),
                        )
                        .await;
                    continue;
                }
                let from = if ranges { from } else { 0 };
                let rest = &body[from..];
                let code = if from > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                let head = format!(
                    "HTTP/1.1 {code}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    rest.len()
                );
                let _ = c.write_all(head.as_bytes()).await;
                let _ = c.write_all(&rest[..rest.len().min(cut)]).await;
                let _ = c.flush().await;
            }
        });
        (url, asked)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[tokio::test]
    async fn an_interrupted_download_continues_and_only_the_needed_files_stay() {
        let body = archive();
        let cut = body.len() / 3 + 1;
        let (url, asked) = serve(body.clone(), cut, true, None).await;
        let src = source(url, &body);
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("voice");
        assert_eq!(status_of(&dir, &src), PackStatus::Missing);
        let seen = Mutex::new(vec![]);
        install_from(&dir, &src, &|a, b| seen.lock().unwrap().push((a, b)))
            .await
            .unwrap();
        assert_eq!(status_of(&dir, &src), PackStatus::Ready);
        assert_eq!(names(&dir), ["LICENSE", "model.onnx", "tokens.txt", MARKER]);
        assert_eq!(std::fs::read(dir.join("tokens.txt")).unwrap(), b"a 1\n");
        let asked = asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert!(
            asked[0] == 0 && asked[1] > 0 && asked[2] > asked[1],
            "resumed: {asked:?}"
        );
        let seen = seen.into_inner().unwrap();
        assert!(
            seen.windows(2).all(|w| w[0].0 <= w[1].0),
            "progress never goes back"
        );
        assert_eq!(*seen.last().unwrap(), (src.bytes, src.bytes));
        // Installing again asks nobody.
        install_from(&dir, &src, &|_, _| {}).await.unwrap();
        // A file that lost its end is noticed.
        std::fs::write(dir.join("model.onnx"), b"short").unwrap();
        assert_eq!(status_of(&dir, &src), PackStatus::Partial);
    }

    #[tokio::test]
    async fn a_server_that_cannot_resume_starts_over() {
        let body = archive();
        let (url, _) = serve(body.clone(), usize::MAX, false, None).await;
        let src = source(url, &body);
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(PART), &body[..1000]).unwrap();
        assert_eq!(status_of(tmp.path(), &src), PackStatus::Partial);
        install_from(tmp.path(), &src, &|_, _| {}).await.unwrap();
        assert_eq!(status_of(tmp.path(), &src), PackStatus::Ready);
    }

    #[tokio::test]
    async fn a_wrong_hash_is_refused_and_deleted() {
        let body = archive();
        let mut evil = body.clone();
        let n = evil.len();
        evil[n / 2] ^= 1;
        let (url, _) = serve(evil, usize::MAX, true, None).await;
        let src = source(url, &body);
        let tmp = tempfile::tempdir().unwrap();
        let e = install_from(tmp.path(), &src, &|_, _| {})
            .await
            .unwrap_err();
        assert!(e.to_string().contains("damaged"), "{e}");
        assert!(names(tmp.path()).is_empty(), "nothing is left behind");
        assert_eq!(status_of(tmp.path(), &src), PackStatus::Missing);
    }

    /// It happened on 26 December 2026: a Chinese word list changed, and nothing that is used.
    #[tokio::test]
    async fn a_repacked_archive_with_the_same_files_is_fine() {
        let (url, asked) = serve(packed(&[b'x'; 5000]), usize::MAX, true, None).await;
        let src = source(url, &archive());
        let tmp = tempfile::tempdir().unwrap();
        install_from(tmp.path(), &src, &|a, b| assert!(a <= b))
            .await
            .unwrap();
        assert_eq!(status_of(tmp.path(), &src), PackStatus::Ready);
        assert_eq!(asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn clear_errors_when_offline_or_missing() {
        let body = archive();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let gone = format!("http://{}/x", l.local_addr().unwrap());
        drop(l);
        let tmp = tempfile::tempdir().unwrap();
        let e = install_from(tmp.path(), &source(gone, &body), &|_, _| {})
            .await
            .unwrap_err();
        assert!(e.to_string().contains("internet connection"), "{e}");
        let (url, _) = serve(body.clone(), 0, true, Some(404)).await;
        let e = install_from(tmp.path(), &source(url, &body), &|_, _| {})
            .await
            .unwrap_err();
        assert!(e.to_string().contains("404"), "{e}");
        let full = disk(std::io::Error::from(ErrorKind::StorageFull));
        assert!(full.to_string().contains("free space"));
    }

    /// The real archive through the real code, from a local copy:
    /// `JV_ARCHIVE=<file> JV_VOICE=<folder> cargo test --release -p jv-speak real_archive -- --ignored`
    #[tokio::test]
    #[ignore = "needs the 350 MB archive"]
    async fn real_archive() {
        let body = std::fs::read(std::env::var("JV_ARCHIVE").unwrap()).unwrap();
        let dir = PathBuf::from(std::env::var("JV_VOICE").unwrap());
        let (url, asked) = serve(body, 200_000_000, true, None).await;
        let src = Source {
            url,
            ..Source::pinned()
        };
        install_from(&dir, &src, &|_, _| {}).await.unwrap();
        assert_eq!(asked.lock().unwrap().len(), 2, "continued once");
        assert_eq!(pack_status(&dir), PackStatus::Ready);
        assert_eq!(
            names(&dir).len(),
            6,
            "five files and the marker: {:?}",
            names(&dir)
        );
    }

    #[test]
    fn the_real_pack_is_pinned() {
        assert!(FILES.iter().all(|f| f.2.len() == 64));
        assert!(
            FILES
                .iter()
                .all(|f| !f.0.contains("espeak") && !f.0.contains("zh"))
        );
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(pack_status(tmp.path()), PackStatus::Missing);
        assert_eq!(
            pack_status(&tmp.path().join("nowhere")),
            PackStatus::Missing
        );
        let pack = VoicePack::new(tmp.path());
        assert_eq!(pack.status(), PackStatus::Missing);
    }
}
