//! Where the bytes of a torrent go.
//!
//! librqbit's own file storage creates every file of a torrent at once (also those the user left out),
//! and on Windows it would follow a name such as `C:evil.exe` out of the folder. This one:
//! - uses the safe relative names the engine worked out before (`Spec::files`),
//! - creates a file when its first bytes arrive,
//! - keeps the pieces at the edge of an unwanted file apart (`<state>/parts/<hash>/<n>`), so the download
//!   folder holds only what the user chose,
//! - marks new files as coming from the internet.

use std::any::TypeId;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, bail};
use librqbit::storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage, filesystem::FilesystemStorageFactory};
use librqbit::{ManagedTorrentShared, TorrentMetadata};

/// Open files per torrent; above this the others are closed (a phone and a Mac app have few to spend).
const MAX_OPEN: usize = 128;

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
        Arc::new(Files { root, parts, slots, count: AtomicUsize::new(0) })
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

    /// Deletes what the torrent wrote, then the folders it leaves empty (never `keep` or above it).
    pub fn delete(&self, keep: &Path) {
        self.close();
        for id in 0..self.slots.len() {
            let real = self.slots[id].open.read().unwrap_or_else(|e| e.into_inner()).1;
            if real && !self.slots[id].entry.pad {
                let _ = std::fs::remove_file(self.path(id, true));
            }
        }
        let mut dirs: Vec<PathBuf> = self.slots.iter().flat_map(|s| s.entry.path.ancestors().skip(1).map(|p| self.root.join(p)).collect::<Vec<_>>()).collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        dirs.dedup();
        for d in dirs.iter().filter(|d| d.starts_with(&self.root) && d.as_path() != keep) {
            // macOS drops its own file into every folder the Finder has shown.
            if std::fs::read_dir(d).is_ok_and(|mut e| e.all(|f| f.is_ok_and(|f| f.file_name() == ".DS_Store"))) {
                let _ = std::fs::remove_file(d.join(".DS_Store"));
                let _ = std::fs::remove_dir(d); // only when empty
            }
        }
        self.delete_parts();
    }

    pub fn delete_parts(&self) {
        let _ = std::fs::remove_dir_all(&self.parts);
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

    // Deleting is the engine's job (`Files::delete`): it knows the real names.
    fn remove_file(&self, _: usize, _: &Path) -> anyhow::Result<()> {
        Ok(())
    }

    fn remove_directory_if_empty(&self, _: &Path) -> anyhow::Result<()> {
        Ok(())
    }

    /// Called for wanted files after the check: also makes the empty ones.
    fn ensure_file_length(&self, id: usize, len: u64) -> anyhow::Result<()> {
        self.0.with(id, true, |f| if f.metadata()?.len() == len { Ok(()) } else { f.set_len(len) })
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
