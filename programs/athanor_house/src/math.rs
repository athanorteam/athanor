//! The arithmetic of the Athanor tokens, exactly as in `model/athanor_house.py`.
//!
//! For each fee stream (INGOT, USDC):
//! - `acc`: what has been shared out per micro-ATHR, times `SCALE`;
//! - `booked`: everything shared out so far, times `SCALE`, exactly (the sum of `inc · deposited`);
//! - `claimed`: everything paid out.
//!
//! On every operation, `sync` shares out what arrived since: received = balance + claimed; pending =
//! received · SCALE − booked; with ATHR deposited, inc = ⌊pending / deposited⌋ goes into `acc` and
//! `inc · deposited` into `booked` (the remainder waits for the next time). A position then adds
//! `athr · (acc − acc_last)` to what it is owed (exact, in units · SCALE) and is paid ⌊owed / SCALE⌋;
//! the fraction stays in the position. Exact invariant: the sum of what positions are owed equals
//! `booked − claimed · SCALE`, and `booked ≤ received · SCALE`, so nobody takes more than came in.

/// 1,000 ATHR with 6 decimals.
pub const SUPPLY: u64 = 1_000_000_000;
pub const SCALE: u128 = 1_000_000_000_000;

/// Shares out what arrived since the last time. `None` only on an overflow, which the bounds rule out.
pub fn sync(acc: &mut u128, booked: &mut u128, claimed: u64, balance: u64, deposited: u64) -> Option<()> {
    let received = (balance as u128).checked_add(claimed as u128)?;
    let pending = received.checked_mul(SCALE)?.checked_sub(*booked)?;
    if deposited > 0 && pending > 0 {
        let inc = pending / deposited as u128;
        *acc = acc.checked_add(inc)?;
        *booked = booked.checked_add(inc.checked_mul(deposited as u128)?)?;
    }
    Some(())
}

/// Adds to a position what its ATHR earned since it was last settled.
pub fn settle(amount: u64, acc: u128, acc_last: &mut u128, owed: &mut u128) -> Option<()> {
    if amount > 0 {
        let d = acc.checked_sub(*acc_last)?;
        *owed = owed.checked_add((amount as u128).checked_mul(d)?)?;
    }
    *acc_last = acc;
    Some(())
}

/// What can be paid now (rounded down); the fraction stays owed.
pub fn take(owed: &mut u128) -> Option<u64> {
    let x = *owed / SCALE;
    *owed -= x * SCALE;
    u64::try_from(x).ok()
}

