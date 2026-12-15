//! Calendar fields for the VM's UTC clock.

pub(crate) const GETTERS: &[&str] = &[
    "getTime",
    "valueOf",
    "getTimezoneOffset",
    "getFullYear",
    "getMonth",
    "getDate",
    "getDay",
    "getHours",
    "getMinutes",
    "getSeconds",
    "getMilliseconds",
    "getUTCFullYear",
    "getUTCMonth",
    "getUTCDate",
    "getUTCDay",
    "getUTCHours",
    "getUTCMinutes",
    "getUTCSeconds",
    "getUTCMilliseconds",
];

/// The methods of dates that do more than read one field.
pub(crate) const OTHER_METHODS: &[&str] = &[
    "getYear",
    "setDate",
    "setFullYear",
    "setHours",
    "setMilliseconds",
    "setMinutes",
    "setMonth",
    "setSeconds",
    "setTime",
    "setUTCDate",
    "setUTCFullYear",
    "setUTCHours",
    "setUTCMilliseconds",
    "setUTCMinutes",
    "setUTCMonth",
    "setUTCSeconds",
    "toDateString",
    "toGMTString",
    "toISOString",
    "toJSON",
    "toLocaleDateString",
    "toLocaleString",
    "toLocaleTimeString",
    "toString",
    "toTimeString",
    "toUTCString",
];

pub(crate) fn read(ms: f64, method: &str) -> f64 {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return f64::NAN;
    }
    let time = ms as i64;
    let days = time.div_euclid(86_400_000);
    let clock = time.rem_euclid(86_400_000);
    let field = method
        .strip_prefix("getUTC")
        .or_else(|| method.strip_prefix("get"))
        .unwrap_or(method);
    match field {
        "Time" | "valueOf" => time as f64,
        "TimezoneOffset" => 0.0,
        "Milliseconds" => (clock % 1000) as f64,
        "Seconds" => (clock / 1000 % 60) as f64,
        "Minutes" => (clock / 60_000 % 60) as f64,
        "Hours" => (clock / 3_600_000) as f64,
        "Day" => (days + 4).rem_euclid(7) as f64,
        "FullYear" | "Month" | "Date" => {
            // Count March-based years in a Gregorian 400-year cycle so leap days
            // land at the end of a year. January and February belong to the next civil year.
            let shifted = days + 719_468;
            let cycle = shifted.div_euclid(146_097);
            let day = shifted.rem_euclid(146_097);
            let year = (day - day / 1460 + day / 36524 - day / 146096) / 365;
            let ordinal = day - (365 * year + year / 4 - year / 100);
            let month = (5 * ordinal + 2) / 153;
            match field {
                "FullYear" => (cycle * 400 + year + i64::from(month >= 10)) as f64,
                "Month" => ((month + 2) % 12) as f64,
                _ => (ordinal - (153 * month + 2) / 5 + 1) as f64,
            }
        }
        _ => f64::NAN,
    }
}

/// Milliseconds in a day.
const MS_PER_DAY: f64 = 86_400_000.0;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// `TimeClip`: a time value is a whole number of milliseconds within ±8.64e15.
#[must_use]
pub(crate) fn time_clip(ms: f64) -> f64 {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        f64::NAN
    } else {
        ms.trunc() + 0.0
    }
}

