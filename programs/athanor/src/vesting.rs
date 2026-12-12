//! Lots, the referral commission with its cap, and the 72-hour pending buckets, in integers.
//! An exact port of `model/intprotocol.py` (checked by `tests/vectori/conturi.txt` and
//! `tests/vectori/scenariu4.txt`).
//!
//! Every account has three lots, one per term (3 / 6 / 12 months = 90 / 180 / 365 days). Unlocking
//! is linear and computed on demand from the time elapsed ("touch"). Time is in seconds
//! (`Clock::unix_timestamp`); a lot's remaining term is kept in microseconds so that rounding a
//! weighted average never delays a large lot by a measurable amount.
//!
//! Rounding favours whoever stays locked: unlocking rounds down, the weighted remaining term rounds
//! up, an early exit pays out 80% rounded down.
use anchor_lang::prelude::*;

use crate::rules::{self, ExitSplit};

pub const DAY: i64 = 86_400;
/// Microseconds per second (a lot's remaining term).
pub const US: u64 = 1_000_000;
pub const TERMS: [u8; 3] = [3, 6, 12];
pub const TERM_SECS: [u64; 3] = [90 * 86_400, 180 * 86_400, 365 * 86_400];
/// Commission cap per INGOT locked from one's own funds: 1× / 2× / 4×.
pub const CAP_MULT: [u128; 3] = [1, 2, 4];
/// Weight in the Forge (stage 5): 25% / 50% / 100%.
pub const WEIGHT_BPS: [u128; 3] = [2_500, 5_000, 10_000];
/// A pending bucket expires 72 hours after the end of its day.
pub const GRACE_SECS: i64 = 3 * DAY;
/// Today plus the three days before: never more buckets alive at once.
pub const MAX_BUCKETS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VestError {
    TimeBackwards,
    Overflow,
    NotLocked,
    TooManyBuckets,
}

pub type VestResult<T> = core::result::Result<T, VestError>;

pub fn term_index(term: u8) -> Option<usize> {
    TERMS.iter().position(|t| *t == term)
}

pub fn term_us(i: usize) -> u64 {
    TERM_SECS[i] * US
}

fn ceil_div(a: u128, b: u128) -> u128 {
    a / b + u128::from(a % b != 0)
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, Debug, PartialEq, Eq, InitSpace)]
pub struct Lot {
    /// INGOT still locked, in micro-INGOT.
    pub locked: u64,
    /// Remaining term, in microseconds.
    pub left_us: u64,
    /// The last time the lot was touched (unix seconds).
    pub last: i64,
    /// Auto-renew: the lot stays at its full term and nothing unlocks.
    pub auto_renew: bool,
}

impl Lot {
    /// Applies the time elapsed since the last touch. Returns how much unlocked.
    pub fn touch(&mut self, i: usize, now: i64) -> VestResult<u64> {
        if now < self.last {
            return Err(VestError::TimeBackwards);
        }
        let dt = ((now - self.last) as u64).checked_mul(US).ok_or(VestError::Overflow)?;
        self.last = now;
        if self.locked == 0 {
            self.left_us = 0;
            return Ok(0);
        }
        if dt == 0 {
            return Ok(0);
        }
        if self.auto_renew {
            self.left_us = term_us(i);
            return Ok(0);
        }
        let before = self.locked;
        if dt >= self.left_us {
            self.locked = 0;
            self.left_us = 0;
            return Ok(before);
        }
        let u = (u128::from(self.locked) * u128::from(dt) / u128::from(self.left_us)) as u64;
        self.locked -= u;
        self.left_us -= dt;
        Ok(u)
    }

    /// Adds to the lot; the remaining term becomes the amount-weighted average (rounded up).
    /// Returns what unlocked meanwhile.
    pub fn add(&mut self, i: usize, now: i64, amount: u64) -> VestResult<u64> {
        let u = self.touch(i, now)?;
        if amount == 0 {
            return Ok(u);
        }
        let full = term_us(i);
        let total = self.locked.checked_add(amount).ok_or(VestError::Overflow)?;
        if self.auto_renew {
            self.left_us = full;
        } else {
            let num = u128::from(self.locked) * u128::from(self.left_us) + u128::from(amount) * u128::from(full);
            self.left_us = ceil_div(num, u128::from(total)) as u64;
        }
        self.locked = total;
        Ok(u)
    }

    /// Takes `amount` out early, at most what is still locked: asking for more takes all of it (a
    /// "100%" read before the transaction, while the lot kept unlocking, still empties the lot). The cost
    /// applies only to what comes out; what unlocked meanwhile stays unlocked, at no cost; the rest of
    /// the lot keeps its term.
    pub fn exit(&mut self, i: usize, now: i64, amount: u64) -> VestResult<(u64, ExitSplit)> {
        let u = self.touch(i, now)?;
        if amount == 0 || self.locked == 0 {
            return Err(VestError::NotLocked);
        }
        let amount = amount.min(self.locked);
        self.locked -= amount;
        if self.locked == 0 {
            self.left_us = 0;
        }
        Ok((u, rules::split_exit(amount)))
    }

