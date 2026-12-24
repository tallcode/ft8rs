//! Lower the two fused Microsoft attention operators in ft8-nn v5 to ONNX.
//! The stored model is unchanged. Only the verified v5 graph reaches this code.
use rten_onnx::onnx::{
    AttributeProto as Attr, AttributeType, DataType, ModelProto, NodeProto as Node,
    TensorProto as Tensor,
};

fn ints(name: &str, values: &[i64]) -> Tensor {
    Tensor {
        name: Some(name.into()),
        dims: vec![values.len() as i64],
        data_type: Some(DataType::INT64),
        int64_data: values.to_vec(),
        ..Default::default()
    }
}
fn axis(n: i64) -> Attr {
    Attr {
        name: Some("axis".into()),
        i: Some(n),
        r#type: Some(AttributeType::INT),
        ..Default::default()
    }
}
fn perm(p: &[i64]) -> Attr {
    Attr {
        name: Some("perm".into()),
        ints: p.to_vec(),
        r#type: Some(AttributeType::INTS),
        ..Default::default()
    }
}

pub(super) fn expand(bytes: &[u8], heads: i64, width: i64) -> Result<Vec<u8>, String> {
    let mut model = ModelProto::parse_buf(bytes).map_err(|e| e.to_string())?;
    let g = model.graph.as_mut().ok_or("missing graph")?;
    g.initializer.extend([
        ints("nn_heads", &[0, 0, heads, width]),
        ints("nn_hidden", &[0, 0, heads * width]),
        Tensor {
            name: Some("nn_scale".into()),
            data_type: Some(DataType::FLOAT),
            float_data: vec![(width as f32).sqrt().recip()],
            dims: vec![1],
            ..Default::default()
        },
    ]);
    for node in std::mem::take(&mut g.node) {
        let fused = match node.op_type.as_deref() {
            Some("Attention") => true,
            Some("MultiHeadAttention") => false,
            _ => {
                g.node.push(node);
                continue;
            }
        };
        let out = &node.output[0];
        let mut ops = Vec::new();
        let mut add = |op: &str, inputs: &[&str], suffix: &str, attr: Option<Attr>| {
            let name = format!("{out}{suffix}");
            ops.push(Node {
                op_type: Some(op.into()),
                input: inputs.iter().map(|s| s.to_string()).collect(),
                output: vec![name.clone()],
                attribute: attr.into_iter().collect(),
                ..Default::default()
            });
            name
        };
        // v5 uses all 79 positions for keys and values. The last layer only
        // projects queries at the 58 data symbols, hence its separate bias split.
        let (src, ax) = if fused {
            let qkv = add("MatMul", &[&node.input[0], &node.input[1]], "_proj", None);
            (add("Add", &[&qkv, &node.input[2]], "_biased", None), 2)
        } else {
            (node.input[3].clone(), 0)
        };
        let names: [String; 3] = std::array::from_fn(|i| format!("{out}_part{i}"));
        let split = Node {
            op_type: Some("Split".into()),
            input: vec![src],
            output: names.to_vec(),
            attribute: vec![axis(ax)],
            ..Default::default()
        };
        let mut heads = Vec::new();
        for (i, part) in names.iter().enumerate() {
            let value = if fused {
                part.clone()
            } else {
                add("Add", &[&node.input[i], part], &format!("_bias{i}"), None)
            };
            let shaped = add(
                "Reshape",
                &[&value, "nn_heads"],
                &format!("_shape{i}"),
                None,
            );
            heads.push(add(
                "Transpose",
                &[&shaped],
                &format!("_head{i}"),
                Some(perm(if i == 1 { &[0, 2, 3, 1] } else { &[0, 2, 1, 3] })),
            ));
        }
        let scores = add("MatMul", &[&heads[0], &heads[1]], "_scores", None);
        let scaled = add("Mul", &[&scores, "nn_scale"], "_scaled", None);
        let weights = add("Softmax", &[&scaled], "_prob", Some(axis(-1)));
        let context = add("MatMul", &[&weights, &heads[2]], "_context", None);
        let axes = add("Transpose", &[&context], "_axes", Some(perm(&[0, 2, 1, 3])));
        add("Reshape", &[&axes, "nn_hidden"], "", None);
        ops.insert(if fused { 2 } else { 0 }, split);
        g.node.extend(ops);
    }
    model.write_buf().map_err(|e| e.to_string())
}
