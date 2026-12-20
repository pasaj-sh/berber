//! Faces in a frame, found by YuNet run through tract. Everything that touches tract is in
//! this file.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use tract_onnx::prelude::{
    Datum, Framework, InferenceFact, InferenceModel, InferenceModelExt, IntoRunnable, Tensor,
    TypedRunnableModel, tvec,
};

use super::Rgb;
use crate::{Error, Result};

/// YuNet looks at the picture in cells of these sizes.
const STRIDES: [usize; 3] = [8, 16, 32];
/// Two faces sharing more than this are one face found twice.
const SAME_FACE: f32 = 0.3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub score: f32,
}

impl Face {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    fn iou(&self, other: &Face) -> f32 {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        let shared = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
        shared / (self.w * self.h + other.w * other.h - shared).max(1e-6)
    }
}

pub struct Faces {
    model: InferenceModel,
    /// The model made ready for each input size it has been run at.
    runnables: HashMap<(usize, usize), Arc<TypedRunnableModel>>,
}

fn tract_error(context: &'static str) -> impl FnOnce(tract_onnx::prelude::TractError) -> Error {
    move |err| Error::Faces(format!("{context}: {err}"))
}

impl Faces {
    pub fn load(path: &Path) -> Result<Self> {
        // The model file states a 640x640 input; tract may run it at any size a multiple of 32.
        let model = tract_onnx::onnx()
            .with_ignore_output_shapes(true)
            .with_ignore_value_info(true)
            .model_for_path(path)
            .map_err(tract_error("could not load the face model"))?;
        Ok(Self {
            model,
            runnables: HashMap::new(),
        })
    }

    /// Faces scoring at least `threshold` (`0.0..=1.0`), best first, in pixels of `frame`.
    pub fn detect(&mut self, frame: &Rgb, threshold: f32) -> Result<Vec<Face>> {
        let width = frame.width.next_multiple_of(32);
        let height = frame.height.next_multiple_of(32);
        let runnable = match self.runnables.get(&(width, height)) {
            Some(runnable) => runnable.clone(),
            None => {
                let runnable = self
                    .model
                    .clone()
                    .with_input_fact(
                        0,
                        InferenceFact::dt_shape(f32::datum_type(), [1, 3, height, width]),
                    )
                    .and_then(|model| model.into_optimized())
                    .and_then(|model| model.into_runnable())
                    .map_err(tract_error("could not prepare the face model"))?;
                self.runnables.insert((width, height), runnable.clone());
                runnable
            }
        };

        // YuNet reads BGR, 0-255, with the padding black.
        let mut input = vec![0f32; 3 * width * height];
        for y in 0..frame.height {
            for x in 0..frame.width {
                let pixel = &frame.data[(y * frame.width + x) * 3..][..3];
                for (channel, value) in [pixel[2], pixel[1], pixel[0]].into_iter().enumerate() {
                    input[channel * width * height + y * width + x] = f32::from(value);
                }
            }
        }
        let input = Tensor::from_shape(&[1, 3, height, width], &input)
            .map_err(tract_error("could not read the frame"))?;
        let outputs = runnable
            .run(tvec!(input.into()))
            .map_err(tract_error("the face model failed"))?;
        let model = runnable.model();
        let mut named: HashMap<String, Vec<f32>> = HashMap::new();
        for (outlet, value) in model.outputs.iter().zip(outputs.iter()) {
            let Some(label) = model.outlet_label(*outlet) else {
                continue;
            };
            let values = value
                .to_plain_array_view::<f32>()
                .map_err(tract_error("unexpected face model output"))?;
            named.insert(label.to_string(), values.iter().copied().collect());
        }
        let faces = decode(
            &|name| named.get(name).map(Vec::as_slice),
            width,
            height,
            threshold,
        )?;
        Ok(faces
            .into_iter()
            .filter(|face| face.x < frame.width as f32 && face.y < frame.height as f32)
            .collect())
    }
}

