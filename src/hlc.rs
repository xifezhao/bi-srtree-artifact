use std::sync::atomic::{AtomicU64, Ordering};

/// 64-bit Hybrid Logical Clock (HLC):
/// Upper 48 bits: physical timestamp (microseconds / logical ticks)
/// Lower 16 bits: logical counter ensuring strict monotonicity within the same physical tick.
#[derive(Debug)]
pub struct HybridLogicalClock {
    state: AtomicU64,
}

impl HybridLogicalClock {
    pub fn new(initial_phys: u64) -> Self {
        let encoded = (initial_phys & 0x0000_FFFF_FFFF_FFFF) << 16;
        Self {
            state: AtomicU64::new(encoded),
        }
    }

    #[inline]
    pub fn encode(phys: u64, logical: u16) -> i64 {
        let raw = ((phys & 0x0000_FFFF_FFFF_FFFF) << 16) | (logical as u64);
        // Ensure positive i64 within [1, T_MAX)
        (raw & 0x3FFF_FFFF_FFFF_FFFF) as i64
    }

    #[inline]
    pub fn decode(enc: i64) -> (u64, u16) {
        let raw = enc as u64;
        (raw >> 16, (raw & 0xFFFF) as u16)
    }

    /// Generates a strictly monotonic HLC timestamp >= max(current, observed_phys).
    pub fn tick(&self, physical_now: u64) -> i64 {
        let phys_masked = physical_now & 0x0000_3FFF_FFFF_FFFF;
        loop {
            let prev = self.state.load(Ordering::Acquire);
            let prev_phys = prev >> 16;
            let prev_log = (prev & 0xFFFF) as u16;

            let (next_phys, next_log) = if phys_masked > prev_phys {
                (phys_masked, 0u16)
            } else {
                // Physical clock has not advanced; increment logical counter
                let next_l = prev_log.saturating_add(1);
                if next_l == u16::MAX {
                    (prev_phys + 1, 0u16)
                } else {
                    (prev_phys, next_l)
                }
            };

            let next = (next_phys << 16) | (next_log as u64);
            if self
                .state
                .compare_exchange_weak(prev, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return next as i64;
            }
        }
    }

    /// Updates the local HLC on receiving a remote causal HLC timestamp.
    pub fn receive(&self, physical_now: u64, msg_hlc: i64) -> i64 {
        let phys_masked = physical_now & 0x0000_3FFF_FFFF_FFFF;
        let (msg_phys, msg_log) = Self::decode(msg_hlc);
        loop {
            let prev = self.state.load(Ordering::Acquire);
            let prev_phys = prev >> 16;
            let prev_log = (prev & 0xFFFF) as u16;

            let max_phys = phys_masked.max(prev_phys).max(msg_phys);
            let (next_phys, next_log) = if max_phys == prev_phys && max_phys == msg_phys {
                (max_phys, prev_log.max(msg_log).saturating_add(1))
            } else if max_phys == prev_phys {
                (max_phys, prev_log.saturating_add(1))
            } else if max_phys == msg_phys {
                (max_phys, msg_log.saturating_add(1))
            } else {
                (max_phys, 0)
            };

            let next = (next_phys << 16) | (next_log as u64);
            if self
                .state
                .compare_exchange_weak(prev, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return next as i64;
            }
        }
    }

    pub fn current(&self) -> i64 {
        self.state.load(Ordering::Acquire) as i64
    }
}
