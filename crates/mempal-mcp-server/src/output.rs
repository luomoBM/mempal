//! Tool result framing and input-schema compression (P118, P119).
//!
//! `McpOut<T>` replaces `rmcp::Json<T>`: it emits exactly one compact JSON text
//! content block and never `structuredContent`. rmcp-macros 1.3 only derives an
//! `outputSchema` when the handler's return type ends in `Json`, so using a
//! differently named wrapper also removes every `outputSchema` from `tools/list`.

use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{Content, IntoContents, JsonObject};
use serde::Serialize;
use serde_json::Value;

use crate::server::compact::{PayloadShape, render_payload};

/// How a typed response is rendered on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Render {
    pub(crate) shape: PayloadShape,
    pub(crate) verbose: bool,
}

impl Render {
    const PLAIN: Self = Self {
        shape: PayloadShape::Generic,
        verbose: true,
    };
}

/// Single-payload tool result. `.0` is always the full typed value, so
/// `*_json_for_test` helpers keep returning the typed DTO.
pub struct McpOut<T>(pub T, pub(crate) Render);

impl<T> McpOut<T> {
    /// Emit the value exactly as serialized, with no pruning.
    pub fn plain(value: T) -> Self {
        Self(value, Render::PLAIN)
    }

    /// Emit the value through the P119 renderer for `shape`.
    pub(crate) fn rendered(value: T, shape: PayloadShape, verbose: Option<bool>) -> Self {
        Self(
            value,
            Render {
                shape,
                verbose: verbose.unwrap_or(false),
            },
        )
    }
}

impl<T: Serialize> McpOut<T> {
    /// Type-erase into a JSON value while keeping the render settings.
    pub(crate) fn into_value(self) -> Result<McpOut<Value>, rmcp::ErrorData> {
        let value = to_json_value(&self.0).map_err(|error| {
            rmcp::ErrorData::internal_error(format!("failed to serialize response: {error}"), None)
        })?;
        Ok(McpOut(value, self.1))
    }

    /// Final wire text for this result.
    pub fn to_wire_text(&self) -> String {
        let rendered = if self.1.verbose {
            serde_json::to_string(&self.0)
        } else {
            to_json_value(&self.0).and_then(|value| {
                serde_json::to_string(&render_payload(value, self.1.shape, false))
            })
        };
        rendered.unwrap_or_else(|error| {
            serde_json::json!({ "error": format!("failed to serialize response: {error}") })
                .to_string()
        })
    }
}

/// Serialize through text so `f32` fields keep their short decimal form
/// (`serde_json::to_value` would widen them to 17-digit `f64` values).
fn to_json_value<T: Serialize>(value: &T) -> serde_json::Result<Value> {
    // Round-trip through JSON text to preserve short f32 decimals instead of widening to f64.
    serde_json::from_str(&serde_json::to_string(value)?)
}

impl<T: Serialize> IntoContents for McpOut<T> {
    fn into_contents(self) -> Vec<Content> {
        vec![Content::text(self.to_wire_text())]
    }
}

/// Compress every advertised input schema once, at router construction.
pub(crate) fn compress_router<S>(mut router: ToolRouter<S>) -> ToolRouter<S> {
    for route in router.map.values_mut() {
        let mut schema = (*route.attr.input_schema).clone();
        compress_schema_object(&mut schema);
        route.attr.input_schema = Arc::new(schema);
    }
    router
}

/// Generic, semantics-preserving schema compression.
///
/// Removes `$schema`, `title`, `default: null` and integer `format` values,
/// collapses `type: [X, "null"]` and `anyOf: [S, {type: null}]`, and recurses
/// into `properties`, `items`, `$defs`/`definitions`, `oneOf`, `anyOf`, `allOf`.
/// `required` and enum value sets are never touched.
pub(crate) fn compress_schema_object(schema: &mut JsonObject) {
    collapse_nullable_any_of(schema);
    schema.remove("$schema");
    schema.remove("title");
    if schema.get("default").is_some_and(Value::is_null) {
        schema.remove("default");
    }
    if schema
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(is_integer_format)
    {
        schema.remove("format");
    }
    collapse_nullable_type(schema);

    for key in ["properties", "$defs", "definitions"] {
        if let Some(Value::Object(map)) = schema.get_mut(key) {
            for child in map.values_mut() {
                compress_value(child);
            }
        }
    }
    for key in ["items", "additionalProperties", "not"] {
        if let Some(child) = schema.get_mut(key) {
            compress_value(child);
        }
    }
    for key in ["oneOf", "anyOf", "allOf", "prefixItems"] {
        if let Some(Value::Array(children)) = schema.get_mut(key) {
            for child in children {
                compress_value(child);
            }
        }
    }
}

fn compress_value(value: &mut Value) {
    if let Value::Object(map) = value {
        compress_schema_object(map);
    }
}

fn is_integer_format(format: &str) -> bool {
    format.starts_with("int") || format.starts_with("uint")
}

fn collapse_nullable_type(schema: &mut JsonObject) {
    let Some(Value::Array(types)) = schema.get("type") else {
        return;
    };
    if !types.iter().any(|item| item.as_str() == Some("null")) {
        return;
    }
    let mut remaining: Vec<Value> = types
        .iter()
        .filter(|item| item.as_str() != Some("null"))
        .cloned()
        .collect();
    match remaining.len() {
        0 => {}
        1 => {
            schema.insert("type".to_string(), remaining.remove(0));
        }
        _ => {
            schema.insert("type".to_string(), Value::Array(remaining));
        }
    }
}

fn is_null_schema(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() == 1 && map.get("type").and_then(Value::as_str) == Some("null")
    })
}

fn collapse_nullable_any_of(schema: &mut JsonObject) {
    let Some(Value::Array(branches)) = schema.get("anyOf") else {
        return;
    };
    if branches.len() != 2 || !branches.iter().any(is_null_schema) {
        return;
    }
    let Some(Value::Object(inner)) = branches.iter().find(|item| !is_null_schema(item)).cloned()
    else {
        return;
    };
    schema.remove("anyOf");
    for (key, value) in inner {
        schema.entry(key).or_insert(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> JsonObject {
        match value {
            Value::Object(map) => map,
            other => panic!("expected object, got {other}"),
        }
    }

    #[test]
    fn test_compress_schema_drops_noise_and_collapses_nullables() {
        let mut schema = object(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "SearchRequest",
            "type": "object",
            "properties": {
                "wing": {"type": ["string", "null"], "default": null, "description": "w"},
                "top_k": {"type": ["integer", "null"], "format": "uint", "minimum": 0},
                "mode": {"anyOf": [{"$ref": "#/$defs/Mode"}, {"type": "null"}]}
            },
            "required": ["wing"],
            "$defs": {"Mode": {"title": "Mode", "type": "string", "enum": ["a", "b"]}}
        }));
        compress_schema_object(&mut schema);
        let value = Value::Object(schema);
        assert_eq!(
            value,
            json!({
                "type": "object",
                "properties": {
                    "wing": {"type": "string", "description": "w"},
                    "top_k": {"type": "integer", "minimum": 0},
                    "mode": {"$ref": "#/$defs/Mode"}
                },
                "required": ["wing"],
                "$defs": {"Mode": {"type": "string", "enum": ["a", "b"]}}
            })
        );
    }
}
