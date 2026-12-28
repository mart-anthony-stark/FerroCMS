//! Conversions between JSON and column values.

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use sea_query::Value as SqlValue;
use serde_json::Value;
use sqlx::{Row, postgres::PgRow, sqlite::SqliteRow};

use crate::schema::FieldType;

/// Converts a payload value that already passed validation. This can still fail
/// where JSON Schema is looser than the column, e.g. decimals beyond 28 digits.
pub fn to_sql(kind: FieldType, value: &Value) -> Result<SqlValue> {
    let value = (!value.is_null()).then_some(value);
    Ok(match kind {
        FieldType::String
        | FieldType::Text
        | FieldType::RichText
        | FieldType::Email
        | FieldType::Uid
        | FieldType::Enumeration => {
            // PostgreSQL has no NUL in text; SQLite would truncate it in places.
            let text = |v: &Value| v.as_str().filter(|s| !s.contains('\0')).map(Into::into);
            SqlValue::String(convert(value, text)?)
        }
        FieldType::Integer => SqlValue::Int(convert(value, |v| {
            as_i64(v).and_then(|n| n.try_into().ok())
        })?),
        FieldType::BigInteger => SqlValue::BigInt(convert(value, as_i64)?),
        FieldType::Float => SqlValue::Double(convert(value, Value::as_f64)?),
        FieldType::Decimal => SqlValue::Decimal(convert(value, as_decimal)?),
        FieldType::Boolean => SqlValue::Bool(convert(value, Value::as_bool)?),
        FieldType::Date => SqlValue::ChronoDate(convert(value, |v| v.as_str()?.parse().ok())?),
        FieldType::DateTime => SqlValue::ChronoDateTimeUtc(convert(value, |v| {
            let parsed = DateTime::parse_from_rfc3339(v.as_str()?).ok()?;
            Some(parsed.with_timezone(&Utc))
        })?),
        FieldType::Json => SqlValue::Json(value.map(|v| Box::new(v.clone()))),
        FieldType::Relation => unreachable!("relations are not columns"),
    })
}

fn convert<T>(value: Option<&Value>, f: impl Fn(&Value) -> Option<T>) -> Result<Option<T>> {
    value
        .map(|v| f(v).with_context(|| format!("{v} cannot be stored")))
        .transpose()
}

/// JSON Schema counts `1.0` as an integer, `serde_json` does not.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn as_i64(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        let float = value.as_f64()?;
        // `i64::MAX as f64` rounds up to 2^63, which is itself out of range.
        (float.fract() == 0.0 && float >= i64::MIN as f64 && float < i64::MAX as f64)
            .then_some(float as i64)
    })
}

fn as_decimal(value: &Value) -> Option<Decimal> {
    let text = value.as_number()?.to_string();
    text.parse()
        .or_else(|_| Decimal::from_scientific(&text))
        .ok()
}

/// Rewrites a value from [`to_sql`] as `SQLite` stores it. `SQLite` has no
/// decimal, timestamp or JSON type.
pub fn for_sqlite(value: SqlValue) -> SqlValue {
    match value {
        // Nothing is lost: JSON numbers are already parsed as doubles.
        SqlValue::Decimal(value) => SqlValue::Double(value.and_then(|d| d.to_f64())),
        // One fixed-width format, so that text order is time order.
        SqlValue::ChronoDateTimeUtc(value) => {
            SqlValue::String(value.map(|t| t.to_rfc3339_opts(SecondsFormat::Micros, true)))
        }
        SqlValue::Json(value) => SqlValue::String(value.map(|v| v.to_string())),
        other => other,
    }
}

/// Reads columns back as JSON.
pub trait EntryRow: Row {
    fn json(&self, kind: FieldType, column: &str) -> sqlx::Result<Value>;
    fn timestamp(&self, column: &str) -> sqlx::Result<Value>;
}

impl EntryRow for PgRow {
    fn json(&self, kind: FieldType, column: &str) -> sqlx::Result<Value> {
        Ok(match kind {
            FieldType::String
            | FieldType::Text
            | FieldType::RichText
            | FieldType::Email
            | FieldType::Uid
            | FieldType::Enumeration => self.try_get::<Option<String>, _>(column)?.into(),
            FieldType::Integer => self.try_get::<Option<i32>, _>(column)?.into(),
            FieldType::BigInteger => self.try_get::<Option<i64>, _>(column)?.into(),
            FieldType::Float => self.try_get::<Option<f64>, _>(column)?.into(),
            FieldType::Decimal => self
                .try_get::<Option<Decimal>, _>(column)?
                .and_then(|d| d.to_f64())
                .into(),
            FieldType::Boolean => self.try_get::<Option<bool>, _>(column)?.into(),
            FieldType::Date => self
                .try_get::<Option<NaiveDate>, _>(column)?
                .map(|d| d.to_string())
                .into(),
            FieldType::DateTime => self.timestamp(column)?,
            FieldType::Json => self
                .try_get::<Option<Value>, _>(column)?
                .unwrap_or(Value::Null),
            FieldType::Relation => unreachable!("relations are not columns"),
        })
    }

    fn timestamp(&self, column: &str) -> sqlx::Result<Value> {
        Ok(format_timestamp(self.try_get(column)?))
    }
}

impl EntryRow for SqliteRow {
    fn json(&self, kind: FieldType, column: &str) -> sqlx::Result<Value> {
        Ok(match kind {
            FieldType::String
            | FieldType::Text
            | FieldType::RichText
            | FieldType::Email
            | FieldType::Uid
            | FieldType::Enumeration
            | FieldType::Date => self.try_get::<Option<String>, _>(column)?.into(),
            FieldType::Integer | FieldType::BigInteger => {
                self.try_get::<Option<i64>, _>(column)?.into()
            }
            FieldType::Float | FieldType::Decimal => self.try_get::<Option<f64>, _>(column)?.into(),
            FieldType::Boolean => self.try_get::<Option<bool>, _>(column)?.into(),
            FieldType::DateTime => self.timestamp(column)?,
            FieldType::Json => self
                .try_get::<Option<Value>, _>(column)?
                .unwrap_or(Value::Null),
            FieldType::Relation => unreachable!("relations are not columns"),
        })
    }

    fn timestamp(&self, column: &str) -> sqlx::Result<Value> {
        let time = self
            .try_get::<Option<String>, _>(column)?
            .map(|text| text.parse())
            .transpose()
            .map_err(|error| sqlx::Error::ColumnDecode {
                index: column.into(),
                source: Box::new(error),
            })?;
        Ok(format_timestamp(time))
    }
}

fn format_timestamp(time: Option<DateTime<Utc>>) -> Value {
    time.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true))
        .into()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn converts_edge_case_numbers() {
        assert_eq!(as_i64(&json!(2.0)), Some(2));
        assert_eq!(as_i64(&json!(2.5)), None);
        assert_eq!(as_i64(&json!(9_223_372_036_854_775_808_u64)), None);
        assert_eq!(as_decimal(&json!(19.99)), Some("19.99".parse().unwrap()));
        assert_eq!(as_decimal(&json!(1e-7)), Some("0.0000001".parse().unwrap()));
        assert!(to_sql(FieldType::Decimal, &json!(1e300)).is_err());
    }
}
