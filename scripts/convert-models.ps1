# Regenerates models/*.onnx from Google's official MediaPipe Face Landmarker bundle.
# One-off; the converted files are committed. Requires uv (https://docs.astral.sh/uv/).
$ErrorActionPreference = 'Stop'
$TaskUrl = 'https://storage.googleapis.com/mediapipe-models/face_landmarker/face_landmarker/float16/latest/face_landmarker.task'
$Work = Join-Path $env:TEMP 'gazedot-models'
New-Item -ItemType Directory -Force $Work | Out-Null
$Task = Join-Path $Work 'face_landmarker.task'
Invoke-WebRequest $TaskUrl -OutFile $Task
Expand-Archive -Force $Task (Join-Path $Work 'x')
$Expected = @{
    'face_detector.tflite'           = 'b4578f35940bf5a1a655214a1cce5cab13eba73c1297cd78e1a04c2380b0152f'
    'face_landmarks_detector.tflite' = 'c7d54204ce0448474c7f3fa9af494787c0965cbdd6f20fc72867e43046bd43d5'
}
foreach ($f in $Expected.Keys) {
    $h = (Get-FileHash -Algorithm SHA256 (Join-Path $Work "x\$f")).Hash.ToLower()
    if ($h -ne $Expected[$f]) { throw "$f hash $h does not match the pinned upstream file" }
}
uv venv (Join-Path $Work 'venv') --python 3.12
$Py = Join-Path $Work 'venv\Scripts\python.exe'
uv pip install --python $Py 'tf2onnx==1.17.0' 'tensorflow-cpu==2.22.0'
$Out = Join-Path $PSScriptRoot '..\models'
foreach ($m in 'face_detector', 'face_landmarks_detector') {
    & $Py -m tf2onnx.convert --tflite (Join-Path $Work "x\$m.tflite") --output (Join-Path $Out "$m.onnx") --opset 17
}
# tf2onnx records the local .tflite path in doc_string.
& $Py -c "import onnx, sys`nfor p in sys.argv[1:]:`n    m = onnx.load(p); m.ClearField('doc_string'); m.graph.ClearField('doc_string'); onnx.save(m, p)" (Join-Path $Out 'face_detector.onnx') (Join-Path $Out 'face_landmarks_detector.onnx')
