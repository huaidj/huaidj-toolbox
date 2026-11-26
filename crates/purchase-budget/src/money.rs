use std::collections::{BTreeMap, BTreeSet};

// Finite offline profile: Unicode CLDR 48, Decimal Digits and Rounding.
// Only the six verified entries are supported; no default for unknown codes.
pub fn minor_digits(currency: &str) -> Result<u32, String> {
    match currency.to_ascii_uppercase().as_str() {
        "CNY" | "USD" | "EUR" | "GBP" => Ok(2),
        "JPY" => Ok(0),
        "KWD" => Ok(3),
        _ => Err("unsupported_currency".into()),
    }
}

pub fn original_micros(value: &str, currency: &str) -> Result<u64, String> {
    let digits = minor_digits(currency)?;
    let amount = decimal_micros(value)?;
    if amount % 10u64.pow(6 - digits) != 0 {
        return Err("non_integral_minor_unit".into());
    }
    Ok(amount)
}

// Adapted from hash-bound local v45 audio_budget.rs / OFF lib.rs, GPL-3.0-or-later.
pub fn decimal_micros(value: &str) -> Result<u64, String> {
    if value.is_empty() || value.len() > 26 {
        return Err("invalid_decimal".into());
    }
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 6
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || (value.contains('.') && fraction.is_empty())
    {
        return Err("invalid_decimal".into());
    }
    let n = whole
        .parse::<u64>()
        .map_err(|_| "amount_overflow")?
        .checked_mul(1_000_000)
        .ok_or("amount_overflow")?;
    let f = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<u64>().map_err(|_| "invalid_decimal")?
            * 10u64.pow(6 - fraction.len() as u32)
    };
    n.checked_add(f).ok_or_else(|| "amount_overflow".into())
}
pub fn cents(amount: u64, rate: u64) -> Result<u64, String> {
    if rate == 0 {
        return Err("zero_fx".into());
    }
    let p = u128::from(amount) * u128::from(rate);
    u64::try_from((p + 5_000_000_000) / 10_000_000_000).map_err(|_| "conversion_overflow".into())
}
pub fn decimal(n: u64) -> String {
    let value = format!("{}.{:06}", n / 1_000_000, n % 1_000_000);
    value.trim_end_matches('0').trim_end_matches('.').to_owned()
}
pub fn allocate(cost: u64, items: &BTreeSet<String>) -> BTreeMap<String, u64> {
    let n = items.len() as u64;
    if n == 0 {
        return BTreeMap::new();
    }
    items
        .iter()
        .enumerate()
        .map(|(i, id)| (id.clone(), cost / n + u64::from((i as u64) < cost % n)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_unit_boundaries_and_trailing_zeroes() {
        for (c, valid, invalid) in [("CNY", "0.010000", "0.004"), ("JPY", "1.000000", "0.5"), ("KWD", "0.001000", "0.0001")] {
            assert!(original_micros(valid, c).is_ok());
            assert_eq!(original_micros(invalid, c).unwrap_err(), "non_integral_minor_unit");
        }
        assert!(original_micros("1.00", "usd").is_ok());
    }
    #[test]
    fn no_default_currency_or_negative_or_overflow() {
        assert_eq!(original_micros("0", "XYZ").unwrap_err(), "unsupported_currency");
        assert_eq!(original_micros("-1", "CNY").unwrap_err(), "invalid_decimal");
        assert_eq!(original_micros("18446744073710", "CNY").unwrap_err(), "amount_overflow");
        assert_eq!(original_micros("0", "CNY").unwrap(), 0);
    }
    #[test]
    fn fx_precision_and_half_up_are_independent_of_original_units() {
        let amount=original_micros("1", "USD").unwrap();
        assert_eq!(cents(amount, decimal_micros("0.004999").unwrap()).unwrap(), 0);
        assert_eq!(cents(amount, decimal_micros("0.005000").unwrap()).unwrap(), 1);
        assert!(cents(amount,0).is_err());
    }
}
