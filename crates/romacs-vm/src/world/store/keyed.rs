//! The content the world key binds, and the digest cache that serves it.
use super::{Json, World, arena, hex, host, sha256, store_path, store_subdir};
use std::path::{Path, PathBuf};

/// The content digest of FILE (`content_digest`), cached in STORE by the
/// file's identity and change times: hashing tens or hundreds of megabytes
/// at every launch would cost more than the rest of a restore. A write, a
/// truncation or a change of mode changes the identity. Without REMEMBER
/// the cache is read, never filled: a store this process only reads
/// (`World::restore_read_only`).
pub(super) fn file_digest(store: &Path, file: &std::fs::File, remember: bool) -> std::io::Result<[u8; 32]> {
    let meta = host::file_metadata(file)?;
    let cached = store.join("ids").join(identity_name(&meta));
    if let Ok(text) = host::read_store_file(&cached)
        && let Some(digest) = cached_digest(&text)
    {
        return Ok(digest);
    }
    let digest = content_digest(file, meta.len())?;
    if remember {
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        let _ = store_subdir(&store.join("ids")).and_then(|()| host::write_store_file(&cached, hex(&digest)));
    }
    Ok(digest)
}

fn cached_digest(text: &str) -> Option<[u8; 32]> {
    crate::digest::parse_sha256(text.trim_end().as_bytes())
}

/// How much of a file one digest worker reads at a time.
const DIGEST_CHUNK: u64 = 4 << 20;

fn hash_chunk(file: &std::fs::File, buffer: &mut [u8], mut at: u64, end: u64) -> std::io::Result<[u8; 32]> {
    use sha2::Digest;
    use std::os::unix::fs::FileExt;
    let mut digest = sha2::Sha256::new();
    while at < end {
        let n = usize::try_from(end - at).map_err(std::io::Error::other)?.min(buffer.len());
        // HOST(pure): a positional read of the world store's file, to hash it
        file.read_exact_at(&mut buffer[..n], at)?;
        digest.update(&buffer[..n]);
        at += n as u64;
    }
    Ok(digest.finalize().into())
}

/// FILE's first LEN bytes as one digest: SHA-256 over LEN, then each
/// `DIGEST_CHUNK` chunk's length and SHA-256, in order. Chunks are hashed
/// on up to eight threads, each reading its own with `pread`, so a hole
/// hashes as the zeros it reads as. A file that ends before LEN fails. The
/// thread count is fixed, not the host's: the digest never depends on it.
fn content_digest(file: &std::fs::File, len: u64) -> std::io::Result<[u8; 32]> {
    use sha2::Digest;
    let chunks = usize::try_from(len.div_ceil(DIGEST_CHUNK)).map_err(std::io::Error::other)?;
    let bounds = |i: usize| {
        let start = i as u64 * DIGEST_CHUNK;
        (start, start.saturating_add(DIGEST_CHUNK).min(len))
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let hash_chunks = || -> std::io::Result<Vec<(usize, [u8; 32])>> {
        let (mut buffer, mut hashed) = (vec![0u8; 1 << 20], Vec::new());
        loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if i >= chunks {
                return Ok(hashed);
            }
            let (start, end) = bounds(i);
            hashed.push((i, hash_chunk(file, &mut buffer, start, end)?));
        }
    };
    let threads = chunks.min(8);
    let parts: Vec<_> = std::thread::scope(|scope| {
        // A worker that cannot start (an address-space limit) leaves its
        // chunks to the others; this thread takes part too.
        let workers: Vec<_> = (1..threads)
            .filter_map(|_| std::thread::Builder::new().stack_size(256 << 10).spawn_scoped(scope, hash_chunks).ok())
            .collect();
        let mine = hash_chunks();
        std::iter::once(mine)
            .chain(workers.into_iter().map(|w| w.join().unwrap_or_else(|_| Err(std::io::Error::other("digest worker panicked")))))
            .collect()
    });
    let mut digests = vec![[0u8; 32]; chunks];
    for part in parts {
        for (i, digest) in part? {
            digests[i] = digest;
        }
    }
    let mut tree = sha2::Sha256::new();
    tree.update(len.to_le_bytes());
    for (i, digest) in digests.iter().enumerate() {
        let (start, end) = bounds(i);
        tree.update((end - start).to_le_bytes());
        tree.update(digest);
    }
    Ok(tree.finalize().into())
}

