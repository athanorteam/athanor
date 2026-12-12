//! The daily Forge (stage 5): at 12:00 UTC everything in the Forge that is not yet shared out is
//! shared out in proportion to the weighted locked INGOT at that moment (25% / 50% / 100% for the 3,
//! 6 and 12-month lots). An exact port of `model/intprotocol.py` (checked by `tests/vectori/forja.txt`
//! and `tests/vectori/scenariu5.txt`).
//!
//! The program cannot visit thousands of accounts, so it shares out lazily and exactly:
//!   - every lot has a LINE: its weight falls linearly from today's weighted locked amount to zero at
//!     the lot's end (a lot with auto-renew has a constant line). The line is (r, e): the rate
//!     r = Lw · S / D (rounded down) and the end e, in seconds since the start; its value at time τ is
//!     r · (e − τ) / S. A line is rebuilt only when its lot changes (lock, early exit, auto-renew), not
//!     when the lot unlocks a little;
//!   - three totals hold the sum of all lines: R = Σ r, E = Σ r · e and C = Σ constants, so the total
//!     weight at the noon of day k is W = C + (E − τ_k · R) / S. The lines that end during day k are
//!     taken out at the noon of day k, from that day's entry in a page (R_end, E_end);
//!   - two accumulators: A1 += F · P · S / (W · S) (down) and A2 += F · τ_k · P · S / (W · S) (up). A
//!     line's share between two moments is r · (e · ΔA1 − ΔA2) / (S · P) (down), a constant line's
//!     Lw · ΔA1 / P. Day k's entry keeps A1, A2 from before day k, for the lines that end that day.
//! Every rounding favours the fund: nobody receives more than their share, and what is paid never
//! exceeds what came in. A day is shared out by the first instruction that changes a line after
//! noon, or by anyone calling `distribute` (the house's bot, daily). If nobody is locked at noon,
//! the fund waits for the next day.
//!
//! Pages: one account per 64 days (PDA ["forge_page", index]), opened by anyone (`open_page`), never
//! closed, read and written raw (no deserialisation of the whole page).
use anchor_lang::prelude::*;

use crate::vesting::{Lot, US, WEIGHT_BPS};
use crate::CurveError;

#[allow(clippy::assign_op_pattern, clippy::ptr_offset_with_cast, clippy::manual_range_contains)]
mod u256 {
    uint::construct_uint! {
        pub struct U256(4);
    }
}
pub use u256::U256;

pub const NOON: i64 = 12 * 3_600;
pub const DAY: i64 = 86_400;
pub const S_LINE: u128 = 1_000_000_000_000_000; // 1e15
pub const P_ACC: u128 = 1_000_000_000_000_000_000_000; // 1e21
pub const PAGE_PERIODS: i64 = 64;
/// Days an ordinary instruction shares out before it acts (beyond that: `distribute` first).
pub const MAX_CATCH_UP: i64 = 16;
/// Days one `distribute` call shares out at most.
pub const MAX_DISTRIBUTE: i64 = 32;

pub const PAGE_SEED: &[u8] = b"forge_page";
pub const PAGE_DISC: [u8; 8] = *b"ATHPAGE1";
const ENTRY: usize = 112;
const HEADER: usize = 16;
pub const PAGE_SPACE: usize = HEADER + ENTRY * PAGE_PERIODS as usize;

fn ceil_div_i(a: i64, b: i64) -> i64 {
    (a + b - 1).div_euclid(b)
}

/// The most recent payout day k (its noon T_k = NOON + k · DAY is at or before `t`).
pub fn period_at(t: i64) -> i64 {
    (t - NOON).div_euclid(DAY)
}

/// The day a line ending at `e_abs` stops counting: T_{k−1} < e ≤ T_k.
pub fn period_of_end(e_abs: i64) -> i64 {
    ceil_div_i(e_abs - NOON, DAY)
}

pub fn u256(x: &[u8; 32]) -> U256 {
    U256::from_little_endian(x)
}

