//! The bonding curve in integers: an exact port of `model/intcurve.py`.
//!
//! No floating point. Amounts are `u64` in micro-units (6 decimals) for both USDC and INGOT.
//! Internal arithmetic is fixed point with `SCALE = 10^18` in `u128`, and every product is checked:
//! an overflow is an error, never a silent wrap.
//!
//! The price is `P(R) = 1` up to the flat threshold `T = 10,000 USDC`. From there the curve follows one formula
//! (decided 2026-11-13): the slope is `k = 1 − c`, where the covered part `c` starts at `1 − log10(3)` and gives up
//! 25% of itself for every ×10 of the vault, so the slope keeps rising toward 1 without reaching it. The curve
//! applies it in 31 steps, one per doubling of the vault (`curve_table.rs`): on step `i`, from `b_i = T · 2^i`,
//! `P = p_i · (R / b_i)^k_i`, `S = s_i + b_i · ((R / b_i)^(1 − k_i) − 1) / (p_i · (1 − k_i))`, and the inverse in
//! closed form. At the ends of every step the price is the formula's; in between it is within 0.4% (0.38%).
//! Powers are computed as `exp(e · ln x)`:
//!   - `ln x`: `x = 2^k · m` with `m` in `[1, 2)`; `ln m` by the atanh series in `y = (m − 1)/(m + 1) ≤ 1/3`;
//!   - `exp r`: `r = k · ln 2 + rest` with `rest` in `[0, ln 2)`; Taylor series; then shifted left by `k`.
//!
//! Rounding always favours the vault. The power has a relative error near 1e-17 in an unknown
//! direction, so every curve result is pushed by a margin of 1e-14 towards the vault, then rounded:
//!   - `supply_down` (emission end point) rounds down; `supply_up` (emission start point) rounds up;
//!   - `reserve_up` (what the curve keeps after a sale) rounds up, plus one micro;
//!   - `reserve_down` (what the curve owes; invariants and the floor) rounds down.
//!
//! The vault reserve `R` is the only primary state. The curve position is always derived from it:
//!   - purchase of `d`: emission = `supply_down(R + d) − supply_up(R)`, then `R' = R + d`;
//!   - sale walking `q` down: `R' = reserve_up(supply_down(R) − q)`, payout = `R − R'`.
//!
//! Every function here is checked bit for bit against vectors produced by the reference model
//! (`model/vectori_program.py` → `tests/vectori/curba.txt`).

use crate::curve_table::STEPS;
use crate::forge::U256;

/// Fixed-point scale: 10^18.
pub const SCALE: u128 = 1_000_000_000_000_000_000;
/// USDC and INGOT both have 6 decimals.
pub const MICRO: u64 = 1_000_000;
/// The safety margin is applied as `value / 10^14` (1e-14 relative), by division to stay inside u128.
pub const MARGIN_DIV: u128 = 100_000_000_000_000;
/// ln 2, fixed point.
pub const LN2: u128 = 693_147_180_559_945_309;
/// log10(3), fixed point: the slope of the old curve (×3 for every ×10), kept for the power tests.
pub const E_FX: u128 = 477_121_254_719_662_437;
/// Flat threshold T, in micro-USDC: the price is 1 USDC per INGOT until the reserve reaches it.
pub const THRESHOLD: u64 = 10_000 * MICRO;

/// Errors of the integer math. The program maps any of them to a single error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathError {
    /// An intermediate value does not fit in 128 bits, or a result does not fit in 64 bits.
    Overflow,
    /// The argument is outside the function's domain (for example ln of a value below 1).
    Domain,
}

pub type MathResult<T> = core::result::Result<T, MathError>;

#[inline]
fn mul(a: u128, b: u128) -> MathResult<u128> {
    a.checked_mul(b).ok_or(MathError::Overflow)
}

#[inline]
fn add(a: u128, b: u128) -> MathResult<u128> {
    a.checked_add(b).ok_or(MathError::Overflow)
}

