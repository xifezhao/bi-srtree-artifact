use crate::model::EdgeVersion;

/// Background Rectangular Coalescing (Section 4.3, Equations 3-4):
/// Merges adjacent identical-value historical records that share identical
/// transaction-time bounds (valid-time coalescing) or identical valid-time bounds
/// (transaction-time coalescing), preserving exact point-in-time equivalence (Property P4).
pub fn coalesce_rectangles(mut records: Vec<EdgeVersion>) -> Vec<EdgeVersion> {
    if records.len() <= 1 {
        return records;
    }

    loop {
        let before_len = records.len();

        // Pass 1: Valid-time coalescing (identical key, value, x_s, x_e; adjacent v_e == next.v_s)
        records.sort_unstable_by_key(|e| (e.key, e.value, e.x_s, e.x_e, e.v_s));
        let mut pass1: Vec<EdgeVersion> = Vec::with_capacity(records.len());
        for rec in records {
            if let Some(last) = pass1.last_mut() {
                if last.key == rec.key
                    && last.value == rec.value
                    && last.x_s == rec.x_s
                    && last.x_e == rec.x_e
                    && last.v_e == rec.v_s
                {
                    last.v_e = rec.v_e;
                    last.t_ver = last.t_ver.max(rec.t_ver);
                    continue;
                }
            }
            pass1.push(rec);
        }

        // Pass 2: Transaction-time coalescing (identical key, value, v_s, v_e; adjacent x_e == next.x_s)
        pass1.sort_unstable_by_key(|e| (e.key, e.value, e.v_s, e.v_e, e.x_s));
        let mut pass2: Vec<EdgeVersion> = Vec::with_capacity(pass1.len());
        for rec in pass1 {
            if let Some(last) = pass2.last_mut() {
                if last.key == rec.key
                    && last.value == rec.value
                    && last.v_s == rec.v_s
                    && last.v_e == rec.v_e
                    && last.x_e == rec.x_s
                {
                    last.x_e = rec.x_e;
                    last.t_ver = last.t_ver.max(rec.t_ver);
                    continue;
                }
            }
            pass2.push(rec);
        }

        records = pass2;
        if records.len() == before_len {
            break;
        }
    }

    records
}
