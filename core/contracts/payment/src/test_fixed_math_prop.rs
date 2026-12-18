//! Property tests for the U256-backed mul_div helpers (issues #250, #566).
//!
//! Beyond basic mul/div pairs these cover the financial conservation
//! invariants the contracts rely on: multi-recipient BPS split conservation
//! (shares + dust sink == total), floor/ceil monotonicity, pro-rata
//! installment-refund amortization conservation, time-weighted vesting
//! monotonicity, and a no-panic guarantee over `i128` boundary tuples.
use crate::fixed_math::{mul_div_ceil, mul_div_floor};
use proptest::prelude::*;
use soroban_sdk::Env;
use std::vec::Vec;

const NEAR_MAX: i128 = i128::MAX / 10_000;
/// Issue #566: amounts are exercised up to 10^18 stroops.
const MAX_AMOUNT: i128 = 1_000_000_000_000_000_000;

fn test_env() -> Env {
    let env = Env::default();
    // These properties check rounding/conservation, not host cost, so the
    // default per-invocation budget does not apply (same approach as the
    // `micro_split_never_extracts` unit test in `fixed_math.rs`).
    env.cost_estimate().budget().reset_unlimited();
    env
}

/// Turn arbitrary non-negative weights into a BPS allocation that sums to
/// exactly 10_000 (largest-remainder apportionment, deterministic).
fn bps_allocation(weights: &[u32]) -> Vec<i128> {
    let total_weight: u64 = weights.iter().map(|w| *w as u64).sum();
    if total_weight == 0 {
        // Degenerate all-zero weights: give everything to the first recipient.
        let mut bps = std::vec![0i128; weights.len()];
        bps[0] = 10_000;
        return bps;
    }
    let mut bps: Vec<i128> = weights
        .iter()
        .map(|w| (*w as u64 * 10_000 / total_weight) as i128)
        .collect();
    let mut remainder = 10_000i128 - bps.iter().sum::<i128>();
    // Hand the leftover points to the largest fractional remainders first.
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by_key(|&i| {
        core::cmp::Reverse((weights[i] as u64 * 10_000) % total_weight)
    });
    let mut idx = 0;
    while remainder > 0 {
        bps[order[idx % order.len()]] += 1;
        remainder -= 1;
        idx += 1;
    }
    bps
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn floor_le_ceil_and_differ_by_at_most_one(
        a in (NEAR_MAX - 1_000_000)..=i128::MAX / 2,
        bps in 0i128..=10_000,
    ) {
        let env = test_env();
        let f = mul_div_floor(&env, a, bps, 10_000).unwrap();
        let c = mul_div_ceil(&env, a, bps, 10_000).unwrap();
        prop_assert!(f <= c);
        prop_assert!(c - f <= 1);
        prop_assert!(f <= a);
    }

    #[test]
    fn fee_plus_payout_never_exceeds_inflow(
        a in 0i128..=i128::MAX / 10_000,
        bps in 0i128..=10_000,
    ) {
        let env = test_env();
        let fee = mul_div_ceil(&env, a, bps, 10_000).unwrap();
        prop_assert!(fee <= a);
        let payout = a - fee;
        prop_assert!(payout + fee <= a);
    }

    #[test]
    fn matches_checked_i128_when_it_does_not_overflow(
        a in 0i128..=MAX_AMOUNT,
        b in 0i128..=1_000_000_000i128,
        d in 1i128..=1_000_000_000i128,
    ) {
        let env = test_env();
        let expected = a.checked_mul(b).unwrap() / d;
        prop_assert_eq!(mul_div_floor(&env, a, b, d).unwrap(), expected);
    }

    /// Issue #566: for any total and any BPS allocation summing to 10_000,
    /// recipient shares plus the dust sink conserve the total exactly, and
    /// the dust is bounded by one stroop per recipient.
    #[test]
    fn split_conservation_shares_plus_dust_equals_total(
        total in 0i128..=MAX_AMOUNT,
        weights in prop::collection::vec(0u32..=10_000, 1..=16),
    ) {
        let env = test_env();
        let bps = bps_allocation(&weights);
        prop_assert_eq!(bps.iter().sum::<i128>(), 10_000);
        let mut shares_sum: i128 = 0;
        for share_bps in &bps {
            let share = mul_div_floor(&env, total, *share_bps, 10_000).unwrap();
            prop_assert!(share >= 0 && share <= total);
            shares_sum += share;
        }
        let dust_sink = total - shares_sum;
        prop_assert!(dust_sink >= 0);
        prop_assert!(dust_sink < bps.len() as i128);
        prop_assert_eq!(shares_sum + dust_sink, total);
    }

    /// Issue #566: monotonicity over general denominators, seeded with the
    /// prime denominators 3, 7, 997 and the BPS denominator 10_000.
    #[test]
    fn monotonicity_floor_le_ceil_general_denominators(
        a in 0i128..=MAX_AMOUNT,
        b in 0i128..=10_000,
        d in prop_oneof![
            Just(3i128), Just(7), Just(997), Just(10_000),
            1i128..=10_000,
        ],
    ) {
        let env = test_env();
        let f = mul_div_floor(&env, a, b, d).unwrap();
        let c = mul_div_ceil(&env, a, b, d).unwrap();
        prop_assert!(f <= c);
        prop_assert!(c - f <= 1);
        // Exact division rounds identically in both directions.
        if (a * b) % d == 0 {
            prop_assert_eq!(f, c);
        } else {
            prop_assert_eq!(c - f, 1);
        }
    }

    /// Issue #566: partial installment refunds amortized pro-rata across N
    /// installments never sum past the paid principal and never leave a
    /// negative remainder; refunding every installment returns it exactly.
    #[test]
    fn amortization_conservation_never_exceeds_principal(
        principal in 0i128..=MAX_AMOUNT,
        installments in 1i128..=36,
        paid in 0i128..=36,
    ) {
        let env = test_env();
        let paid = paid.min(installments);
        // Cumulative refund after `paid` of `installments` installments.
        let cumulative = mul_div_floor(&env, principal, paid, installments).unwrap();
        prop_assert!(cumulative >= 0 && cumulative <= principal);
        prop_assert!(principal - cumulative >= 0);
        // Per-installment increments sum to the cumulative amount.
        let mut increment_sum: i128 = 0;
        let mut previous: i128 = 0;
        for k in 1..=paid {
            let upto_k = mul_div_floor(&env, principal, k, installments).unwrap();
            prop_assert!(upto_k >= previous);
            increment_sum += upto_k - previous;
            previous = upto_k;
        }
        prop_assert_eq!(increment_sum, cumulative);
        // Equal floor shares of every installment also stay within principal.
        let per_installment = mul_div_floor(&env, principal, 1, installments).unwrap();
        prop_assert!(per_installment * installments <= principal);
        // Refunding all installments returns the principal exactly.
        prop_assert_eq!(
            mul_div_floor(&env, principal, installments, installments).unwrap(),
            principal
        );
    }

    /// Issue #566: time-weighted vesting `floor(total * elapsed / duration)`
    /// is monotone in elapsed time, bounded by the total, and exact at the
    /// endpoints.
    #[test]
    fn vesting_curve_monotone_and_bounded(
        total in 0i128..=MAX_AMOUNT,
        duration in 1i128..=1_000_000_000,
        elapsed_a in 0i128..=1_000_000_000,
        elapsed_b in 0i128..=1_000_000_000,
    ) {
        let env = test_env();
        let (lo, hi) = if elapsed_a <= elapsed_b {
            (elapsed_a, elapsed_b)
        } else {
            (elapsed_b, elapsed_a)
        };
        let vested = |elapsed: i128| {
            mul_div_floor(&env, total, elapsed.min(duration), duration).unwrap()
        };
        prop_assert!(vested(lo) <= vested(hi));
        prop_assert!(vested(hi) <= total);
        prop_assert_eq!(vested(0), 0);
        prop_assert_eq!(vested(duration), total);
    }

    /// Issue #566: random `i128` boundary tuples never panic; invalid inputs
    /// (negative operands, non-positive denominator) are `Err`, and any `Ok`
    /// quotient is non-negative.
    #[test]
    fn no_panic_on_i128_boundary_tuples(
        a in prop_oneof![
            Just(i128::MIN), Just(i128::MAX), Just(0i128), Just(-1), Just(1),
            Just(i128::MIN + 1), Just(i128::MAX - 1), any::<i128>(),
        ],
        b in prop_oneof![
            Just(i128::MIN), Just(i128::MAX), Just(0i128), Just(-1), Just(1),
            Just(10_000i128), any::<i128>(),
        ],
        d in prop_oneof![
            Just(i128::MIN), Just(i128::MAX), Just(0i128), Just(-1), Just(1),
            Just(3i128), Just(7), Just(997), Just(10_000), any::<i128>(),
        ],
    ) {
        let env = test_env();
        for result in [mul_div_floor(&env, a, b, d), mul_div_ceil(&env, a, b, d)] {
            if a < 0 || b < 0 || d <= 0 {
                prop_assert!(result.is_err());
            } else if let Ok(quotient) = result {
                prop_assert!(quotient >= 0);
            }
        }
    }
}

/// Issue #566 regression seeds: prime denominators and sub-dust amounts
/// (1..=10 stroops) split across recipients conserve the total exactly.
#[test]
fn prime_denominators_and_sub_dust_splits_conserve() {
    let env = test_env();
    for d in [3i128, 7, 997, 10_000] {
        for a in 0..=10i128 {
            let f = mul_div_floor(&env, a, 1, d).unwrap();
            let c = mul_div_ceil(&env, a, 1, d).unwrap();
            assert!(f <= c && c - f <= 1, "a={a} d={d} f={f} c={c}");
        }
    }
    for total in 1..=10i128 {
        // Three-way split of a sub-dust amount: shares + dust == total.
        let bps = bps_allocation(&[1, 1, 1]);
        assert_eq!(bps.iter().sum::<i128>(), 10_000);
        let shares: i128 = bps
            .iter()
            .map(|b| mul_div_floor(&env, total, *b, 10_000).unwrap())
            .sum();
        let dust = total - shares;
        assert!(dust >= 0 && dust < 3, "total={total} shares={shares}");
        assert_eq!(shares + dust, total);
    }
}
