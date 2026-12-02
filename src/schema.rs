// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Schema and index settings. A schema declares text fields (with BM25
//! boosts), numeric fields (for range queries), and the default field used by
//! unqualified query terms. Every other JSON key on a document is kept as
//! stored-only data in the document store.

use crate::bm25::Bm25;
use crate::error::{Result, SeekError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn one() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextField {
    pub name: String,
    #[serde(default = "one")]
    pub boost: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Schema {
    pub text_fields: Vec<TextField>,
    #[serde(default)]
    pub numeric_fields: Vec<String>,
    #[serde(default)]
    pub default_field: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexSettings {
    pub schema: Schema,
    #[serde(default = "yes")]
    pub stop_words: bool,
    #[serde(default = "yes")]
    pub stem: bool,
    #[serde(default)]
    pub bm25: Bm25,
}

fn yes() -> bool {
    true
}

impl Default for IndexSettings {
    fn default() -> Self {
        IndexSettings {
            schema: Schema {
                text_fields: vec![TextField {
                    name: "body".to_string(),
                    boost: 1.0,
                }],
                numeric_fields: Vec::new(),
                default_field: Some("body".to_string()),
            },
            stop_words: true,
            stem: true,
            bm25: Bm25::default(),
        }
    }
}

impl IndexSettings {
    pub fn new(schema: Schema, stop_words: bool, stem: bool, bm25: Bm25) -> Result<Self> {
        schema.validate()?;
        let settings = IndexSettings {
            schema,
            stop_words,
            stem,
            bm25,
        };
        settings.validate()?;
        Ok(settings)
    }

    pub fn tokenizer(&self) -> crate::tokenizer::Tokenizer {
        crate::tokenizer::Tokenizer::new(self.stop_words, self.stem)
    }

    pub fn validate(&self) -> Result<()> {
        self.schema.validate()?;
        if !(self.bm25.k1 >= 0.0 && self.bm25.k1.is_finite()) {
            return Err(SeekError::InvalidArgument(
                "bm25.k1 must be a finite number >= 0".into(),
            ));
        }
        if !(0.0..=1.0).contains(&self.bm25.b) {
            return Err(SeekError::InvalidArgument(
                "bm25.b must be within [0, 1]".into(),
            ));
        }
        Ok(())
    }
}

impl Schema {
    pub fn new(
        text: Vec<(String, f32)>,
        numeric: Vec<String>,
        default_field: Option<String>,
    ) -> Result<Schema> {
        let schema = Schema {
            text_fields: text
                .into_iter()
                .map(|(name, boost)| TextField { name, boost })
                .collect(),
            numeric_fields: numeric,
            default_field,
        };
        schema.validate()?;
        Ok(schema)
    }

    pub fn validate(&self) -> Result<()> {
        if self.text_fields.is_empty() {
            return Err(SeekError::Schema(
                "at least one text field is required".into(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for f in &self.text_fields {
            if f.name.is_empty() || f.name == "id" {
                return Err(SeekError::Schema(format!(
                    "invalid text field name {:?}",
                    f.name
                )));
            }
            if !seen.insert(f.name.clone()) {
                return Err(SeekError::Schema(format!("duplicate field {:?}", f.name)));
            }
            if !(f.boost >= 0.0 && f.boost.is_finite()) {
                return Err(SeekError::Schema(format!(
                    "field {:?} has an invalid boost",
                    f.name
                )));
            }
        }
        for n in &self.numeric_fields {
            if !seen.insert(n.clone()) {
                return Err(SeekError::Schema(format!("duplicate field {:?}", n)));
            }
        }
        if let Some(d) = &self.default_field {
            if self.text_index(d).is_none() {
                return Err(SeekError::Schema(format!(
                    "default field {d:?} is not a text field"
                )));
            }
        }
        Ok(())
    }

    pub fn text_index(&self, name: &str) -> Option<usize> {
        self.text_fields.iter().position(|f| f.name == name)
    }

    pub fn numeric_index(&self, name: &str) -> Option<usize> {
        self.numeric_fields.iter().position(|f| f == name)
    }

    pub fn default_field(&self) -> &str {
        self.default_field
            .as_deref()
            .unwrap_or(&self.text_fields[0].name)
    }

    pub fn total_columns(&self) -> usize {
        self.text_fields.len() + self.numeric_fields.len() + 1
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldValue {
    Text(String),
    Number(f64),
}

/// A parsed document: schema fields in schema order (`None` when absent) plus
/// every non-schema key as stored-only JSON.
#[derive(Clone, Debug, PartialEq)]
pub struct InputDocument {
    pub id: u32,
    pub fields: Vec<Option<FieldValue>>,
    pub extra: Value,
}

impl InputDocument {
    pub fn text(&self, _schema: &Schema, index: usize) -> Option<&str> {
        match self.fields.get(index) {
            Some(Some(FieldValue::Text(t))) => Some(t.as_str()),
            _ => None,
        }
    }
}

impl Schema {
    pub fn parse_document(&self, value: &Value) -> Result<InputDocument> {
        let obj = value
            .as_object()
            .ok_or_else(|| SeekError::Document(0, "document must be a JSON object".to_string()))?;
        let id = match obj.get("id").and_then(Value::as_u64) {
            Some(id) if id <= u64::from(u32::MAX) => id as u32,
            _ => {
                return Err(SeekError::Document(
                    0,
                    "document requires an unsigned integer \"id\" below 2^32".to_string(),
                ))
            }
        };
        let mut fields = Vec::with_capacity(self.total_columns());
        for f in &self.text_fields {
            let v = match obj.get(&f.name) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(FieldValue::Text(s.clone())),
                Some(_) => {
                    return Err(SeekError::Document(
                        u64::from(id),
                        format!(
                            "field {:?} is declared text but holds a non-string value",
                            f.name
                        ),
                    ))
                }
            };
            fields.push(v);
        }
        for n in &self.numeric_fields {
            let v = match obj.get(n) {
                None | Some(Value::Null) => None,
                Some(Value::Number(num)) => match num.as_f64() {
                    Some(x) if x.is_finite() => Some(FieldValue::Number(x)),
                    _ => {
                        return Err(SeekError::Document(
                            u64::from(id),
                            format!("field {n:?} must be a finite number"),
                        ))
                    }
                },
                Some(_) => {
                    return Err(SeekError::Document(
                        u64::from(id),
                        format!("field {n:?} is declared numeric but holds a non-number value"),
                    ))
                }
            };
            fields.push(v);
        }
        let extra: serde_json::Map<String, Value> = obj
            .iter()
            .filter(|(k, _)| {
                k.as_str() != "id"
                    && self.text_index(k).is_none()
                    && self.numeric_index(k).is_none()
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Ok(InputDocument {
            id,
            fields,
            extra: Value::Object(extra),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Schema {
        Schema::new(
            vec![("title".to_string(), 2.0), ("body".to_string(), 1.0)],
            vec!["year".to_string()],
            Some("body".to_string()),
        )
        .unwrap()
    }

    #[test]
    fn parses_fields_types_and_extras() {
        let s = schema();
        let doc = s
            .parse_document(
                &json!({"id": 7, "title": "T", "body": "B", "year": 1999.5, "tags": ["x"]}),
            )
            .unwrap();
        assert_eq!(doc.id, 7);
        assert_eq!(doc.text(&s, 0), Some("T"));
        assert_eq!(doc.fields[2], Some(FieldValue::Number(1999.5)));
        assert_eq!(doc.extra, json!({"tags": ["x"]}));
        let partial = s.parse_document(&json!({"id": 1})).unwrap();
        assert!(partial.fields.iter().all(|f| f.is_none()));
        assert_eq!(partial.extra, json!({}));
    }

    #[test]
    fn rejects_bad_documents() {
        let s = schema();
        assert!(s.parse_document(&json!({"title": "x"})).is_err());
        assert!(s.parse_document(&json!({"id": -1})).is_err());
        assert!(s.parse_document(&json!({"id": 1, "year": "old"})).is_err());
        assert!(s.parse_document(&json!({"id": 1, "title": 5})).is_err());
        assert!(s.parse_document(&json!("not an object")).is_err());
    }

    #[test]
    fn schema_validation() {
        assert!(Schema::new(vec![], vec![], None).is_err());
        assert!(Schema::new(vec![("id".into(), 1.0)], vec![], None).is_err());
        assert!(Schema::new(vec![("a".into(), 1.0), ("a".into(), 1.0)], vec![], None).is_err());
        assert!(Schema::new(vec![("a".into(), 1.0)], vec!["a".into()], None).is_err());
        assert!(Schema::new(vec![("a".into(), 1.0)], vec![], Some("b".into())).is_err());
        let s = Schema::new(vec![("a".into(), 1.0)], vec![], None).unwrap();
        assert_eq!(s.default_field(), "a");
        assert_eq!(s.total_columns(), 2);
        let bad_bm25 = IndexSettings::new(s.clone(), true, true, Bm25 { k1: 1.2, b: 1.5 });
        assert!(bad_bm25.is_err());
    }
}