/// Turns YuNet's outputs into faces: for each cell of each stride a class and an
/// objectness score, and a box as an offset from the cell and a log size. Overlapping finds
/// of one face are merged into the best one.
pub(crate) fn decode<'o>(
    output: &dyn Fn(&str) -> Option<&'o [f32]>,
    width: usize,
    height: usize,
    threshold: f32,
) -> Result<Vec<Face>> {
    let mut found = Vec::new();
    for stride in STRIDES {
        let (cols, rows) = (width / stride, height / stride);
        let get = |kind: &str, per_cell: usize| -> Result<&'o [f32]> {
            let name = format!("{kind}_{stride}");
            match output(&name) {
                Some(values) if values.len() >= cols * rows * per_cell => Ok(values),
                _ => Err(Error::Faces(format!(
                    "the face model gave no usable {name}"
                ))),
            }
        };
        let (cls, obj, bbox) = (get("cls", 1)?, get("obj", 1)?, get("bbox", 4)?);
        for row in 0..rows {
            for col in 0..cols {
                let i = row * cols + col;
                let score = (cls[i].clamp(0.0, 1.0) * obj[i].clamp(0.0, 1.0)).sqrt();
                if score < threshold {
                    continue;
                }
                let s = stride as f32;
                let cx = (col as f32 + bbox[i * 4]) * s;
                let cy = (row as f32 + bbox[i * 4 + 1]) * s;
                let w = bbox[i * 4 + 2].exp() * s;
                let h = bbox[i * 4 + 3].exp() * s;
                found.push(Face {
                    x: cx - w / 2.0,
                    y: cy - h / 2.0,
                    w,
                    h,
                    score,
                });
            }
        }
    }
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Face> = Vec::new();
    for face in found {
        if kept.iter().all(|k| k.iou(&face) < SAME_FACE) {
            kept.push(face);
        }
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Outputs for a 64x64 input with nothing in it but what `cells` puts there:
    /// `(stride, column, row, score, [dx, dy, log w, log h])`.
    fn outputs(cells: &[(usize, usize, usize, f32, [f32; 4])]) -> HashMap<String, Vec<f32>> {
        let mut named = HashMap::new();
        for stride in STRIDES {
            let n = (64 / stride) * (64 / stride);
            let mut cls = vec![0.01f32; n];
            let mut obj = vec![0.9f32; n];
            let mut bbox = vec![0f32; n * 4];
            for &(s, col, row, score, b) in cells {
                if s == stride {
                    let i = row * (64 / stride) + col;
                    cls[i] = score * score;
                    obj[i] = 1.0;
                    bbox[i * 4..i * 4 + 4].copy_from_slice(&b);
                }
            }
            named.insert(format!("cls_{stride}"), cls);
            named.insert(format!("obj_{stride}"), obj);
            named.insert(format!("bbox_{stride}"), bbox);
        }
        named
    }

    #[test]
    fn decodes_boxes_from_cells() {
        let named = outputs(&[
            (8, 2, 3, 0.9, [0.5, 0.25, 1.0f32.ln() + 0.5, 0.0]),
            (16, 1, 1, 0.7, [0.0, 0.0, 2.0f32.ln(), 2.0f32.ln()]),
        ]);
        let get = |name: &str| named.get(name).map(Vec::as_slice);
        let faces = decode(&get, 64, 64, 0.5).unwrap();
        assert_eq!(faces.len(), 2, "{faces:?}");

        let first = faces[0];
        assert!((first.score - 0.9).abs() < 1e-4);
        let w = 0.5f32.exp() * 8.0;
        assert!(
            (first.w - w).abs() < 1e-3 && (first.h - 8.0).abs() < 1e-3,
            "{first:?}"
        );
        assert!((first.center().0 - 20.0).abs() < 1e-3, "{first:?}");
        assert!((first.center().1 - 26.0).abs() < 1e-3, "{first:?}");

        let second = faces[1];
        assert!((second.x - 0.0).abs() < 1e-3 && (second.y - 0.0).abs() < 1e-3);
        assert!((second.w - 32.0).abs() < 1e-3, "{second:?}");

        assert!(decode(&get, 64, 64, 0.95).unwrap().is_empty());
    }

    #[test]
    fn one_face_found_twice_is_kept_once() {
        let named = outputs(&[
            (8, 4, 4, 0.8, [0.0, 0.0, 1.0, 1.0]),
            (8, 4, 5, 0.85, [0.0, -0.5, 1.0, 1.0]),
            (32, 0, 0, 0.6, [0.0, 0.0, -1.0, -1.0]),
        ]);
        let get = |name: &str| named.get(name).map(Vec::as_slice);
        let faces = decode(&get, 64, 64, 0.5).unwrap();
        let scores: Vec<f32> = faces.iter().map(|f| (f.score * 100.0).round()).collect();
        assert_eq!(scores, [85.0, 60.0]);
    }

    #[test]
    fn missing_outputs_are_an_error() {
        let named = outputs(&[]);
        let get = |name: &str| {
            (name != "bbox_16")
                .then(|| named.get(name).map(Vec::as_slice))
                .flatten()
        };
        assert!(matches!(decode(&get, 64, 64, 0.5), Err(Error::Faces(_))));
    }
}
