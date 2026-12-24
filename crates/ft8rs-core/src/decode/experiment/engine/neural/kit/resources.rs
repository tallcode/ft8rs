//! Model pins and lowering taken from ft8rs 7271a73 neural/gate/mod.rs.
//! Neither receiver creates the other. Mutable histories live outside this bundle.
use super::super::model;
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path, sync::Arc};

pub(crate) struct Resources {
    pub model: Option<Arc<rten::Model>>,
    pub screen: Option<Arc<rten::Model>>,
    pub dsp: Arc<rayon::ThreadPool>,
    pub workers: usize,
}
impl Resources {
    pub fn load(path: &Path, workers: usize) -> Result<Self, String> {
        if workers == 0 || workers > rayon::max_num_threads() {
            return Err("invalid RTEN parallelism".into());
        }
        let (model, screen) = if !path.as_os_str().is_empty() {
            let model = rten::ModelOptions::default()
                .prepack_weights(true)
                .load(model::expand(&read_model(path)?, 6, 32)?)
                .map_err(|e| e.to_string())?;
            (Some(Arc::new(model)), screener(path))
        } else {
            (None, None)
        };
        // Only submit parallel DSP work. Both receiver loops, all channel
        // waits and RTen inference stay off this private pool.
        let dsp = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .thread_name(|i| format!("ft8rs-nn-dsp-{i}"))
            .build()
            .map_err(|e| e.to_string())?;

        Ok(Self {
            model,
            screen: screen.map(Arc::new),
            dsp: Arc::new(dsp),
            workers,
        })
    }
}
// The graph lowering below is specific to this exact v5 export. Do not parse
// arbitrary user graphs, even if their file names or tensor shapes match.
const V5_BYTES: usize = 10_493_573;
const V5_SHA256: &str = "ef3ee35c731b57eb7a8dfdc87a29b7bdfb6737c0acc1a87cde6aaec469ad1b6a";
const INVALID: &str = "Expected the original ft8-nn v5 ft8nn.onnx.";
const UNREADABLE: &str = "Model file missing or unreadable.";
pub(crate) fn read_model(path: &Path) -> Result<Vec<u8>, &'static str> {
    let meta = path.metadata().map_err(|_| UNREADABLE)?;
    if !meta.is_file() || meta.len() != V5_BYTES as u64 {
        return Err(INVALID);
    }
    let mut bytes = Vec::with_capacity(V5_BYTES);
    File::open(path)
        .map_err(|_| UNREADABLE)?
        .take(V5_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    if format!("{:x}", Sha256::digest(&bytes)) != V5_SHA256 {
        return Err(INVALID);
    }
    Ok(bytes)
}

pub(crate) fn screener(path: &Path) -> Option<rten::Model> {
    let file = path.with_file_name("screener.onnx");
    if !file.is_file() || file.metadata().ok()?.len() != 235979 {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(file)
        .ok()?
        .take(235980)
        .read_to_end(&mut bytes)
        .ok()?;
    if format!("{:x}", Sha256::digest(&bytes))
        != "106dbe9da9b714ea1f4bf5d51cd4dabca86965c36f09e67e4dfdac66616e8e16"
    {
        return None;
    }
    rten::ModelOptions::default()
        .prepack_weights(true)
        .load(model::expand(&bytes, 4, 12).ok()?)
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_absent_truncated_and_wrong_weights_before_parsing() {
        let path = std::env::temp_dir().join(format!("ft8rs-invalid-model-{}", std::process::id()));
        let file = File::create_new(&path).unwrap();
        assert_eq!(read_model(&path).unwrap_err(), INVALID);
        file.set_len(V5_BYTES as u64).unwrap();
        drop(file);
        assert_eq!(read_model(&path).unwrap_err(), INVALID);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read_model(&path).unwrap_err(), UNREADABLE);
    }
}
