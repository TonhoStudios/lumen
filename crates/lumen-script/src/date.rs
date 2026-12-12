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
