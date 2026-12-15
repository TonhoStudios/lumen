//! Arbitrary-precision integers, the `BigInt` values of scripts.

use std::cmp::Ordering;
use std::fmt;

/// The most bits a value may have. Larger results are refused, as the operations on them take
/// time that grows with the square of their size.
const MAX_BITS: usize = 1 << 17;
const LIMB_BITS: usize = 32;

/// Why an operation has no result. Scripts see a `RangeError`, or a `SyntaxError` for text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BigIntError {
    DivisionByZero,
    NegativeExponent,
    NotAnInteger,
    NotANumeral,
    TooLarge,
}

impl fmt::Display for BigIntError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DivisionByZero => "Division by zero",
            Self::NegativeExponent => "Exponent must be non-negative",
            Self::NotAnInteger => {
                "The number cannot be converted to a BigInt because it is not an integer"
            }
            Self::NotANumeral => "Cannot convert the text to a BigInt",
            Self::TooLarge => "Maximum BigInt size exceeded",
        })
    }
}

/// An integer of any size.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BigInt {
    /// Never set for zero.
    negative: bool,
    /// Base 2^32 digits from the lowest, without zeros at the end.
    magnitude: Vec<u32>,
}

impl BigInt {
    fn new(negative: bool, mut magnitude: Vec<u32>) -> Self {
        while magnitude.last() == Some(&0) {
            magnitude.pop();
        }
        Self {
            negative: negative && !magnitude.is_empty(),
            magnitude,
        }
    }

    fn checked(negative: bool, magnitude: Vec<u32>) -> Result<Self, BigIntError> {
        let value = Self::new(negative, magnitude);
        if value.bits() > MAX_BITS {
            return Err(BigIntError::TooLarge);
        }
        Ok(value)
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.magnitude.is_empty()
    }

    /// Memory the digits take.
    pub(crate) const fn byte_len(&self) -> usize {
        self.magnitude.len() * 4
    }

    fn bits(&self) -> usize {
        self.magnitude.last().map_or(0, |top| {
            self.magnitude.len() * LIMB_BITS - top.leading_zeros() as usize
        })
    }

    pub(crate) fn one() -> Self {
        Self::new(false, vec![1])
    }

    pub(crate) fn from_u64(value: u64) -> Self {
        Self::new(false, vec![value as u32, (value >> 32) as u32])
    }

    pub(crate) fn from_i64(value: i64) -> Self {
        Self {
            negative: value < 0,
            ..Self::from_u64(value.unsigned_abs())
        }
    }

    /// The value modulo 2^64.
    pub(crate) fn low_bits(&self) -> u64 {
        let limbs = self.twos_complement(self.magnitude.len().max(2));
        u64::from(limbs[0]) | u64::from(limbs[1]) << 32
    }

    /// The integer `number` is, if it is one.
    pub(crate) fn from_f64(number: f64) -> Result<Self, BigIntError> {
        if !number.is_finite() || number.fract() != 0.0 {
            return Err(BigIntError::NotAnInteger);
        }
        let bits = number.abs().to_bits();
        let exponent = (bits >> 52) as i32 - 1075;
        let fraction = bits & ((1 << 52) - 1);
        if number == 0.0 {
            return Ok(Self::default());
        }
        let fraction = fraction | (1 << 52);
        let magnitude = if exponent < 0 {
            let whole = fraction >> -exponent;
            vec![whole as u32, (whole >> 32) as u32]
        } else {
            let digits = [fraction as u32, (fraction >> 32) as u32];
            shift_left(&digits, exponent as usize)
        };
        Ok(Self::new(number < 0.0, magnitude))
    }

    /// Reads a numeral as `BigInt(text)` does: decimal with a sign, or `0x`, `0o` and `0b`
    /// without one. Blank text is zero.
    pub(crate) fn parse(text: &str) -> Result<Self, BigIntError> {
        let text = text.trim();
        if let Some((prefix, digits)) = text.split_at_checked(2) {
            let radix = match prefix {
                "0x" | "0X" => 16,
                "0o" | "0O" => 8,
                "0b" | "0B" => 2,
                _ => 10,
            };
            if radix != 10 {
                if digits.is_empty() {
                    return Err(BigIntError::NotANumeral);
                }
                return Self::parse_digits(digits, radix, false);
            }
        }
        match text.strip_prefix('-') {
            Some("") => Err(BigIntError::NotANumeral),
            Some(digits) => Self::parse_digits(digits, 10, true),
            None => match text.strip_prefix('+') {
                Some("") => Err(BigIntError::NotANumeral),
                digits => Self::parse_digits(digits.unwrap_or(text), 10, false),
            },
        }
    }