#[inline]
fn sub(a: u128, b: u128) -> MathResult<u128> {
    a.checked_sub(b).ok_or(MathError::Overflow)
}

#[inline]
fn ceil_div(a: u128, b: u128) -> u128 {
    // b > 0 everywhere this is called
    a / b + u128::from(a % b != 0)
}

#[inline]
fn to_u64(x: u128) -> MathResult<u64> {
    u64::try_from(x).map_err(|_| MathError::Overflow)
}

/// ⌊a · b / d⌋ through 256 bits; the result must fit in 128.
fn mul_div(a: u128, b: u128, d: u128) -> MathResult<u128> {
    if d == 0 {
        return Err(MathError::Domain);
    }
    let r = U256::from(a) * U256::from(b) / U256::from(d);
    if r > U256::from(u128::MAX) {
        return Err(MathError::Overflow);
    }
    Ok(r.as_u128())
}

/// ⌈a · b / d⌉ through 256 bits; the result must fit in 128.
fn mul_div_up(a: u128, b: u128, d: u128) -> MathResult<u128> {
    if d == 0 {
        return Err(MathError::Domain);
    }
    let ab = U256::from(a) * U256::from(b);
    let dd = U256::from(d);
    let mut r = ab / dd;
    if ab % dd != U256::zero() {
        r = r + U256::one();
    }
    if r > U256::from(u128::MAX) {
        return Err(MathError::Overflow);
    }
    Ok(r.as_u128())
}

/// a · b / SCALE, rounded down.
pub fn fx_mul(a: u128, b: u128) -> MathResult<u128> {
    Ok(mul(a, b)? / SCALE)
}

/// a · SCALE / b, rounded down.
pub fn fx_div(a: u128, b: u128) -> MathResult<u128> {
    if b == 0 {
        return Err(MathError::Domain);
    }
    Ok(mul(a, SCALE)? / b)
}

/// ln(x) for x ≥ 1, fixed point, rounded down.
pub fn ln_fx(x: u128) -> MathResult<u128> {
    if x < SCALE {
        return Err(MathError::Domain);
    }
    let mut k: u128 = 0;
    let mut m = x;
    while m >= 2 * SCALE {
        m /= 2;
        k += 1;
    }
    // m in [1, 2): ln m = 2 · (y + y^3/3 + y^5/5 + …), y = (m − 1)/(m + 1) ≤ 1/3
    let y = fx_div(m - SCALE, m + SCALE)?;
    let y2 = fx_mul(y, y)?;
    let mut term = y;
    let mut total: u128 = 0;
    let mut n: u128 = 1;
    while term > 0 {
        total = add(total, term / n)?;
        term = fx_mul(term, y2)?;
        n += 2;
    }
    add(mul(k, LN2)?, mul(2, total)?)
}

/// exp(x) for x ≥ 0, fixed point, rounded down.
pub fn exp_fx(x: u128) -> MathResult<u128> {
    let k = x / LN2;
    let r = x - k * LN2;
    // Taylor series for r in [0, ln 2)
    let mut total = SCALE;
    let mut term = SCALE;
    let mut n: u128 = 1;
    while term > 0 {
        term = fx_mul(term, r)? / n;
        total = add(total, term)?;
        n += 1;
    }
    // total · 2^k must fit in 128 bits
    if k > u128::from(total.leading_zeros()) {
        return Err(MathError::Overflow);
    }
    Ok(total << k)
}

/// x^e for x ≥ 1 and e > 0, fixed point.
pub fn pow_fx(x: u128, e_fx: u128) -> MathResult<u128> {
    if x == SCALE {
        return Ok(SCALE);
    }
    exp_fx(fx_mul(ln_fx(x)?, e_fx)?)
}

/// The step the reserve is on: the last `i` with `b_i ≤ R`.
fn step_of_reserve(reserve: u64) -> usize {
    let mut i = 0;
    while i + 1 < STEPS.len() && reserve >= STEPS[i + 1].b {
        i += 1;
    }
    i
}

