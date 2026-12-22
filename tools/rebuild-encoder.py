#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "onnx"]
# ///
"""Write the recipe that setup uses to rebuild the published Unified encoder.

usage: rebuild-encoder.py <published encoder.int8.onnx> <float encoder.onnx> <new encoder> <recipe.bz2>

The float export comes from csukuangfj2/sherpa-onnx-nemo-parakeet-unified-en-0.6b-non-streaming on
Hugging Face at e69c9fb5322532e9995b116b6f1e4b34ab0c4b13, with encoder.weights beside encoder.onnx.
Peak memory is about 2 GB. Three edits are made:

1. The 24 depthwise and 5 subsampling convolutions return to float32, as upstream does for its
   Parakeet TDT v3 and Ultra exports.
2. The 48 pointwise convolutions become the equivalent MatMulInteger.
3. MatMulInteger weights and zero points move from uint8 to int8. The products are unchanged.

Edits 2 and 3 let ONNX Runtime use its AVX-VNNI kernels. The recipe is little endian: "HFR1", then
operations with a one-byte tag. 0: literal (u32 length, bytes). 1: copy (u64 offset, u32 length).
2: copy with every byte XOR 0x80. 3: transpose with XOR 0x80 (u64 offset, u32 rows, u32 columns).
"""

import bz2
import hashlib
import struct
import sys
from pathlib import Path

import numpy as np
import onnx
from onnx import helper, numpy_helper


def float_tensor(graph, folder, name):
    tensor = next(item for item in graph.initializer if item.name == name)
    if not tensor.external_data:
        return numpy_helper.to_array(tensor)
    place = {item.key: item.value for item in tensor.external_data}
    return np.fromfile(
        folder / place["location"],
        "<f4",
        int(np.prod(tensor.dims)),
        offset=int(place.get("offset", 0)),
    ).reshape(tensor.dims)


def signed(tensor):
    values = numpy_helper.to_array(tensor)
    assert values.dtype == np.uint8, tensor.name
    return (values ^ 0x80).view(np.int8)


def edit(published, float_path, target):
    model = onnx.load(str(published))
    reference = onnx.load(str(float_path), load_external_data=False).graph
    graph = model.graph
    tensors = {item.name: item for item in graph.initializer}

    def put(name, values):
        tensors[name] = numpy_helper.from_array(np.ascontiguousarray(values), name)

    restored = {
        node.output[0]: node
        for node in reference.node
        if node.op_type == "Conv"
        and ("/depthwise_conv/" in node.name or node.name.startswith("/pre_encode/"))
    }
    assert len(restored) == 29
    nodes, pointwise, matrices = [], 0, 0
    for node in graph.node:
        if node.output and node.output[0] in restored:
            node = restored[node.output[0]]
            for name in node.input[1:]:
                put(name, float_tensor(reference, float_path.parent, name))
        elif node.op_type == "MatMulInteger":
            for name in (node.input[1], node.input[3]):
                put(name, signed(tensors[name]))
            matrices += 1
        elif node.op_type == "ConvInteger" and "pointwise" in node.name:
            source, weight, zero, weight_zero = node.input
            put(weight, signed(tensors[weight])[:, :, 0].T)
            put(weight_zero, signed(tensors[weight_zero]))
            turned, product = node.name + "/nlc", node.name + "/mm"
            nodes += [
                helper.make_node(
                    "Transpose", [source], [turned], turned, perm=[0, 2, 1]
                ),
                helper.make_node(
                    "MatMulInteger",
                    [turned, weight, zero, weight_zero],
                    [product],
                    product,
                ),
            ]
            node = helper.make_node(
                "Transpose",
                [product],
                [node.output[0]],
                node.name + "/ncl",
                perm=[0, 2, 1],
            )
            pointwise += 1
        nodes.append(node)
    assert (pointwise, matrices) == (48, 217)

    needed, kept = {item.name for item in graph.output}, []
    for node in reversed(nodes):
        if needed & set(node.output):
            kept.append(node)
            needed |= set(node.input)
    del graph.node[:], graph.initializer[:], graph.value_info[:]
    graph.node.extend(reversed(kept))
    graph.initializer.extend(tensors[name] for name in tensors if name in needed)
    model.producer_name = "hype-flow"
    onnx.save(model, str(target))


def places(path, data):
    found, position = {}, 0
    for tensor in onnx.load(str(path)).graph.initializer:
        if len(tensor.raw_data) >= 256:
            start = data.find(tensor.raw_data, position)
            assert start >= 0, tensor.name
            position = start + len(tensor.raw_data)
            found[tensor.name] = (start, position, list(tensor.dims))
    return found


def recipe(old_path, new_path):
    old, new = old_path.read_bytes(), new_path.read_bytes()
    before, after = places(old_path, old), places(new_path, new)
    operations = [b"HFR1"]

    # Index the bytes between tensors, where the graph itself and its constants live.
    index, start = {}, 0
    for first, last, _ in [*sorted(before.values()), (len(old), len(old), [])]:
        for position in range(start, first - 32, 32):
            index.setdefault(old[position : position + 32], position)
        start = last

    def between(data):
        position = done = 0
        while position + 32 <= len(data):
            source = index.get(data[position : position + 32])
            if source is None:
                position += 1
                continue
            length, step = 32, 1 << 16
            while True:
                left = data[position + length : position + length + step]
                right = old[source + length : source + length + step]
                if left != right or len(left) < step:
                    pairs = zip(left, right)
                    length += next(
                        (at for at, (a, b) in enumerate(pairs) if a != b),
                        min(len(left), len(right)),
                    )
                    break
                length += step
            if position > done:
                operations.append(
                    struct.pack("<BI", 0, position - done) + data[done:position]
                )
            operations.append(struct.pack("<BQI", 1, source, length))
            position += length
            done = position
        if len(data) > done:
            operations.append(struct.pack("<BI", 0, len(data) - done) + data[done:])

    end = 0
    for name, (first, last, _) in sorted(after.items(), key=lambda item: item[1][0]):
        source, stop, shape = before.get(name, (0, 0, []))
        if stop - source != last - first:
            continue
        data, original = new[first:last], old[source:stop]
        flipped = np.frombuffer(original, np.uint8) ^ 0x80
        if original == data:
            operation = struct.pack("<BQI", 1, source, len(data))
        elif flipped.tobytes() == data:
            operation = struct.pack("<BQI", 2, source, len(data))
        elif shape[2:] == [1] and flipped.reshape(shape[:2]).T.tobytes() == data:
            operation = struct.pack("<BQII", 3, source, *shape[:2])
        else:
            continue
        between(new[end:first])
        operations.append(operation)
        end = last
    between(new[end:])
    print("encoder growth", len(new) - len(old))
    print("encoder sha256", hashlib.sha256(new).hexdigest())
    return b"".join(operations)


if __name__ == "__main__":
    published, float_path, target, output = map(Path, sys.argv[1:])
    edit(published, float_path, target)
    output.write_bytes(bz2.compress(recipe(published, target), 9))
