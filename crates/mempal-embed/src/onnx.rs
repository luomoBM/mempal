use std::env;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ort::{session::Session, session::SessionInputValue, session::SessionOutputs, value::Tensor};
use tokenizers::{Encoding, PaddingParams, Tokenizer, TruncationParams};

use super::{EmbedError, Embedder, Result};

const EMBEDDING_DIMENSIONS: usize = 384;
const MODEL_URL: &str =
    "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/main/onnx/model.onnx";
const TOKENIZER_URL: &str =
    "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/main/tokenizer.json";
const MODEL_FILE_NAME: &str = "all-MiniLM-L6-v2.onnx";
const TOKENIZER_FILE_NAME: &str = "all-MiniLM-L6-v2-tokenizer.json";
const MAX_SEQUENCE_LENGTH: usize = 256;
const PAD_TOKEN: &str = "[PAD]";
const PAD_TOKEN_ID: u32 = 0;

#[derive(Debug)]
pub struct OnnxEmbedder {
    session: Arc<Mutex<Session>>,
    tokenizer: Arc<Mutex<Tokenizer>>,
}

impl OnnxEmbedder {
    pub async fn new_or_download() -> Result<Self> {
        let dir = env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(".mempal").join("models"))
            .unwrap_or_else(|| PathBuf::from(".mempal/models"));
        Self::new_or_download_in(dir).await
    }

    pub async fn new_or_download_in(path: impl AsRef<Path>) -> Result<Self> {
        let dir = path.as_ref().to_path_buf();
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(EmbedError::io("create model directory", &dir))?;

        let model_path = dir.join(MODEL_FILE_NAME);
        let tokenizer_path = dir.join(TOKENIZER_FILE_NAME);
        download_if_missing(&model_path, MODEL_URL).await?;
        download_if_missing(&tokenizer_path, TOKENIZER_URL).await?;

        let session = Session::builder()
            .map_err(|e| EmbedError::Runtime(format!("ONNX session builder: {e}")))?
            .commit_from_file(&model_path)
            .map_err(|e| {
                EmbedError::Runtime(format!("load ONNX model {}: {e}", model_path.display()))
            })?;
        let tokenizer = load_tokenizer(&tokenizer_path)?;

        Ok(Self {
            session: Arc::new(Mutex::new(session)),
            tokenizer: Arc::new(Mutex::new(tokenizer)),
        })
    }
}

#[async_trait::async_trait]
impl Embedder for OnnxEmbedder {
    async fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let owned: Vec<String> = texts.iter().map(|t| (*t).to_string()).collect();
        let tokenizer = Arc::clone(&self.tokenizer);
        let session = Arc::clone(&self.session);

        tokio::task::spawn_blocking(move || {
            let encoded = {
                let guard = tokenizer
                    .lock()
                    .map_err(|_| EmbedError::Runtime("tokenizer mutex poisoned".into()))?;
                guard
                    .encode_batch(owned, true)
                    .map_err(|e| EmbedError::Tokenizer(e.to_string()))?
            };
            let shape = [
                encoded.len(),
                encoded.first().map(Encoding::len).ok_or_else(|| {
                    EmbedError::Runtime(
                        "tokenizer returned no encodings for non-empty input".into(),
                    )
                })?,
            ];
            let input_ids = flatten_i64(&encoded, Encoding::get_ids);
            let attention_mask = flatten_i64(&encoded, Encoding::get_attention_mask);
            let token_type_ids = flatten_i64(&encoded, Encoding::get_type_ids);

            let mut session = session
                .lock()
                .map_err(|_| EmbedError::Runtime("onnx session mutex poisoned".into()))?;
            let needs_types = session
                .inputs()
                .iter()
                .any(|i| i.name() == "token_type_ids");

            let mut inputs = vec![
                ("input_ids", tensor_2d(shape, input_ids)?),
                ("attention_mask", tensor_2d(shape, attention_mask.clone())?),
            ];
            if needs_types {
                inputs.push(("token_type_ids", tensor_2d(shape, token_type_ids)?));
            }

            let outputs = session.run(inputs).map_err(|e| {
                EmbedError::Runtime(format!("failed to run ONNX embedding session: {e}"))
            })?;
            extract_embeddings(outputs, &attention_mask, shape[1])
        })
        .await
        .map_err(EmbedError::WorkerPanic)?
    }

    fn dimensions(&self) -> usize {
        EMBEDDING_DIMENSIONS
    }

    fn name(&self) -> &str {
        "onnx"
    }
}

