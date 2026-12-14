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

use crate::server::compact::{PayloadShape, RenderOptions, render_payload_with_options};

/// How a typed response is rendered on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Render {
    pub(crate) shape: PayloadShape,
    pub(crate) verbose: bool,
    pub(crate) options: RenderOptions,
}

/// Single-payload tool result (`.0` is the typed value for `*_json_for_test`).
pub struct McpOut<T>(pub T, pub(crate) Render);

impl<T> McpOut<T> {
    pub fn plain(value: T) -> Self {
        Self(
            value,
            Render {
                shape: PayloadShape::Generic,
                verbose: true,
                options: RenderOptions::default(),
            },
        )
    }

    pub(crate) fn rendered(value: T, shape: PayloadShape, verbose: Option<bool>) -> Self {
        Self::rendered_with_options(value, shape, verbose, RenderOptions::default())
    }

    pub(crate) fn rendered_with_options(
        value: T,
        shape: PayloadShape,
        verbose: Option<bool>,
        options: RenderOptions,
    ) -> Self {
        Self(
            value,
            Render {
                shape,
                verbose: verbose.unwrap_or(false),
                options,
            },
        )
    }
}

impl<T: Serialize> McpOut<T> {
    pub(crate) fn into_value(self) -> Result<McpOut<Value>, rmcp::ErrorData> {
        let value = to_json_value(&self.0).map_err(|e| {
            rmcp::ErrorData::internal_error(format!("failed to serialize response: {e}"), None)
        })?;
        Ok(McpOut(value, self.1))
    }

    pub fn to_wire_text(&self) -> String {
        let rendered = if self.1.verbose {
            serde_json::to_string(&self.0)
        } else {
            to_json_value(&self.0).and_then(|v| {
                serde_json::to_string(&render_payload_with_options(
                    v,
                    self.1.shape,
                    false,
                    &self.1.options,
                ))
            })
        };
        rendered.unwrap_or_else(|e| {
            serde_json::json!({ "error": format!("failed to serialize response: {e}") }).to_string()
        })
    }
}

/// Round-trip through JSON text so `f32` fields keep short decimals instead of widening to `f64`.
pub(crate) fn to_json_value<T: Serialize>(value: &T) -> serde_json::Result<Value> {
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

/// Generic, semantics-preserving schema compression: drops `$schema`, `title`,
/// `default: null`, and integer `format` noise, and collapses nullable `type`/`anyOf`.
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
        .is_some_and(|f| f.starts_with("int") || f.starts_with("uint"))
    {
        schema.remove("format");
    }
    collapse_nullable_type(schema);

    for key in ["properties", "$defs", "definitions"] {
        if let Some(Value::Object(map)) = schema.get_mut(key) {
            map.values_mut().for_each(compress_value);
        }
    }
    for key in ["items", "additionalProperties", "not"] {
        if let Some(child) = schema.get_mut(key) {
            compress_value(child);
        }
    }
    for key in ["oneOf", "anyOf", "allOf", "prefixItems"] {
        if let Some(Value::Array(children)) = schema.get_mut(key) {
            children.iter_mut().for_each(compress_value);
        }
    }
}

fn compress_value(value: &mut Value) {
    if let Value::Object(map) = value {
        compress_schema_object(map);
    }
}

fn collapse_nullable_type(schema: &mut JsonObject) {
    let Some(Value::Array(types)) = schema.get("type") else {
        return;
    };
    if !types.iter().any(|t| t.as_str() == Some("null")) {
        return;
    }
    let mut rest: Vec<Value> = types
        .iter()
        .filter(|t| t.as_str() != Some("null"))
        .cloned()
        .collect();
    if let Some(next) = match rest.len() {
        0 => None,
        1 => Some(rest.remove(0)),
        _ => Some(Value::Array(rest)),
    } {
        schema.insert("type".into(), next);
    }
}

fn is_null_schema(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|m| m.len() == 1 && m.get("type").and_then(Value::as_str) == Some("null"))
}

fn collapse_nullable_any_of(schema: &mut JsonObject) {
    let Some(Value::Array(branches)) = schema.get("anyOf") else {
        return;
    };
    if branches.len() != 2 || !branches.iter().any(is_null_schema) {
        return;
    }
    let Some(Value::Object(inner)) = branches.iter().find(|v| !is_null_schema(v)).cloned() else {
        return;
    };
    schema.remove("anyOf");
    for (k, v) in inner {
        schema.entry(k).or_insert(v);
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
