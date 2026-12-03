//! RFC 3339 times as epoch seconds, for the fixtures and the history the mock answers.

/// Days since 1970-01-01 of a civil date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `2026-01-01T12:00:00Z`, with optional fractional seconds and a numeric offset.
#[must_use]
#[allow(clippy::many_single_char_names)]
pub fn parse_iso(s: &str) -> Option<f64> {
    let (date, rest) = s.split_once(['T', 't', ' '])?;
    let mut dp = date.split('-');
    let (y, m, d) = (
        dp.next()?.parse::<i64>().ok()?,
        dp.next()?.parse::<i64>().ok()?,
        dp.next()?.parse::<i64>().ok()?,
    );
    if dp.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let (clock, offset) = match rest.rfind(['Z', 'z', '+', '-']) {
        Some(i) if matches!(rest.as_bytes()[i], b'Z' | b'z') => (&rest[..i], 0_i64),
        Some(i) if i > 0 => {
            let sign = if rest.as_bytes()[i] == b'+' { 1 } else { -1 };
            let (h, mi) = rest[i + 1..]
                .split_once(':')
                .unwrap_or((&rest[i + 1..], "0"));
            let secs = h.parse::<i64>().ok()? * 3600 + mi.parse::<i64>().ok()? * 60;
            (&rest[..i], sign * secs)
        }
        _ => (rest, 0),
    };
    let mut cp = clock.split(':');
    let h = cp.next()?.parse::<i64>().ok()?;
    let mi = cp.next().unwrap_or("0").parse::<i64>().ok()?;
    let sec = cp.next().unwrap_or("0").parse::<f64>().ok()?;
    #[allow(clippy::cast_precision_loss)]
    let whole = (days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60 - offset) as f64;
    Some(whole + sec)
}

/// `2026-01-01T12:00:00.000+00:00` as Home Assistant writes `last_changed`.
#[must_use]
pub fn format_iso(epoch: f64) -> String {
    #[allow(clippy::cast_possible_truncation)]
    let secs = epoch.floor() as i64;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let millis = ((epoch - epoch.floor()) * 1000.0).round() as i64;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}+00:00",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_round_trip() {
        let t = parse_iso("2026-01-01T12:00:00Z").expect("parses");
        assert!((t - 1_767_268_800.0).abs() < f64::EPSILON);
        assert_eq!(format_iso(t), "2026-01-01T12:00:00.000+00:00");
        assert_eq!(parse_iso("2026-01-01T07:00:00-05:00"), Some(t));
        assert_eq!(parse_iso("2026-01-01T12:00:00.500Z"), Some(t + 0.5));
        assert_eq!(parse_iso("nope"), None);
        assert_eq!(parse_iso("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0.0));
    }
}
