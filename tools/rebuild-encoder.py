#!/usr/bin/env -S uv run --with numpy --with onnx --script
"""Write the recipe that setup uses to rebuild the published Unified encoder for VNNI CPUs.

usage: rebuild-encoder.py <published encoder> <signed encoder> <float encoder> <new folder> <recipe.bz2>

The signed encoder is the 654,756,023-byte file that setup made at commit 3e10adb. Setup can start
from either file. The float export comes from
csukuangfj2/sherpa-onnx-nemo-parakeet-unified-en-0.6b-non-streaming on Hugging Face at
e69c9fb5322532e9995b116b6f1e4b34ab0c4b13, with encoder.weights beside encoder.onnx.
Peak memory is about 2 GB. The new model is the float graph with these edits:

1. The 217 matrix products and 48 pointwise convolutions use the published INT8 weights, moved from
   uint8 to int8 for the AVX-VNNI kernels. Products that read the same tensor quantize it once.
2. The padding masks go. They are all true when one recording fills the whole input, which is how
   the worker calls the model.
3. The convolution modules stay channel-last, so each needs two transposes instead of six.
4. The 120 layer normalizations become InstanceNormalization, Mul and Add. ONNX Runtime 1.28 has no
   vector code for LayerNormalization on x86. All of them share one pair of scale and bias inputs,
   because separate pairs cost about 50 MB.
5. The weights and the positional table move to encoder.weights, so ONNX Runtime can map them.
6. Shapes are constants or come from one frame count, and the main tensors name their dimensions.
   Without that, planning the buffers was almost half of ONNX Runtime's load time.

The recipe is little endian: "HFR3", then operations with a one-byte tag.
0: literal (u32 length, bytes).
1: copy (u64 published offset, u64 signed offset, u32 length).
2: signed weights (u64 published offset, u64 signed offset, u32 rows, u32 columns). The signed file
   holds them ready to copy. Published bytes are XORed with 0x80 and transposed.
3: continue in encoder.weights.
"""

import bz2
import hashlib
import re
import struct
import sys
from collections import Counter
from pathlib import Path

import numpy as np
import onnx
from onnx import TensorProto, helper, numpy_helper

BATCH = "audio_signal_dynamic_axes_1"
CONSTANTS = {
    "/shape/heads": [0, -1, 8, 128],
    "/shape/joined": [0, -1, 1024],
    "/shape/flat": [0, 0, -1],
    "/shape/pads": [0, 0, 0, 1, 0, 0, 0, 0],
    "/shape/keep": [0, 0],
    "/shape/rest": [-1],
}
SHAPE_INPUTS = {
    "/pre_encode/Reshape": (1, "/shape/flat"),
    "self_attn/Reshape": (1, "/shape/heads"),
    "self_attn/Reshape_1": (1, "/shape/heads"),
    "self_attn/Reshape_2": (1, "/shape/heads"),
    "self_attn/Reshape_3": (1, "/shape/heads"),
    "self_attn/Pad": (1, "/shape/pads"),
    "self_attn/Reshape_6": (1, "/shape/turned"),
    "self_attn/Reshape_7": (1, "/shape/back"),
    "self_attn/Slice_3": (2, "/norm/frames"),
    "self_attn/Reshape_8": (1, "/shape/joined"),
}
DIMENSIONS = {
    "/pos_enc/Mul": [BATCH, "frames", 1024],
    "/pos_enc/Slice": [1, "span", 1024],
    "self_attn/Reshape": [BATCH, "frames", 8, 128],
    "self_attn/Reshape_1": [BATCH, "frames", 8, 128],
    "self_attn/Reshape_2": [BATCH, "frames", 8, 128],
    "self_attn/Reshape_3": [1, "span", 8, 128],
    "self_attn/Pad": [BATCH, 8, "frames", "wide"],
    "self_attn/Reshape_6": [BATCH, 8, "wide", "frames"],
    "self_attn/Slice_1": [BATCH, 8, "span", "frames"],
    "self_attn/Reshape_7": [BATCH, 8, "frames", "span"],
    "self_attn/Slice_3": [BATCH, 8, "frames", "frames"],
    "self_attn/Reshape_8": [BATCH, "frames", 1024],
    "conv/depthwise_conv/Conv": [BATCH, 1024, "frames"],
}


def external(tensor):
    return {item.key: item.value for item in tensor.external_data}


