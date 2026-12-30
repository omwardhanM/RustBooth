use std::io::Cursor;
use std::sync::Arc;

use tract_onnx::prelude::*;
use tract_onnx::tract_core::floats::FloatPrecisionTranslator;

const RVM_FP16_ONNX: &[u8] = include_bytes!("../models/rvm_mobilenetv3_fp16.onnx");

/// Embedded pure-Rust RobustVideoMatting (MobileNetV3 FP16) runner backed by `tract-onnx`.
///
/// Weights are stored in `f16` inside the binary (7.16 MB) and translated once at load time
/// to `f32` via `FloatPrecisionTranslator` so every CPU architecture runs full-speed `f32`
/// kernels (raw `f16` execution in `tract` on x86_64 is orders of magnitude slower).
pub struct RvmRunner {
    plan: Arc<tract_onnx::tract_core::model::TypedSimplePlan>,
    input_tensor: Tensor,
    states: RvmStates,
}

struct RvmStates {
    r: [Tensor; 4],
    ds_tensor: Tensor,
    init_shapes: [[usize; 4]; 4],
}

impl RvmStates {
    fn new(input_w: usize, input_h: usize, ds_ratio: f32) -> Result<Self, String> {
        let dh = (input_h as f32 * ds_ratio).round() as usize;
        let dw = (input_w as f32 * ds_ratio).round() as usize;
        let shapes = [
            [1, 16, (dh / 2).max(1), (dw / 2).max(1)],
            [1, 20, (dh / 4).max(1), (dw / 4).max(1)],
            [1, 40, (dh / 8).max(1), (dw / 8).max(1)],
            [1, 64, (dh / 16).max(1), (dw / 16).max(1)],
        ];
        let r = [
            zero_f32(&shapes[0])?,
            zero_f32(&shapes[1])?,
            zero_f32(&shapes[2])?,
            zero_f32(&shapes[3])?,
        ];
        Ok(Self {
            r,
            ds_tensor: tensor1(&[ds_ratio]),
            init_shapes: shapes,
        })
    }

    fn reset(&mut self) -> Result<(), String> {
        for (slot, shape) in self.r.iter_mut().zip(self.init_shapes.iter()) {
            *slot = zero_f32(shape)?;
        }
        Ok(())
    }
}

fn zero_f32(shape: &[usize]) -> Result<Tensor, String> {
    Tensor::zero::<f32>(shape).map_err(|e| format!("failed to allocate tensor {shape:?}: {e}"))
}

impl RvmRunner {
    pub fn load_embedded_with(
        input_w: usize,
        input_h: usize,
        ds_ratio: f32,
    ) -> Result<Self, String> {
        let mut model = tract_onnx::onnx()
            .model_for_read(&mut Cursor::new(RVM_FP16_ONNX))
            .map_err(|e| format!("embedded RVM load failed: {e:#}"))?;

        let states = RvmStates::new(input_w, input_h, ds_ratio)?;
        let facts: Vec<InferenceFact> = vec![
            f16::fact([1, 3, input_h, input_w]).into(),
            f16::fact(states.init_shapes[0]).into(),
            f16::fact(states.init_shapes[1]).into(),
            f16::fact(states.init_shapes[2]).into(),
            f16::fact(states.init_shapes[3]).into(),
            InferenceFact::from(states.ds_tensor.clone()),
        ];

        for (idx, fact) in facts.into_iter().enumerate() {
            model
                .set_input_fact(idx, fact)
                .map_err(|e| format!("set_input_fact[{idx}] failed: {e:#}"))?;
        }

        let mut typed = model
            .into_typed()
            .map_err(|e| format!("type analysis failed: {e:#}"))?;
        // Drop unused `fgr` RGB output (index 0); keep `pha` (1) and `r1o..r4o` (2..=5).
        if typed.outputs.len() < 6 {
            return Err(format!(
                "unexpected RVM output count: {} (expected 6)",
                typed.outputs.len()
            ));
        }
        let keep: Vec<_> = typed.outputs[1..6].to_vec();
        typed
            .select_output_outlets(&keep)
            .map_err(|e| format!("select_output_outlets failed: {e:#}"))?;

        typed
            .transform(&FloatPrecisionTranslator::new(
                DatumType::F16,
                DatumType::F32,
            ))
            .map_err(|e| format!("f16->f32 translation failed: {e:#}"))?;

        let opt = typed
            .into_optimized()
            .map_err(|e| format!("graph optimization failed: {e:#}"))?;
        let plan = opt
            .into_runnable()
            .map_err(|e| format!("plan build failed: {e:#}"))?;
        let input_tensor = zero_f32(&[1, 3, input_h, input_w])?;

        Ok(Self {
            plan,
            input_tensor,
            states,
        })
    }

    pub fn with_input_buf<R>(&mut self, f: impl FnOnce(&mut [f32]) -> R) -> R {
        let mut view = self
            .input_tensor
            .try_as_plain_ram_mut()
            .expect("input tensor is plain RAM");
        let slice = view.as_slice_mut::<f32>().expect("input tensor is f32");
        f(slice)
    }

    pub fn reset_state(&mut self) {
        let _ = self.states.reset();
    }

    /// Runs one recurrent inference step using the pixels written via `with_input_buf()`.
    /// Writes clamped `[0.0, 1.0]` alpha values into `out_mask` and returns `(mask_w, mask_h)`.
    pub fn run(&mut self, out_mask: &mut Vec<f32>) -> Result<(u32, u32), String> {
        let feed = tvec!(
            self.input_tensor.clone().into_tvalue(),
            self.states.r[0].clone().into_tvalue(),
            self.states.r[1].clone().into_tvalue(),
            self.states.r[2].clone().into_tvalue(),
            self.states.r[3].clone().into_tvalue(),
            self.states.ds_tensor.clone().into_tvalue(),
        );
        let mut out = self
            .plan
            .run(feed)
            .map_err(|e| format!("RVM inference failed: {e:#}"))?;
        if out.len() < 5 {
            return Err(format!("RVM returned {} tensors (expected 5)", out.len()));
        }
        for i in (0..4).rev() {
            self.states.r[i] = out.remove(i + 1).into_tensor();
        }

        let alpha = out
            .pop()
            .ok_or_else(|| "RVM produced no alpha tensor".to_string())?;
        let shape = alpha.shape();
        let (mh, mw) = match shape {
            [_, _, h, w] => (*h, *w),
            [_, h, w] => (*h, *w),
            [h, w] => (*h, *w),
            other => return Err(format!("unexpected mask output shape: {other:?}")),
        };
        let expected = mh * mw;
        let alpha_view = alpha
            .try_as_plain_ram()
            .map_err(|e| format!("output tensor is not plain RAM: {e}"))?;
        let slice = alpha_view
            .as_slice::<f32>()
            .map_err(|e| format!("output tensor is not f32: {e}"))?;
        if slice.len() < expected {
            return Err(format!(
                "output tensor too short: {} < {expected}",
                slice.len()
            ));
        }

        if out_mask.len() != expected {
            out_mask.resize(expected, 0.0);
        }
        for (dst, &src) in out_mask.iter_mut().zip(&slice[..expected]) {
            *dst = if src.is_finite() {
                src.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }

        Ok((mw as u32, mh as u32))
    }
}
