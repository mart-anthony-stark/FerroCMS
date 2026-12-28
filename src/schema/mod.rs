//! Content-type definitions, as written in `schemas/*.json`.

pub mod parser;
pub mod registry;
pub mod validator;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

/// Columns Ferro manages itself; attributes may not use these names.
pub const RESERVED_ATTRIBUTES: [&str; 4] = ["id", "created_at", "updated_at", "published_at"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollectionSchema {
    pub collection_name: String,
    pub singular_name: String,
    pub display_name: String,
    #[serde(default)]
    pub options: CollectionOptions,
    pub attributes: IndexMap<String, AttributeDef>,
}

impl CollectionSchema {
    /// Attributes stored as a column on the collection's own table.
    /// Relations are parsed but not stored until foreign keys are implemented.
    pub fn columns(&self) -> impl Iterator<Item = (&str, &AttributeDef)> {
        self.attributes
            .iter()
            .filter(|(_, attr)| attr.kind != FieldType::Relation)
            .map(|(name, attr)| (name.as_str(), attr))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct CollectionOptions {
    pub timestamps: bool,
    pub draft_and_publish: bool,
}

impl Default for CollectionOptions {
    fn default() -> Self {
        Self {
            timestamps: true,
            draft_and_publish: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Text,
    RichText,
    Email,
    Uid,
    Enumeration,
    Integer,
    BigInteger,
    Float,
    Decimal,
    Boolean,
    Date,
    DateTime,
    Json,
    Relation,
}

impl FieldType {
    pub fn is_textual(self) -> bool {
        matches!(
            self,
            Self::String | Self::Text | Self::RichText | Self::Email | Self::Uid
        )
    }

    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            Self::Integer | Self::BigInteger | Self::Float | Self::Decimal
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RelationKind {
    OneToOne,
    ManyToOne,
    ManyToMany,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttributeDef {
    #[serde(rename = "type")]
    pub kind: FieldType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub unique: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<Number>,
    /// Allowed values of an `enumeration`.
    #[serde(rename = "enum", skip_serializing_if = "Option::is_none")]
    pub variants: Option<Vec<String>>,
    /// Attribute a `uid` is generated from when the client omits it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation: Option<RelationKind>,
    /// Collection a `relation` points to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}
