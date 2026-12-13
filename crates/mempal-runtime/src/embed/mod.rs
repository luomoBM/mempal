#![warn(clippy::all)]

use async_trait::async_trait;

use crate::core::config::Config;

#[cfg(feature = "model2vec")]
pub use mempal_embed::model2vec;
#[cfg(feature = "onnx")]
pub use mempal_embed::onnx;
pub use mempal_embed::{EmbedError, Embedder, EmbedderFactory, Result, api};

pub const DEFAULT_API_DIMENSIONS: usize = 384;

#[derive(Clone)]
pub struct ConfiguredEmbedderFactory {
    config: Config,
}

impl ConfiguredEmbedderFactory {
    pub fn new(config: Config) -> Self {
        Self { config }
    }
}

#[async_trait]
impl EmbedderFactory for ConfiguredEmbedderFactory {
    async fn build(&self) -> Result<Box<dyn Embedder>> {
        let e = &self.config.embed;
        match e.backend.as_str() {
            #[cfg(feature = "model2vec")]
            "model2vec" => Ok(Box::new(model2vec::Model2VecEmbedder::new(
                e.model
                    .as_deref()
                    .unwrap_or("minishlab/potion-multilingual-128M"),
            )?)),
            #[cfg(feature = "onnx")]
            "onnx" => Ok(Box::new(onnx::OnnxEmbedder::new_or_download().await?)),
            "api" => Ok(Box::new(api::ApiEmbedder::new(
                e.api_endpoint
                    .clone()
                    .unwrap_or_else(|| "http://localhost:11434/api/embeddings".to_string()),
                e.api_model.clone(),
                e.dimensions.unwrap_or(DEFAULT_API_DIMENSIONS),
            ))),
            other => Err(EmbedError::UnsupportedBackend(other.to_string())),
        }
    }
}
