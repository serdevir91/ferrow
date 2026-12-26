//! Where the bytes of a torrent go.
//!
//! librqbit's own file storage creates every file of a torrent at once (also those the user left out),
//! and on Windows it would follow a name such as `C:evil.exe` out of the folder. This one:
//! - uses the safe relative names the engine worked out before (`Spec::files`),
//! - creates a file when its first bytes arrive,
//! - keeps the pieces at the edge of an unwanted file apart (`<state>/parts/<hash>/<n>`), so the download
//!   folder holds only what the user chose,
//! - marks new files as coming from the internet,
//! - on a disk that cannot leave holes in a file (exFAT, FAT, HFS+) fills new files with zeros before the
//!   download starts ([`Files::length`]): otherwise the first piece near the end of a big file does it, for
//!   minutes, and every peer hangs up meanwhile.

use std::any::TypeId;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use librqbit::storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage, filesystem::FilesystemStorageFactory};
use librqbit::{ManagedTorrentShared, TorrentMetadata};
use serde_json::{Value, json};

/// Open files per torrent; above this the others are closed (a phone and a Mac app have few to spend).
const MAX_OPEN: usize = 128;
/// Files up to this size are never filled before the download.
const SMALL: u64 = 64 << 20;

/// One file of a torrent.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Path below the torrent's folder, safe on this system.
    pub path: PathBuf,
    pub len: u64,
    pub wanted: bool,
    /// Filler of the torrent format, never on disk.
    pub pad: bool,
}

struct Slot {
    entry: Entry,
    /// The handle, and whether the bytes are in the real file (else in the parts folder).
    open: RwLock<(Option<File>, bool)>,
}

pub struct Files {
    root: PathBuf,
    parts: PathBuf,
    slots: Vec<Slot>,
    count: AtomicUsize,
    /// The torrent was taken out of the list: no file is opened (and so made) any more.
    gone: AtomicBool,
    /// The user stopped it: filling ends.
    halt: AtomicBool,
    /// Bytes filled and to fill; the second is 0 while nothing is filled.
    fill: (AtomicU64, AtomicU64),
    /// Why a file could not get its full length.
    failed: Mutex<Option<String>>,
}

impl Files {
    pub fn new(root: PathBuf, parts: PathBuf, entries: Vec<Entry>) -> Arc<Files> {
        let slots = entries
            .into_iter()
            .map(|entry| {
                // Not wanted now, but there from an earlier choice: keep using that file.
                let real = entry.wanted || (!entry.pad && std::fs::metadata(root.join(&entry.path)).is_ok_and(|m| m.is_file() && m.len() == entry.len));
                Slot { entry, open: RwLock::new((None, real)) }
            })
            .collect();
        Arc::new(Files { root, parts, slots, count: AtomicUsize::new(0), gone: AtomicBool::new(false), halt: AtomicBool::new(false), fill: Default::default(), failed: Mutex::default() })
    }

    fn path(&self, id: usize, real: bool) -> PathBuf {
        if real { self.root.join(&self.slots[id].entry.path) } else { self.parts.join(id.to_string()) }
    }