pub fn bytes(x: U256) -> [u8; 32] {
    let mut o = [0u8; 32];
    x.to_little_endian(&mut o);
    o
}

fn n(x: u128) -> U256 {
    U256::from(x)
}

fn to_u64(x: U256) -> Result<u64> {
    require!(x <= U256::from(u64::MAX), CurveError::MathOverflow);
    Ok(x.low_u64())
}

/// The global state of the Forge (PDA ["forge_state"]).
#[account]
#[derive(InitSpace)]
pub struct ForgeState {
    pub bump: u8,
    /// The origin of the lines' relative time (the curve's start, unix seconds).
    pub t0: i64,
    /// The last day shared out.
    pub processed: i64,
    pub a1: [u8; 32],
    pub a2: [u8; 32],
    pub r_sum: u128,
    pub e_sum: [u8; 32],
    pub c_sum: u128,
    /// Shared out to accounts since the start (micro-INGOT).
    pub distributed: u64,
    /// Claimed from the Forge since the start.
    pub claimed: u64,
}

impl ForgeState {
    pub fn owed(&self) -> u64 {
        self.distributed - self.claimed
    }
}

/// A lot's line: kind 0 = none, 1 = falling to zero at `e`, 2 = constant (auto-renew).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, Debug, PartialEq, Eq, InitSpace)]
pub struct Line {
    pub kind: u8,
    pub r: u128,
    pub e: i64,
    pub lw: u128,
    pub kend: i64,
    pub s1: [u8; 32],
    pub s2: [u8; 32],
}

/// What an account holds in the Forge.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, Debug, PartialEq, Eq, InitSpace)]
pub struct ForgeAccount {
    pub lines: [Line; 3],
    /// Received from the Forge, counted, not yet claimed (held in the Forge fund).
    pub claimable: u64,
    /// Received from the Forge since the start (counted).
    pub total: u64,
    /// 0 = off; 3, 6 or 12 = Forge rewards go into that lot when anyone calls `compound`.
    pub auto_lock: u8,
}

/// One day's entry in a page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub r_end: u128,
    pub e_end: U256,
    pub a1: U256,
    pub a2: U256,
}

/// The pages passed to an instruction (as remaining accounts), found by their index.
pub struct Pages<'a, 'info> {
    list: Vec<(u64, &'a AccountInfo<'info>)>,
}

impl<'a, 'info> Pages<'a, 'info> {
    pub fn from(remaining: &'a [AccountInfo<'info>], program_id: &Pubkey) -> Self {
        let mut list = Vec::new();
        for acc in remaining {
            if acc.owner != program_id {
                continue;
            }
            let data = match acc.try_borrow_data() {
                Ok(d) => d,
                Err(_) => continue,
            };
            if data.len() == PAGE_SPACE && data[..8] == PAGE_DISC {
                let index = u64::from_le_bytes(data[8..16].try_into().unwrap());
                list.push((index, acc));
            }
        }
        Pages { list }
    }

    fn find(&self, period: i64) -> Result<(&'a AccountInfo<'info>, usize)> {
        let index = period.div_euclid(PAGE_PERIODS) as u64;
        let slot = period.rem_euclid(PAGE_PERIODS) as usize;
        self.list.iter().find(|(i, _)| *i == index).map(|(_, a)| (*a, HEADER + slot * ENTRY)).ok_or_else(|| error!(CurveError::PageMissing))
    }

    pub fn get(&self, period: i64) -> Result<Entry> {
        let (acc, _) = self.find(period)?;
        let d = acc.try_borrow_data()?;
        Ok(entry_from_page(&d, period))
    }

    pub fn put(&self, period: i64, en: &Entry) -> Result<()> {
        let (acc, off) = self.find(period)?;
        require!(acc.is_writable, CurveError::PageMissing);
        let mut d = acc.try_borrow_mut_data()?;
        d[off..off + 16].copy_from_slice(&en.r_end.to_le_bytes());
        en.e_end.to_little_endian(&mut d[off + 16..off + 48]);
        en.a1.to_little_endian(&mut d[off + 48..off + 80]);
        en.a2.to_little_endian(&mut d[off + 80..off + 112]);
        Ok(())
    }
}