/// A file's identity and change times, as the digest cache names it.
pub(super) fn identity_name(meta: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!("{}-{}-{}-{}.{}-{}.{}", meta.dev(), meta.ino(), meta.size(), meta.mtime(), meta.mtime_nsec(),
            meta.ctime(), meta.ctime_nsec())
}

/// xxh3-128 of SEGMENTS, each with its file offset and length, so no two
/// layouts of the same bytes hash alike.
fn segments_hash<'a>(segments: impl Iterator<Item = (u64, &'a [u8])>) -> u128 {
    let mut hash = twox_hash::XxHash3_128::new();
    for (offset, bytes) in segments {
        hash.write(&offset.to_le_bytes());
        hash.write(&(bytes.len() as u64).to_le_bytes());
        hash.write(bytes);
    }
    hash.finish_128()
}

/// What identifies LIBRARY's code and constants, beside its name: its
/// build-id, when it has one, and the hash of its constant segments as
/// mapped (`arena::Library::constant_segments`). A build-id alone does not:
/// a file patched after linking keeps its note. The mapping is hashed at
/// every launch, from memory already resident: no cache could vouch for a
/// file without reading it. A library whose loader patched its read-only
/// segments (text relocations) hashes differently at each address, so a
/// world keyed on it is never found again, and its launches boot from
/// source. An error when a segment cannot be read.
fn library_content(library: &arena::Library) -> Result<(String, String), String> {
    let build_id = library.build_id().map_or("-".to_owned(), hex);
    let segments = library.constant_segments()
        .ok_or_else(|| format!("{}: a constant segment is unreadable", String::from_utf8_lossy(library.name)))?;
    Ok((build_id, format!("{:032x}", segments_hash(segments.into_iter()))))
}

/// The digest of the libraries this process loaded before its first
/// allocation (`libraries_digest_of`), made once per process: those
/// libraries stay mapped as they were, so a second hash of them, as each
/// compile identity asks twice (`World::new`, then `libraries_identity`),
/// could only repeat the first. A process forked after it is made inherits
/// it, mapped as its parent's.
fn libraries_digest() -> Result<[u8; 32], String> {
    static DIGEST: std::sync::OnceLock<Result<[u8; 32], String>> = std::sync::OnceLock::new();
    DIGEST.get_or_init(libraries_digest_of).clone()
}

/// How many times this process made `libraries_digest_of`.
#[cfg(test)]
static LIBRARIES_DIGESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The digest of the libraries this process loaded before its first
/// allocation, each by its name and `library_content`, in no order, since
/// where each loaded is random. An error when one cannot be identified, or
/// more were loaded than the inventory holds.
fn libraries_digest_of() -> Result<[u8; 32], String> {
    #[cfg(test)]
    LIBRARIES_DIGESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let libraries = arena::libraries().ok_or("more libraries are loaded than the inventory holds")?;
    let mut entries = libraries.iter()
        .map(|l| library_content(l).map(|(id, hash)| format!("{} {id} {hash}", String::from_utf8_lossy(l.name))))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort();
    entries.dedup();
    Ok(sha256(entries.join("\n").as_bytes()))
}

/// The digest of the Lisp a world's build read, from its MANIFEST: what
/// compiled Lisp made against that world depends on, with the embedder's
/// build and `libraries_identity`: each file-read record's path,
/// relative to the first of ROOTS that holds it, and its recorded result
/// (the content's length and digest, or why it could not be read).
#[must_use]
pub fn lisp_digest(manifest: &Json, roots: &[PathBuf]) -> Option<String> {
    let name = |path: &str| roots.iter().enumerate()
        .find_map(|(i, root)| Path::new(path).strip_prefix(root).ok().map(|rest| format!("root{i}/{}", rest.display())))
        .unwrap_or_else(|| path.to_owned());
    let mut files: Vec<String> = manifest["records"].as_array()?.iter()
        .filter(|r| r["kind"] == "file-read")
        .map(|r| Some(format!("{} {}", name(r["path"].as_str()?), r["result"])))
        .collect::<Option<_>>()?;
    files.sort();
    files.dedup();
    Some(hex(&sha256(files.join("\n").as_bytes())))
}