/// Days from 1970-01-01 to the first of `month` (1-12) of `year`, plus `day - 1`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let march_month = (month + 9) % 12;
    let day_of_year = (153 * march_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `MakeDay`: the day number of `date` in `month` (0-based, may overflow) of `year`.
fn make_day(year: f64, month: f64, date: f64) -> f64 {
    if !year.is_finite() || !month.is_finite() || !date.is_finite() {
        return f64::NAN;
    }
    let (year, month, date) = (year.trunc(), month.trunc(), date.trunc());
    let whole_year = year + (month / 12.0).floor();
    if whole_year.abs() > 400_000.0 {
        return f64::NAN;
    }
    let month_in_year = month.rem_euclid(12.0) as i64;
    days_from_civil(whole_year as i64, month_in_year + 1, 1) as f64 + date - 1.0
}

/// `MakeTime`: milliseconds into a day from hours, minutes, seconds and milliseconds.
fn make_time(hours: f64, minutes: f64, seconds: f64, ms: f64) -> f64 {
    if !(hours.is_finite() && minutes.is_finite() && seconds.is_finite() && ms.is_finite()) {
        return f64::NAN;
    }
    hours.trunc() * 3_600_000.0 + minutes.trunc() * 60_000.0 + seconds.trunc() * 1000.0 + ms.trunc()
}

/// The time value of a calendar date and clock time in UTC, as `Date.UTC` builds it.
/// `fields` are year, month (0-based), date, hours, minutes, seconds, milliseconds;
/// a missing date is 1 and missing clock fields are 0.
#[must_use]
pub(crate) fn make_date(fields: &[f64]) -> f64 {
    let get = |i: usize, default: f64| fields.get(i).copied().unwrap_or(default);
    let mut year = get(0, f64::NAN);
    if year.is_finite() {
        let whole = year.trunc();
        if (0.0..=99.0).contains(&whole) {
            year = 1900.0 + whole;
        }
    }
    let day = make_day(year, get(1, 0.0), get(2, 1.0));
    let time = make_time(get(3, 0.0), get(4, 0.0), get(5, 0.0), get(6, 0.0));
    time_clip(day * MS_PER_DAY + time)
}

/// Calendar fields of a time value: year, month (0-based), date, hours, minutes,
/// seconds, milliseconds and weekday (0 is Sunday). `None` for an invalid date.
#[must_use]
pub(crate) fn fields(ms: f64) -> Option<[i64; 8]> {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return None;
    }
    let get = |name| read(ms, name) as i64;
    Some([
        get("FullYear"),
        get("Month"),
        get("Date"),
        get("Hours"),
        get("Minutes"),
        get("Seconds"),
        get("Milliseconds"),
        get("Day"),
    ])
}

/// A new time value after a `set...` method: `name` without the `set`/`setUTC`
/// prefix, `args` as given. Missing optional arguments keep the current fields.
#[must_use]
pub(crate) fn apply_setter(ms: f64, name: &str, args: &[f64]) -> f64 {
    if name == "Time" {
        return time_clip(args.first().copied().unwrap_or(f64::NAN));
    }
    let Some(first) = args.first().copied() else {
        return f64::NAN;
    };
    // `setFullYear` on an invalid date starts from +0.
    let current = match fields(ms) {
        Some(f) => f,
        None if name == "FullYear" => fields(0.0).unwrap_or_default(),
        None => return f64::NAN,
    };
    let mut values: [f64; 7] = [
        current[0] as f64,
        current[1] as f64,
        current[2] as f64,
        current[3] as f64,
        current[4] as f64,
        current[5] as f64,
        current[6] as f64,
    ];
    let start = match name {
        "FullYear" => 0,
        "Month" => 1,
        "Date" => 2,
        "Hours" => 3,
        "Minutes" => 4,
        "Seconds" => 5,
        "Milliseconds" => 6,
        _ => return f64::NAN,
    };
    let span = match start {
        0 | 3 => 3,
        1 | 4 => 2,
        5 => 2,
        _ => 1,
    };
    values[start] = first;
    for offset in 1..span {
        if let Some(value) = args.get(offset) {
            values[start + offset] = *value;
        }
    }
    let day = make_day(values[0], values[1], values[2]);
    let time = make_time(values[3], values[4], values[5], values[6]);
    time_clip(day * MS_PER_DAY + time)
}

fn format_year(year: i64, extended: bool) -> String {
    if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if extended {
        format!("{}{:06}", if year < 0 { '-' } else { '+' }, year.abs())
    } else if year < 0 {
        format!("-{:06}", year.abs())
    } else {
        format!("{year}")
    }
}

/// `toISOString`: `YYYY-MM-DDTHH:mm:ss.sssZ`, `None` for an invalid date.
#[must_use]
pub(crate) fn iso_string(ms: f64) -> Option<String> {
    let [y, mo, d, h, mi, s, milli, _] = fields(ms)?;
    Some(format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        format_year(y, true),
        mo + 1,
        d,
        h,
        mi,
        s,
        milli
    ))
}

