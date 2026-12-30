use std::fmt::{Display, Write};
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An engine scalar, also used to identify rows in the original query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum Value {
    Blank,
    String(String),
    Boolean(bool),
    Integer(
        #[serde(with = "self")]
        #[schemars(with = "String", regex(pattern = integer_pattern()))]
        i64,
    ),
    /// Signed ten-thousandths, not a floating point amount.
    Currency(
        #[serde(with = "self")]
        #[schemars(with = "String", regex(pattern = integer_pattern()))]
        i64,
    ),
    Double(
        #[serde(with = "self")]
        #[schemars(with = "String", regex(pattern = DOUBLE_PATTERN))]
        f64,
    ),
    /// Original ISO date/time text, preserving fractional seconds and no implied zone.
    DateTime(String),
}

// Match FromStr, including optional signs, leading zeros and the extra negative magnitude.
fn integer_pattern() -> String {
    let max = i64::MAX.to_string();
    let mut pattern = format!(
        r"^(?:-0*{}|[+-]?0*(?:[0-9]{{1,18}}|{max}",
        i64::MIN.unsigned_abs()
    );
    // A smaller 19-digit magnitude first differs from MAX at a smaller digit.
    for (i, digit) in max.bytes().enumerate() {
        if digit != b'0' {
            write!(
                pattern,
                "|{}[0-{}][0-9]{{{}}}",
                &max[..i],
                char::from(digit - 1),
                max.len() - i - 1
            )
            .unwrap();
        }
    }
    pattern.push_str("))$");
    pattern
}

const DOUBLE_PATTERN: &str = concat!(
    r"^[+-]?(?:[nN][aA][nN]|[iI][nN][fF](?:[iI][nN][iI][tT][yY])?|",
    r"(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?)$",
);

pub(super) fn serialize<T: Display, S: Serializer>(
    number: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(number)
}

pub(super) fn deserialize<'de, T: FromStr, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<T, D::Error>
where
    T::Err: Display,
{
    String::deserialize(deserializer)?
        .parse()
        .map_err(serde::de::Error::custom)
}
