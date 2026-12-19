# Modelle der Texterkennung

`text-detection.onnx` und `text-recognition.onnx` sind die Modelle von [ocrs](https://github.com/robertknight/ocrs) (Robert Knight, MIT/Apache-2.0), heruntergeladen von `https://ocrs-models.s3-accelerate.amazonaws.com/` am 2026-12-19. Sie werden ins Binary eingebunden; die Adressen sind laut ocrs nicht auf Dauer garantiert, daher liegen sie hier.

| Datei | SHA-256 |
|---|---|
| text-detection.onnx | a917b23dbd9524b465df7e922641b3ff2981623df4ded5a0234004ef2fee7cfe |
| text-recognition.onnx | 86c145c2edb96c8caed5b1ebb8f44d706408922211451c309c625157dd6061c5 |

Das Erkennungsmodell kennt nur das lateinische Alphabet ohne Umlaute, ß und €; [src/bescheid.rs](../src/bescheid.rs) gleicht das beim Lesen eines Bescheids aus.