    /// On: the lot jumps to its full term and stops unlocking. Off: linear unlocking starts from the full term.
    pub fn set_auto_renew(&mut self, i: usize, now: i64, on: bool) -> VestResult<u64> {
        let u = self.touch(i, now)?;
        if on != self.auto_renew {
            self.auto_renew = on;
            if self.locked > 0 {
                self.left_us = term_us(i);
            }
        }
        Ok(u)
    }
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, Debug, PartialEq, Eq, InitSpace)]
pub struct Bucket {
    /// The UTC day (unix seconds / 86,400) the commission arrived.
    pub day: u64,
    pub amount: u64,
}

/// Everything an account holds in the program, apart from its identity.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, Debug, PartialEq, Eq, InitSpace)]
pub struct Holdings {
    pub lots: [Lot; 3],
    /// Unlocked and not yet claimed.
    pub unlocked: u64,
    /// Commission paid that used cap; never decreases.
    pub paid_vs_cap: u64,
    /// Commission within the cap, to claim.
    pub claimable: u64,
    pub buckets: [Bucket; MAX_BUCKETS],
    pub bucket_count: u8,
    pub commission_total: u64,
    pub expired_total: u64,
}

impl Holdings {
    pub fn new(now: i64) -> Self {
        let mut h = Self::default();
        for l in h.lots.iter_mut() {
            l.last = now;
        }
        h
    }

    pub fn pending(&self) -> u64 {
        self.buckets[..usize::from(self.bucket_count)].iter().map(|b| b.amount).sum()
    }

    /// Everything held for this account in the program's custody.
    pub fn custody(&self) -> u64 {
        self.lots.iter().map(|l| l.locked).sum::<u64>() + self.unlocked + self.pending() + self.claimable
    }

    /// Σ locked × 1 / 2 / 4.
    pub fn cap(&self) -> u128 {
        self.lots.iter().zip(CAP_MULT).map(|(l, m)| u128::from(l.locked) * m).sum()
    }

    pub fn cap_available(&self) -> u64 {
        self.cap().saturating_sub(u128::from(self.paid_vs_cap)).min(u128::from(u64::MAX)) as u64
    }

    /// Weighted locked INGOT for the Forge (stage 5).
    pub fn weight(&self) -> u128 {
        self.lots.iter().zip(WEIGHT_BPS).map(|(l, w)| u128::from(l.locked) * w / 10_000).sum()
    }

    /// Time on every lot (what unlocks goes to `unlocked`) and expired buckets out. Returns the
    /// expired amount, which the caller moves from custody to the Forge.
    pub fn touch(&mut self, now: i64) -> VestResult<u64> {
        for (i, lot) in self.lots.iter_mut().enumerate() {
            let u = lot.touch(i, now)?;
            self.unlocked = self.unlocked.checked_add(u).ok_or(VestError::Overflow)?;
        }
        let mut kept = 0usize;
        let mut expired = 0u64;
        for k in 0..usize::from(self.bucket_count) {
            let b = self.buckets[k];
            let ends = (b.day as i64 + 1) * DAY + GRACE_SECS;
            if ends <= now {
                expired += b.amount;
            } else {
                self.buckets[kept] = b;
                kept += 1;
            }
        }
        for k in kept..MAX_BUCKETS {
            self.buckets[k] = Bucket::default();
        }
        self.bucket_count = kept as u8;
        self.expired_total += expired;
        Ok(expired)
    }

    /// The code's commission on a purchase by someone this account brought: within the cap it
    /// becomes claimable, above it goes to today's bucket. Returns (paid, over).
    pub fn add_commission(&mut self, amount: u64, now: i64) -> VestResult<(u64, u64)> {
        let paid = amount.min(self.cap_available());
        let over = amount - paid;
        self.claimable += paid;
        self.paid_vs_cap += paid;
        self.commission_total += amount;
        if over > 0 {
            let day = (now / DAY) as u64;
            let n = usize::from(self.bucket_count);
            if n > 0 && self.buckets[n - 1].day == day {
                self.buckets[n - 1].amount += over;
            } else {
                if n >= MAX_BUCKETS {
                    return Err(VestError::TooManyBuckets);
                }
                self.buckets[n] = Bucket { day, amount: over };
                self.bucket_count += 1;
            }
        }
        Ok((paid, over))
    }

