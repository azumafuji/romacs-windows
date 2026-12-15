//! What a walk and a copy can read through cells and locks.
use romacs_snapshot::{Copier, Partial, Schema, TAKEN, Walk};
use serde_json::json;
use std::any::type_name;
use std::cell::{OnceCell, RefCell};
use std::sync::{Mutex, OnceLock, RwLock};

/// A walk sees either the guarded u32 or a taken guard. Neither the
/// guard nor a leaf is passed to the observer.
fn check_walk<T: Schema>(guard: &T, taken: bool) {
    let mut observe = |_: &dyn std::any::Any, _: &mut romacs_snapshot::Notes| panic!("unexpected observer call");
    let mut walk = Walk::new(&mut observe);
    walk.value(guard);
    let mut kinds = vec![json!({"type": type_name::<T>(), "count": 1, "inline_bytes": size_of::<T>(),
                                "owned_bytes": 0, "layouts": {}})];
    let mut notes = json!({});
    if taken {
        notes[TAKEN] = json!(1);
    } else {
        kinds.push(json!({"type": "u32", "count": 1, "inline_bytes": 4, "owned_bytes": 0, "layouts": {}}));
    }
    let totals = json!({"kinds": kinds.len(), "values": kinds.len(), "owned_bytes": 0, "shared": 0});
    assert_eq!(walk.census(), json!({"kinds": kinds, "notes": notes, "totals": totals}));
}

#[test]
fn a_walk_needs_exclusive_access_even_when_a_copy_can_read() {
    let cell = RefCell::new(1u32);
    let lock = RwLock::new(2u32);
    let mutex = Mutex::new(3u32);
    let held = (cell.borrow(), lock.read().unwrap(), mutex.lock().unwrap());
    check_walk(&cell, true);
    check_walk(&lock, true);
    check_walk(&mutex, true);
    let mut copier = Copier::new();
    assert_eq!(cell.copy(&mut copier).into_inner(), 1);
    assert_eq!(lock.copy(&mut copier).into_inner().unwrap(), 2);
    drop(held);
    check_walk(&cell, false);
    check_walk(&lock, false);
    check_walk(&mutex, false);
}

#[test]
fn poisoned_locks_still_hold_their_values() {
    let mutex = Mutex::new(1u32);
    let lock = RwLock::new(2u32);
    let _ = std::panic::catch_unwind(|| {
        let _held = (mutex.lock().unwrap(), lock.write().unwrap());
        panic!("poison both locks");
    });
    assert!(mutex.is_poisoned() && lock.is_poisoned());
    check_walk(&mutex, false);
    check_walk(&lock, false);
    let mut copier = Copier::new();
    assert_eq!(mutex.copy(&mut copier).into_inner().unwrap(), 1);
    assert_eq!(lock.copy(&mut copier).into_inner().unwrap(), 2);
}

#[test]
fn only_resumable_wrappers_weigh_and_step_inside_their_value() {
    fn pauses(value: &impl Schema) -> bool {
        let mut copier = Copier::new();
        copier.until(Some(std::time::Instant::now()));
        value.copy_step(&mut Partial::default(), &mut copier).is_none()
    }
    let items = || vec![1u8; 10_000];
    let cell = OnceCell::from(items());
    let once = OnceLock::from(items());
    let lock = RwLock::new(items());
    let mutex = Mutex::new(items());
    let borrowed = RefCell::new(items());
    assert!(!cell.large() && !pauses(&cell));
    assert!(!lock.large() && !pauses(&lock));
    assert!(once.large() && pauses(&once));
    assert!(mutex.large() && pauses(&mutex));
    assert!(borrowed.large() && pauses(&borrowed));
}