/// The text a `Date` method gives. Lumen's clock is UTC, so local and UTC forms agree.
#[must_use]
pub(crate) fn format(ms: f64, method: &str) -> String {
    let Some([y, mo, d, h, mi, s, _, wd]) = fields(ms) else {
        return "Invalid Date".to_string();
    };
    let month = MONTHS[mo.rem_euclid(12) as usize];
    let weekday = WEEKDAYS[wd.rem_euclid(7) as usize];
    let year = format_year(y, false);
    let clock = format!("{h:02}:{mi:02}:{s:02}");
    let zone = "GMT+0000 (Coordinated Universal Time)";
    let hour12 = if h % 12 == 0 { 12 } else { h % 12 };
    let meridiem = if h < 12 { "AM" } else { "PM" };
    let locale_time = format!("{hour12}:{mi:02}:{s:02} {meridiem}");
    let locale_date = format!("{}/{}/{}", mo + 1, d, y);
    match method {
        "toUTCString" | "toGMTString" => {
            format!("{weekday}, {d:02} {month} {year} {clock} GMT")
        }
        "toDateString" => format!("{weekday} {month} {d:02} {year}"),
        "toTimeString" => format!("{clock} {zone}"),
        "toLocaleDateString" => locale_date,
        "toLocaleTimeString" => locale_time,
        "toLocaleString" => format!("{locale_date}, {locale_time}"),
        _ => format!("{weekday} {month} {d:02} {year} {clock} {zone}"),
    }
}

fn digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) || text.len() > 9 {
        return None;
    }
    text.parse().ok()
}

/// Parses `[+-]hh:mm`, `[+-]hhmm` or `[+-]hh` into minutes east of UTC.
fn parse_offset(text: &str) -> Option<i64> {
    let (sign, rest) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    let (hours, minutes) = if let Some((h, m)) = rest.split_once(':') {
        (digits(h)?, digits(m)?)
    } else if rest.len() == 4 {
        (digits(&rest[..2])?, digits(&rest[2..])?)
    } else if rest.len() <= 2 {
        (digits(rest)?, 0)
    } else {
        return None;
    };
    (hours <= 23 && minutes <= 59).then_some(sign * (hours * 60 + minutes))
}

/// Parses `hh:mm[:ss[.fff]]` into milliseconds into the day.
fn parse_clock(text: &str) -> Option<f64> {
    let mut parts = text.split(':');
    let hours = digits(parts.next()?)?;
    let minutes = digits(parts.next()?)?;
    let (seconds, millis) = match parts.next() {
        None => (0, 0.0),
        Some(sec) => {
            let (whole, frac) = sec.split_once(['.', ',']).unwrap_or((sec, ""));
            let millis = if frac.is_empty() {
                0.0
            } else {
                digits(frac)?;
                let padded = format!("{frac:0<3}");
                padded[..3].parse::<f64>().ok()?
            };
            (digits(whole)?, millis)
        }
    };
    if parts.next().is_some() || hours > 24 || minutes > 59 || seconds > 59 {
        return None;
    }
    if hours == 24 && (minutes > 0 || seconds > 0 || millis > 0.0) {
        return None;
    }
    Some(((hours * 60 + minutes) * 60 + seconds) as f64 * 1000.0 + millis)
}

/// The ISO 8601 format of ECMAScript: `YYYY[-MM[-DD]][THH:mm[:ss[.sss]][Z|±HH:mm]]`.
fn parse_iso(text: &str) -> Option<f64> {
    let (date_part, time_part) = match text.find(['T', 't', ' ']) {
        Some(i) => (&text[..i], Some(&text[i + 1..])),
        None => (text, None),
    };
    let (year, rest) = match date_part.as_bytes().first()? {
        b'+' | b'-' => {
            let digits_part = date_part.get(1..7)?;
            let value = digits(digits_part)?;
            let sign = if date_part.starts_with('-') { -1 } else { 1 };
            if sign == -1 && value == 0 {
                return None;
            }
            (sign * value, &date_part[7..])
        }
        _ => (digits(date_part.get(..4)?)?, &date_part[4..]),
    };
    let mut month = 1;
    let mut day = 1;
    if !rest.is_empty() {
        let mut parts = rest.strip_prefix('-')?.split('-');
        let m = parts.next()?;
        if m.len() != 2 {
            return None;
        }
        month = digits(m)?;
        if let Some(d) = parts.next() {
            if d.len() != 2 {
                return None;
            }
            day = digits(d)?;
        }
        if parts.next().is_some() {
            return None;
        }
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day) as f64;
    let Some(time_part) = time_part else {
        return Some(time_clip(days * MS_PER_DAY));
    };
    let (clock, offset) = if let Some(clock) = time_part.strip_suffix(['Z', 'z']) {
        (clock, 0)
    } else if let Some(i) = time_part.rfind(['+', '-']) {
        (&time_part[..i], parse_offset(&time_part[i..])?)
    } else {
        // A date-time without an offset is local time, which is UTC in Lumen.
        (time_part, 0)
    };
    if clock.len() < 5 || clock.as_bytes().get(2) != Some(&b':') {
        return None;
    }
    let time = parse_clock(clock)?;
    Some(time_clip(
        days * MS_PER_DAY + time - offset as f64 * 60_000.0,
    ))
}