    /// After a lock: releases buckets, the oldest first, as far as the cap allows. What is released
    /// becomes claimable, like commission within the cap (it comes liquid). Returns the amount.
    pub fn release(&mut self) -> u64 {
        let mut released = 0u64;
        while self.bucket_count > 0 {
            let avail = self.cap_available();
            if avail == 0 {
                break;
            }
            let take = self.buckets[0].amount.min(avail);
            self.buckets[0].amount -= take;
            self.paid_vs_cap += take;
            self.claimable += take;
            released += take;
            if self.buckets[0].amount == 0 {
                let n = usize::from(self.bucket_count);
                for k in 1..n {
                    self.buckets[k - 1] = self.buckets[k];
                }
                self.buckets[n - 1] = Bucket::default();
                self.bucket_count -= 1;
            }
        }
        released
    }

    /// A lock (from the wallet, from unlocked INGOT, from the Forge, or at purchase): raises the cap
    /// and releases buckets. Returns the amount released.
    pub fn lock_own(&mut self, i: usize, now: i64, amount: u64) -> VestResult<u64> {
        let u = self.lots[i].add(i, now, amount)?;
        self.unlocked += u;
        Ok(self.release())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes;

    const VECTORS: &str = include_str!("../tests/vectori/conturi.txt");

    fn hex32(s: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
        }
        out
    }

    fn lot_from(f: &[&str]) -> Lot {
        Lot {
            locked: f[0].parse().unwrap(),
            left_us: f[1].parse().unwrap(),
            last: f[2].parse().unwrap(),
            auto_renew: f[3] == "1",
        }
    }

    /// Every line of `conturi.txt` (codes, names, exits, operations on a lot) must be reproduced exactly.
    #[test]
    fn every_account_vector_from_the_reference_model_matches() {
        let mut checked = 0usize;
        for (n, line) in VECTORS.lines().enumerate() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.is_empty() {
                continue;
            }
            let at = format!("line {}: {line}", n + 1);
            match f[0] {
                "auto_code" => assert_eq!(codes::auto_code(&hex32(f[1]), f[2].parse().unwrap()), f[3], "{at}"),
                "name_code" => assert_eq!(codes::name_code(f[2], &hex32(f[1]), f[3].parse().unwrap()), f[4], "{at}"),
                "valid_name" => assert_eq!(codes::valid_name(f[1]), f[2] == "1", "{at}"),
                "valid_code" => assert_eq!(codes::valid_code(f[1]), f[2] == "1", "{at}"),
                "split_exit" => {
                    let x = crate::rules::split_exit(f[1].parse().unwrap());
                    assert_eq!([x.out, x.burn, x.forge], [f[2].parse::<u64>().unwrap(), f[3].parse().unwrap(), f[4].parse().unwrap()], "{at}");
                }
                "lot" => {
                    // lot TERM pre(4) | op now a b | post(4) unlocked [out burn forge]
                    let i = term_index(f[1].parse().unwrap()).unwrap();
                    let mut l = lot_from(&f[2..6]);
                    assert_eq!(f[6], "|");
                    let (op, now, a) = (f[7], f[8].parse::<i64>().unwrap(), f[9].parse::<u64>().unwrap());
                    assert_eq!(f[11], "|");
                    let want = lot_from(&f[12..16]);
                    let want_u: u64 = f[16].parse().unwrap();
                    let got_u = match op {
                        "add" => l.add(i, now, a).unwrap(),
                        "touch" => l.touch(i, now).unwrap(),
                        "renew" => l.set_auto_renew(i, now, a == 1).unwrap(),
                        "exit" => {
                            let (u, x) = l.exit(i, now, a).unwrap();
                            let w: Vec<u64> = f[17..20].iter().map(|v| v.parse().unwrap()).collect();
                            assert_eq!(vec![x.out, x.burn, x.forge], w, "{at}");
                            u
                        }
                        other => panic!("unknown lot op {other}"),
                    };
                    assert_eq!(l, want, "{at}");
                    assert_eq!(got_u, want_u, "{at}");
                }
                other => panic!("unknown vector kind {other} at line {}", n + 1),
            }
            checked += 1;
        }
        assert!(checked > 800, "only {checked} vectors were read");
    }

    #[test]
    fn a_hundred_with_three_months_left_plus_a_thousand_gives_eleven_point_two_months() {
        let i = 2; // the 12-month lot
        let mut l = Lot { last: 0, ..Lot::default() };
        l.add(i, 0, 400_000_000).unwrap();
        let nine_months = (TERM_SECS[i] * 9 / 12) as i64;
        l.touch(i, nine_months).unwrap();
        assert_eq!(l.locked, 100_000_000);
        l.add(i, nine_months, 1_000_000_000).unwrap();
        let months_x10 = u128::from(l.left_us) * 120 / u128::from(term_us(i));
        assert_eq!(months_x10, 111, "11.1x months, shown as 11.2 when rounded to one decimal");
        let exact = l.left_us as f64 / term_us(i) as f64 * 12.0;
        assert!((exact - 11.18).abs() < 0.01, "{exact}");
    }
}