/// The step a curve position is on, by `sd` (`up = false`) or by `sd + 1` (`up = true`).
fn step_of_supply(supply: u64, up: bool) -> usize {
    let add = u64::from(up);
    let mut i = 0;
    while i + 1 < STEPS.len() && supply >= STEPS[i + 1].sd.saturating_add(add) {
        i += 1;
    }
    i
}

/// The price in USDC per INGOT at reserve `reserve`, fixed point, rounded down.
pub fn price_fx(reserve: u64) -> MathResult<u128> {
    if reserve <= THRESHOLD {
        return Ok(SCALE);
    }
    let st = STEPS[step_of_reserve(reserve)];
    let x = mul_div(u128::from(reserve), SCALE, u128::from(st.b))?;
    mul_div(st.p, pow_fx(x, st.k)?, SCALE)
}

/// The position on the reserve's step, rounded down (`up = false`) or up, with the margin.
fn supply_on_step(reserve: u64, up: bool) -> MathResult<u64> {
    let st = STEPS[step_of_reserve(reserve)];
    let b = u128::from(st.b);
    let x = mul_div(u128::from(reserve), SCALE, b)?;
    let mut p = sub(pow_fx(x, st.ome)?, SCALE)?;
    if up {
        p = add(p, p / MARGIN_DIV)?;
        to_u64(add(add(u128::from(st.sd), 1)?, mul_div_up(b, p, st.po)?)?)
    } else {
        p -= p / MARGIN_DIV;
        to_u64(add(u128::from(st.sd), mul_div(b, p, st.po)?)?)
    }
}

/// The curve position S(R) in micro-INGOT, rounded DOWN (with the margin).
pub fn supply_down(reserve: u64) -> MathResult<u64> {
    if reserve <= THRESHOLD {
        return Ok(reserve); // P0 = 1: one micro-USDC buys one micro-INGOT
    }
    supply_on_step(reserve, false)
}

/// The curve position S(R) in micro-INGOT, rounded UP (with the margin): the start of a purchase.
pub fn supply_up(reserve: u64) -> MathResult<u64> {
    if reserve <= THRESHOLD {
        return Ok(reserve);
    }
    supply_on_step(reserve, true)
}

/// R(S) in micro-USDC, rounded UP: what the curve keeps after a sale (never underestimated).
pub fn reserve_up(supply: u64) -> MathResult<u64> {
    if supply <= THRESHOLD {
        return Ok(supply);
    }
    let st = STEPS[step_of_supply(supply, false)];
    let b = u128::from(st.b);
    let u = mul_div_up(u128::from(supply - st.sd), st.p, b)?; // (S − s_i) · p_i / b_i
    let base = add(SCALE, mul_div_up(u, st.ome, SCALE)?)?;
    let mut r = mul(b, pow_fx(base, add(st.inv, 1)?)?)?; // the exponent rounded up
    r = add(r, r / MARGIN_DIV)?;
    to_u64(add(ceil_div(r, SCALE), 1)?)
}

/// R(S) in micro-USDC, rounded DOWN: what the curve owes (invariants, floor).
pub fn reserve_down(supply: u64) -> MathResult<u64> {
    if supply <= THRESHOLD {
        return Ok(supply);
    }
    let st = STEPS[step_of_supply(supply, true)];
    if supply < st.sd.saturating_add(1) {
        return Ok(supply.min(THRESHOLD));
    }
    let b = u128::from(st.b);
    let u = mul_div(u128::from(supply - st.sd - 1), st.p, b)?;
    let base = add(SCALE, mul_div(u, st.ome, SCALE)?)?;
    let mut r = mul(b, pow_fx(base, sub(st.inv, 1)?)?)?; // the exponent rounded down
    r -= r / MARGIN_DIV;
    to_u64(r / SCALE)
}

