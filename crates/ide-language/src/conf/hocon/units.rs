//! Durations and sizes as the specification writes them: `10s`, `512K`, `5 minutes`.

const DURATIONS: &[(&[&str], &str)] = &[
    (&["ns", "nano", "nanos", "nanosecond", "nanoseconds"], "nanosecond"),
    (&["us", "micro", "micros", "microsecond", "microseconds"], "microsecond"),
    (&["ms", "milli", "millis", "millisecond", "milliseconds"], "millisecond"),
    (&["s", "second", "seconds"], "second"),
    (&["m", "minute", "minutes"], "minute"),
    (&["h", "hour", "hours"], "hour"),
    (&["d", "day", "days"], "day"),
];

/// The power of 1000 or 1024 of every unit of size but the bytes.
const SIZES: &[(&[&str], u32, u32)] = &[
    (&["kB", "kilobyte", "kilobytes"], 1000, 1),
    (&["MB", "megabyte", "megabytes"], 1000, 2),
    (&["GB", "gigabyte", "gigabytes"], 1000, 3),
    (&["TB", "terabyte", "terabytes"], 1000, 4),
    (&["PB", "petabyte", "petabytes"], 1000, 5),
    (&["K", "k", "Ki", "KiB", "kibibyte", "kibibytes"], 1024, 1),
    (&["M", "m", "Mi", "MiB", "mebibyte", "mebibytes"], 1024, 2),
    (&["G", "g", "Gi", "GiB", "gibibyte", "gibibytes"], 1024, 3),
    (&["T", "t", "Ti", "TiB", "tebibyte", "tebibytes"], 1024, 4),
    (&["P", "p", "Pi", "PiB", "pebibyte", "pebibytes"], 1024, 5),
];

/// What a value with a unit means: `10 seconds`, `524288 bytes`; both readings when the unit has two.
pub(crate) fn describe(value: &str) -> Option<String> {
    let value = value.trim();
    let split = value.find(|c: char| c.is_alphabetic())?;
    let (number, unit) = (value[..split].trim(), &value[split..]);
    let amount: f64 = number.parse().ok().filter(|n: &f64| n.is_finite())?;
    let duration = DURATIONS.iter().find(|(names, _)| names.contains(&unit)).map(|(_, name)| {
        let plural = if amount == 1.0 { "" } else { "s" };
        format!("{number} {name}{plural}")
    });
    let size = SIZES
        .iter()
        .find(|(names, _, _)| names.contains(&unit))
        .map(|(_, base, power)| format!("{} bytes", (amount * f64::from(*base).powi(*power as i32)).round()));
    match (duration, size) {
        (Some(duration), Some(size)) => Some(format!("{duration} as a duration, {size} as a size")),
        (duration, size) => duration.or(size),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_are_spelled_out() {
        assert_eq!(describe("30s").as_deref(), Some("30 seconds"));
        assert_eq!(describe("1 minute").as_deref(), Some("1 minute"));
        assert_eq!(describe("512K").as_deref(), Some("524288 bytes"));
        assert_eq!(describe("1.5 kB").as_deref(), Some("1500 bytes"));
        assert_eq!(describe("10m").as_deref(), Some("10 minutes as a duration, 10485760 bytes as a size"));
        for plain in ["8080", "10 apples", "s", "10S", "a10s", ""] {
            assert_eq!(describe(plain), None, "{plain}");
        }
    }
}