def float_tensor(tensor, folder):
    if not tensor.external_data:
        return tensor
    place = external(tensor)
    values = np.fromfile(
        folder / place["location"],
        "<f4",
        int(np.prod(tensor.dims)),
        offset=int(place.get("offset", 0)),
    )
    return numpy_helper.from_array(values.reshape(tensor.dims), tensor.name)


def edit(published, float_path, folder):
    model = onnx.load(str(float_path), load_external_data=False)
    graph = model.graph
    stored = {item.name: item for item in graph.initializer}
    integers = {item.name: item for item in onnx.load(str(published)).graph.initializer}
    tensors, sources, products, renamed, once, nodes = {}, {}, {}, {}, set(), []
    named = {}
    readers = Counter(
        node.input[0]
        for node in graph.node
        if node.op_type == "MatMul" and node.input[1] in stored
    )

    def add(kind, inputs, outputs, **attributes):
        node = helper.make_node(kind, inputs, outputs, outputs[0], **attributes)
        nodes.append(node)
        return node

    def product(source, weight, target):
        names = [weight + end for end in ("_quantized", "_scale", "_zero_point")]
        weight, scale, zero = names
        tensors[scale] = integers[scale]
        for name in (weight, zero):
            values = (numpy_helper.to_array(integers[name]) ^ 0x80).view(np.int8)
            sources[name] = values.shape[:2] if values.ndim == 3 else (1, values.size)
            if values.ndim == 3:
                values = np.ascontiguousarray(values[:, :, 0].T)
            tensors[name] = numpy_helper.from_array(values, name)
        if readers[source] > 1:
            quantized = [source + end for end in ("/quantized", "/scale", "/zero")]
            if source not in once:
                once.add(source)
                add("DynamicQuantizeLinear", [source], quantized)
            value, step, middle = quantized
            kind = "MatMulIntegerToFloat"
            inputs = [value, weight, step, scale, middle, zero]
        else:
            kind, inputs = "DynamicQuantizeMatMul", [source, *names]
        products[target] = add(kind, inputs, [target], domain="com.microsoft")

    for node in graph.node:
        node.input[:] = [renamed.get(name, name) for name in node.input]
        kind, inputs, target = node.op_type, node.input, node.output[0]
        module = re.sub(r"^/layers\.\d+/", "", node.name)
        if module in SHAPE_INPUTS:
            place, shape = SHAPE_INPUTS[module]
            inputs[place] = shape
        if module in DIMENSIONS:
            named[target] = DIMENSIONS[module]
        if kind == "MatMul" and inputs[1] in stored:
            product(inputs[0], inputs[1], target)
        elif kind == "Add" and inputs[1] in products and inputs[0] in stored:
            products[inputs[1]].input.append(inputs[0])
            renamed[target] = inputs[1]
        elif (
            kind == "Mul"
            and module.startswith("/pre_encode/")
            and "/Expand" in inputs[1]
        ):
            renamed[target] = inputs[0]
        elif module in ("self_attn/Where", "self_attn/Where_1", "conv/Where"):
            renamed[target] = inputs[2]
        elif module in (
            "conv/Transpose",
            "conv/Transpose_1",
            "conv/depthwise_conv/Pad",
        ):
            renamed[target] = inputs[0]
        elif module == "conv/depthwise_conv/Conv":
            next(item for item in node.attribute if item.name == "pads").ints[:] = [
                4,
                4,
            ]
            nodes.append(node)
        elif module.startswith("conv/pointwise_conv"):
            source = inputs[0]
            if module.startswith("conv/pointwise_conv2"):
                source = target + "/turned"
                add("Transpose", [inputs[0]], [source], perm=[0, 2, 1])
            product(source, inputs[1], target)
            products[target].input.append(inputs[2])
        elif module == "conv/Split":
            next(item for item in node.attribute if item.name == "axis").i = 2
            nodes.append(node)
        elif module == "conv/Mul":
            node.output[0] = target + "/turned"
            nodes.append(node)
            add("Transpose", [node.output[0]], [target], perm=[0, 2, 1])
        elif kind == "LayerNormalization":
            if "/norm" not in once:
                once.add("/norm")
                add("Shape", [inputs[0]], ["/norm/frames"], start=1, end=2)
                add(
                    "Concat", ["/shape/flat", "/norm/frames"], ["/shape/turned"], axis=0
                )
                add(
                    "Concat",
                    ["/shape/keep", "/norm/frames", "/shape/rest"],
                    ["/shape/back"],
                    axis=0,
                )
                for name, value in (("/norm/ones", 1.0), ("/norm/zeros", 0.0)):
                    value = helper.make_tensor("value", TensorProto.FLOAT, [1], [value])
                    add("ConstantOfShape", ["/norm/frames"], [name], value=value)
                    named[name] = ["frames"]
            epsilon = next(item.f for item in node.attribute if item.name == "epsilon")
            plain, scaled = target + "/plain", target + "/scaled"
            add(
                "InstanceNormalization",
                [inputs[0], "/norm/ones", "/norm/zeros"],
                [plain],
                epsilon=epsilon,
            )
            add("Mul", [plain, inputs[1]], [scaled])
            add("Add", [scaled, inputs[2]], [target])
        elif kind == "Constant" and node.ByteSize() > 1 << 20:
            table = node.attribute[0].t
            table.name = target
            tensors[target] = table
        else:
            nodes.append(node)

    counts = Counter(node.op_type for node in nodes)
    assert counts["DynamicQuantizeMatMul"] + counts["MatMulIntegerToFloat"] == 265
    assert counts["InstanceNormalization"] == 120
    needed, kept = {item.name for item in graph.output}, []
    for node in reversed(nodes):
        if needed & set(node.output):
            kept.append(node)
            needed |= set(node.input)
    for name, tensor in stored.items():
        if name in needed:
            tensors[name] = float_tensor(tensor, float_path.parent)
    for name, values in CONSTANTS.items():
        tensors[name] = numpy_helper.from_array(np.array(values, np.int64), name)
    del graph.node[:], graph.initializer[:], graph.value_info[:]
    graph.node.extend(reversed(kept))
    graph.initializer.extend(tensors.values())
    graph.value_info.extend(
        helper.make_tensor_value_info(name, TensorProto.FLOAT, dimensions)
        for name, dimensions in named.items()
    )
    model.opset_import.append(helper.make_opsetid("com.microsoft", 1))
    model.producer_name = "hype-flow"
    folder.mkdir()
    onnx.save(
        model,
        str(folder / "encoder.int8.onnx"),
        save_as_external_data=True,
        location="encoder.weights",
    )
    return sources


