use std::fmt::Display;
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
        #[schemars(with = "String", regex(pattern = r"^-?[0-9]+$"))]
        i64,
    ),
    /// Signed ten-thousandths, not a floating point amount.
    Currency(
        #[serde(with = "self")]
        #[schemars(with = "String", regex(pattern = r"^-?[0-9]+$"))]
        i64,
    ),
    Double(
        #[serde(with = "self")]
        #[schemars(with = "String")]
        f64,
    ),
    /// Original ISO date/time text, preserving fractional seconds and no implied zone.
    DateTime(String),
}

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