/// Emission of a purchase of `usdc_in` at reserve `reserve`: supply_down(R + d) − supply_up(R), at least 0.
pub fn tokens_for(reserve: u64, usdc_in: u64) -> MathResult<u64> {
    tokens_for_issued(reserve, usdc_in, 0)
}

/// The same, starting from the larger of supply_up(R) and `issued` (every INGOT ever issued, alive or
/// burned). At very large reserves the position derived from R can sit one micro-INGOT below what was
/// really issued; starting from the larger keeps every purchase covered and favours the reserve.
pub fn tokens_for_issued(reserve: u64, usdc_in: u64, issued: u64) -> MathResult<u64> {
    let end = supply_down(reserve.checked_add(usdc_in).ok_or(MathError::Overflow)?)?;
    let start = supply_up(reserve)?.max(issued);
    Ok(end.saturating_sub(start))
}

/// Gross payout when the curve walks `tokens_down` down from reserve `reserve`:
/// R − reserve_up(supply_down(R) − q), clipped to [0, R]. Dust sales pay zero, and a sale that
/// walks nothing down pays zero (it would otherwise release the rounding dust between R and
/// reserve_up(supply_down(R)), at most the value of one micro-INGOT).
pub fn usdc_for(reserve: u64, tokens_down: u64) -> MathResult<u64> {
    usdc_for_issued(reserve, tokens_down, 0)
}

