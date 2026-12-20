//! Number <-> string conversions as ECMAScript defines them: `Number::toString`, `ToNumber`
//! on strings, `parseInt`, `parseFloat`, `toPrecision` and `toExponential`.
//!
//! Digit generation relies on Rust's shortest round-trip formatting (`{:e}`), which yields the
//! same digits ECMAScript's `Number::toString` requires; the layout rules on top follow the
//! specification.

/// Whitespace and line terminators `String.prototype.trim` and `ToNumber` strip.
pub(crate) fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Shortest round-trip decimal digits of a finite, non-zero `|n|`, and the exponent `e` such
/// that `|n| = 0.d1d2d3... * 10^e` (the specification's `n`).
fn shortest_digits(n: f64) -> (String, i32) {
    let formatted = format!("{:e}", n.abs());
    let (mantissa, exp) = formatted.split_once('e').unwrap_or((&formatted, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    (digits.to_string(), exp + 1)
}

/// `Number::toString(radix)` for a radix other than 10: the integer part, then fraction
/// digits until they no longer tell the value apart from its neighbouring doubles, rounded as
/// engines do (`(0.5).toString(36)` is `"0.i"`, `Math.random().toString(36)` a random tail).
pub(crate) fn number_to_radix_string(value: f64, radix: u32) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if !value.is_finite() || value == 0.0 || !(2..=36).contains(&radix) {
        return number_to_string(value);
    }
    let negative = value < 0.0;
    let value = value.abs();
    let base = f64::from(radix);
    // Half the distance to the next double: digits finer than this carry no information.
    let next = f64::from_bits(value.to_bits() + 1);
    let mut delta = (0.5 * (next - value)).max(f64::from_bits(1));
    let mut integer = value.floor();
    let mut fraction = value - integer;
    let mut fraction_digits: Vec<u8> = Vec::new();
    if fraction >= delta {
        loop {
            fraction *= base;
            delta *= base;
            let digit = fraction as u32;
            fraction_digits.push(DIGITS[digit as usize]);
            fraction -= f64::from(digit);
            if (fraction > 0.5 || (fraction == 0.5 && digit & 1 == 1)) && fraction + delta > 1.0 {
                // Round up, carrying into the integer part when every digit overflows.
                loop {
                    let Some(last) = fraction_digits.pop() else {
                        integer += 1.0;
                        break;
                    };
                    let digit = if last > b'9' {
                        u32::from(last - b'a') + 10
                    } else {
                        u32::from(last - b'0')
                    };
                    if digit + 1 < radix {
                        fraction_digits.push(DIGITS[(digit + 1) as usize]);
                        break;
                    }
                }
                break;
            }
            if fraction < delta {
                break;
            }
        }
    }
    let mut integer_digits: Vec<u8> = Vec::new();
    // Beyond 2^53 the low digits are not represented: write them as zeros.
    while integer / base >= 9_007_199_254_740_992.0 {
        integer /= base;
        integer_digits.push(b'0');
    }
    loop {
        let remainder = integer % base;
        integer_digits.push(DIGITS[remainder as usize]);
        integer = (integer - remainder) / base;
        if integer <= 0.0 {
            break;
        }
    }
    let mut out = String::with_capacity(integer_digits.len() + fraction_digits.len() + 2);
    if negative {
        out.push('-');
    }
    out.extend(integer_digits.iter().rev().map(|&b| char::from(b)));
    if !fraction_digits.is_empty() {
        out.push('.');
        out.extend(fraction_digits.iter().map(|&b| char::from(b)));
    }
    out
}

/// `Number::toString(n)` in radix 10.
pub(crate) fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n == 0.0 {
        return "0".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    // Integers a double holds exactly print as themselves: the common case (array indexes,
    // counters, ids) needs neither the shortest-digits search nor a second buffer.
    const EXACT: f64 = 9_007_199_254_740_992.0;
    if n.fract() == 0.0 && n.abs() < EXACT {
        return (n as i64).to_string();
    }
    let formatted = format!("{:e}", n.abs());
    let (mantissa, exp) = formatted.split_once('e').unwrap_or((&formatted, "0"));
    let e = exp.parse::<i32>().unwrap_or(0) + 1;
    let mut digit_buf = [0u8; 32];
    let mut len = 0;
    for &b in mantissa.as_bytes() {
        if b.is_ascii_digit() && len < digit_buf.len() {
            digit_buf[len] = b;
            len += 1;
        }
    }
    while len > 1 && digit_buf[len - 1] == b'0' {
        len -= 1;
    }
    let digits = std::str::from_utf8(&digit_buf[..len.max(1)]).unwrap_or("0");
    let k = digits.len() as i32;
    let mut out = String::with_capacity(k as usize + 26);
    if n < 0.0 {
        out.push('-');
    }
    if k <= e && e <= 21 {
        out.push_str(digits);
        out.extend(std::iter::repeat_n('0', (e - k) as usize));
    } else if 0 < e && e <= 21 {
        out.push_str(&digits[..e as usize]);
        out.push('.');
        out.push_str(&digits[e as usize..]);
    } else if -6 < e && e <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-e) as usize));
        out.push_str(digits);
    } else {
        let exp = e - 1;
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if exp < 0 { '-' } else { '+' });
        out.push_str(&exp.abs().to_string());
    }
    out
}