fn flatten_i64(encoded: &[Encoding], f: impl Fn(&Encoding) -> &[u32]) -> Vec<i64> {
    encoded
        .iter()
        .flat_map(|e| f(e).iter().map(|&v| i64::from(v)))
        .collect()
}

fn tensor_2d(shape: [usize; 2], data: Vec<i64>) -> Result<SessionInputValue<'static>> {
    Tensor::<i64>::from_array((shape, data.into_boxed_slice()))
        .map(Into::into)
        .map_err(|e| EmbedError::Runtime(e.to_string()))
}

async fn download_if_missing(path: &Path, url: &str) -> Result<()> {
    if tokio::fs::try_exists(path)
        .await
        .map_err(EmbedError::io("check existence of", path))?
    {
        return Ok(());
    }
    let bytes = reqwest::get(url)
        .await
        .map_err(EmbedError::http("download", url))?
        .error_for_status()
        .map_err(EmbedError::http("download status from", url))?
        .bytes()
        .await
        .map_err(EmbedError::http("read download body from", url))?;

    let tmp = path.with_extension("tmp");
    tokio::fs::write(&tmp, &bytes)
        .await
        .map_err(EmbedError::io("write", &tmp))?;
    tokio::fs::rename(&tmp, path)
        .await
        .map_err(EmbedError::io("rename into", path))?;
    Ok(())
}

fn load_tokenizer(path: &Path) -> Result<Tokenizer> {
    let mut tok = Tokenizer::from_file(path).map_err(|e| EmbedError::Tokenizer(e.to_string()))?;
    let pad_id = tok.token_to_id(PAD_TOKEN).unwrap_or(PAD_TOKEN_ID);
    tok.with_padding(Some(PaddingParams {
        pad_id,
        pad_token: PAD_TOKEN.into(),
        ..PaddingParams::default()
    }));
    tok.with_truncation(Some(TruncationParams {
        max_length: MAX_SEQUENCE_LENGTH,
        ..TruncationParams::default()
    }))
    .map_err(|e| EmbedError::Tokenizer(e.to_string()))?;
    Ok(tok)
}

fn extract_embeddings(
    outputs: SessionOutputs<'_>,
    attention_mask: &[i64],
    sequence_length: usize,
) -> Result<Vec<Vec<f32>>> {
    let (value, allow_3d) = if outputs.contains_key("sentence_embedding") {
        (&outputs["sentence_embedding"], false)
    } else if outputs.contains_key("embeddings") {
        (&outputs["embeddings"], false)
    } else {
        (&outputs[0], true)
    };
    let array = value
        .try_extract_array::<f32>()
        .map_err(|e| EmbedError::Runtime(e.to_string()))?;
    let shape = array.shape();
    let data: Vec<f32> = array.iter().copied().collect();

    match *shape {
        [batch, dim] => {
            check_dim(dim)?;
            Ok(data.chunks(dim).take(batch).map(<[f32]>::to_vec).collect())
        }
        [batch, tokens, dim] if allow_3d => {
            check_dim(dim)?;
            if tokens != sequence_length {
                return Err(EmbedError::InvalidResponse(format!(
                    "token embedding length mismatch: model returned {tokens}, tokenizer produced {sequence_length}"
                )));
            }
            let mut results = Vec::with_capacity(batch);
            for b in 0..batch {
                let mut pooled = vec![0.0_f32; dim];
                let mut count = 0.0_f32;
                for t in 0..tokens {
                    if attention_mask
                        .get(b * sequence_length + t)
                        .copied()
                        .unwrap_or(0)
                        == 0
                    {
                        continue;
                    }
                    let offset = (b * tokens + t) * dim;
                    for (slot, &val) in pooled.iter_mut().zip(&data[offset..offset + dim]) {
                        *slot += val;
                    }
                    count += 1.0;
                }
                if count == 0.0 {
                    return Err(EmbedError::InvalidResponse(
                        "encountered sequence with no attended tokens".into(),
                    ));
                }
                let norm: f32 = pooled
                    .iter_mut()
                    .map(|v| {
                        *v /= count;
                        *v * *v
                    })
                    .sum::<f32>()
                    .sqrt();
                if norm > 0.0 {
                    pooled.iter_mut().for_each(|v| *v /= norm);
                }
                results.push(pooled);
            }
            Ok(results)
        }
        _ => Err(EmbedError::InvalidResponse(format!(
            "unexpected ONNX output shape: {shape:?}"
        ))),
    }
}

fn check_dim(actual: usize) -> Result<()> {
    if actual != EMBEDDING_DIMENSIONS {
        return Err(EmbedError::InvalidDimensions {
            expected: EMBEDDING_DIMENSIONS,
            actual,
        });
    }
    Ok(())
}