/// The same, walking down from the larger of supply_down(R) and `issued` (see `tokens_for_issued`):
/// the payout is never more than the walk from the INGOT really issued, so the reserve stays above
/// what the curve owes for every INGOT ever issued, at any scale.
pub fn usdc_for_issued(reserve: u64, tokens_down: u64, issued: u64) -> MathResult<u64> {
    if tokens_down == 0 {
        return Ok(0);
    }
    let pos = supply_down(reserve)?.max(issued).saturating_sub(tokens_down);
    let kept = reserve_up(pos)?;
    Ok(reserve.saturating_sub(kept).min(reserve))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules;

    const VECTORS: &str = include_str!("../tests/vectori/curba.txt");

    fn n(s: &str) -> u128 {
        s.parse().unwrap_or_else(|_| panic!("not an integer: {s}"))
    }

    /// Every line of `curba.txt` (produced by the reference model) must be reproduced exactly.
    #[test]
    fn every_vector_from_the_reference_model_matches_bit_for_bit() {
        let mut checked = 0usize;
        for (i, line) in VECTORS.lines().enumerate() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.is_empty() {
                continue;
            }
            let at = |what: &str| format!("line {}: {what} ({line})", i + 1);
            match f[0] {
                "ln" => assert_eq!(ln_fx(n(f[1])).unwrap(), n(f[2]), "{}", at("ln")),
                "exp" => assert_eq!(exp_fx(n(f[1])).unwrap(), n(f[2]), "{}", at("exp")),
                "exp_overflow" => assert_eq!(exp_fx(n(f[1])), Err(MathError::Overflow), "{}", at("exp overflow")),
                "pow" => assert_eq!(pow_fx(n(f[1]), n(f[2])).unwrap(), n(f[3]), "{}", at("pow")),
                "price" => assert_eq!(price_fx(n(f[1]) as u64).unwrap(), n(f[2]), "{}", at("price")),
                "supply_down" => assert_eq!(u128::from(supply_down(n(f[1]) as u64).unwrap()), n(f[2]), "{}", at("supply_down")),
                "supply_up" => assert_eq!(u128::from(supply_up(n(f[1]) as u64).unwrap()), n(f[2]), "{}", at("supply_up")),
                "reserve_up" => assert_eq!(u128::from(reserve_up(n(f[1]) as u64).unwrap()), n(f[2]), "{}", at("reserve_up")),
                "reserve_down" => assert_eq!(u128::from(reserve_down(n(f[1]) as u64).unwrap()), n(f[2]), "{}", at("reserve_down")),
                "tokens_for" => assert_eq!(
                    u128::from(tokens_for(n(f[1]) as u64, n(f[2]) as u64).unwrap()),
                    n(f[3]),
                    "{}",
                    at("tokens_for")
                ),
                "usdc_for" => assert_eq!(
                    u128::from(usdc_for(n(f[1]) as u64, n(f[2]) as u64).unwrap()),
                    n(f[3]),
                    "{}",
                    at("usdc_for")
                ),
                "tokens_for_issued" => assert_eq!(
                    u128::from(tokens_for_issued(n(f[1]) as u64, n(f[2]) as u64, n(f[3]) as u64).unwrap()),
                    n(f[4]),
                    "{}",
                    at("tokens_for_issued")
                ),
                "usdc_for_issued" => assert_eq!(
                    u128::from(usdc_for_issued(n(f[1]) as u64, n(f[2]) as u64, n(f[3]) as u64).unwrap()),
                    n(f[4]),
                    "{}",
                    at("usdc_for_issued")
                ),
                "split_buy" => {
                    let s = rules::split_buy(n(f[1]) as u64);
                    let got = [s.buyer, s.forge, s.affiliate, s.house, s.burn].map(u128::from);
                    let want = [n(f[2]), n(f[3]), n(f[4]), n(f[5]), n(f[6])];
                    assert_eq!(got, want, "{}", at("split_buy"));
                }
                "split_sell" => {
                    let s = rules::split_sell(n(f[1]) as u64);
                    let got = [s.burn, s.forge, s.down].map(u128::from);
                    assert_eq!(got, [n(f[2]), n(f[3]), n(f[4])], "{}", at("split_sell"));
                }
                "sell_house" => assert_eq!(u128::from(rules::sell_house_fee(n(f[1]) as u64)), n(f[2]), "{}", at("sell_house")),
                "interface_fee" => assert_eq!(
                    u128::from(rules::interface_fee(n(f[1]) as u64, n(f[2]) as u16)),
                    n(f[3]),
                    "{}",
                    at("interface_fee")
                ),
                other => panic!("unknown vector kind {other} at line {}", i + 1),
            }
            checked += 1;
        }
        assert!(checked > 5_500, "only {checked} vectors were read");
    }

    #[test]
    fn the_flat_region_is_one_to_one() {
        assert_eq!(supply_down(0).unwrap(), 0);
        assert_eq!(supply_down(THRESHOLD).unwrap(), THRESHOLD);
        assert_eq!(reserve_up(THRESHOLD).unwrap(), THRESHOLD);
        assert_eq!(price_fx(THRESHOLD).unwrap(), SCALE);
    }

    #[test]
    fn a_reserve_of_one_trillion_usdc_does_not_overflow() {
        let r = 1_000_000_000_000 * MICRO;
        let s = supply_down(r).unwrap();
        assert!(supply_up(r).unwrap() >= s);
        assert!(reserve_down(s).unwrap() <= r);
        assert!(price_fx(r).unwrap() > 2_000_000 * SCALE); // ~2.32 million USDC per INGOT on the 25% formula
    }

    #[test]
    fn the_whole_u64_range_works() {
        let r = u64::MAX;
        let s = supply_down(r).unwrap();
        assert!(supply_up(r).unwrap() >= s);
        assert!(reserve_down(s).unwrap() <= r);
        assert!(price_fx(r).is_ok());
        assert!(usdc_for(r, s / 2).unwrap() <= r);
    }

    #[test]
    fn the_steps_join_without_jumps() {
        for st in STEPS.iter().skip(1) {
            assert!(price_fx(st.b).unwrap() >= price_fx(st.b - 1).unwrap());
            let (a, b) = (supply_down(st.b - 1).unwrap(), supply_down(st.b).unwrap());
            assert!(b >= a && b - a <= 2, "position jumps at {}: {a} → {b}", st.b);
        }
    }
}
