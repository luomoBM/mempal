use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{EmbedError, Embedder, Result};

#[derive(Debug, Clone)]
pub struct ApiEmbedder {
    endpoint: String,
    model: Option<String>,
    dimensions: usize,
}

impl ApiEmbedder {
    pub fn new(endpoint: String, model: Option<String>, dimensions: usize) -> Self {
        Self {
            endpoint,
            model,
            dimensions,
        }
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    async fn post_json<T: DeserializeOwned>(
        &self,
        client: &reqwest::Client,
        body: &Value,
    ) -> Result<T> {
        client
            .post(&self.endpoint)
            .json(body)
            .send()
            .await
            .map_err(EmbedError::http("call embedding endpoint", &self.endpoint))?
            .error_for_status()
            .map_err(EmbedError::http("get ok status from", &self.endpoint))?
            .json::<T>()
            .await
            .map_err(EmbedError::http(
                "decode embedding response from",
                &self.endpoint,
            ))
    }
}

#[async_trait::async_trait]
impl Embedder for ApiEmbedder {
    async fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let client = reqwest::Client::new();
        let vectors = if self
            .endpoint
            .trim_end_matches('/')
            .ends_with("/api/embeddings")
        {
            let model = self.model().unwrap_or("nomic-embed-text");
            let mut vectors = Vec::with_capacity(texts.len());
            for text in texts {
                let resp: Value = self
                    .post_json(&client, &json!({ "model": model, "prompt": text }))
                    .await?;
                let vec = resp
                    .get("embedding")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        EmbedError::InvalidResponse(
                            "embedding response missing embedding array".into(),
                        )
                    })?
                    .iter()
                    .map(|v| {
                        v.as_f64().map(|n| n as f32).ok_or_else(|| {
                            EmbedError::InvalidResponse("embedding element was not numeric".into())
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                vectors.push(vec);
            }
            vectors
        } else {
            #[derive(Deserialize)]
            struct OpenAiResp {
                data: Vec<OpenAiItem>,
            }
            #[derive(Deserialize)]
            struct OpenAiItem {
                embedding: Vec<f32>,
            }
            let model = self.model().unwrap_or("text-embedding-3-small");
            let resp: OpenAiResp = self
                .post_json(&client, &json!({ "model": model, "input": texts }))
                .await?;
            resp.data.into_iter().map(|i| i.embedding).collect()
        };

        validate_vectors(&vectors, self.dimensions)?;
        Ok(vectors)
    }

    fn dimensions(&self) -> usize {
        self.dimensions
    }

    fn name(&self) -> &str {
        "api"
    }
}

fn validate_vectors(vectors: &[Vec<f32>], expected: usize) -> Result<()> {
    if vectors.is_empty() {
        return Err(EmbedError::EmptyVectors);
    }
    if let Some(actual) = vectors.iter().map(Vec::len).find(|&len| len != expected) {
        return Err(EmbedError::InvalidDimensions { expected, actual });
    }
    Ok(())
}
