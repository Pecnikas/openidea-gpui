//! Variables made up on the spot: `$uuid`, `$random`, time.


pub(super) fn dynamic(name: &str) -> Option<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    match name {
        "$uuid" | "$random.uuid" => Some(uuid::Uuid::new_v4().to_string()),
        "$timestamp" => Some(now.as_secs().to_string()),
        "$isoTimestamp" => Some(iso8601(now.as_secs())),
        "$randomInt" | "$random.integer" | "$random.integer()" => Some(random_in(0, 1000)),
        "$random.float" | "$random.float()" => Some(random_float(0.0, 1000.0)),
        // example.com is reserved: mail to it reaches nobody.
        "$random.email" => Some(format!("{}@example.com", random_text(b"abcdefghijklmnopqrstuvwxyz0123456789", 12))),
        _ => name.strip_prefix("$env.").map_or_else(|| random_call(name), os_variable),
    }
}

/// A variable of the operating system, as a process started from the IDE sees it: with those the
/// login shell sets, which an app opened from the Dock lacks. `None` when unset or not UTF-8.
pub(crate) fn os_variable(name: &str) -> Option<String> {
    ide_core::process::host_var_os(name)?.into_string().ok()
}

/// The longest text `$random.alphabetic(length)` and the like generate. Each 10 characters or fewer
/// cost a call to the system's random source, and a pre-request script has 500 ms in all.
pub(super) const MAX_RANDOM_TEXT: usize = 1 << 16;

/// `$random.<function>(<arguments>)`; `None` for an unknown function or arguments it does not take.
fn random_call(name: &str) -> Option<String> {
    let (function, args) = name.strip_prefix("$random.")?.strip_suffix(')')?.split_once('(')?;
    let text = |alphabet| {
        let len = args.trim().parse().ok()?;
        (1..=MAX_RANDOM_TEXT).contains(&len).then(|| random_text(alphabet, len))
    };
    match function {
        "integer" => {
            let (from, to) = bounds::<i64>(args)?;
            Some(random_in(from, to))
        }
        "float" => {
            let (from, to) = bounds::<f64>(args)?;
            (from.is_finite() && to.is_finite()).then(|| random_float(from, to))
        }
        "alphabetic" => text(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"),
        "alphanumeric" => text(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_"),
        "hexadecimal" => text(b"0123456789abcdef"),
        _ => None,
    }
}

/// `from, to` with `from < to`.
fn bounds<T: std::str::FromStr + PartialOrd>(args: &str) -> Option<(T, T)> {
    let (from, to) = args.split_once(',')?;
    let (from, to) = (from.trim().parse().ok()?, to.trim().parse().ok()?);
    (from < to).then_some((from, to))
}

/// 62 random bits: the low 64 bits of a v4 UUID start with two fixed variant bits.
fn random_bits() -> u64 {
    uuid::Uuid::new_v4().as_u128() as u64 & ((1 << 62) - 1)
}

/// `len` characters of `alphabet`, which has at most 64, each equally likely.
fn random_text(alphabet: &[u8], len: usize) -> String {
    std::iter::repeat_with(random_bits)
        .flat_map(|bits| (0..10).map(move |i| (bits >> (6 * i) & 63) as usize))
        .filter_map(|i| alphabet.get(i).map(|&c| char::from(c)))
        .take(len)
        .collect()
}

/// A random number in `[from, to)`. Needs finite `from < to`.
fn random_float(from: f64, to: f64) -> String {
    // 53 bits, the precision of an f64, as a fraction in [0, 1).
    let at = (random_bits() >> 9) as f64 / (1_u64 << 53) as f64;
    // Weighted rather than `from + at * (to - from)`: the span of two finite bounds can overflow.
    // Rounding can reach `to`.
    (from * (1.0 - at) + to * at).clamp(from, to.next_down()).to_string()
}

/// A random integer in `[from, to)`. Needs `from < to`.
fn random_in(from: i64, to: i64) -> String {
    // Bits of two UUIDs, so a span up to 2^64 is covered evenly.
    let bits = u128::from(random_bits()) << 62 | u128::from(random_bits());
    let span = (i128::from(to) - i128::from(from)) as u128;
    (i128::from(from) + (bits % span) as i128).to_string()
}

/// `secs` since the epoch as `YYYY-MM-DDTHH:MM:SSZ` (UTC).
pub(super) fn iso8601(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}
