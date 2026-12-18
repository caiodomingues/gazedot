# Models

`face_detector.onnx` and `face_landmarks_detector.onnx` are ONNX conversions
(tf2onnx 1.17.0, opset 17) of the `face_detector.tflite` and
`face_landmarks_detector.tflite` files inside Google's MediaPipe Face Landmarker
bundle (`face_landmarker.task`, float16), distributed under the Apache License 2.0.
`scripts/convert-models.ps1` regenerates them and pins the upstream hashes.

| file | input | outputs |
|---|---|---|
| face_detector.onnx | `input` [1,128,128,3] RGB | `regressors` [1,896,16], `classificators` [1,896,1] |
| face_landmarks_detector.onnx | `input_12` [N,256,256,3] RGB | `Identity` [N,1,1,1434] (478 x xyz, px of the 256 crop), `Identity_1` [N,1,1,1] face presence logit, `Identity_2` [N,1] |