/// Day `period`'s entry, read from a page's raw data (also used by the tests and the app).
pub fn entry_from_page(d: &[u8], period: i64) -> Entry {
    let off = HEADER + period.rem_euclid(PAGE_PERIODS) as usize * ENTRY;
    Entry {
        r_end: u128::from_le_bytes(d[off..off + 16].try_into().unwrap()),
        e_end: U256::from_little_endian(&d[off + 16..off + 48]),
        a1: U256::from_little_endian(&d[off + 48..off + 80]),
        a2: U256::from_little_endian(&d[off + 80..off + 112]),
    }
}

/// One shared-out day, for the event.
pub struct Paid {
    pub period: i64,
    pub amount: u64,
    pub total_weight: u128,
}

/// Shares out every past day before an instruction acts (at most `MAX_CATCH_UP`).
pub fn catch_up(fs: &mut ForgeState, pages: &Pages, now: i64, balance: u64) -> Result<Vec<Paid>> {
    let k_now = period_at(now);
    require!(k_now - fs.processed <= MAX_CATCH_UP, CurveError::TooManyPending);
    process(fs, pages, k_now, balance)
}

/// Anyone: shares out the past days, at most `max` (≤ `MAX_DISTRIBUTE`).
pub fn distribute(fs: &mut ForgeState, pages: &Pages, now: i64, balance: u64, max: i64) -> Result<Vec<Paid>> {
    let target = period_at(now).min(fs.processed + max.clamp(1, MAX_DISTRIBUTE));
    process(fs, pages, target, balance)
}

fn process(fs: &mut ForgeState, pages: &Pages, target: i64, balance: u64) -> Result<Vec<Paid>> {
    let mut paid = Vec::new();
    while fs.processed < target {
        let k = fs.processed + 1;
        let mut en = pages.get(k)?;
        let (a1, a2) = (u256(&fs.a1), u256(&fs.a2));
        en.a1 = a1;
        en.a2 = a2;
        pages.put(k, &en)?;
        fs.r_sum = fs.r_sum.checked_sub(en.r_end).ok_or(CurveError::MathOverflow)?;
        let e_sum = u256(&fs.e_sum).checked_sub(en.e_end).ok_or(CurveError::MathOverflow)?;
        fs.e_sum = bytes(e_sum);
        let tau = NOON + k * DAY - fs.t0;
        require!(tau > 0, CurveError::MathOverflow);
        let wsc = n(fs.c_sum)
            .checked_mul(n(S_LINE))
            .and_then(|x| x.checked_add(e_sum))
            .and_then(|x| x.checked_sub(n(tau as u128).checked_mul(n(fs.r_sum))?))
            .ok_or(CurveError::MathOverflow)?;
        let avail = balance.checked_sub(fs.owed()).ok_or(CurveError::ForgeBelowOwed)?;
        if avail > 0 && !wsc.is_zero() {
            let ps = n(avail as u128) * n(P_ACC) * n(S_LINE);
            let inc1 = ps / wsc;
            let num2 = ps.checked_mul(n(tau as u128)).ok_or(CurveError::MathOverflow)?;
            let inc2 = (num2 + wsc - U256::one()) / wsc;
            fs.a1 = bytes(a1.checked_add(inc1).ok_or(CurveError::MathOverflow)?);
            fs.a2 = bytes(a2.checked_add(inc2).ok_or(CurveError::MathOverflow)?);
            fs.distributed = fs.distributed.checked_add(avail).ok_or(CurveError::MathOverflow)?;
            let w = wsc / n(S_LINE);
            require!(w <= n(u128::MAX), CurveError::MathOverflow);
            paid.push(Paid { period: k, amount: avail, total_weight: w.low_u128() });
        }
        fs.processed = k;
    }
    Ok(paid)
}