    /// Runs `f` with the open file; `create` = the file may be made now.
    fn with<R>(&self, id: usize, create: bool, f: impl FnOnce(&File) -> std::io::Result<R>) -> anyhow::Result<R> {
        let slot = self.slots.get(id).context("no such file")?;
        if slot.entry.pad {
            bail!("padding file");
        }
        {
            let g = slot.open.read().unwrap_or_else(|e| e.into_inner());
            if let Some(file) = &g.0 {
                return Ok(f(file)?);
            }
        }
        if self.count.load(Ordering::Relaxed) >= MAX_OPEN {
            self.close();
        }
        let mut g = slot.open.write().unwrap_or_else(|e| e.into_inner());
        if self.gone.load(Ordering::SeqCst) {
            bail!("the torrent was removed");
        }
        if g.0.is_none() {
            let path = self.path(id, g.1);
            let fresh = create && !path.exists();
            if fresh && let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
            }
            let file = OpenOptions::new().read(true).write(true).create(create).truncate(false).open(&path).with_context(|| format!("cannot open {}", path.display()))?;
            if fresh {
                sparse(&file);
                #[cfg(feature = "download")]
                if g.1 {
                    crate::download::mark_from_web(&path, None);
                }
            }
            g.0 = Some(file);
            self.count.fetch_add(1, Ordering::Relaxed);
        }
        match &g.0 {
            Some(file) => Ok(f(file)?),
            None => bail!("file is closed"),
        }
    }

    /// Closes every file that is not in use right now.
    pub fn close(&self) {
        for s in &self.slots {
            if let Ok(mut g) = s.open.try_write()
                && g.0.take().is_some()
            {
                self.count.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    /// Gives a file its full length.
    fn length(&self, id: usize, len: u64) -> anyhow::Result<()> {
        self.with(id, true, |f| {
            let have = f.metadata()?.len();
            if have == len {
                return Ok(());
            }
            let before = taken(f);
            f.set_len(len)?;
            if have > len || len - have <= SMALL || holes(f, before, len - have) {
                return Ok(());
            }
            // Back to what it had: a file that is still short shows that filling did not end.
            f.set_len(have)?;
            self.fill.0.store(0, Ordering::Relaxed);
            self.fill.1.store(len - have, Ordering::Relaxed);
            let zeros = vec![0; 4 << 20];
            let mut at = have;
            let r = loop {
                if at >= len {
                    break Ok(());
                }
                if self.halt.load(Ordering::Relaxed) || self.gone.load(Ordering::Relaxed) {
                    break Err(std::io::Error::other("stopped"));
                }
                let n = (len - at).min(zeros.len() as u64);
                if let Err(e) = write_at(f, &zeros[..n as usize], at) {
                    break Err(e);
                }
                at += n;
                self.fill.0.store(at - have, Ordering::Relaxed);
            };
            self.fill.1.store(0, Ordering::Relaxed);
            r
        })
        .inspect_err(|e| *self.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.root_cause().to_string()))
    }

    /// How much of the disk space is ready (0..1), while it is made ready.
    pub fn filling(&self) -> Option<f64> {
        let all = self.fill.1.load(Ordering::Relaxed);
        (all > 0).then(|| self.fill.0.load(Ordering::Relaxed) as f64 / all as f64)
    }

    /// Ends (`true`) or allows filling.
    pub fn halt(&self, on: bool) {
        self.halt.store(on, Ordering::Relaxed);
    }

    /// Why a file has not its full length, once.
    pub fn failed(&self) -> Option<String> {
        self.failed.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// The user wants these files now: bytes kept apart move to their real place.
    pub fn want(&self, wanted: &[bool]) -> std::io::Result<()> {
        for (id, s) in self.slots.iter().enumerate() {
            if s.entry.pad || !wanted.get(id).copied().unwrap_or(false) {
                continue;
            }
            let mut g = s.open.write().unwrap_or_else(|e| e.into_inner());
            if g.1 {
                continue;
            }
            if g.0.take().is_some() {
                self.count.fetch_sub(1, Ordering::Relaxed);
            }
            let (from, to) = (self.path(id, false), self.path(id, true));
            if from.is_file() {
                if let Some(dir) = to.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                // The parts folder may be on another disk.
                if std::fs::rename(&from, &to).is_err() {
                    std::fs::copy(&from, &to)?;
                    let _ = std::fs::remove_file(&from);
                }
                #[cfg(feature = "download")]
                crate::download::mark_from_web(&to, None);
            }
            g.1 = true;
        }
        Ok(())
    }

    /// Closes the files for good and names what is on disk. `keep` = folder that stays even when it is empty.
    pub fn trash(&self, keep: &Path) -> Trash {
        let real = |s: &&Slot| !s.entry.pad && s.open.read().unwrap_or_else(|e| e.into_inner()).1;
        Trash { root: self.root.clone(), keep: keep.to_path_buf(), parts: self.parts.clone(), files: self.slots.iter().filter(real).map(|s| s.entry.path.clone()).collect(), at: now_ms() }
    }

    /// Waits for calls that use a file and closes all; none is opened again.
    pub fn end(&self) {
        self.gone.store(true, Ordering::SeqCst);
        for s in &self.slots {
            s.open.write().unwrap_or_else(|e| e.into_inner()).0 = None;
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Files of a removed torrent that must go. Written down before the work starts, so an app that is closed
/// meanwhile, or a file another program holds (Windows), does not leave gigabytes behind for good.
pub struct Trash {
    root: PathBuf,
    keep: PathBuf,
    parts: PathBuf,
    files: Vec<PathBuf>,
    at: u64,
}

impl Trash {
    /// Nothing writes to the files any more: from here on a newer file is not this torrent's.
    pub fn closed(mut self) -> Trash {
        self.at = now_ms();
        self
    }

    /// The torrent goes, its files stay.
    pub fn keep_files(mut self) -> Trash {
        self.files.clear();
        self
    }

    pub fn to_json(&self) -> Value {
        json!({"root": self.root.to_string_lossy(), "keep": self.keep.to_string_lossy(), "parts": self.parts.to_string_lossy(), "at": self.at,
            "files": self.files.iter().map(|f| f.to_string_lossy()).collect::<Vec<_>>()})
    }

    /// `parts` = the only place where its parts folder can be.
    pub fn read(v: &Value, parts: PathBuf) -> Option<Trash> {
        let path = |k: &str| v[k].as_str().map(PathBuf::from).filter(|p| p.is_absolute());
        let files = v["files"].as_array()?.iter().filter_map(|f| f.as_str().map(PathBuf::from)).filter(|p| p.components().all(|c| matches!(c, std::path::Component::Normal(_)))).collect();
        Some(Trash { root: path("root")?, keep: path("keep")?, parts, files, at: v["at"].as_u64()? })
    }

    /// Deletes the files, then the folders they leave empty (never `keep` or above it). A file that something
    /// wrote after the removal is not this torrent's any more. Returns the first file that is still there.
    pub fn run(&self, tries: u32) -> Option<(PathBuf, std::io::Error)> {
        let mut left = None;
        for n in 0..tries.max(1) {
            if n > 0 {
                std::thread::sleep(Duration::from_millis(300));
            }
            left = None;
            for f in &self.files {
                let p = self.root.join(f);
                let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
                let newer = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).is_some_and(|t| t.as_millis() as u64 > self.at + 5000);
                if m.is_dir() || newer {
                    continue;
                }
                if let Err(e) = std::fs::remove_file(&p)
                    && e.kind() != std::io::ErrorKind::NotFound
                    && left.is_none()
                {
                    left = Some((p, e));
                }
            }
            if left.is_none() {
                break;
            }
        }
        let mut dirs: Vec<PathBuf> = self.files.iter().flat_map(|f| f.ancestors().skip(1).map(|p| self.root.join(p)).collect::<Vec<_>>()).collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        dirs.dedup();
        for d in dirs.iter().filter(|d| d.starts_with(&self.root) && **d != self.keep) {
            // macOS drops its own file into every folder the Finder has shown.
            if std::fs::read_dir(d).is_ok_and(|mut e| e.all(|f| f.is_ok_and(|f| f.file_name() == ".DS_Store"))) {
                let _ = std::fs::remove_file(d.join(".DS_Store"));
                let _ = std::fs::remove_dir(d); // only when empty
            }
        }
        let _ = std::fs::remove_dir_all(&self.parts);
        left
    }
}

/// Finds the files of a torrent by its info hash.
#[derive(Clone, Default)]
pub struct Registry(Arc<Mutex<HashMap<String, Arc<Files>>>>);

impl Registry {
    pub fn set(&self, hash: &str, files: Arc<Files>) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(hash.to_string(), files);
    }
    pub fn get(&self, hash: &str) -> Option<Arc<Files>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).get(hash).cloned()
    }
    pub fn remove(&self, hash: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(hash);
    }
}

impl StorageFactory for Registry {
    type Storage = Store;

    fn create(&self, shared: &ManagedTorrentShared, meta: &TorrentMetadata) -> anyhow::Result<Store> {
        let files = self.get(&shared.info_hash.as_string()).context("unknown torrent")?;
        if files.slots.len() != meta.file_infos.len() {
            bail!("the file list of the torrent changed");
        }
        Ok(Store(files))
    }

    /// The session file of librqbit accepts only its own file storage. It needs nothing of it but that the
    /// torrent can be opened again by hash and folder, which holds here too.
    fn is_type_id(&self, id: TypeId) -> bool {
        id == TypeId::of::<FilesystemStorageFactory>() || id == TypeId::of::<Self>()
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

pub struct Store(Arc<Files>);

impl TorrentStorage for Store {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> anyhow::Result<()> {
        Ok(())
    }

    fn pread_exact(&self, id: usize, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        self.0.with(id, false, |f| read_at(f, buf, offset))
    }

    fn pwrite_all(&self, id: usize, offset: u64, buf: &[u8]) -> anyhow::Result<()> {
        self.0.with(id, true, |f| write_at(f, buf, offset))
    }

    // Deleting is the engine's job (`Trash`): it knows the real names.
    fn remove_file(&self, _: usize, _: &Path) -> anyhow::Result<()> {
        Ok(())
    }

    fn remove_directory_if_empty(&self, _: &Path) -> anyhow::Result<()> {
        Ok(())
    }

    /// Called for wanted files after the check: also makes the empty ones.
    fn ensure_file_length(&self, id: usize, len: u64) -> anyhow::Result<()> {
        self.0.length(id, len)
    }

    fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Store(self.0.clone())))
    }
}

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(f, buf, offset)
}

