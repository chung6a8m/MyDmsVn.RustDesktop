use base64::{Engine, alphabet, engine::general_purpose};
use serde::{Deserialize, Serialize};

macro_rules! wire_string {
    ($name:ident, $validate:expr, $error:expr) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = &'static str;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                if ($validate)(&text) {
                    Ok(Self(text))
                } else {
                    Err($error)
                }
            }
        }
    };
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn wire_id(text: &str, zero: bool) -> bool {
    (zero && text == "0") || (digits(text) && !text.starts_with('0') && text.parse::<i64>().is_ok())
}

wire_string!(
    DocumentId,
    |text: &str| wire_id(text, false),
    "expected positive Int64 string"
);
wire_string!(
    SalesLineId,
    |text: &str| wire_id(text, true),
    "expected nonnegative Int64 string"
);
wire_string!(
    WireCount,
    |text: &str| wire_id(text, true),
    "expected nonnegative Int64 string"
);

impl DocumentId {
    pub fn get(&self) -> i64 {
        self.0.parse().expect("validated Int64")
    }
}

fn calendar_date(text: &str) -> bool {
    let Some(year) = text
        .get(0..4)
        .filter(|text| digits(text))
        .and_then(|text| text.parse::<u16>().ok())
    else {
        return false;
    };
    let Some(month) = text
        .get(5..7)
        .filter(|text| digits(text))
        .and_then(|text| text.parse::<u8>().ok())
    else {
        return false;
    };
    let Some(day) = text
        .get(8..10)
        .filter(|text| digits(text))
        .and_then(|text| text.parse::<u8>().ok())
    else {
        return false;
    };
    let max_day = match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    text.len() == 10
        && text.as_bytes()[4] == b'-'
        && text.as_bytes()[7] == b'-'
        && year != 0
        && day != 0
        && day <= max_day
}

wire_string!(CalendarDate, calendar_date, "expected yyyy-MM-dd");
wire_string!(
    DocumentDate,
    |text: &str| calendar_date(text) && text != "0001-01-01",
    "invalid document date"
);

fn utc_instant(text: &str) -> bool {
    let Some((date, time)) = text.strip_suffix('Z').and_then(|text| text.split_once('T')) else {
        return false;
    };
    let (hms, fraction) = time
        .split_once('.')
        .map_or((time, None), |(hms, fraction)| (hms, Some(fraction)));
    let mut parts = hms.split(':');
    let valid_time = [23, 59, 59].into_iter().all(|max| {
        parts.next().is_some_and(|part| {
            part.len() == 2 && digits(part) && part.parse::<u8>().is_ok_and(|value| value <= max)
        })
    });
    calendar_date(date)
        && valid_time
        && parts.next().is_none()
        && fraction.is_none_or(|part| digits(part) && part.len() <= 7)
}

wire_string!(UtcInstant, utc_instant, "expected UTC Z instant");
wire_string!(
    SalesCursor,
    |text: &str| !text.is_empty() && text.encode_utf16().count() <= 4096,
    "invalid cursor length"
);

pub(crate) fn canonical_version(text: &str) -> Option<String> {
    let engine = general_purpose::GeneralPurpose::new(
        &alphabet::STANDARD,
        general_purpose::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    );
    let compact: String = text
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
        .collect();
    let bytes = engine.decode(compact).ok()?;
    (bytes.len() == 8).then(|| general_purpose::STANDARD.encode(bytes))
}

wire_string!(
    CanonicalVersion,
    |text: &str| text.len() == 12 && canonical_version(text).as_deref() == Some(text),
    "expected canonical 8-byte rowversion"
);
pub type ReceiptVersion = CanonicalVersion;
wire_string!(
    SalesVersion,
    |text: &str| text.encode_utf16().count() <= 128 && canonical_version(text).is_some(),
    "expected 8-byte rowversion"
);

fn decimal_parts(text: &str) -> Option<(&str, &str)> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if digits(whole) && (!text.contains('.') || digits(fraction)) {
        Some((whole, fraction))
    } else {
        None
    }
}

/// Mutation decimal. The integer-digit bound applies after removing leading zeros,
/// which the Host's mutation grammar admits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct InputDecimal<const INT_DIGITS: usize, const POSITIVE: bool>(String);

impl<const INT_DIGITS: usize, const POSITIVE: bool> InputDecimal<INT_DIGITS, POSITIVE> {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<const INT_DIGITS: usize, const POSITIVE: bool> TryFrom<String>
    for InputDecimal<INT_DIGITS, POSITIVE>
{
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text.len() <= 64
            && decimal_parts(&text).is_some_and(|(whole, fraction)| {
                whole.trim_start_matches('0').len() <= INT_DIGITS
                    && fraction.len() <= 4
                    && (!POSITIVE || text.bytes().any(|byte| matches!(byte, b'1'..=b'9')))
            })
        {
            Ok(Self(text))
        } else {
            Err("invalid mutation decimal")
        }
    }
}

/// Response decimal with a scale limit or fixed scale as defined by its endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct OutputDecimal<const SCALE: usize, const FIXED: bool, const SIGNED: bool>(String);

impl<const SCALE: usize, const FIXED: bool, const SIGNED: bool>
    OutputDecimal<SCALE, FIXED, SIGNED>
{
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<const SCALE: usize, const FIXED: bool, const SIGNED: bool> TryFrom<String>
    for OutputDecimal<SCALE, FIXED, SIGNED>
{
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let unsigned = if SIGNED {
            text.strip_prefix('-').unwrap_or(&text)
        } else {
            &text
        };
        if decimal_parts(unsigned).is_some_and(|(whole, fraction)| {
            (whole.len() == 1 || !whole.starts_with('0'))
                && if FIXED {
                    fraction.len() == SCALE
                } else {
                    fraction.len() <= SCALE
                }
                && (!text.starts_with('-') || text.bytes().any(|byte| matches!(byte, b'1'..=b'9')))
        }) {
            Ok(Self(text))
        } else {
            Err("invalid response decimal")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "i32")]
pub struct PositiveInt32(i32);

impl PositiveInt32 {
    pub fn get(self) -> i32 {
        self.0
    }
}

impl TryFrom<i32> for PositiveInt32 {
    type Error = &'static str;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        (value > 0)
            .then_some(Self(value))
            .ok_or("expected positive JSON Int32")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "i64")]
pub struct SecurityRevision(i64);

impl SecurityRevision {
    pub fn get(self) -> i64 {
        self.0
    }
}

impl TryFrom<i64> for SecurityRevision {
    type Error = &'static str;

    fn try_from(value: i64) -> Result<Self, Self::Error> {
        (value >= 0)
            .then_some(Self(value))
            .ok_or("expected nonnegative JSON Int64 revision")
    }
}
