use crate::model::ConflictKey;
use parking_lot::{Mutex, MutexGuard};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

pub const NUM_LOCK_STRIPES: usize = 4096;

/// Key-level Strict 2PL striped lock manager with canonical hash ordering
/// for deadlock-free multi-key compound splices.
pub struct KeyLockManager {
    stripes: Vec<Mutex<()>>,
}

impl KeyLockManager {
    pub fn new() -> Self {
        let mut stripes = Vec::with_capacity(NUM_LOCK_STRIPES);
        for _ in 0..NUM_LOCK_STRIPES {
            stripes.push(Mutex::new(()));
        }
        Self { stripes }
    }

    #[inline]
    pub fn stripe_id(key: &ConflictKey) -> usize {
        let mut h = DefaultHasher::new();
        key.hash(&mut h);
        (h.finish() as usize) & (NUM_LOCK_STRIPES - 1)
    }

    #[inline]
    pub fn lock_single(&self, key: &ConflictKey) -> MutexGuard<'_, ()> {
        let sid = Self::stripe_id(key);
        self.stripes[sid].lock()
    }

    /// Acquires exclusive locks for multiple keys in strictly ascending stripe order
    /// to guarantee deadlock freedom (Section 5.1).
    pub fn lock_multi(&self, keys: &[ConflictKey]) -> Vec<MutexGuard<'_, ()>> {
        let mut sids: Vec<usize> = keys.iter().map(Self::stripe_id).collect();
        sids.sort_unstable();
        sids.dedup();
        let mut guards = Vec::with_capacity(sids.len());
        for sid in sids {
            guards.push(self.stripes[sid].lock());
        }
        guards
    }
}

impl Default for KeyLockManager {
    fn default() -> Self {
        Self::new()
    }
}
