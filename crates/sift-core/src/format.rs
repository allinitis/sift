//! Human-friendly numbers. Sizes are decimal (1 GB = 10^9 bytes), as
//! Baobab and most file managers show them, so the numbers can be compared.

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["kB", "MB", "GB", "TB", "PB", "EB"];
    if n < 1000 {
        return if n == 1 { "1 byte".into() } else { format!("{n} bytes") };
    }
    let mut v = n as f64 / 1000.0;
    let mut u = 0;
    while v >= 999.95 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    format!("{v:.1} {}", UNITS[u])
}

pub fn signed_bytes(n: i64) -> String {
    let s = bytes(n.unsigned_abs());
    match n.signum() {
        1 => format!("+{s}"),
        -1 => format!("−{s}"),
        _ => s,
    }
}

/// 1234567 → "1,234,567"
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// How long ago, Baobab style: "Today", "3 days", "5 months", "2 years".
pub fn age(mtime: i64, now: i64) -> String {
    let days = (now - mtime).max(0) / 86_400;
    match days {
        0 => "Today".into(),
        1 => "1 day".into(),
        2..=59 => format!("{days} days"),
        60..=729 => format!("{} months", days / 30),
        _ => format!("{} years", days / 365),
    }
}

pub fn duration_ms(ms: u64) -> String {
    if ms < 1000 { format!("{ms} ms") } else { format!("{:.1} s", ms as f64 / 1000.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(bytes(98), "98 bytes");
        assert_eq!(bytes(91_100_000_000), "91.1 GB");
        assert_eq!(bytes(999_960), "1.0 MB");
        assert_eq!(signed_bytes(-1_500_000), "−1.5 MB");
        assert_eq!(count(718_900), "718,900");
        assert_eq!(count(12), "12");
    }
}