/// (share, A1, A2, dead) of a line from its last count until now (or until its end).
fn line_due(fs: &ForgeState, pages: &Pages, ln: &Line) -> Result<(u64, U256, U256, bool)> {
    let end = if ln.kind == 1 && fs.processed >= ln.kend { Some(pages.get(ln.kend)?) } else { None };
    line_due_given(fs, ln, end.as_ref())
}

/// The same, given the entry of the line's end day when that day is already shared out (the tests
/// and the app use it to show what an account has to receive).
pub fn line_due_given(fs: &ForgeState, ln: &Line, end: Option<&Entry>) -> Result<(u64, U256, U256, bool)> {
    let (ga1, ga2) = (u256(&fs.a1), u256(&fs.a2));
    match ln.kind {
        1 => {
            let dead = fs.processed >= ln.kend;
            let (a1, a2) = if dead {
                let en = end.ok_or_else(|| error!(CurveError::PageMissing))?;
                (en.a1, en.a2)
            } else {
                (ga1, ga2)
            };
            let v1 = n(ln.e as u128).checked_mul(a1 - u256(&ln.s1)).ok_or(CurveError::MathOverflow)?;
            let d2 = a2 - u256(&ln.s2);
            let due = if v1 > d2 {
                (v1 - d2).checked_mul(n(ln.r)).ok_or(CurveError::MathOverflow)? / (n(S_LINE) * n(P_ACC))
            } else {
                U256::zero()
            };
            Ok((to_u64(due)?, a1, a2, dead))
        }
        2 => {
            let due = n(ln.lw).checked_mul(ga1 - u256(&ln.s1)).ok_or(CurveError::MathOverflow)? / n(P_ACC);
            Ok((to_u64(due)?, ga1, ga2, false))
        }
        _ => Ok((0, ga1, ga2, false)),
    }
}

/// What an account has to receive now (counted + not yet counted), changing nothing.
pub fn due(fs: &ForgeState, pages: &Pages, fa: &ForgeAccount) -> Result<u64> {
    let mut d = fa.claimable;
    for ln in fa.lines.iter() {
        d += line_due(fs, pages, ln)?.0;
    }
    Ok(d)
}

/// Counts what line `t` received since its last count into `claimable`.
pub fn settle(fs: &ForgeState, pages: &Pages, fa: &mut ForgeAccount, t: usize) -> Result<()> {
    let (d, a1, a2, dead) = line_due(fs, pages, &fa.lines[t])?;
    fa.claimable = fa.claimable.checked_add(d).ok_or(CurveError::MathOverflow)?;
    fa.total = fa.total.checked_add(d).ok_or(CurveError::MathOverflow)?;
    fa.lines[t].s1 = bytes(a1);
    fa.lines[t].s2 = bytes(a2);
    if dead {
        fa.lines[t] = Line::default();
    }
    Ok(())
}

/// Takes line `t` out of the totals (before it is rebuilt).
pub fn unline(fs: &mut ForgeState, pages: &Pages, fa: &mut ForgeAccount, t: usize) -> Result<()> {
    let ln = fa.lines[t];
    if ln.kind == 1 && fs.processed < ln.kend {
        let re = n(ln.r) * n(ln.e as u128);
        fs.r_sum = fs.r_sum.checked_sub(ln.r).ok_or(CurveError::MathOverflow)?;
        fs.e_sum = bytes(u256(&fs.e_sum).checked_sub(re).ok_or(CurveError::MathOverflow)?);
        let mut en = pages.get(ln.kend)?;
        en.r_end = en.r_end.checked_sub(ln.r).ok_or(CurveError::MathOverflow)?;
        en.e_end = en.e_end.checked_sub(re).ok_or(CurveError::MathOverflow)?;
        pages.put(ln.kend, &en)?;
    } else if ln.kind == 2 {
        fs.c_sum = fs.c_sum.checked_sub(ln.lw).ok_or(CurveError::MathOverflow)?;
    }
    fa.lines[t] = Line::default();
    Ok(())
}