def places(path):
    data, found, position = path.read_bytes(), {}, 0
    graph = onnx.load(str(path)).graph
    constants = [
        node.attribute[0].t for node in graph.node if node.op_type == "Constant"
    ]
    for tensor in [*constants, *graph.initializer]:
        if len(tensor.raw_data) >= 256:
            start = data.find(tensor.raw_data, position)
            assert start >= 0, tensor.name
            position = start + len(tensor.raw_data)
            found[tensor.name] = start
            found[hashlib.sha256(tensor.raw_data).digest()] = start
    return found


def recipe(published, signed, folder, sources):
    path, weights = folder / "encoder.int8.onnx", folder / "encoder.weights"
    before = places(published), places(signed)
    graph = onnx.load(str(path), load_external_data=False).graph
    spans = [
        (int(place["offset"]), int(place["length"]), tensor.name)
        for tensor in graph.initializer
        if (place := external(tensor))
    ]
    data, model, end = weights.read_bytes(), path.read_bytes(), 0

    def literal(content):
        return struct.pack("<BI", 0, len(content)) + content if content else b""

    operations = [b"HFR3", literal(model), b"\3"]
    for start, length, name in sorted(spans):
        if name in sources:
            offsets = [place[name] for place in before]
            operation = struct.pack("<BQQII", 2, *offsets, *sources[name])
        else:
            digest = hashlib.sha256(data[start : start + length]).digest()
            if digest in before[0]:
                offsets = [place[digest] for place in before]
                operation = struct.pack("<BQQI", 1, *offsets, length)
            else:
                operation = literal(data[start : start + length])
        operations += [literal(data[end:start]), operation]
        end = start + length
    assert end == len(data)
    print("sizes", len(model), len(data))
    print("sha256 of both", hashlib.sha256(model + data).hexdigest())
    return b"".join(operations)


if __name__ == "__main__":
    published, signed, float_path, folder, output = map(Path, sys.argv[1:])
    sources = edit(published, float_path, folder)
    content = recipe(published, signed, folder, sources)
    output.write_bytes(bz2.compress(content, 9))
