//! The registry's contracts, each against a registry of its own: keys and
//! their generations, levels, reads that never hide bytes behind "would
//! block", a close that lets a write finish, failure, and deadlines.
use super::super::pipe::pipe;
use super::*;
use std::io::{Read, Write};

fn wake_source(registry: &Registry) -> SourceKey {
    registry.add(Source::Wake { woken: false }).unwrap()
}

fn reader(registry: &Registry, handle: OwnedHandle) -> SourceKey {
    registry.associate(&handle).unwrap();
    registry.add(Source::Reader { handle, ahead: Vec::new(), reading: Reading::Open, pending: None }).unwrap()
}

fn writer(registry: &Registry, handle: OwnedHandle) -> SourceKey {
    registry.associate(&handle).unwrap();
    registry.add(Source::Writer { handle, pending: None, broken: None }).unwrap()
}

#[test]
fn a_closed_key_answers_invalid_and_its_slot_moves_on() {
    let registry = Registry::new().unwrap();
    let first = wake_source(&registry);
    registry.end(first, false);
    assert_eq!(registry.poll(&[(first, READABLE)], 0), [INVALID]);
    let second = wake_source(&registry);
    assert_eq!((second.slot(), second.generation()), (first.slot(), first.generation() + 1));
    assert_eq!(registry.read(first, &mut [0; 1]).map_err(|e| crate::host::c_number(&e)), Err(Some(libc::EBADF)));
}

#[test]
fn the_last_generation_retires_its_slot() {
    let registry = Registry::new().unwrap();
    let key = wake_source(&registry);
    lock(&registry.shared).slots[key.slot() as usize].generation = u32::MAX;
    let last = SourceKey::new(key.slot(), u32::MAX).unwrap();
    registry.end(last, false);
    let next = wake_source(&registry);
    assert_ne!(next.slot(), key.slot(), "a retired slot is never handed out again");
}

#[test]
fn a_wake_is_a_level_until_read() {
    let registry = Registry::new().unwrap();
    let key = wake_source(&registry);
    assert_eq!(registry.poll(&[(key, READABLE)], 0), [0]);
    if let Some(Source::Wake { woken }) = source(&mut lock(&registry.shared), key) { *woken = true; }
    assert_eq!(registry.poll(&[(key, READABLE)], 0), [READABLE]);
    assert_eq!(registry.poll(&[(key, READABLE)], 0), [READABLE], "asking consumes nothing");
    assert_eq!(registry.read(key, &mut [0; 1]).unwrap(), 1);
    let again = registry.read(key, &mut [0; 1]).unwrap_err();
    assert_eq!(crate::host::c_number(&again), Some(libc::EAGAIN));
}

#[test]
fn a_null_source_takes_every_byte_and_reads_its_end() {
    let registry = Registry::new().unwrap();
    let key = registry.add(Source::Null).unwrap();
    assert_eq!(registry.poll(&[(key, WRITABLE)], 0), [WRITABLE]);
    assert_eq!(registry.write(key, &[7; 100_000]).unwrap(), 100_000);
    assert_eq!(registry.read(key, &mut [0; 8]).unwrap(), 0);
}

#[test]
fn every_byte_comes_before_the_end_and_none_hides_behind_would_block() {
    let registry = Registry::new().unwrap();
    let pipe = pipe(true).unwrap();
    let key = reader(&registry, pipe.ours);
    let mut theirs = std::fs::File::from(pipe.theirs);
    for size in [1, 4096, 40_000, 1] { theirs.write_all(&vec![b'x'; size]).unwrap(); }
    drop(theirs);
    // Readable first, as the drain runs once a source said so (the first
    // read's completion comes on the reactor's thread, which a read at once
    // can precede); then drained as `romacs--status-drain` drains: no wait
    // between reads, until the first answer that is not a count of bytes.
    assert_eq!(registry.poll(&[(key, READABLE)], 5_000), [READABLE]);
    let mut total = 0;
    let mut buf = [0; 4096];
    let end = loop {
        match registry.read(key, &mut buf) {
            Ok(0) => break "end",
            Ok(n) => total += n,
            Err(_) => break "would block",
        }
    };
    assert_eq!((total, end), (44_098, "end"));
    assert_eq!(registry.poll(&[(key, READABLE)], 0), [BROKEN]);
}

#[test]
fn a_close_lets_the_write_in_flight_finish() {
    let registry = Registry::new().unwrap();
    let pipe = pipe(false).unwrap();
    let key = writer(&registry, pipe.ours);
    let data = vec![b'y'; 300_000];
    let mut sent = 0;
    while sent < data.len() {
        match registry.write(key, &data[sent..]).unwrap() {
            0 => assert_ne!(registry.poll(&[(key, WRITABLE)], 5_000), [0]),
            n => sent += n,
        }
        if sent >= 100_000 { break; }
    }
    registry.end(key, false);
    let mut theirs = std::fs::File::from(pipe.theirs);
    let mut got = Vec::new();
    theirs.read_to_end(&mut got).unwrap();
    assert_eq!(got.len(), sent, "every byte a write took reaches the reader, then its end");
}

#[test]
fn a_failed_registry_answers_broken_at_once() {
    let registry = Registry::new().unwrap();
    let key = wake_source(&registry);
    lock(&registry.shared).failed = true;
    let started = Instant::now();
    assert_eq!(registry.poll(&[(key, READABLE)], 10_000), [BROKEN]);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_deadline_is_never_early() {
    let registry = Registry::new().unwrap();
    let key = wake_source(&registry);
    for millis in [1, 20, 60] {
        let started = Instant::now();
        assert_eq!(registry.poll(&[(key, READABLE)], millis), [0]);
        assert!(started.elapsed() >= Duration::from_millis(millis.unsigned_abs().into()));
    }
}

#[test]
fn writing_a_wake_source_wakes_pollers_until_read() {
    let registry = Arc::new(Registry::new().unwrap());
    let key = wake_source(&registry);
    assert_eq!(registry.write(key, &[]).unwrap(), 0);
    assert_eq!(registry.poll(&[(key, READABLE)], 0), [0], "an empty write does not wake");
    let waiter_registry = Arc::clone(&registry);
    let waiter = std::thread::spawn(move || waiter_registry.poll(&[(key, READABLE)], 5_000));
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(registry.write(key, &1u64.to_ne_bytes()).unwrap(), 8);
    assert_eq!(waiter.join().unwrap(), [READABLE]);
    assert_eq!(registry.poll(&[(key, READABLE)], 0), [READABLE]);
    assert_eq!(registry.read(key, &mut [0; 1]).unwrap(), 1);
    let again = registry.read(key, &mut [0; 1]).unwrap_err();
    assert_eq!(crate::host::c_number(&again), Some(libc::EAGAIN));
}
