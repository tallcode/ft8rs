//! Numeric gbtree reader for ft8-ml candidate-screening/train.py.
//! The live plan has no tree weights and uses native ordering.
//! The score ranks a pre-FEC candidate. It cannot validate a decoded message.

use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub(crate) const SHA256: &str = "ad1c1feed021e1cba6f38abf7559f69bcfa7eef3c7040bc2d70123f2368c90bd";
pub(crate) const TREE_COUNT: usize = 200;
const MODEL_BYTES: usize = 381_219;

pub(crate) fn model() -> Result<&'static Model, String> {
    Err("tree ranking unavailable".into())
}
pub(crate) struct Model {
    trees: Vec<Box<[Node]>>,
}

#[derive(Clone, Copy)]
enum Node {
    Leaf(f32),
    Split {
        feature: u8,
        threshold: f32,
        left: u8,
        right: u8,
        default_left: bool,
    },
}

impl Model {
    fn load(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() != MODEL_BYTES || format!("{:x}", Sha256::digest(bytes)) != SHA256 {
            return Err("unexpected XGBoost model size or SHA-256".into());
        }
        Self::parse(&serde_json::from_slice(bytes).map_err(|e| e.to_string())?)
    }

    fn parse(root: &Value) -> Result<Self, String> {
        let learner = &root["learner"];
        let params = &learner["learner_model_param"];
        let booster = &learner["gradient_booster"];
        if root["version"] != json!([3, 4, 1])
            || learner["objective"]["name"] != "binary:logistic"
            || booster["name"] != "gbtree"
            || params["num_feature"] != "29"
            || params["num_class"] != "0"
            || params["num_target"] != "1"
            || params["base_score"] != "[5E-1]"
            || learner["feature_names"] != json!([])
            || learner["feature_types"] != json!([])
        {
            return Err("unsupported XGBoost version, objective or feature schema".into());
        }
        let ensemble = &booster["model"];
        let params = &ensemble["gbtree_model_param"];
        let trees = ensemble["trees"]
            .as_array()
            .ok_or("missing XGBoost trees")?;
        if trees.len() != TREE_COUNT
            || params["num_trees"].as_str() != Some(TREE_COUNT.to_string().as_str())
            || params["num_parallel_tree"] != "1"
            || ensemble["tree_info"] != json!(vec![0; TREE_COUNT])
            || ensemble["iteration_indptr"] != json!((0..=TREE_COUNT).collect::<Vec<_>>())
        {
            return Err("expected one binary tree per boosting iteration".into());
        }
        let trees = trees
            .iter()
            .enumerate()
            .map(|(id, tree)| {
                RawTree::deserialize(tree)
                    .map_err(|e| e.to_string())
                    .and_then(|raw| raw.compile(id))
                    .map_err(|e| format!("XGBoost tree {id}: {e}"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { trees })
    }

    pub(crate) fn score(&self, row: &[f32; 29]) -> f32 {
        // logit(base_score = 0.5) = 0. The exported leaves already include eta.
        let mut margin = 0.0_f32;
        for tree in &self.trees {
            let mut index = 0;
            loop {
                match tree[index as usize] {
                    Node::Leaf(weight) => {
                        margin += weight;
                        break;
                    }
                    Node::Split {
                        feature,
                        threshold,
                        left,
                        right,
                        default_left,
                    } => {
                        let value = row[feature as usize];
                        let go_left = if value.is_nan() {
                            default_left
                        } else {
                            value < threshold
                        };
                        index = if go_left { left } else { right };
                    }
                }
            }
        }
        1.0 / (1.0 + (-margin).min(88.7).exp() + 1e-16)
    }
}

#[derive(Deserialize)]
struct RawTree {
    id: usize,
    tree_param: Value,
    left_children: Vec<i16>,
    right_children: Vec<i16>,
    parents: Vec<i32>,
    default_left: Vec<u8>,
    split_type: Vec<u8>,
    split_indices: Vec<u8>,
    split_conditions: Vec<f32>,
}

impl RawTree {
    fn compile(self, id: usize) -> Result<Box<[Node]>, String> {
        let n = self.split_conditions.len();
        let lengths = [
            self.left_children.len(),
            self.right_children.len(),
            self.parents.len(),
            self.default_left.len(),
            self.split_type.len(),
            self.split_indices.len(),
        ];
        if self.id != id
            || n == 0
            || n > 256
            || lengths.iter().any(|&len| len != n)
            || self.tree_param["num_nodes"].as_str() != Some(n.to_string().as_str())
            || self.tree_param["num_feature"] != "29"
            || self.tree_param["size_leaf_vector"] != "1"
            || self.tree_param["num_deleted"] != "0"
            || self.parents[0] != i32::MAX
        {
            return Err("invalid node dimensions or tree metadata".into());
        }
        let mut nodes = Vec::with_capacity(n);
        let mut reached = vec![false; n];
        reached[0] = true;
        for i in 0..n {
            let value = self.split_conditions[i];
            let feature = self.split_indices[i];
            if !reached[i]
                || !value.is_finite()
                || feature >= 29
                || self.split_type[i] != 0
                || self.default_left[i] > 1
            {
                return Err(format!("invalid numeric node {i}"));
            }
            let (left, right) = (self.left_children[i], self.right_children[i]);
            if (left, right) == (-1, -1) {
                nodes.push(Node::Leaf(value));
                continue;
            }
            // The pinned export orders children after their parent. Requiring that
            // plus exactly one incoming edge rules out cycles and shared subtrees.
            for child in [left, right] {
                let child = child as usize;
                if child >= n || child <= i || reached[child] || self.parents[child] != i as i32 {
                    return Err(format!("invalid child of node {i}"));
                }
                reached[child] = true;
            }
            nodes.push(Node::Split {
                feature,
                threshold: value,
                left: left as u8,
                right: right as u8,
                default_left: self.default_left[i] == 1,
            });
        }
        Ok(nodes.into_boxed_slice())
    }
}
