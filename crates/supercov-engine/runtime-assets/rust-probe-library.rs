//! Native repeated-probe checks, compiled once for the target.
//! The instrumented crate still owns its state, cfg table and first-write path.
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering::Relaxed};

#[inline(never)]
pub fn first(seen: &[AtomicU8], ordinal: u32, observe: fn(usize)) {
    let index = ordinal as usize;
    if index < seen.len() && seen[index].load(Relaxed) == 0 {
        observe(index);
    }
}

#[inline(never)]
pub fn pair(seen: &[AtomicU32], first: u32, second: u32, observe: fn(u32, u32)) {
    if first != u32::MAX
        && (second as usize) < seen.len()
        && seen[second as usize].load(Relaxed) == !first
    {
        return;
    }
    observe(first, second);
}

#[inline(never)]
pub fn arms(seen: &[AtomicU8], ids: &[u32], selected: usize, observe: fn(&[u32], usize, usize)) {
    let chosen = ids[2 * selected + 1] as usize;
    if chosen >= seen.len() || seen[chosen].load(Relaxed) != 2 {
        observe(ids, selected, chosen);
    }
}

#[inline(never)]
pub fn single(seen: &[AtomicU32], value: bool, id: u32, observe: fn(bool, u32)) -> bool {
    let bit = if value { 1 << 5 } else { 1 << 2 };
    if (id as usize) >= seen.len() || seen[id as usize].load(Relaxed) & bit == 0 {
        observe(value, id);
    }
    value
}