/// `libraries_digest` as hex: the shared libraries this process loaded,
/// by content, not the executable.
///
/// # Errors
///
/// Why a loaded library could not be identified.
pub fn libraries_identity() -> Result<String, String> {
    libraries_digest().map(|digest| hex(&digest))
}

/// The key of this executable, the libraries it loaded and RECIPE, the
/// executable's digest through STORE's cache (REMEMBER as `file_digest`).
fn world_key(store: &Path, recipe: &[String], remember: bool) -> std::io::Result<[u8; 32]> {
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    let executable = file_digest(store, &host::open_own_executable()?, remember)?;
    let libraries = libraries_digest()
        .map_err(|e| std::io::Error::other(format!("the libraries this process loaded cannot all be identified: {e}")))?;
    let mut text = format!("executable {}\nlibraries {}\npage-size {}\n", hex(&executable), hex(&libraries), host::page_size());
    for line in recipe {
        text.push_str(line);
        text.push('\n');
    }
    Ok(sha256(text.as_bytes()))
}

impl World {
    /// RECIPE's world in STORE as this executable, its libraries and RECIPE
    /// key it, with nothing made, changed, locked or written in STORE: the
    /// executable's digest is read from the store's cache, or made again.
    /// What a worker compares with its spawner's key before it reads the
    /// world (`World::restore_only`), whatever the store lets it write.
    ///
    /// # Errors
    ///
    /// Why no key can be made: no directory to resolve STORE against, an
    /// executable that cannot be read, or a library that cannot be identified.
    pub fn keyed(store: &Path, recipe: Vec<String>) -> std::io::Result<World> {
        Self::in_store(store_path(store)?, recipe, false)
    }

    /// Key a world in the resolved store. REMEMBER lets a writable store cache the executable's digest.
    pub(super) fn in_store(store: PathBuf, recipe: Vec<String>, remember: bool) -> std::io::Result<Self> {
        let key = world_key(&store, &recipe, remember)?;
        Ok(Self { store, key, recipe })
    }
}

#[cfg(all(test, target_os = "linux"))]
/// `content_digest` of BYTES, made sequentially from its definition.
pub(super) fn tree_digest(bytes: &[u8]) -> [u8; 32] {
    let mut tree = (bytes.len() as u64).to_le_bytes().to_vec();
    for chunk in bytes.chunks(usize::try_from(DIGEST_CHUNK).unwrap()) {
        tree.extend((chunk.len() as u64).to_le_bytes());
        tree.extend(sha256(chunk));
    }
    sha256(&tree)
}

