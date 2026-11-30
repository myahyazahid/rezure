//! Locking that survives a panic.
//!
//! `mutex.lock().unwrap()` turns one panic into many: a thread that panics
//! while holding a lock leaves it poisoned, and every later `unwrap()` on
//! that lock panics too — a single bad moment in, say, the CPU sampler
//! would take down every Services-page refresh after it. [`lock`] recovers
//! the lock instead, logs where, and clears the poison so the warning
//! appears once rather than on every call.
//!
//! Recovering is the right default for the state Rezure guards with a
//! mutex: process handles, settings, the SQLite connection (whose open
//! transaction rolls back when dropped mid-panic). Each value is still
//! internally consistent — a panic can interrupt a sequence of updates, not
//! a single one — and carrying on is better than refusing every request
//! for the rest of the session.

use std::panic::Location;
use std::sync::{Mutex, MutexGuard};

/// Locks `mutex`, recovering it if a thread panicked while holding it.
///
/// Use this instead of `mutex.lock().unwrap()` everywhere outside tests.
#[track_caller]
pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            log::warn!(
                "recovered a lock poisoned by an earlier panic (at {})",
                Location::caller()
            );
            let guard = poisoned.into_inner();
            mutex.clear_poison();
            guard
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn poison(mutex: &Arc<Mutex<Vec<u32>>>) {
        let held = Arc::clone(mutex);
        let _ = std::thread::spawn(move || {
            let mut guard = held.lock().unwrap();
            guard.push(2);
            panic!("deliberate panic while holding the lock");
        })
        .join();
    }

    #[test]
    fn an_unpoisoned_lock_behaves_like_a_plain_one() {
        let mutex = Mutex::new(1);
        *lock(&mutex) += 1;
        assert_eq!(*lock(&mutex), 2);
    }

    /// The point of the helper: the value written before the panic is
    /// still there, and the lock is usable again.
    #[test]
    fn a_poisoned_lock_is_recovered_with_its_value() {
        let mutex = Arc::new(Mutex::new(vec![1]));
        poison(&mutex);
        assert!(mutex.is_poisoned());

        assert_eq!(*lock(&mutex), vec![1, 2]);
    }

    /// Cleared after the first recovery, so the warning isn't repeated on
    /// every later call.
    #[test]
    fn recovering_clears_the_poison() {
        let mutex = Arc::new(Mutex::new(vec![1]));
        poison(&mutex);

        drop(lock(&mutex));
        assert!(!mutex.is_poisoned());
        assert!(mutex.lock().is_ok());
    }

    /// Works through an `Arc`, the way most of Rezure's shared state is
    /// held.
    #[test]
    fn works_through_an_arc() {
        let shared: Arc<Mutex<u8>> = Arc::default();
        *lock(&shared) = 7;
        assert_eq!(*lock(&shared), 7);
    }
}
