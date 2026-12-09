use serde::{Deserialize, Serialize};
use std::fmt;

/// Discrete chronon domain sentinels.
/// T_MIN represents -infinity; T_MAX represents +infinity (active / open-ended).
pub const T_MIN: i64 = i64::MIN / 2;
pub const T_MAX: i64 = i64::MAX / 2;

pub type TimePoint = i64;
pub type NodeId = u64;
pub type RelationId = u32;
pub type ValueId = u64;
pub type VersionId = u64;
pub type TxId = u64;

/// Functional conflict key kappa = (u, r) for entity-predicate uniqueness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConflictKey {
    pub u: NodeId,
    pub r: RelationId,
}

impl ConflictKey {
    #[inline]
    pub fn new(u: NodeId, r: RelationId) -> Self {
        Self { u, r }
    }
}

impl fmt::Display for ConflictKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {})", self.u, self.r)
    }
}

/// Half-open 2D bi-temporal rectangle [v_s, v_e) x [x_s, x_e).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect2D {
    pub v_s: TimePoint,
    pub v_e: TimePoint,
    pub x_s: TimePoint,
    pub x_e: TimePoint,
}

impl Rect2D {
    #[inline]
    pub fn new(v_s: TimePoint, v_e: TimePoint, x_s: TimePoint, x_e: TimePoint) -> Self {
        debug_assert!(v_s < v_e, "Invalid valid-time interval: [{}, {})", v_s, v_e);
        debug_assert!(x_s < x_e, "Invalid transaction-time interval: [{}, {})", x_s, x_e);
        Self { v_s, v_e, x_s, x_e }
    }

    #[inline]
    pub fn is_valid(&self) -> bool {
        self.v_s < self.v_e && self.x_s < self.x_e
    }

    #[inline]
    pub fn contains_point(&self, t_v: TimePoint, t_x: TimePoint) -> bool {
        self.v_s <= t_v && t_v < self.v_e && self.x_s <= t_x && t_x < self.x_e
    }

    #[inline]
    pub fn overlaps_rect(&self, other: &Rect2D) -> bool {
        self.v_s < other.v_e
            && other.v_s < self.v_e
            && self.x_s < other.x_e
            && other.x_s < self.x_e
    }

    #[inline]
    pub fn overlaps_valid(&self, v_s: TimePoint, v_e: TimePoint) -> bool {
        self.v_s < v_e && v_s < self.v_e
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.x_e == T_MAX
    }

    #[inline]
    pub fn is_open_valid(&self) -> bool {
        self.v_e == T_MAX
    }

    #[inline]
    pub fn mbr_union(&self, other: &Rect2D) -> Rect2D {
        Rect2D {
            v_s: self.v_s.min(other.v_s),
            v_e: self.v_e.max(other.v_e),
            x_s: self.x_s.min(other.x_s),
            x_e: self.x_e.max(other.x_e),
        }
    }

    #[inline]
    pub fn area_f64(&self) -> f64 {
        let dv = (self.v_e as f64) - (self.v_s as f64);
        let dx = (self.x_e as f64) - (self.x_s as f64);
        dv.max(0.0) * dx.max(0.0)
    }
}

/// Physical bi-temporal edge version record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeVersion {
    pub id: VersionId,
    pub key: ConflictKey,
    pub value: ValueId,
    pub v_s: TimePoint,
    pub v_e: TimePoint,
    pub x_s: TimePoint,
    pub x_e: TimePoint,
    /// Monotonic last-verified watermark for Case D duplicate re-confirmation.
    pub t_ver: TimePoint,
    pub tx_id: TxId,
}

impl EdgeVersion {
    #[inline]
    pub fn rect(&self) -> Rect2D {
        Rect2D::new(self.v_s, self.v_e, self.x_s, self.x_e)
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.x_e == T_MAX
    }

    #[inline]
    pub fn is_open_valid(&self) -> bool {
        self.v_e == T_MAX
    }
}

/// Five-case evolution taxonomy (Section 3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvolutionCase {
    CaseAAppend,
    CaseBFutureOrDisjoint,
    CaseCRetroactiveSplice,
    CaseDDuplicateConfirm,
    CaseEMultiSpan,
}