// These tests inspect the Linux loader and ELF build IDs.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// Build a shared library from SOURCE with ARGS.
    fn build(dir: &Path, name: &str, source: &str, args: &[&str]) -> PathBuf {
        let c = dir.join(format!("{name}.c"));
        std::fs::write(&c, source).unwrap();
        let out = dir.join(format!("{name}.so"));
        let status = std::process::Command::new("cc").args(["-shared", "-fPIC", "-O1", "-o"]).arg(&out).arg(&c).args(args)
            .status().expect("cc runs");
        assert!(status.success());
        out
    }

    /// Load PATH and the library as this process mapped it.
    fn load(path: &Path) -> arena::Library {
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // UNSAFE(loading a library runs its initializers: dlopen has no safe form)
        // SAFETY: the library is one this test just built from a few lines of C
        // with no initializers, and it is never unloaded.
        assert!(!unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) }.is_null(), "{}", path.display());
        // UNSAFE(a library's mapped headers are memory no type owns)
        // SAFETY: nothing dlcloses it, so it stays loaded.
        unsafe { arena::find_library(&name) }.expect("loaded")
    }

    /// The old identity of a library without a build-id: its executable
    /// segments only.
    fn code_only(path: &Path) -> u128 {
        let file = std::fs::read(path).unwrap();
        let headers = |i: usize| {
            let at = |o: usize, n: usize| {
                let mut bytes = [0u8; 8];
                bytes[..n].copy_from_slice(&file[o..o + n]);
                usize::from_le_bytes(bytes)
            };
            let h = at(0x20, 8) + i * at(0x36, 2);
            (at(h, 4), at(h + 4, 4), at(h + 8, 8), at(h + 0x20, 8))
        };
        let count = usize::from(u16::from_le_bytes([file[0x38], file[0x39]]));
        segments_hash((0..count).map(headers).filter(|&(kind, flags, _, _)| kind == 1 && flags & 1 != 0)
            .map(|(_, _, offset, size)| (offset as u64, &file[offset..offset + size])))
    }

    #[test]
    fn a_cached_digest_needs_32_complete_hex_bytes() {
        let text = "aB".repeat(32);
        assert_eq!(cached_digest(&text), Some([0xab; 32]));
        assert_eq!(cached_digest(&format!("{text}\n")), Some([0xab; 32]));
        assert_eq!(cached_digest(&"Ab".repeat(32)), Some([0xab; 32]));
        assert_eq!(cached_digest(&"+0".repeat(32)), None);
        assert_eq!(cached_digest(&format!("{text}00")), None);
        assert_eq!(cached_digest(&text[..63]), None);
        assert_eq!(cached_digest(&format!("{}λ", &text[..63])), None);
        assert_eq!(cached_digest(&format!("{}zz", &text[..62])), None);
    }

    fn digest_of(path: &Path) -> std::io::Result<[u8; 32]> {
        let file = std::fs::File::open(path)?;
        content_digest(&file, file.metadata()?.len())
    }

    #[test]
    fn an_image_digest_binds_every_byte_and_the_length() {
        let dir = std::env::temp_dir().join(format!("romacs-digest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("image");
        let chunk = usize::try_from(DIGEST_CHUNK).unwrap();
        let bytes: Vec<u8> = (0..3 * chunk + 17).map(|i| u8::try_from(i * 31 % 251).unwrap()).collect();
        for len in [0, 1, chunk - 1, chunk, chunk + 1, bytes.len()] {
            std::fs::write(&path, &bytes[..len]).unwrap();
            assert_eq!(digest_of(&path).unwrap(), tree_digest(&bytes[..len]), "{len} bytes");
        }
        let original = tree_digest(&bytes);
        let changed = |at: usize| {
            let mut bytes = bytes.clone();
            bytes[at] ^= 1;
            std::fs::write(&path, &bytes).unwrap();
            digest_of(&path).unwrap()
        };
        for at in [0, chunk - 1, chunk, 2 * chunk + 5, bytes.len() - 1] {
            assert_ne!(changed(at), original, "a flipped byte at {at}");
        }
        std::fs::write(&path, &bytes).unwrap();
        let file = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        file.set_len(bytes.len() as u64 - 1).unwrap();
        assert!(content_digest(&file, bytes.len() as u64).is_err(), "a file shorter than its length");
        let mut extended = bytes.clone();
        extended.extend([0; 4096]);
        std::fs::write(&path, &extended).unwrap();
        assert_ne!(digest_of(&path).unwrap(), original, "a page more of zeros");
        // A sparse file hashes as the zeros its hole reads as, and a write
        // into the hole changes it.
        let sparse = dir.join("sparse");
        let file = std::fs::File::create(&sparse).unwrap();
        file.set_len(2 * DIGEST_CHUNK + 9).unwrap();
        {
            use std::os::unix::fs::FileExt;
            file.write_all_at(b"head", 0).unwrap();
        }
        let mut dense = vec![0; 2 * chunk + 9];
        dense[..4].copy_from_slice(b"head");
        assert_eq!(digest_of(&sparse).unwrap(), tree_digest(&dense));
        {
            use std::os::unix::fs::FileExt;
            file.write_all_at(b"x", DIGEST_CHUNK + 3).unwrap();
        }
        assert_ne!(digest_of(&sparse).unwrap(), tree_digest(&dense), "a write into the hole");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_library_the_loader_patched_is_known_by_where_it_loaded() {
        let dir = std::env::temp_dir().join(format!("romacs-library-textrel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A pointer in read-only data: the loader relocates it in place.
        let asm = dir.join("textrel.s");
        std::fs::write(&asm, "\t.section .rodata,\"a\"\n\t.globl romacs_table\n\t.p2align 3\nromacs_table:\n\t.quad romacs_string\nromacs_string:\n\t.asciz \"one\"\n").unwrap();
        let first = dir.join("textrel-one.so");
        let status = std::process::Command::new("cc").args(["-shared", "-fPIC", "-Wl,-z,notext", "-o"]).arg(&first).arg(&asm).status().unwrap();
        assert!(status.success());
        let second = dir.join("textrel-two.so");
        std::fs::copy(&first, &second).unwrap();
        let (a, b) = (load(&first), load(&second));
        assert!(a.text_relocations() && b.text_relocations());
        assert!(!load(&build(&dir, "plain", SOURCE, &["-DCONSTANT=\"PLAIN\""])).text_relocations());
        // The same file, loaded at two addresses, hashes differently: a
        // world keyed on it is not found again, and launches boot from source.
        assert_ne!(library_content(&a).unwrap(), library_content(&b).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_libraries_are_hashed_once_per_process() {
        // A compile identity asks the digest twice (`World::new`, then
        // `libraries_identity`): the second is the first's, not a rehash.
        let dir = std::env::temp_dir().join(format!("romacs-libraries-once-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        World::new(dir.join("worlds"), vec!["consumer test".to_owned()]).unwrap();
        libraries_identity().unwrap();
        assert_eq!(LIBRARIES_DIGESTS.load(std::sync::atomic::Ordering::Relaxed), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const SOURCE: &str = "const char romacs_constant[] = CONSTANT;\nconst char *romacs_value(void) { return romacs_constant; }\n";

    #[test]
    fn a_library_is_known_by_its_code_and_constants_not_its_build_id_alone() {
        let dir = std::env::temp_dir().join(format!("romacs-library-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // One build, and a copy whose constant was patched after linking:
        // the build-id note is the same.
        let original = build(&dir, "noted", SOURCE, &["-DCONSTANT=\"ORIGINAL_CONSTANT_0123\"", "-Wl,--build-id=sha1"]);
        let mut bytes = std::fs::read(&original).unwrap();
        let at = bytes.windows(22).position(|w| w == b"ORIGINAL_CONSTANT_0123").unwrap();
        bytes[at..at + 22].copy_from_slice(b"PATCHED!_CONSTANT_0123");
        let patched = dir.join("patched.so");
        std::fs::write(&patched, bytes).unwrap();
        let (a, b) = (load(&original), load(&patched));
        assert!(a.build_id().is_some());
        assert_eq!(a.build_id(), b.build_id(), "the note survives the patch");
        let (ca, cb) = (library_content(&a).unwrap(), library_content(&b).unwrap());
        assert_eq!(ca.0, cb.0);
        assert_ne!(ca.1, cb.1, "the constants differ");

        // Two builds with no build-id, the same code and other constants.
        let one = build(&dir, "plain-one", SOURCE, &["-DCONSTANT=\"FIRST_CONSTANT_ABCDEF\"", "-Wl,--build-id=none"]);
        let two = build(&dir, "plain-two", SOURCE, &["-DCONSTANT=\"OTHER_CONSTANT_ABCDEF\"", "-Wl,--build-id=none"]);
        let (p1, p2) = (load(&one), load(&two));
        assert!(p1.build_id().is_none() && p2.build_id().is_none());
        assert_eq!(code_only(&one), code_only(&two), "their code is the same");
        assert_ne!(library_content(&p1).unwrap(), library_content(&p2).unwrap());

        // Hashed again, alike: the mapping, not a record of it.
        assert_eq!(library_content(&a).unwrap(), ca);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
