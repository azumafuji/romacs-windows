//! A walk checks for outstanding borrows. A copy needs only read access
//! and holds each guard for a single step.
use super::{Schema, Settle, TAKEN, Walk};
use crate::copy::{Copier, Partial, broken};
use std::any::Any;
use std::cell::{Cell, OnceCell, Ref, RefCell};
use std::sync::{Mutex, OnceLock, PoisonError, RwLock, TryLockError, TryLockResult};

impl<T: Schema + Copy> Schema for Cell<T> {
    fn walk(&self, w: &mut Walk<'_>) {
        w.value(&self.get());
    }
    fn any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn settle(&mut self, _: &mut Settle) {}
    fn copy(&self, c: &mut Copier) -> Self {
        Self::new(self.get().copy(c))
    }
}

/// Both once cells expose their value only after initialization.
macro_rules! once_cell_methods {
    () => {
        fn walk(&self, w: &mut Walk<'_>) {
            if let Some(value) = self.get() {
                w.value(value);
            }
        }
        fn any(&self) -> Option<&dyn Any> {
            Some(self)
        }
        fn settle(&mut self, s: &mut Settle) {
            if let Some(value) = self.get_mut() {
                value.settle(s);
            }
        }
        fn copy(&self, c: &mut Copier) -> Self {
            self.get().map_or_else(Self::new, |value| Self::from(value.copy(c)))
        }
    };
}

impl<T: Schema> Schema for OnceCell<T> {
    once_cell_methods!();
}

impl<T: Schema> Schema for OnceLock<T> {
    once_cell_methods!();

    fn weigh(&self, budget: &mut usize) {
        if let Some(value) = self.get() {
            value.weigh(budget);
        }
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        match self.get() {
            Some(value) => value.copy_step(p, c).map(Self::from),
            None => Some(Self::new()),
        }
    }
}

const TAKEN_IN_COPY: &str = "a copy met a cell or lock taken";

/// A reader counts as taken too. Its borrow would survive a restore.
fn walk_guard<T: Schema>(w: &mut Walk<'_>, value: Option<&T>) {
    match value {
        Some(value) => w.value(value),
        None => w.note(TAKEN),
    }
}

fn borrow_for_copy<T>(cell: &RefCell<T>) -> Ref<'_, T> {
    cell.try_borrow().unwrap_or_else(|_| broken(TAKEN_IN_COPY))
}

impl<T: Schema> Schema for RefCell<T> {
    fn walk(&self, w: &mut Walk<'_>) {
        walk_guard(w, self.try_borrow_mut().ok().as_deref());
    }
    fn any(&self) -> Option<&dyn Any> {
        None
    }
    fn settle(&mut self, s: &mut Settle) {
        self.get_mut().settle(s);
    }
    fn copy(&self, c: &mut Copier) -> Self {
        Self::new(borrow_for_copy(self).copy(c))
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        borrow_for_copy(self).copy_step(p, c).map(Self::new)
    }
    fn weigh(&self, budget: &mut usize) {
        if let Ok(value) = self.try_borrow() {
            value.weigh(budget);
        }
    }
}

/// Walks and copies recover the value of a poisoned lock. Neither waits.
fn available<G>(attempt: TryLockResult<G>) -> Option<G> {
    match attempt {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

fn lock_for_copy<G>(attempt: TryLockResult<G>) -> G {
    available(attempt).unwrap_or_else(|| panic!("{TAKEN_IN_COPY}"))
}

impl<T: Schema> Schema for Mutex<T> {
    fn walk(&self, w: &mut Walk<'_>) {
        walk_guard(w, available(self.try_lock()).as_deref());
    }
    fn any(&self) -> Option<&dyn Any> {
        None
    }
    fn settle(&mut self, s: &mut Settle) {
        self.get_mut().unwrap_or_else(PoisonError::into_inner).settle(s);
    }
    fn copy(&self, c: &mut Copier) -> Self {
        Self::new(lock_for_copy(self.try_lock()).copy(c))
    }
    fn copy_step(&self, p: &mut Partial, c: &mut Copier) -> Option<Self> {
        lock_for_copy(self.try_lock()).copy_step(p, c).map(Self::new)
    }
    fn weigh(&self, budget: &mut usize) {
        if let Ok(value) = self.try_lock() {
            value.weigh(budget);
        }
    }
}

impl<T: Schema> Schema for RwLock<T> {
    fn walk(&self, w: &mut Walk<'_>) {
        walk_guard(w, available(self.try_write()).as_deref());
    }
    fn any(&self) -> Option<&dyn Any> {
        None
    }
    fn settle(&mut self, s: &mut Settle) {
        self.get_mut().unwrap_or_else(PoisonError::into_inner).settle(s);
    }
    fn copy(&self, c: &mut Copier) -> Self {
        Self::new(lock_for_copy(self.try_read()).copy(c))
    }
}