fn month_from_name(word: &str) -> Option<i64> {
    let lower = word.to_ascii_lowercase();
    let prefix = lower.get(..3)?;
    MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(prefix))
        .map(|i| i as i64 + 1)
}

/// The forms browsers accept beyond ISO: `Mon, 01 Jan 2024 10:00:00 GMT`,
/// `Jan 1, 2024 10:00 PM`, `1/2/2024`, `2024/01/02 10:00`, `Mon Jan 01 2024 ... GMT+0100`.
fn parse_loose(text: &str) -> Option<f64> {
    let mut year = None;
    let mut month = None;
    let mut day = None;
    let mut time = None;
    let mut offset = None;
    let mut pm = None;
    let mut loose_numbers = Vec::new();
    let mut depth = 0usize;
    let cleaned: String = text
        .chars()
        .filter_map(|c| match c {
            '(' => {
                depth += 1;
                None
            }
            ')' => {
                depth = depth.saturating_sub(1);
                None
            }
            _ if depth > 0 => None,
            ',' => Some(' '),
            _ => Some(c),
        })
        .collect();
    for token in cleaned.split_whitespace() {
        let upper = token.to_ascii_uppercase();
        if let Some(rest) = upper
            .strip_prefix("GMT")
            .or_else(|| upper.strip_prefix("UTC"))
            .or_else(|| (upper == "Z").then_some(""))
        {
            offset = Some(if rest.is_empty() {
                0
            } else {
                parse_offset(rest)?
            });
        } else if upper == "AM" || upper == "PM" {
            pm = Some(upper == "PM");
        } else if token.contains(':') {
            let (clock, meridiem) = match upper.strip_suffix("PM") {
                Some(c) => (c, Some(true)),
                None => match upper.strip_suffix("AM") {
                    Some(c) => (c, Some(false)),
                    None => (upper.as_str(), None),
                },
            };
            time = Some(parse_clock(clock)?);
            if meridiem.is_some() {
                pm = meridiem;
            }
        } else if (token.starts_with('+') || token.starts_with('-')) && time.is_some() {
            offset = Some(parse_offset(token)?);
        } else if token.contains('/') || (token.contains('-') && !token.starts_with('-')) {
            let parts: Vec<&str> = token.split(['/', '-']).collect();
            if parts.len() != 3 {
                return None;
            }
            let named = month_from_name(parts[1]);
            let nums: Vec<Option<i64>> = parts.iter().map(|p| digits(p)).collect();
            if let (Some(m), Some(d), Some(y)) = (named, nums[0], nums[2]) {
                (day, month, year) = (Some(d), Some(m), Some(y));
            } else if parts[0].len() >= 3 {
                (year, month, day) = (nums[0], nums[1], nums[2]);
            } else {
                (month, day, year) = (nums[0], nums[1], nums[2]);
            }
            if year.is_none() || month.is_none() || day.is_none() {
                return None;
            }
        } else if let Some(n) = digits(token) {
            loose_numbers.push((n, token.len()));
        } else if let Some(m) = month_from_name(token) {
            month = Some(m);
        } else if WEEKDAYS
            .iter()
            .any(|w| upper.starts_with(&w.to_ascii_uppercase()))
        {
            // Weekday names do not change the date.
        } else {
            return None;
        }
    }
    for (n, len) in loose_numbers {
        if day.is_none() && len <= 2 && (1..=31).contains(&n) && month.is_some() {
            day = Some(n);
        } else if year.is_none() {
            year = Some(n);
        } else {
            return None;
        }
    }
    let (year, month) = (year?, month?);
    let day = day.unwrap_or(1);
    let year = match year {
        0..=49 => 2000 + year,
        50..=99 => 1900 + year,
        _ => year,
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut ms_of_day = time.unwrap_or(0.0);
    if let Some(is_pm) = pm {
        let hours = (ms_of_day / 3_600_000.0).floor();
        if !(1.0..=12.0).contains(&hours) {
            return None;
        }
        let shift = match (is_pm, hours == 12.0) {
            (true, false) => 12.0,
            (false, true) => -12.0,
            _ => 0.0,
        };
        ms_of_day += shift * 3_600_000.0;
    }
    let days = days_from_civil(year, month, day) as f64;
    let offset = offset.unwrap_or(0) as f64;
    Some(time_clip(days * MS_PER_DAY + ms_of_day - offset * 60_000.0))
}

/// `Date.parse`: the time value of a date string, `NaN` when it is not a date.
#[must_use]
pub(crate) fn parse(text: &str) -> f64 {
    let text = text.trim();
    if text.is_empty() || text.len() > 256 {
        return f64::NAN;
    }
    parse_iso(text)
        .or_else(|| parse_loose(text))
        .unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso_and_browser_date_forms() {
        assert_eq!(parse("1970-01-01"), 0.0);
        assert_eq!(parse("2024-02-29T12:30:00Z"), 1_709_209_800_000.0);
        assert_eq!(parse("2024-02-29T12:30:00.5+01:00"), 1_709_206_200_500.0);
        assert_eq!(parse("+002024-02-29"), parse("2024-02-29"));
        assert_eq!(parse("Thu, 29 Feb 2024 12:30:00 GMT"), 1_709_209_800_000.0);
        assert_eq!(
            parse("Thu Feb 29 2024 13:30:00 GMT+0100 (Central European Standard Time)"),
            1_709_209_800_000.0
        );
        assert_eq!(parse("Feb 29, 2024 12:30 PM"), 1_709_209_800_000.0);
        assert_eq!(parse("2/29/2024"), parse("2024-02-29"));
        assert_eq!(parse("2024/02/29 12:30:00"), 1_709_209_800_000.0);
        for bad in [
            "",
            "hello",
            "2024-13-01",
            "2024-02-29T25:00Z",
            "-000000-01-01",
        ] {
            assert!(parse(bad).is_nan(), "{bad} should not parse");
        }
    }

    #[test]
    fn builds_and_formats_dates() {
        let ms = make_date(&[2024.0, 1.0, 29.0, 12.0, 30.0]);
        assert_eq!(ms, 1_709_209_800_000.0);
        assert_eq!(make_date(&[2024.0, 12.0]), parse("2025-01-01"));
        assert_eq!(make_date(&[99.0]), parse("1999-01-01"));
        assert_eq!(iso_string(ms).as_deref(), Some("2024-02-29T12:30:00.000Z"));
        assert_eq!(format(ms, "toUTCString"), "Thu, 29 Feb 2024 12:30:00 GMT");
        assert_eq!(
            format(ms, "toString"),
            "Thu Feb 29 2024 12:30:00 GMT+0000 (Coordinated Universal Time)"
        );
        assert_eq!(format(ms, "toLocaleString"), "2/29/2024, 12:30:00 PM");
        assert_eq!(format(f64::NAN, "toString"), "Invalid Date");
        assert_eq!(
            iso_string(-1.0).as_deref(),
            Some("1969-12-31T23:59:59.999Z")
        );
        assert!(iso_string(f64::NAN).is_none());
        assert_eq!(
            apply_setter(ms, "Month", &[0.0, 31.0]),
            parse("2024-01-31T12:30:00Z")
        );
        assert_eq!(
            apply_setter(ms, "Hours", &[0.0]),
            parse("2024-02-29T00:30:00Z")
        );
        assert_eq!(
            apply_setter(f64::NAN, "FullYear", &[2000.0]),
            parse("2000-01-01")
        );
        assert!(apply_setter(f64::NAN, "Month", &[1.0]).is_nan());
    }
}