/// The new line of lot `t`, from its state now (it was just touched: `last` = now).
pub fn rebuild(fs: &mut ForgeState, pages: &Pages, fa: &mut ForgeAccount, lot: &Lot, t: usize, now: i64) -> Result<()> {
    let mut ln = Line::default();
    if lot.locked > 0 {
        require!(lot.last == now, CurveError::MathOverflow);
        ln.lw = u128::from(lot.locked) * WEIGHT_BPS[t];
        ln.s1 = fs.a1;
        ln.s2 = fs.a2;
        if lot.auto_renew {
            ln.kind = 2;
            fs.c_sum = fs.c_sum.checked_add(ln.lw).ok_or(CurveError::MathOverflow)?;
        } else {
            let e_abs = lot.last + lot.left_us.div_ceil(US) as i64;
            ln.kind = 1;
            ln.e = e_abs - fs.t0;
            ln.kend = period_of_end(e_abs);
            let d = ln.e - (now - fs.t0);
            require!(d > 0, CurveError::MathOverflow);
            ln.r = ln.lw.checked_mul(S_LINE).ok_or(CurveError::MathOverflow)? / d as u128;
            let re = n(ln.r) * n(ln.e as u128);
            fs.r_sum = fs.r_sum.checked_add(ln.r).ok_or(CurveError::MathOverflow)?;
            fs.e_sum = bytes(u256(&fs.e_sum).checked_add(re).ok_or(CurveError::MathOverflow)?);
            let mut en = pages.get(ln.kend)?;
            en.r_end = en.r_end.checked_add(ln.r).ok_or(CurveError::MathOverflow)?;
            en.e_end = en.e_end.checked_add(re).ok_or(CurveError::MathOverflow)?;
            pages.put(ln.kend, &en)?;
        }
    }
    fa.lines[t] = ln;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS: &str = include_str!("../tests/vectori/forja.txt");

    fn big(s: &str) -> U256 {
        U256::from_dec_str(s).unwrap()
    }

    /// The day arithmetic and the accumulator and share formulas, against the model, bit for bit
    /// (including extreme values: one micro-INGOT locked, a billion INGOT, a century of days).
    #[test]
    fn every_forge_vector_from_the_reference_model_matches() {
        let mut checked = 0;
        for (i, line) in VECTORS.lines().enumerate() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.is_empty() {
                continue;
            }
            let at = format!("line {}: {line}", i + 1);
            match f[0] {
                "period" => {
                    let t: i64 = f[1].parse().unwrap();
                    assert_eq!(period_at(t), f[2].parse::<i64>().unwrap(), "{at}");
                    assert_eq!(period_of_end(t), f[3].parse::<i64>().unwrap(), "{at}");
                }
                "acc" => {
                    // acc F tau wsc inc1 inc2
                    let (fv, tau, wsc) = (big(f[1]), big(f[2]), big(f[3]));
                    let ps = fv * n(P_ACC) * n(S_LINE);
                    assert_eq!(ps / wsc, big(f[4]), "{at}");
                    assert_eq!((ps * tau + wsc - U256::one()) / wsc, big(f[5]), "{at}");
                }
                "rate" => {
                    // rate lw d r
                    let lw: u128 = f[1].parse().unwrap();
                    let d: u128 = f[2].parse().unwrap();
                    assert_eq!(lw * S_LINE / d, f[3].parse::<u128>().unwrap(), "{at}");
                }
                "due" => {
                    // due r e da1 da2 out
                    let (r, e) = (big(f[1]), big(f[2]));
                    let v1 = e * big(f[3]);
                    let d2 = big(f[4]);
                    let out = if v1 > d2 { (v1 - d2) * r / (n(S_LINE) * n(P_ACC)) } else { U256::zero() };
                    assert_eq!(out, big(f[5]), "{at}");
                }
                other => panic!("unknown vector {other} at {at}"),
            }
            checked += 1;
        }
        assert!(checked > 300, "only {checked} vectors");
    }
}
