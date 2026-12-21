//! --from/--to parsing and ISO 8601 output.

/// True when a recording time looks like Unix seconds (1973 to 2286).
pub fn looks_unix(t: f64) -> bool {
    (1e8..1e10).contains(&t)
}

/// Seconds from `start`, or an ISO 8601 date when the recording clock is Unix time.
pub fn parse(s: &str, start: f64, unix: bool) -> Result<f64, String> {
    let s = s.trim();
    let date_like = s.len() >= 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-';
    if !date_like {
        return match s.parse::<f64>() {
            Ok(x) if x.is_finite() => Ok(start + x),
            _ => Err(format!("{s:?} is neither seconds nor an ISO 8601 date")),
        };
    }
    if !unix {
        return Err("this recording's clock is not Unix time, so dates cannot be used; give seconds from the start".into());
    }
    iso_to_unix(s)
        .ok_or_else(|| format!("{s:?} is not a valid ISO 8601 date (use 2026-01-31T12:00:00Z)"))
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// YYYY-MM-DD, optionally followed by T or space, HH:MM[:SS[.fff]] and Z or ±HH:MM. No zone means UTC.
pub fn iso_to_unix(s: &str) -> Option<f64> {
    if !s.is_ascii() || s.len() < 10 {
        return None;
    }
    let num = |a: &str| {
        a.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| a.parse::<i64>().ok())
            .flatten()
    };
    let (y, m, d) = (num(&s[0..4])?, num(&s[5..7])?, num(&s[8..10])?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&m) || d < 1 || d > month_days[m as usize - 1] {
        return None;
    }
    let mut secs = days_from_civil(y, m, d) as f64 * 86400.0;
    let rest = &s[10..];
    if rest.is_empty() {
        return Some(secs);
    }
    let rest = rest.strip_prefix(['T', 't', ' '])?;
    let (clock, zone) = match rest.find(['Z', 'z', '+', '-']) {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let (h, mi) = (num(parts[0])?, num(parts[1])?);
    let sec: f64 = parts.get(2).map_or(Some(0.0), |x| x.parse().ok())?;
    if h > 23 || mi > 59 || !(0.0..61.0).contains(&sec) {
        return None;
    }
    secs += (h * 3600 + mi * 60) as f64 + sec;
    match zone {
        "" | "Z" | "z" => {}
        z => {
            let sign = if z.starts_with('-') { -1.0 } else { 1.0 };
            let z = &z[1..];
            let (zh, zm) = z
                .split_once(':')
                .unwrap_or((z.get(..2)?, z.get(2..).unwrap_or("0")));
            secs -=
                sign * (num(zh)? * 3600 + num(if zm.is_empty() { "0" } else { zm })? * 60) as f64;
        }
    }
    Some(secs)
}

/// Unix seconds as YYYY-MM-DDTHH:MM:SS.mmmZ.
pub fn iso(t: f64) -> String {
    let ms = (t * 1000.0).round() as i64;
    let (days, rem) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    let s = rem / 1000;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        s / 3600,
        s / 60 % 60,
        s % 60,
        rem % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(iso_to_unix("2026-01-01T00:00:00Z"), Some(1767225600.0));
        assert_eq!(iso_to_unix("2026-01-01"), Some(1767225600.0));
        assert_eq!(iso_to_unix("2026-01-01T03:00:00+03:00"), Some(1767225600.0));
        assert_eq!(iso_to_unix("2026-01-01 00:00:01.5"), Some(1767225601.5));
        assert_eq!(iso(1767225601.5), "2026-01-01T00:00:01.500Z");
        assert_eq!(parse("10", 100.0, false), Ok(110.0));
        assert!(parse("2026-01-01", 100.0, false).is_err());
        assert_eq!(iso_to_unix("2026-02-30"), None);
        assert_eq!(iso_to_unix("2026-04-31"), None);
        assert!(iso_to_unix("2024-02-29").is_some());
        assert_eq!(iso_to_unix("+026-01-01"), None);
        // Non-ASCII input must not panic on a byte boundary.
        assert!(parse("2026-0é-01T00:00:00Z", 0.0, true).is_err());
        assert!(parse("20é6-01-01", 0.0, true).is_err());
    }
}