    fn parse_digits(digits: &str, radix: u32, negative: bool) -> Result<Self, BigIntError> {
        // No digit carries fewer bits than one, or more than log2(10) < 4 in base 10.
        if digits.len() > MAX_BITS {
            return Err(BigIntError::TooLarge);
        }
        let mut magnitude: Vec<u32> = Vec::new();
        for digit in digits.chars() {
            let digit = digit.to_digit(radix).ok_or(BigIntError::NotANumeral)?;
            let mut carry = u64::from(digit);
            for limb in &mut magnitude {
                let value = u64::from(*limb) * u64::from(radix) + carry;
                *limb = value as u32;
                carry = value >> LIMB_BITS;
            }
            if carry > 0 {
                magnitude.push(carry as u32);
            }
            if magnitude.len() * LIMB_BITS > MAX_BITS + LIMB_BITS {
                return Err(BigIntError::TooLarge);
            }
        }
        Self::checked(negative, magnitude)
    }

    /// The nearest Number, infinite when it is out of range.
    pub(crate) fn to_f64(&self) -> f64 {
        let bits = self.bits();
        if bits > 1024 {
            return if self.negative {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        // The top 64 bits, with the lowest one set when anything below them is: converting
        // them rounds the same way as converting the whole number.
        let dropped = bits.saturating_sub(64);
        let top = shift_right(&self.magnitude, dropped);
        let mut high = u64::from(top.first().copied().unwrap_or(0))
            | u64::from(top.get(1).copied().unwrap_or(0)) << 32;
        if dropped > 0 && shift_left(&top, dropped) != self.magnitude {
            high |= 1;
        }
        let value = high as f64 * 2f64.powi(i32::try_from(dropped).unwrap_or(i32::MAX));
        if self.negative {
            -value
        } else {
            value
        }
    }

    /// The numeral of the value in base `radix` (2 to 36).
    pub(crate) fn to_text(&self, radix: u32) -> String {
        if self.is_zero() {
            return "0".to_string();
        }
        // Whole groups of digits that fit in one limb come out of each division.
        let mut group = 1;
        let mut divisor = radix;
        while let Some(next) = divisor.checked_mul(radix) {
            divisor = next;
            group += 1;
        }
        let mut rest = self.magnitude.clone();
        let mut digits = Vec::new();
        while !rest.is_empty() {
            let mut remainder = divide_small(&mut rest, divisor);
            for _ in 0..group {
                if rest.is_empty() && remainder == 0 {
                    break;
                }
                digits.push(char::from_digit(remainder % radix, radix).unwrap_or('0'));
                remainder /= radix;
            }
        }
        if self.negative {
            digits.push('-');
        }
        digits.into_iter().rev().collect()
    }

    pub(crate) fn negated(&self) -> Self {
        Self::new(!self.negative, self.magnitude.clone())
    }

    pub(crate) fn add(&self, other: &Self) -> Result<Self, BigIntError> {
        if self.negative == other.negative {
            return Self::checked(
                self.negative,
                add_magnitudes(&self.magnitude, &other.magnitude),
            );
        }
        match compare_magnitudes(&self.magnitude, &other.magnitude) {
            Ordering::Equal => Ok(Self::default()),
            Ordering::Greater => Ok(Self::new(
                self.negative,
                subtract_magnitudes(&self.magnitude, &other.magnitude),
            )),
            Ordering::Less => Ok(Self::new(
                other.negative,
                subtract_magnitudes(&other.magnitude, &self.magnitude),
            )),
        }
    }

    pub(crate) fn sub(&self, other: &Self) -> Result<Self, BigIntError> {
        self.add(&other.negated())
    }

    pub(crate) fn mul(&self, other: &Self) -> Result<Self, BigIntError> {
        if self.bits() + other.bits() > MAX_BITS + 1 {
            return Err(BigIntError::TooLarge);
        }
        let mut product = vec![0u32; self.magnitude.len() + other.magnitude.len()];
        for (at, &left) in self.magnitude.iter().enumerate() {
            let mut carry = 0u64;
            for (offset, &right) in other.magnitude.iter().enumerate() {
                let value =
                    u64::from(left) * u64::from(right) + u64::from(product[at + offset]) + carry;
                product[at + offset] = value as u32;
                carry = value >> LIMB_BITS;
            }
            product[at + other.magnitude.len()] = carry as u32;
        }
        Self::checked(self.negative != other.negative, product)
    }

    /// The quotient rounded towards zero and the remainder, which has the sign of `self`.
    fn divide(&self, other: &Self) -> Result<(Self, Self), BigIntError> {
        if other.is_zero() {
            return Err(BigIntError::DivisionByZero);
        }
        let (quotient, remainder) = divide_magnitudes(&self.magnitude, &other.magnitude);
        Ok((
            Self::new(self.negative != other.negative, quotient),
            Self::new(self.negative, remainder),
        ))
    }

    pub(crate) fn div(&self, other: &Self) -> Result<Self, BigIntError> {
        self.divide(other).map(|(quotient, _)| quotient)
    }

    pub(crate) fn rem(&self, other: &Self) -> Result<Self, BigIntError> {
        self.divide(other).map(|(_, remainder)| remainder)
    }

    pub(crate) fn pow(&self, exponent: &Self) -> Result<Self, BigIntError> {
        if exponent.negative {
            return Err(BigIntError::NegativeExponent);
        }
        if exponent.is_zero() {
            return Ok(Self::one());
        }
        if self.bits() <= 1 {
            // -1, 0 or 1: only the sign depends on the exponent.
            let odd = exponent.magnitude.first().is_some_and(|low| low & 1 == 1);
            return Ok(Self::new(self.negative && odd, self.magnitude.clone()));
        }
        let Some(mut left) = exponent.to_count().filter(|&count| count <= MAX_BITS) else {
            return Err(BigIntError::TooLarge);
        };
        let mut result = Self::one();
        let mut square = self.clone();
        loop {
            if left & 1 == 1 {
                result = result.mul(&square)?;
            }
            left >>= 1;
            if left == 0 {
                return Ok(result);
            }
            square = square.mul(&square)?;
        }
    }

    /// The absolute value as a count of bits, when it fits one.
    fn to_count(&self) -> Option<usize> {
        match self.magnitude.as_slice() {
            [] => Some(0),
            [only] => usize::try_from(*only).ok(),
            _ => None,
        }
    }

    pub(crate) fn shl(&self, by: &Self) -> Result<Self, BigIntError> {
        if by.negative {
            return Ok(self.shifted_right(by.to_count()));
        }
        self.shifted_left(by.to_count())
    }

    pub(crate) fn shr(&self, by: &Self) -> Result<Self, BigIntError> {
        if by.negative {
            return self.shifted_left(by.to_count());
        }
        Ok(self.shifted_right(by.to_count()))
    }

    fn shifted_left(&self, by: Option<usize>) -> Result<Self, BigIntError> {
        if self.is_zero() {
            return Ok(Self::default());
        }
        match by {
            Some(by) if self.bits().saturating_add(by) <= MAX_BITS => {
                Ok(Self::new(self.negative, shift_left(&self.magnitude, by)))
            }
            _ => Err(BigIntError::TooLarge),
        }
    }

    /// Shifts right rounding down, so `-1n >> 1n` stays `-1n`.
    fn shifted_right(&self, by: Option<usize>) -> Self {
        let by = by.unwrap_or(usize::MAX);
        let magnitude = shift_right(&self.magnitude, by);
        let exact = by < self.bits() && shift_left(&magnitude, by) == self.magnitude;
        if self.negative && !exact {
            return Self::new(true, add_magnitudes(&magnitude, &[1]));
        }
        Self::new(self.negative, magnitude)
    }

    pub(crate) fn bit_and(&self, other: &Self) -> Self {
        self.bitwise(other, |a, b| a & b)
    }

    pub(crate) fn bit_or(&self, other: &Self) -> Self {
        self.bitwise(other, |a, b| a | b)
    }

    pub(crate) fn bit_xor(&self, other: &Self) -> Self {
        self.bitwise(other, |a, b| a ^ b)
    }

    pub(crate) fn bit_not(&self) -> Self {
        self.bitwise(&Self::default(), |a, _| !a)
    }

    fn bitwise(&self, other: &Self, operation: impl Fn(u32, u32) -> u32) -> Self {
        let len = self.magnitude.len().max(other.magnitude.len()) + 1;
        let result = self
            .twos_complement(len)
            .into_iter()
            .zip(other.twos_complement(len))
            .map(|(a, b)| operation(a, b))
            .collect();
        Self::from_twos_complement(result)
    }

    /// The low `len` limbs of the infinite two's complement form.
    fn twos_complement(&self, len: usize) -> Vec<u32> {
        let mut limbs = self.magnitude.clone();
        limbs.resize(len, 0);
        if self.negative {
            negate_limbs(&mut limbs);
        }
        limbs
    }

    /// Reads limbs whose highest bit is the sign.
    fn from_twos_complement(mut limbs: Vec<u32>) -> Self {
        let negative = limbs.last().is_some_and(|top| top >> 31 == 1);
        if negative {
            negate_limbs(&mut limbs);
        }
        Self::new(negative, limbs)
    }

    /// Compares with a Number exactly; `None` for NaN.
    pub(crate) fn compare_f64(&self, number: f64) -> Option<Ordering> {
        if number.is_nan() {
            return None;
        }
        if number.is_infinite() {
            return Some(if number > 0.0 {
                Ordering::Less
            } else {
                Ordering::Greater
            });
        }
        let whole = Self::from_f64(number.trunc()).ok()?;
        Some(self.cmp(&whole).then_with(|| {
            // Equal to the whole part: what is left of `number` decides.
            0.0_f64
                .partial_cmp(&number.fract())
                .unwrap_or(Ordering::Equal)
        }))
    }
}

impl Ord for BigInt {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.negative, other.negative) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => compare_magnitudes(&self.magnitude, &other.magnitude),
            (true, true) => compare_magnitudes(&other.magnitude, &self.magnitude),
        }
    }
}

