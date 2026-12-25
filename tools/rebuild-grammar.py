#!/usr/bin/env -S uv run --with numpy --with onnx --with onnxruntime==1.32.0 --script
"""Write the recipe that setup uses to build the INT8 grammar model from the published float model.

usage: rebuild-grammar.py <published model.onnx> <new model.int8.onnx> <recipe.bz2>

The published file is model.onnx of proofbird/gector-bert-en on Hugging Face at
354551555cd94befefccfabe3f77abc3a7641ca6. The new model comes from onnxruntime 1.32 with
quantize_dynamic: every MatMul and Gather weight, 8 bits, one scale per tensor.

The recipe has the layout that rebuild-encoder.py describes, with the same offset written twice,
and one more operation.
4: round (u64 offset, u64 offset, u32 count, i16 zero point, i16 lowest code, f32 scale). Turns
   float32 weights into 8-bit codes.
"""

import bz2
import hashlib
import struct
import sys
from pathlib import Path

import numpy as np
import onnx
from onnx import numpy_helper
from onnxruntime.quantization import QuantType, quantize_dynamic


def recipe(published, path):
    source, data = published.read_bytes(), path.read_bytes()
    graphs = [onnx.load(file).graph for file in (published, path)]
    before, after = ({item.name: item for item in g.initializer} for g in graphs)
    operations, end = [b"HFR3"], 0

    def literal(content):
        return struct.pack("<BI", 0, len(content)) + content if content else b""

    spans = [
        (data.index(item.raw_data), name, item.raw_data)
        for name, item in after.items()
        if len(item.raw_data) >= 256
    ]
    for start, name, stored in sorted(spans):
        original = name.removesuffix("_quantized")
        offset = source.find(before[original].raw_data)
        assert offset >= 0, name
        if original == name:
            operation = struct.pack("<BQQI", 1, offset, offset, len(stored))
        else:
            zero, scale = (
                numpy_helper.to_array(after[original + suffix])
                for suffix in ("_zero_point", "_scale")
            )
            weights = np.frombuffer(before[original].raw_data, "<f4")
            lowest = int(np.iinfo(zero.dtype).min)
            codes = np.clip(np.rint(weights / scale) + zero, lowest, lowest + 255)
            assert codes.astype(zero.dtype).tobytes() == stored, name
            shape = len(stored), int(zero), lowest, float(scale)
            operation = struct.pack("<BQQIhhf", 4, offset, offset, *shape)
        operations += [literal(data[end:start]), operation]
        end = start + len(stored)
    operations.append(literal(data[end:]))
    print("size", len(data), "sha256", hashlib.sha256(data).hexdigest())
    return b"".join(operations)


if __name__ == "__main__":
    published, path, output = map(Path, sys.argv[1:])
    quantize_dynamic(
        published,
        path,
        op_types_to_quantize=["MatMul", "Gather"],
        weight_type=QuantType.QInt8,
        extra_options={"DefaultTensorType": onnx.TensorProto.FLOAT},
    )
    output.write_bytes(bz2.compress(recipe(published, path), 9))
