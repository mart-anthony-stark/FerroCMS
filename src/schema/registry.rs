//! In-memory cache of every loaded collection.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, RwLock},
};

use anyhow::{Context, Result, ensure};

use super::{CollectionSchema, FieldType, parser, validator::PayloadValidator};

pub type SharedRegistry = Arc<RwLock<SchemaRegistry>>;

/// A schema together with its compiled validator.
#[derive(Debug)]
pub struct Collection {
    pub schema: CollectionSchema,
    pub validator: PayloadValidator,
}

#[derive(Debug, Default)]
pub struct SchemaRegistry {
    collections: BTreeMap<String, Arc<Collection>>,
}

impl SchemaRegistry {
    pub fn load(dir: &Path) -> Result<Self> {
        Self::new(parser::read_dir(dir)?)
    }

    pub fn new(schemas: impl IntoIterator<Item = CollectionSchema>) -> Result<Self> {
        let mut collections = BTreeMap::new();
        for schema in schemas {
            let name = schema.collection_name.clone();
            warn_unsupported(&schema);
            let validator = PayloadValidator::compile(&schema)
                .with_context(|| format!("collection \"{name}\""))?;
            let collection = Arc::new(Collection { schema, validator });
            ensure!(
                collections.insert(name.clone(), collection).is_none(),
                "collection \"{name}\" is defined more than once"
            );
        }
        Ok(Self { collections })
    }

    pub fn get(&self, name: &str) -> Option<Arc<Collection>> {
        self.collections.get(name).cloned()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Collection> {
        self.collections.values().map(Arc::as_ref)
    }

    pub fn len(&self) -> usize {
        self.collections.len()
    }

    pub fn is_empty(&self) -> bool {
        self.collections.is_empty()
    }
}

/// Phase 2 features are accepted in schema files but have no effect yet.
fn warn_unsupported(schema: &CollectionSchema) {
    let collection = &schema.collection_name;
    if schema.options.draft_and_publish {
        tracing::warn!(
            collection,
            "draftAndPublish is not implemented yet; all entries are public"
        );
    }
    for (attribute, attr) in &schema.attributes {
        if attr.kind == FieldType::Relation {
            tracing::warn!(
                collection,
                attribute,
                "relations are not implemented yet; field ignored"
            );
        }
    }
}
