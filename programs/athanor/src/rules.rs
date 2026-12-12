//! The fixed rules of a purchase and a sale on the curve, in integers.
//!
//! Purchase: the emission is split 88% to the buyer, 8% to the Forge, 2% to the referrer's code,
//! 1% to the house; the remaining 1% and any rounding dust are burned. Each share is rounded down.
//!
//! Sale: of the INGOT handed in, 1% is burned and 3% goes to the Forge (both rounded up, so the
//! part that walks the curve down, and with it the payout, is never larger than exact); the rest
//! walks the curve down. Of the gross USDC payout, 1% goes to the house (rounded down).
//!
//! Interface fee: whoever builds a purchase may charge 0–2% of the USDC (rounded down), paid by the
//! buyer to the interface before the curve.
//!
//! All of this is frozen with the program. Checked against `model/vectori_program.py`.

/// Shares of a purchase's emission, in percent. The burn takes what is left (1% plus dust).
pub const BUY_BUYER_PCT: u128 = 88;
pub const BUY_FORGE_PCT: u128 = 8;
pub const BUY_AFFILIATE_PCT: u128 = 2;
pub const BUY_HOUSE_PCT: u128 = 1;

/// Shares of a sale, in percent.
pub const SELL_BURN_PCT: u128 = 1;
pub const SELL_FORGE_PCT: u128 = 3;
pub const SELL_HOUSE_PCT: u128 = 1;

/// Highest interface fee, in basis points (2%).
pub const MAX_INTERFACE_FEE_BPS: u16 = 200;

/// A code without an ending (`set_plain_name`): 20 USDC, paid once, into the vault as a purchase on the
/// curve; all the INGOT it mints goes to the Forge (no code, no house, no burn on it).
pub const PLAIN_NAME_PRICE: u64 = 20_000_000;

/// Early exit from a lot: the user receives 80% (rounded down), 10% is burned (rounded up) and the
/// Forge takes the rest (at least 10%).
pub const EXIT_OUT_PCT: u128 = 80;
pub const EXIT_BURN_PCT: u128 = 10;

/// What an early exit of `amount` gives. The parts always sum exactly to `amount`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitSplit {
    pub out: u64,
    pub burn: u64,
    pub forge: u64,
}

pub fn split_exit(amount: u64) -> ExitSplit {
    let out = (u128::from(amount) * EXIT_OUT_PCT / 100) as u64;
    let burn = ceil_pct(amount, EXIT_BURN_PCT).min(amount - out);
    ExitSplit { out, burn, forge: amount - out - burn }
}

/// Where the INGOT minted by a purchase goes, in micro-INGOT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuySplit {
    pub buyer: u64,
    pub forge: u64,
    pub affiliate: u64,
    pub house: u64,
    pub burn: u64,
}

/// Where the INGOT handed in by a sale goes, in micro-INGOT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SellSplit {
    pub burn: u64,
    pub forge: u64,
    /// The part that walks the curve down and is paid out.
    pub down: u64,
}

/// Splits a purchase's emission. The parts always sum exactly to `emitted`.
pub fn split_buy(emitted: u64) -> BuySplit {
    let e = u128::from(emitted);
    // each share ≤ e, so the casts back to u64 cannot truncate
    let buyer = (e * BUY_BUYER_PCT / 100) as u64;
    let forge = (e * BUY_FORGE_PCT / 100) as u64;
    let affiliate = (e * BUY_AFFILIATE_PCT / 100) as u64;
    let house = (e * BUY_HOUSE_PCT / 100) as u64;
    let burn = emitted - buyer - forge - affiliate - house;
    BuySplit { buyer, forge, affiliate, house, burn }
}

fn ceil_pct(q: u64, pct: u128) -> u64 {
    let x = u128::from(q) * pct;
    (x / 100 + u128::from(x % 100 != 0)) as u64
}

/// Splits the INGOT handed in by a sale. The parts always sum exactly to `amount`.
pub fn split_sell(amount: u64) -> SellSplit {
    let burn = ceil_pct(amount, SELL_BURN_PCT).min(amount);
    let forge = ceil_pct(amount, SELL_FORGE_PCT).min(amount - burn);
    SellSplit { burn, forge, down: amount - burn - forge }
}

/// The house's 1% of a sale's gross USDC payout.
pub fn sell_house_fee(gross: u64) -> u64 {
    (u128::from(gross) * SELL_HOUSE_PCT / 100) as u64
}

/// The interface fee on a purchase of `usdc` at `bps` basis points (the caller checks `bps` ≤ 200).
pub fn interface_fee(usdc: u64, bps: u16) -> u64 {
    (u128::from(usdc) * u128::from(bps) / 10_000) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_always_sum_to_the_whole() {
        for x in [0u64, 1, 2, 3, 99, 100, 101, 12_345, u64::MAX / 200, u64::MAX] {
            let b = split_buy(x);
            assert_eq!(u128::from(b.buyer) + u128::from(b.forge) + u128::from(b.affiliate) + u128::from(b.house) + u128::from(b.burn), u128::from(x));
            let s = split_sell(x);
            assert_eq!(u128::from(s.burn) + u128::from(s.forge) + u128::from(s.down), u128::from(x));
        }
    }

    #[test]
    fn a_sale_never_walks_down_more_than_96_percent() {
        for q in [1u64, 33, 34, 99, 100, 101, 999, 1_000_000, 180_000_000] {
            let s = split_sell(q);
            assert!(u128::from(s.down) * 100 <= u128::from(q) * 96, "q = {q}");
        }
    }
}
