#!/usr/bin/env -S uv run --script
"""Write the recipe that setup uses to rebuild the published Unified encoder with 4-bit weights.

usage: rebuild-encoder.py <published encoder> <signed encoder> <float encoder> <new folder> <recipe.bz2>

The signed encoder is the 654,756,023-byte file that setup made at commit 3e10adb. Setup can start
from either file, so an existing install needs no download. The float export comes from
csukuangfj2/sherpa-onnx-nemo-parakeet-unified-en-0.6b-non-streaming on Hugging Face at
e69c9fb5322532e9995b116b6f1e4b34ab0c4b13, with encoder.weights beside encoder.onnx.
Peak memory is about 2 GB. The new model is the float graph with three edits:

1. The 217 matrix products and 48 pointwise convolutions become MatMulNBits. Their weights come from
   the published INT8 weights: 4 bits, blocks of 128, symmetric, accuracy level 4.
2. The other weights move to encoder.weights, so ONNX Runtime can map them from disk.
3. The positional table moves there too.

The recipe is little endian: "HFR2", then operations with a one-byte tag.
0: literal (u32 length, bytes).
1: copy (u64 published offset, u64 signed offset, u32 length).
2: quantize (u64 published offset, u64 signed offset, u32 inputs, u32 outputs, u8 zero point,
   u8 set when the published rows are outputs, f32 scale). Writes the codes, then the scales.
3: continue in encoder.weights.
"""

import bz2
import hashlib
import struct
import sys
from pathlib import Path

import numpy as np
import onnx
from onnx import helper, numpy_helper

BLOCK = 128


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


def quantize(weights, scale):
    blocks = weights.T.reshape(-1, BLOCK).astype(np.int32)
    size = np.abs(blocks)
    peak = np.take_along_axis(blocks, size.argmax(1)[:, None], 1)[:, 0]
    assert peak.all()
    spread = np.sqrt((blocks * blocks).sum(1) / BLOCK)

    def encode(inverse):
        products = blocks.astype(np.float32) * inverse.astype(np.float32)[:, None]
        return np.clip(np.rint(products), -8, 7).astype(np.int32)

    best, step = np.zeros(len(blocks)), np.zeros(len(blocks))
    for percent in range(60, 106, 3):
        codes = encode(-800 / (peak * percent))
        product, square = blocks * codes, codes * codes
        top = (size * product).sum(1) + spread * product.sum(1)
        bottom = (size * square).sum(1) + spread * square.sum(1)
        gain = top * top / bottom
        better = gain > best
        best[better], step[better] = gain[better], (top / bottom)[better]
    codes = (encode(1 / step) + 8).astype(np.uint8)
    packed = codes[:, ::2] | codes[:, 1::2] << 4
    return packed, (step * scale).astype(np.float32)


def edit(published, float_path, folder):
    model = onnx.load(str(float_path), load_external_data=False)
    graph = model.graph
    stored = {item.name: item for item in graph.initializer}
    integers = {item.name: item for item in onnx.load(str(published)).graph.initializer}
    tensors, products, nodes = {}, {}, []

    def product(node, source, target, turned):
        weight, zero, scale = (
            numpy_helper.to_array(integers[node.input[1] + suffix])
            for suffix in ("_quantized", "_zero_point", "_scale")
        )
        values = weight.astype(np.int16) - int(zero)
        if turned:
            values = values[:, :, 0].T
        (inputs, outputs), name = values.shape, node.name + "/nbits"
        codes, scales = quantize(values, float(scale))
        codes = codes.reshape(outputs, -1, BLOCK // 2)
        for suffix, item in (("/codes", codes), ("/scales", scales)):
            tensors[name + suffix] = numpy_helper.from_array(item, name + suffix)
        products[name + "/codes"] = (
            node.input[1] + "_quantized",
            (inputs, outputs, int(zero), turned, float(scale)),
        )
        return helper.make_node(
            "MatMulNBits",
            [source, name + "/codes", name + "/scales"],
            [target],
            name,
            domain="com.microsoft",
            K=inputs,
            N=outputs,
            bits=4,
            block_size=BLOCK,
            accuracy_level=4,
        )

    for node in graph.node:
        if node.op_type == "MatMul" and node.input[1] in stored:
            nodes.append(product(node, node.input[0], node.output[0], False))
        elif node.op_type == "Conv" and "pointwise" in node.name:
            turned, plain, bias = (node.name + end for end in ("/nlc", "/mm", "/bias"))
            swap = {"op_type": "Transpose", "perm": [0, 2, 1]}
            nodes += [
                helper.make_node(
                    inputs=[node.input[0]], outputs=[turned], name=turned, **swap
                ),
                product(node, turned, plain, True),
                helper.make_node("Add", [plain, node.input[2]], [bias], bias),
                helper.make_node(
                    inputs=[bias],
                    outputs=[node.output[0]],
                    name=node.name + "/ncl",
                    **swap,
                ),
            ]
        elif node.op_type == "Constant" and node.ByteSize() > 1 << 20:
            table = node.attribute[0].t
            table.name = node.output[0]
            tensors[table.name] = table
        else:
            nodes.append(node)
    assert len(products) == 265

    needed = {name for node in nodes for name in node.input}
    for name in stored:
        if name in needed:
            tensors[name] = float_tensor(stored[name], float_path.parent)
    del graph.node[:], graph.initializer[:], graph.value_info[:]
    graph.node.extend(nodes)
    graph.initializer.extend(tensors.values())
    model.opset_import.append(helper.make_opsetid("com.microsoft", 1))
    model.producer_name = "hype-flow"
    folder.mkdir()
    onnx.save(
        model,
        str(folder / "encoder.int8.onnx"),
        save_as_external_data=True,
        location="encoder.weights",
    )
    return products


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


def recipe(published, signed, folder, products):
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

    operations = [b"HFR2", literal(model), b"\3"]
    for start, length, name in sorted(spans):
        if name in products:
            source, shape = products[name]
            offsets = [place[source] for place in before]
            operation = struct.pack("<BQQIIBBf", 2, *offsets, *shape)
        elif name.endswith("/nbits/scales"):
            assert start == end
            operation = b""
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
    products = edit(published, float_path, folder)
    content = recipe(published, signed, folder, products)
    output.write_bytes(bz2.compress(content, 9))