/// What the positions are owed in total cannot exceed what the fee account holds.
pub fn solvent(booked: u128, claimed: u64, balance: u64) -> bool {
    match booked.checked_sub((claimed as u128) * SCALE) {
        Some(owed) => owed / SCALE <= balance as u128,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    //! The model's vectors, replayed bit for bit (`model/vectori_house.py`).
    use super::*;
    use std::collections::HashMap;

    #[derive(Default, Clone, Copy)]
    struct Stream {
        balance: u64,
        acc: u128,
        booked: u128,
        claimed: u64,
    }

    #[derive(Default)]
    struct Position {
        athr: u64,
        last: [u128; 2],
        owed: [u128; 2],
    }

    #[derive(Default)]
    struct World {
        deposited: u64,
        s: [Stream; 2],
        pos: HashMap<String, Position>,
        wallet: HashMap<String, u64>,
    }

    impl World {
        fn sync(&mut self) {
            for s in self.s.iter_mut() {
                sync(&mut s.acc, &mut s.booked, s.claimed, s.balance, self.deposited).unwrap();
            }
        }
        fn settle(&mut self, who: &str) {
            let accs = [self.s[0].acc, self.s[1].acc];
            let p = self.pos.entry(who.to_string()).or_default();
            for k in 0..2 {
                settle(p.athr, accs[k], &mut p.last[k], &mut p.owed[k]).unwrap();
            }
        }
        fn pay(&mut self, who: &str) -> [u64; 2] {
            let p = self.pos.get_mut(who).unwrap();
            let mut out = [0; 2];
            for k in 0..2 {
                let x = take(&mut p.owed[k]).unwrap();
                self.s[k].balance -= x;
                self.s[k].claimed += x;
                out[k] = x;
            }
            out
        }
        fn state(&self) -> Vec<u128> {
            let mut v = vec![self.deposited as u128];
            for s in self.s.iter() {
                v.extend([s.balance as u128, s.acc, s.booked, s.claimed as u128]);
            }
            v
        }
        fn position(&self, who: &str) -> Vec<u128> {
            let p = &self.pos[who];
            vec![p.athr as u128, p.last[0], p.last[1], p.owed[0], p.owed[1]]
        }
        fn check(&self) {
            for k in 0..2 {
                let s = self.s[k];
                assert!(solvent(s.booked, s.claimed, s.balance));
                let owed: u128 = self.pos.values().map(|p| p.owed[k] + p.athr as u128 * (s.acc - p.last[k])).sum();
                assert_eq!(owed, s.booked - s.claimed as u128 * SCALE);
            }
        }
    }

    fn nums(s: &str) -> Vec<u128> {
        s.split_whitespace().map(|x| x.parse().unwrap()).collect()
    }

    #[test]
    fn vectors_from_the_model() {
        let text = include_str!("../tests/vectori/parti.txt");
        let mut w = World::default();
        let (mut ops, mut worlds) = (0, 0);
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            if line.starts_with('#') {
                w = World::default();
                w.wallet.insert("A".into(), SUPPLY);
                worlds += 1;
                continue;
            }
            let parts: Vec<&str> = line.split(" ; ").collect();
            let head: Vec<&str> = parts[0].split_whitespace().collect();
            match head[0] {
                "R" => {
                    let k = if head[1] == "ingot" { 0 } else { 1 };
                    w.s[k].balance += head[2].parse::<u64>().unwrap();
                }
                "T" => {
                    let n: u64 = head[3].parse().unwrap();
                    *w.wallet.get_mut(head[1]).unwrap() -= n;
                    *w.wallet.entry(head[2].into()).or_default() += n;
                }
                "D" => {
                    let n: u64 = head[2].parse().unwrap();
                    w.sync();
                    w.settle(head[1]);
                    *w.wallet.get_mut(head[1]).unwrap() -= n;
                    w.pos.get_mut(head[1]).unwrap().athr += n;
                    w.deposited += n;
                }
                "W" => {
                    let n: u64 = head[2].parse().unwrap();
                    w.sync();
                    w.settle(head[1]);
                    let paid = w.pay(head[1]);
                    assert_eq!(nums(parts[3]), vec![paid[0] as u128, paid[1] as u128], "{line}");
                    w.pos.get_mut(head[1]).unwrap().athr -= n;
                    w.deposited -= n;
                    *w.wallet.entry(head[1].into()).or_default() += n;
                }
                "C" => {
                    w.sync();
                    w.settle(head[1]);
                    let paid = w.pay(head[1]);
                    assert_eq!(nums(parts[3]), vec![paid[0] as u128, paid[1] as u128], "{line}");
                }
                other => panic!("unknown op {other}"),
            }
            if head[0] != "T" {
                assert_eq!(w.state(), nums(parts[1]), "state after: {line}");
            }
            if matches!(head[0], "D" | "W" | "C") {
                assert_eq!(w.position(head[1]), nums(parts[2]), "position after: {line}");
            }
            w.check();
            ops += 1;
        }
        assert!(worlds >= 8 && ops > 3000, "{worlds} worlds, {ops} ops");
    }

    #[test]
    fn the_extremes_do_not_overflow() {
        let (mut acc, mut booked) = (0u128, 0u128);
        sync(&mut acc, &mut booked, 0, 100_000_000_000_000_000, 1).unwrap();
        let (mut last, mut owed) = (0u128, 0u128);
        settle(1, acc, &mut last, &mut owed).unwrap();
        assert_eq!(take(&mut owed), Some(100_000_000_000_000_000));
        let (mut acc2, mut booked2) = (0u128, 0u128);
        sync(&mut acc2, &mut booked2, 0, 1, SUPPLY).unwrap();
        assert_eq!((acc2, booked2), (1_000, 1_000 * SUPPLY as u128));
    }
}
