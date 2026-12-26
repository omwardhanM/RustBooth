# Third-Party Notices

## RobustVideoMatting (RVM) MobileNetV3 FP16

- **File:** `crates/rb-segment/models/rvm_mobilenetv3_fp16.onnx` (embedded into the `rustbooth` binary)
- **Upstream:** https://github.com/PeterL1n/RobustVideoMatting (`v1.0.0`)
- **License:** GNU General Public License v3.0 (GPL-3.0)
- **Notes:** Weights are stored in FP16 and converted once at load time to FP32 for CPU inference via `tract-onnx`. Because this model is embedded into distributed binaries/AppImages, RustBooth is distributed under GPL-3.0-only.