/// `ToNumber` applied to a string (`Number("0x10")`, `+" 12 "`).
pub(crate) fn string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(is_js_whitespace);
    if t.is_empty() {
        return 0.0;
    }
    let lower_prefix = t.get(..2).map(str::to_ascii_lowercase);
    let radix = match lower_prefix.as_deref() {
        Some("0x") => 16,
        Some("0o") => 8,
        Some("0b") => 2,
        _ => 10,
    };
    if radix != 10 {
        let body = &t[2..];
        if body.is_empty() || !body.chars().all(|c| c.is_digit(radix)) {
            return f64::NAN;
        }
        return digits_value(body, radix);
    }
    let (sign, rest) = match t.as_bytes()[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if rest == "Infinity" {
        return sign * f64::INFINITY;
    }
    match decimal_prefix_len(rest) {
        Some(len) if len == rest.len() => sign * rest.parse::<f64>().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// Length of the longest prefix of `s` that is a `StrUnsignedDecimalLiteral` without
/// `Infinity` (`12`, `1.5e3`, `.5`, `5.`), or `None` when there is none.
fn decimal_prefix_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - int_start;
    if i < b.len() && b[i] == b'.' {
        let frac_start = i + 1;
        let mut j = frac_start;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        digits += j - frac_start;
        if digits > 0 {
            i = j;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    Some(i)
}

fn digits_value(digits: &str, radix: u32) -> f64 {
    if radix == 10 {
        return digits.parse::<f64>().unwrap_or(f64::NAN);
    }
    digits
        .chars()
        .filter_map(|c| c.to_digit(radix))
        .fold(0.0, |acc, d| acc * f64::from(radix) + f64::from(d))
}

/// The global `parseInt(string, radix)`.
pub(crate) fn parse_int(s: &str, radix: Option<f64>) -> f64 {
    let t = s.trim_start_matches(is_js_whitespace);
    let (sign, mut rest) = match t.as_bytes().first() {
        Some(b'-') => (-1.0, &t[1..]),
        Some(b'+') => (1.0, &t[1..]),
        _ => (1.0, t),
    };
    let mut radix = radix
        .filter(|r| r.is_finite())
        .map_or(0, |r| r.trunc() as i64);
    let mut strip_prefix = true;
    if radix != 0 {
        if !(2..=36).contains(&radix) {
            return f64::NAN;
        }
        if radix != 16 {
            strip_prefix = false;
        }
    } else {
        radix = 10;
    }
    if strip_prefix && (rest.starts_with("0x") || rest.starts_with("0X")) {
        rest = &rest[2..];
        radix = 16;
    }
    let radix = radix as u32;
    let end = rest
        .char_indices()
        .find(|(_, c)| !c.is_digit(radix))
        .map_or(rest.len(), |(i, _)| i);
    if end == 0 {
        return f64::NAN;
    }
    sign * digits_value(&rest[..end], radix)
}

/// The global `parseFloat(string)`.
pub(crate) fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(is_js_whitespace);
    let (sign, rest) = match t.as_bytes().first() {
        Some(b'-') => (-1.0, &t[1..]),
        Some(b'+') => (1.0, &t[1..]),
        _ => (1.0, t),
    };
    if rest.starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    match decimal_prefix_len(rest) {
        Some(len) => sign * rest[..len].parse::<f64>().unwrap_or(f64::NAN),
        None => f64::NAN,
    }
}

/// The exact decimal expansion of finite, non-zero `|x|` as digits `d1d2...` and exponent
/// `e` with `|x| = 0.d1d2... * 10^e` (every binary double has a finite expansion).
fn exact_digits(x: f64) -> (Vec<u8>, i32) {
    let formatted = format!("{:.800e}", x.abs());
    let (mantissa, exp) = formatted.split_once('e').unwrap_or((&formatted, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let mut digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    while digits.len() > 1 && digits.last() == Some(&b'0') {
        digits.pop();
    }
    (digits, exp + 1)
}

/// Rounds `|x|` half-up to `keep` significant digits (`keep` may be zero or negative, for a
/// value that rounds to a power of ten or to zero). Returns `keep.max(1)` digits (or one
/// zero digit) and the exponent `e` of `0.d1d2... * 10^e`.
fn round_significant(x: f64, keep: i32) -> (Vec<u8>, i32) {
    let (digits, mut e) = exact_digits(x);
    if keep <= 0 {
        // Every kept digit is zero: the value rounds to 10^(e - keep) or to zero.
        let round_up = keep == 0 && digits.first().is_some_and(|&d| d >= b'5');
        return if round_up {
            (vec![b'1'], e + 1)
        } else {
            (vec![b'0'], e)
        };
    }
    let keep = keep as usize;
    let mut out: Vec<u8> = digits.iter().take(keep).copied().collect();
    out.resize(keep, b'0');
    if digits.get(keep).is_some_and(|&d| d >= b'5') {
        let mut i = keep;
        loop {
            if i == 0 {
                out.insert(0, b'1');
                out.truncate(keep);
                e += 1;
                break;
            }
            i -= 1;
            if out[i] == b'9' {
                out[i] = b'0';
            } else {
                out[i] += 1;
                break;
            }
        }
    }
    (out, e)
}

fn ascii(digits: &[u8]) -> &str {
    std::str::from_utf8(digits).unwrap_or("0")
}

/// `Number.prototype.toFixed(f)` for `0 <= f <= 100`.
pub(crate) fn to_fixed(n: f64, fraction: usize) -> String {
    if !n.is_finite() || n.abs() >= 1e21 {
        return number_to_string(n);
    }
    if n == 0.0 {
        return if fraction == 0 {
            "0".to_string()
        } else {
            format!("0.{}", "0".repeat(fraction))
        };
    }
    let (_, e) = exact_digits(n);
    let (digits, e) = round_significant(n, e + fraction as i32);
    let all_zero = digits.iter().all(|&d| d == b'0');
    let sign = if n < 0.0 && !all_zero { "-" } else { "" };
    // Lay the digits out as an integer part and `fraction` digits.
    let mut int_part = String::new();
    let mut frac_part = String::new();
    if all_zero {
        int_part.push('0');
    } else if e <= 0 {
        int_part.push('0');
        frac_part.push_str(&"0".repeat((-e) as usize));
        frac_part.push_str(ascii(&digits));
    } else {
        let e = e as usize;
        if digits.len() <= e {
            int_part.push_str(ascii(&digits));
            int_part.push_str(&"0".repeat(e - digits.len()));
        } else {
            int_part.push_str(ascii(&digits[..e]));
            frac_part.push_str(ascii(&digits[e..]));
        }
    }
    frac_part.truncate(fraction);
    while frac_part.len() < fraction {
        frac_part.push('0');
    }
    if fraction == 0 {
        format!("{sign}{int_part}")
    } else {
        format!("{sign}{int_part}.{frac_part}")
    }
}

/// `Number.prototype.toPrecision(p)`; `None` for an out-of-range precision.
pub(crate) fn to_precision(n: f64, precision: Option<f64>) -> Option<String> {
    let Some(p) = precision.filter(|p| !p.is_nan()) else {
        return Some(number_to_string(n));
    };
    if !n.is_finite() {
        return Some(number_to_string(n));
    }
    let p = p.trunc();
    if !(1.0..=100.0).contains(&p) {
        return None;
    }
    let p = p as usize;
    if n == 0.0 {
        return Some(if p == 1 {
            "0".to_string()
        } else {
            format!("0.{}", "0".repeat(p - 1))
        });
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let (digits, e) = round_significant(n, p as i32);
    let digits = ascii(&digits).to_string();
    let e = e - 1;
    let body = if e < -6 || e >= p as i32 {
        let exp_sign = if e < 0 { '-' } else { '+' };
        if p == 1 {
            format!("{digits}e{exp_sign}{}", e.abs())
        } else {
            format!("{}.{}e{exp_sign}{}", &digits[..1], &digits[1..], e.abs())
        }
    } else if e >= 0 {
        let point = e as usize + 1;
        if point >= digits.len() {
            digits
        } else {
            format!("{}.{}", &digits[..point], &digits[point..])
        }
    } else {
        format!("0.{}{digits}", "0".repeat((-e - 1) as usize))
    };
    Some(format!("{sign}{body}"))
}

/// `Number.prototype.toExponential(f)`; `None` for an out-of-range fraction digit count.
pub(crate) fn to_exponential(n: f64, fraction: Option<f64>) -> Option<String> {
    if !n.is_finite() {
        return Some(number_to_string(n));
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let (digits, e) = match fraction.filter(|f| !f.is_nan()) {
        Some(f) => {
            let f = f.trunc();
            if !(0.0..=100.0).contains(&f) {
                return None;
            }
            if n == 0.0 {
                (vec![b'0'; f as usize + 1], 1)
            } else {
                round_significant(n, f as i32 + 1)
            }
        }
        None if n == 0.0 => (vec![b'0'], 1),
        None => {
            let (d, e) = shortest_digits(n);
            (d.into_bytes(), e)
        }
    };
    let e = e - 1;
    let exp_sign = if e < 0 { '-' } else { '+' };
    let mantissa = if digits.len() == 1 {
        ascii(&digits).to_string()
    } else {
        format!("{}.{}", ascii(&digits[..1]), ascii(&digits[1..]))
    };
    Some(format!("{sign}{mantissa}e{exp_sign}{}", e.abs()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn radix_strings_keep_fraction_digits() {
        // The strings engines give for these values.
        let cases: &[(f64, u32, &str)] = &[
            (0.5, 36, "0.i"),
            (255.0, 16, "ff"),
            (-255.5, 16, "-ff.8"),
            (
                0.1,
                2,
                "0.0001100110011001100110011001100110011001100110011001101",
            ),
            (1e21, 36, "5v1j4f4ds7c000"),
            (123.456, 36, "3f.gez4w97ry"),
            (0.000001, 7, "0.00000005523220033662416625"),
            (
                1_152_921_504_606_846_976.0,
                2,
                "1000000000000000000000000000000000000000000000000000000000000",
            ),
            (-0.0, 16, "0"),
            (0.9999999999999999, 36, "0.zzzzzzzzzza"),
            (std::f64::consts::PI, 3, "10.010211012222010211002111110222"),
        ];
        for &(value, radix, expected) in cases {
            assert_eq!(
                super::number_to_radix_string(value, radix),
                expected,
                "{value} in radix {radix}"
            );
        }
    }

    use super::*;

    #[test]
    fn numbers_print_like_ecmascript() {
        let cases = [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-12.5, "-12.5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (123_456_789_012.0, "123456789012"),
            (-42.0, "-42"),
            (9_007_199_254_740_991.0, "9007199254740991"),
            (9_007_199_254_740_992.0, "9007199254740992"),
            (-9_007_199_254_740_994.0, "-9007199254740994"),
            (123_456_789_012_345_680_000.0, "123456789012345680000"),
            (1.2e21, "1.2e+21"),
            (-1.5e-9, "-1.5e-9"),
            (1e-7, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (0.000_001, "0.000001"),
            (5e-324, "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            (f64::NAN, "NaN"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (n, want) in cases {
            assert_eq!(number_to_string(n), want, "{n:?}");
        }
    }

    #[test]
    fn strings_convert_to_numbers_strictly() {
        assert_eq!(string_to_number("  12  "), 12.0);
        assert_eq!(string_to_number("0x10"), 16.0);
        assert_eq!(string_to_number("0b101"), 5.0);
        assert_eq!(string_to_number("-Infinity"), f64::NEG_INFINITY);
        assert_eq!(string_to_number(""), 0.0);
        assert_eq!(string_to_number(".5"), 0.5);
        assert_eq!(string_to_number("5."), 5.0);
        for bad in ["inf", "nan", "1_0", "12px", "0x", "-0x10", "1e", "."] {
            assert!(string_to_number(bad).is_nan(), "{bad}");
        }
    }

    #[test]
    fn parse_int_and_float_read_a_prefix() {
        assert_eq!(parse_int("12px", None), 12.0);
        assert_eq!(parse_int("0x1F", None), 31.0);
        assert_eq!(parse_int("ff", Some(16.0)), 255.0);
        assert_eq!(parse_int("  -42.9e3", None), -42.0);
        assert_eq!(parse_int("101", Some(2.0)), 5.0);
        assert_eq!(parse_int("08", None), 8.0);
        assert!(parse_int("", None).is_nan());
        assert!(parse_int("12", Some(1.0)).is_nan());
        assert_eq!(parse_float("3.5em"), 3.5);
        assert_eq!(parse_float("1e3x"), 1000.0);
        assert_eq!(parse_float("-.5"), -0.5);
        assert_eq!(parse_float("Infinityx"), f64::INFINITY);
        assert!(parse_float("abc").is_nan());
    }

    #[test]
    fn precision_and_exponential_forms() {
        assert_eq!(to_precision(25.0, Some(1.0)).as_deref(), Some("3e+1"));
        assert_eq!(to_precision(123.456, Some(4.0)).as_deref(), Some("123.5"));
        assert_eq!(
            to_precision(0.000_123, Some(2.0)).as_deref(),
            Some("0.00012")
        );
        assert_eq!(to_precision(1.5, None).as_deref(), Some("1.5"));
        assert_eq!(to_precision(1.0, Some(0.0)), None);
        assert_eq!(
            to_exponential(123_456.0, Some(2.0)).as_deref(),
            Some("1.23e+5")
        );
        assert_eq!(to_exponential(0.00015, None).as_deref(), Some("1.5e-4"));
        assert_eq!(to_exponential(-2.5, Some(0.0)).as_deref(), Some("-3e+0"));
        assert_eq!(to_precision(99.99, Some(2.0)).as_deref(), Some("1.0e+2"));
    }

    #[test]
    fn fixed_rounds_the_exact_value_half_up() {
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(0.1 + 0.2, 2), "0.30");
        assert_eq!(to_fixed(-1.5, 0), "-2");
        assert_eq!(to_fixed(-0.0001, 2), "0.00");
        assert_eq!(to_fixed(0.000_5, 3), "0.001");
        assert_eq!(to_fixed(0.4, 0), "0");
        assert_eq!(to_fixed(0.6, 0), "1");
        assert_eq!(to_fixed(123.456, 1), "123.5");
        assert_eq!(to_fixed(1e21, 2), "1e+21");
        assert_eq!(to_fixed(5.0, 3), "5.000");
    }
}