impl PartialOrd for BigInt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Compares two numbers without zeros at the end.
fn compare_magnitudes(left: &[u32], right: &[u32]) -> Ordering {
    left.len()
        .cmp(&right.len())
        .then_with(|| left.iter().rev().cmp(right.iter().rev()))
}

fn add_magnitudes(left: &[u32], right: &[u32]) -> Vec<u32> {
    let (long, short) = if left.len() >= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    let mut carry = 0u64;
    let mut sum = Vec::with_capacity(long.len() + 1);
    for (at, &limb) in long.iter().enumerate() {
        let value = u64::from(limb) + u64::from(short.get(at).copied().unwrap_or(0)) + carry;
        sum.push(value as u32);
        carry = value >> LIMB_BITS;
    }
    sum.push(carry as u32);
    sum
}

/// `left - right`, where `left` is not the smaller.
fn subtract_magnitudes(left: &[u32], right: &[u32]) -> Vec<u32> {
    let mut borrow = false;
    left.iter()
        .enumerate()
        .map(|(at, &limb)| {
            let (value, first) = limb.overflowing_sub(right.get(at).copied().unwrap_or(0));
            let (value, second) = value.overflowing_sub(u32::from(borrow));
            borrow = first || second;
            value
        })
        .collect()
}

fn negate_limbs(limbs: &mut [u32]) {
    let mut carry = true;
    for limb in limbs {
        let (value, overflow) = (!*limb).overflowing_add(u32::from(carry));
        *limb = value;
        carry = overflow;
    }
}

