//! Watch before listing or reading. Drain queued changes before every
//! lookup, including after building the index. Losing coverage or quitting
//! drops the entire cache, never a fraction of a batch.
use super::{Candidate, Key, Matches, Stop, decode, read_file_at, stopped};
use super::super::is_candidate_name;
// HOST(rustix::file, use-host, pure): flag types for the worker’s nonblocking change queue
use rustix::fs::inotify::{CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;

thread_local! {
    static CACHE: Cell<Option<Index>> = const { Cell::new(None) };
}

struct Index {
    root: (u64, u64),
    queue: OwnedFd,
    root_watch: i32,
    dirs: HashMap<i32, String>,
    sessions: HashMap<String, (i32, Option<(Key, Candidate)>)>,
    requests: HashMap<Key, Matches>,
}

pub(super) fn lookup<I: IntoIterator<Item = io::Result<String>>>(
    fd: &OwnedFd,
    key: &Key,
    stop: Stop<'_>,
    list: impl FnOnce(&Path) -> io::Result<I>,
) -> io::Result<Matches> {
    // HOST(rustix::file, pure): a replacement at the same path needs its own watches
    let stat = rustix::fs::fstat(fd)?;
    let root = (stat.st_dev, stat.st_ino);
    let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    let path = Path::new(&path);
    let mut index = match CACHE.take() {
        Some(index) if index.root == root => index,
        _ => {
            let mut index = Index::new(root, path)?;
            index.refresh(fd, path, list(path)?, stop)?;
            index
        }
    };
    let dirty = index.changes(stop)?;
    index.refresh(fd, path, dirty.into_iter().map(Ok), stop)?;
    let matches = index.requests.get(key).cloned().unwrap_or_default();
    CACHE.set(Some(index));
    Ok(matches)
}

impl Index {
    fn new(root: (u64, u64), path: &Path) -> io::Result<Self> {
        // HOST(rustix::file, acquisition): one private nonblocking change queue for the rows worker
        let queue = rustix::fs::inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        // HOST(rustix::file, acquisition): watch for new or moved sessions before enumerating
        let root_watch = rustix::fs::inotify::add_watch(&queue, path, WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::MOVE)?;
        Ok(Self {
            root, queue, root_watch, dirs: HashMap::new(), sessions: HashMap::new(), requests: HashMap::new(),
        })
    }

    fn changes(&self, stop: Stop<'_>) -> io::Result<HashSet<String>> {
        let mut buf = [MaybeUninit::uninit(); 8192];
        // HOST(rustix::file, take): consume queued directory changes on the worker
        let mut reader = rustix::fs::inotify::Reader::new(&self.queue, &mut buf);
        let mut dirty = HashSet::new();
        loop {
            if stop() { return Err(stopped()); }
            let event = match reader.next() {
                Ok(event) => event,
                Err(Errno::AGAIN) => return Ok(dirty),
                Err(err) => return Err(err.into()),
            };
            if event.events().intersects(ReadFlags::QUEUE_OVERFLOW | ReadFlags::UNMOUNT) {
                return Err(io::Error::other("lost agent directory events"));
            }
            let name = event.file_name().and_then(|name| name.to_str().ok());
            if event.wd() == self.root_watch {
                if event.events().contains(ReadFlags::IGNORED) {
                    return Err(io::Error::other("lost agent root watch"));
                }
                if let Some(dir) = name.filter(|name| is_candidate_name(name)) {
                    dirty.insert(dir.to_owned());
                }
            } else if (name == Some("manifest.json") || name.is_none())
                && let Some(dir) = self.dirs.get(&event.wd())
            {
                dirty.insert(dir.clone());
            }
        }
    }

    fn refresh(&mut self, fd: &OwnedFd, path: &Path, names: impl IntoIterator<Item = io::Result<String>>, stop: Stop<'_>) -> io::Result<()> {
        let mut buf = Vec::new();
        for dir in names {
            let dir = dir?;
            if stop() { return Err(stopped()); }
            self.forget(&dir);
            let flags = WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::MOVE | WatchFlags::MODIFY
                | WatchFlags::CLOSE_WRITE | WatchFlags::ATTRIB | WatchFlags::ONLYDIR | WatchFlags::DONT_FOLLOW;
            // HOST(rustix::file, acquisition): watch this session before reading its manifest
            let wd = match rustix::fs::inotify::add_watch(&self.queue, path.join(&dir), flags) {
                Ok(wd) => wd,
                Err(Errno::NOENT) => continue,
                // HOST(std::fs, symlink_metadata, Path::is_file, pure): ordinary files at the root are not sessions
                Err(Errno::NOTDIR) if std::fs::symlink_metadata(path.join(&dir))?.is_file() => continue,
                Err(err) => return Err(err.into()),
            };
            if self.dirs.insert(wd, dir.clone()).is_some() || wd == self.root_watch {
                return Err(io::Error::other("aliased agent directory"));
            }
            let entry = read(fd, &dir, &mut buf)?;
            if let Some((key, candidate)) = &entry {
                Arc::make_mut(self.requests.entry(key.clone()).or_default()).insert(candidate.clone());
            }
            self.sessions.insert(dir, (wd, entry));
        }
        Ok(())
    }

    fn forget(&mut self, dir: &str) {
        let Some((wd, entry)) = self.sessions.remove(dir) else { return };
        self.dirs.remove(&wd);
        // HOST(rustix::file, escape): release a replaced or deleted session's watch
        let _ = rustix::fs::inotify::remove_watch(&self.queue, wd);
        if let Some((key, candidate)) = entry && let Some(bucket) = self.requests.get_mut(&key) {
            Arc::make_mut(bucket).remove(&candidate);
            if bucket.is_empty() { self.requests.remove(&key); }
        }
    }
}

// Directory events cannot cover writes through a different hard link
// or a symlink target outside the watched directory.
fn read(fd: &OwnedFd, dir: &str, buf: &mut Vec<u8>) -> io::Result<Option<(Key, Candidate)>> {
    let path = format!("{dir}/manifest.json");
    // HOST(rustix::file, pure): check watch coverage and read the manifest's ordering key
    let stat = match rustix::fs::statat(fd, &path, rustix::fs::AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    // HOST(Path::is_file, pure): test the file type returned by statat
    if stat.st_nlink != 1 || !rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file() {
        return Err(io::Error::other("unwatchable agent manifest"));
    }
    read_file_at(fd, &path, buf)?;
    Ok(decode(dir.to_owned(), (stat.st_mtime, i64::try_from(stat.st_mtime_nsec).unwrap_or_default()), buf))
}
