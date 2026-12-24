//! v5 batch contract used by both searches and the external v5 mapper.
//! Source: ft8rs 7271a73 neural::infer. The tiled implementation is B14.
use rten_tensor::{prelude::*, Tensor, TensorView};

pub(crate) type Infer =
    fn(&rten::Model, &rten::RunOptions, &[f32], usize) -> Result<Vec<f32>, String>;
const FEATURES: usize = 79 * 48;

fn shape(x: &[f32], width: usize) -> Result<usize, String> {
    if !x.len().is_multiple_of(FEATURES) || !matches!(width, 1 | 174) {
        return Err("Expected v5 features [n,79,48] and width 1 or 174".into());
    }
    Ok(x.len() / FEATURES)
}
fn unpack(output: Tensor<f32>, len: usize) -> Result<Vec<f32>, String> {
    if output.len() != len {
        return Err("Unexpected v5 output size".into());
    }
    let v = output.to_vec();
    if !v.iter().all(|x| x.is_finite()) {
        return Err("Non-finite v5 outputs".into());
    }
    Ok(v)
}

pub(crate) fn direct(
    model: &rten::Model,
    opts: &rten::RunOptions,
    x: &[f32],
    width: usize,
) -> Result<Vec<f32>, String> {
    let n = shape(x, width)?;

    if n == 0 {
        return Ok(Vec::new());
    }
    // One pinned v5 and screener per process. The executable, weights,
    // backend and worker count are checked when importing a parent slot.
    let y = cached("rten.v5.direct", x, width, || {
        let input = TensorView::from_data(&[n, 79, 48], x);
        let out = model
            .run_one(input.into(), Some(opts.clone()))
            .map_err(|e| e.to_string())?;
        unpack(out.try_into().map_err(|e| format!("{e}"))?, n * width)
    })?;
    #[cfg(any(test, feature = "receiver-lab"))]
    crate::capture::inference(x, &y, width, "rten.v5.direct");
    Ok(y)
}

/// Sized chunks bound intermediate activations. Preserve order and never
/// compact rejected rows here. The caller owns its candidate indices.
pub(crate) fn tiled(
    model: &rten::Model,
    opts: &rten::RunOptions,
    x: &[f32],
    width: usize,
) -> Result<Vec<f32>, String> {
    let n = shape(x, width)?;

    let (&[input], &[output]) = (model.input_ids(), model.output_ids()) else {
        return Err("v5 requires one input and one output".into());
    };
    let mut result = Vec::with_capacity(n * width);
    let rows = if width == 1 { 32 } else { 16 };
    for part in x.chunks(rows * FEATURES) {
        let size = part.len() / FEATURES;
        let values = cached("rten.v5.tiled", part, width, || {
            let view = TensorView::from_data(&[size, 79, 48], part);
            let [tensor] = model
                .run_n(vec![(input, view.into())], [output], Some(opts.clone()))
                .map_err(|e| e.to_string())?;
            unpack(tensor.try_into().map_err(|e| format!("{e}"))?, size * width)
        })?;
        #[cfg(any(test, feature = "receiver-lab"))]
        crate::capture::inference(part, &values, width, "rten.v5.tiled");
        result.extend(values);
    }
    Ok(result)
}

fn cached(
    tag: &'static str,
    x: &[f32],
    width: usize,
    call: impl FnOnce() -> Result<Vec<f32>, String>,
) -> Result<Vec<f32>, String> {
    if crate::live::direct(tag) {
        let out = call()?;
        if out.len() != x.len() / FEATURES * width {
            return Err("bad v5 cache shape".into());
        }
        return Ok(out);
    }
    let input = x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
    let (out, _) = crate::reuse::try_compute(tag, &[&width.to_le_bytes(), &input], || {
        Ok(call()?.iter().flat_map(|v| v.to_le_bytes()).collect())
    })?;
    if out.len() != x.len() / FEATURES * width * 4 {
        return Err("bad v5 cache shape".into());
    }
    Ok(out
        .as_chunks::<4>()
        .0
        .iter()
        .map(|s| f32::from_le_bytes(*s))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b14_tensor_contract_refuses_incomplete_or_nonfinite_output() {
        assert!(shape(&[0.; FEATURES - 1], 174).is_err());
        assert!(shape(&[0.; FEATURES], 77).is_err());
        assert_eq!(shape(&[0.; FEATURES], 174), Ok(1));
        assert!(unpack(Tensor::from_data(&[1], vec![f32::NAN]), 1).is_err());
    }
}