fn trimmed(mut limbs: Vec<u32>) -> Vec<u32> {
    while limbs.last() == Some(&0) {
        limbs.pop();
    }
    limbs
}

fn shift_left(limbs: &[u32], by: usize) -> Vec<u32> {
    let (whole, part) = (by / LIMB_BITS, by % LIMB_BITS);
    let mut shifted = vec![0; whole];
    let mut carry = 0u64;
    for &limb in limbs {
        let value = (u64::from(limb) << part) | carry;
        shifted.push(value as u32);
        carry = value >> LIMB_BITS;
    }
    shifted.push(carry as u32);
    trimmed(shifted)
}

fn shift_right(limbs: &[u32], by: usize) -> Vec<u32> {
    let (whole, part) = (by / LIMB_BITS, by % LIMB_BITS);
    let kept = limbs.get(whole..).unwrap_or(&[]);
    trimmed(
        kept.iter()
            .enumerate()
            .map(|(at, &limb)| {
                let above = u64::from(kept.get(at + 1).copied().unwrap_or(0));
                (((above << LIMB_BITS) | u64::from(limb)) >> part) as u32
            })
            .collect(),
    )
}

/// Divides `limbs` in place and returns the remainder.
fn divide_small(limbs: &mut Vec<u32>, divisor: u32) -> u32 {
    let mut remainder = 0u64;
    for limb in limbs.iter_mut().rev() {
        let value = (remainder << LIMB_BITS) | u64::from(*limb);
        *limb = (value / u64::from(divisor)) as u32;
        remainder = value % u64::from(divisor);
    }
    while limbs.last() == Some(&0) {
        limbs.pop();
    }
    remainder as u32
}