#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, buf, offset)
}

#[cfg(windows)]
fn read_at(f: &File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        match std::os::windows::fs::FileExt::seek_read(f, buf, offset)? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn write_at(f: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        match std::os::windows::fs::FileExt::seek_write(f, buf, offset)? {
            0 => return Err(std::io::ErrorKind::WriteZero.into()),
            n => {
                buf = &buf[n..];
                offset += n as u64;
            }
        }
    }
    Ok(())
}

/// Does the disk store a file that was just made longer without its empty part?
#[cfg(unix)]
fn holes(f: &File, before: u64, added: u64) -> bool {
    taken(f).saturating_sub(before) < added / 2
}

#[cfg(unix)]
fn taken(f: &File) -> u64 {
    use std::os::unix::fs::MetadataExt;
    f.metadata().map(|m| m.blocks() * 512).unwrap_or(0)
}

#[cfg(windows)]
fn taken(_: &File) -> u64 {
    0
}

#[cfg(windows)]
fn holes(f: &File, _: u64, _: u64) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
    sparse(f);
    f.metadata().is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0)
}

/// Bytes the user can still write to the disk of `dir` (or of the nearest folder above it that exists).
pub fn free(dir: &Path) -> Option<u64> {
    space(dir.ancestors().find(|d| d.is_dir())?)
}

