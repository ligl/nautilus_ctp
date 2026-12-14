//! Types and parsing shared across the CTP adapter.

pub mod credential;
pub mod enums;
pub(crate) mod exchange_rules;
pub mod parse;

#[cfg(any(feature = "openctp", feature = "ctp"))]
pub(crate) mod reconnect;

#[cfg(any(feature = "openctp", feature = "ctp"))]
pub(crate) fn sdk_decimal(value: f64) -> Option<rust_decimal::Decimal> {
    // CTP exposes these fields as doubles and can return DBL_MAX for a missing price.
    if !value.is_finite() || value == f64::MAX || value == -f64::MAX {
        return None;
    }
    // Preserve Display's decimal spelling and scale, including exceptional
    // finite inputs. Normal native prices/amounts need no temporary String.
    use std::io::Write;
    let mut bytes = [0_u8; 64];
    let mut remaining = bytes.as_mut_slice();
    if write!(&mut remaining, "{value}").is_ok() {
        let len = 64 - remaining.len();
        return std::str::from_utf8(&bytes[..len]).ok()?.parse().ok();
    }
    value.to_string().parse().ok()
}

#[cfg(all(test, any(feature = "ctp", feature = "openctp")))]
mod decimal_tests {
    use super::sdk_decimal;
    use rust_decimal::Decimal;

    #[test]
    fn sdk_decimal_preserves_legacy_display_and_scale() {
        let check = |value: f64| {
            let legacy: Option<Decimal> = if !value.is_finite()
                || value == f64::MAX || value == -f64::MAX {
                None
            } else {
                value.to_string().parse().ok()
            };
            let representation = |d: Decimal| (d.mantissa(), d.scale(), d.is_sign_negative());
            assert_eq!(sdk_decimal(value).map(representation), legacy.map(representation),
                "bits={:016x}", value.to_bits());
        };
        for value in [0.0, -0.0, 0.1, 0.00000001, -3100.125, 3100.0, 1_302_000.0,
            1e28, 1e29, 1e100, 1e-100, f64::MIN_POSITIVE, f64::from_bits(1),
            f64::MAX, -f64::MAX, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            check(value);
        }
        let mut bits = 0x1234_5678_9abc_def0_u64;
        for _ in 0..8192 {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            check(f64::from_bits(bits));
        }
    }

    #[cfg(feature = "hotpath-alloc")]
    #[test]
    fn ordinary_sdk_decimal_is_allocation_free() {
        for value in [0.0, -0.0, 0.1, 3100.125, 1_302_000.0] {
            let (actual, counts) = crate::hotpath_alloc::measure(|| {
                sdk_decimal(std::hint::black_box(value))
            });
            assert!(actual.is_some());
            assert_eq!(counts.alloc_calls + counts.zeroed_calls + counts.realloc_calls, 0);
        }
    }
}
