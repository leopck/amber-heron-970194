use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks a mutex. A panic while it was held does not leave the data half-changed anywhere in this crate (every
/// critical section is a plain assignment or collection update), so the data is used as it is.
pub(crate) fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