/// Long division in base 2^32 (Knuth's algorithm D). `divisor` is not zero.
fn divide_magnitudes(dividend: &[u32], divisor: &[u32]) -> (Vec<u32>, Vec<u32>) {
    if compare_magnitudes(dividend, divisor) == Ordering::Less {
        return (Vec::new(), dividend.to_vec());
    }
    if let [only] = divisor {
        let mut quotient = dividend.to_vec();
        let remainder = divide_small(&mut quotient, *only);
        return (quotient, trimmed(vec![remainder]));
    }
    // With the top bit of the divisor set, a guess from the two top limbs is off by two at most.
    let shift = divisor.last().map_or(0, |top| top.leading_zeros() as usize);
    let divisor = shift_left(divisor, shift);
    let mut rest = shift_left(dividend, shift);
    rest.resize(dividend.len() + 1, 0);
    let count = divisor.len();
    let (top, second) = (u64::from(divisor[count - 1]), u64::from(divisor[count - 2]));
    let mut quotient = vec![0u32; rest.len() - count];
    for at in (0..quotient.len()).rev() {
        let high = (u64::from(rest[at + count]) << LIMB_BITS) | u64::from(rest[at + count - 1]);
        let mut guess = high / top;
        let mut over = high % top;
        while guess >> LIMB_BITS != 0
            || guess * second > ((over << LIMB_BITS) | u64::from(rest[at + count - 2]))
        {
            guess -= 1;
            over += top;
            if over >> LIMB_BITS != 0 {
                break;
            }
        }
        let mut borrow = 0u64;
        for (offset, &limb) in divisor.iter().enumerate() {
            let product = guess * u64::from(limb) + borrow;
            let (value, under) = rest[at + offset].overflowing_sub(product as u32);
            rest[at + offset] = value;
            borrow = (product >> LIMB_BITS) + u64::from(under);
        }
        let (value, under) = rest[at + count].overflowing_sub(borrow as u32);
        rest[at + count] = value;
        if under {
            guess -= 1;
            let mut carry = 0u64;
            for (offset, &limb) in divisor.iter().enumerate() {
                let value = u64::from(rest[at + offset]) + u64::from(limb) + carry;
                rest[at + offset] = value as u32;
                carry = value >> LIMB_BITS;
            }
            rest[at + count] = rest[at + count].wrapping_add(carry as u32);
        }
        quotient[at] = guess as u32;
    }
    (trimmed(quotient), shift_right(&trimmed(rest), shift))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn big(text: &str) -> BigInt {
        BigInt::parse(text).unwrap()
    }

    fn text(value: Result<BigInt, BigIntError>) -> String {
        value.unwrap().to_text(10)
    }

    #[test]
    fn numerals_survive_a_round_trip() {
        for numeral in [
            "0",
            "-1",
            "4294967296",
            "-18446744073709551616",
            "340282366920938463463374607431768211455",
            "100000000000000000000000000000000000000000000000000000001",
        ] {
            assert_eq!(big(numeral).to_text(10), numeral);
        }
        assert_eq!(
            big("0xFFffFFffFFffFFff").to_text(10),
            "18446744073709551615"
        );
        assert_eq!(big("-255").to_text(16), "-ff");
        assert_eq!(big("  ").to_text(10), "0");
        for bad in ["1.5", "abc", "-", "0x", "1e3", "- 1", "-0x1"] {
            assert_eq!(BigInt::parse(bad), Err(BigIntError::NotANumeral), "{bad}");
        }
    }

    #[test]
    fn arithmetic_follows_the_language() {
        let (a, b) = (
            big("123456789012345678901234567890"),
            big("-987654321098765"),
        );
        assert_eq!(text(a.add(&b)), "123456789012344691246913469125");
        assert_eq!(
            text(a.mul(&b)),
            "-121932631137021741879287174187806784787655850"
        );
        assert_eq!(text(a.div(&b)), "-124999998860937");
        assert_eq!(text(a.rem(&b)), "547854957125085");
        assert_eq!(text(b.rem(&a)), "-987654321098765");
        assert_eq!(text(big("-7").rem(&big("2"))), "-1");
        assert_eq!(text(big("2").pow(&big("64"))), "18446744073709551616");
        assert_eq!(a.div(&big("0")), Err(BigIntError::DivisionByZero));
        assert_eq!(a.pow(&big("-1")), Err(BigIntError::NegativeExponent));
        assert_eq!(a.pow(&big("99999999999")), Err(BigIntError::TooLarge));
    }

    #[test]
    fn long_division_gives_back_the_dividend() {
        // Limbs at both ends of their range reach the corrections of the guessed digits.
        let parts = [0, 1, 0x7fff_ffff, 0x8000_0000, 0xffff_fffe, 0xffff_ffff];
        for &a in &parts {
            for &b in &parts {
                for &c in &parts {
                    let dividend = BigInt::new(false, vec![a, b, c, b, a, 7]);
                    let divisor = BigInt::new(false, vec![c, a, b | 1]);
                    let (quotient, remainder) = dividend.divide(&divisor).unwrap();
                    assert!(remainder < divisor);
                    let back = quotient.mul(&divisor).unwrap().add(&remainder).unwrap();
                    assert_eq!(back, dividend);
                }
            }
        }
    }

    #[test]
    fn bitwise_operations_use_twos_complement() {
        assert_eq!(big("-1").bit_and(&big("0xffffffffff")), big("0xffffffffff"));
        assert_eq!(big("-256").bit_or(&big("1")), big("-255"));
        assert_eq!(big("5").bit_xor(&big("-3")), big("-8"));
        assert_eq!(big("4294967295").bit_not(), big("-4294967296"));
        assert_eq!(text(big("-5").shr(&big("1"))), "-3");
        assert_eq!(text(big("-1").shr(&big("100"))), "-1");
        assert_eq!(text(big("1").shl(&big("64"))), "18446744073709551616");
        assert_eq!(big("1").shl(&big("1000000")), Err(BigIntError::TooLarge));
    }

    #[test]
    fn numbers_convert_exactly() {
        assert_eq!(text(BigInt::from_f64(1e21)), "1000000000000000000000");
        assert_eq!(
            text(BigInt::from_f64(-9_007_199_254_740_991.0)),
            "-9007199254740991"
        );
        assert_eq!(BigInt::from_f64(1.5), Err(BigIntError::NotAnInteger));
        assert_eq!(BigInt::from_f64(f64::NAN), Err(BigIntError::NotAnInteger));
        assert_eq!(
            big("18446744073709551615").to_f64(),
            18_446_744_073_709_551_616.0
        );
        assert_eq!(big("-3").to_f64(), -3.0);
        assert_eq!(big("2").compare_f64(2.5), Some(Ordering::Less));
        assert_eq!(big("-2").compare_f64(-2.5), Some(Ordering::Greater));
        assert_eq!(big("3").compare_f64(3.0), Some(Ordering::Equal));
        assert_eq!(big("3").compare_f64(f64::NAN), None);
    }
}