#[cfg(unix)]
fn space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let dir = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: a C string and a struct of plain numbers that the call fills.
    let v = unsafe {
        let mut v: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(dir.as_ptr(), &mut v) == 0).then_some(v)?
    };
    #[allow(clippy::unnecessary_cast)] // the types differ per system
    Some((v.f_bavail as u64).saturating_mul(v.f_frsize as u64))
}

#[cfg(windows)]
fn space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, total: *mut u64, all: *mut u64) -> i32;
    }
    let dir: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut n = 0;
    // SAFETY: a wide string that ends with zero, and a place for one number; the others may be null.
    (unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut n, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(n)
}

/// Bytes a file takes on the disk already.
pub fn used(p: &Path) -> u64 {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(unix)]
    return std::fs::metadata(p).map(|m| (m.blocks() * 512).min(m.len())).unwrap_or(0);
    #[cfg(not(unix))]
    return std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
}

/// Lets Windows leave holes: without it the first write near the end of a big file fills all before it with zeros.
#[cfg(windows)]
fn sparse(f: &File) {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(h: *mut std::ffi::c_void, code: u32, i: *const std::ffi::c_void, il: u32, o: *mut std::ffi::c_void, ol: u32, n: *mut u32, ov: *mut std::ffi::c_void) -> i32;
    }
    const FSCTL_SET_SPARSE: u32 = 0x900C4;
    let mut n = 0;
    // SAFETY: a live handle and no buffers. A disk without holes (FAT) answers with an error, which is fine.
    unsafe { DeviceIoControl(f.as_raw_handle(), FSCTL_SET_SPARSE, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut n, std::ptr::null_mut()) };
}

#[cfg(not(windows))]
fn sparse(_: &File) {}
