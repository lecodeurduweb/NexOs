# Pretrained AI Core integration test

The QEMU integration test uses the `stories260K` Llama-2-architecture checkpoint
from [`karpathy/tinyllamas`](https://huggingface.co/karpathy/tinyllamas), pinned
to revision `0bd21da7698eaf29a0d7de3992de8a46ef624add`. The model card declares
the repository license as MIT. Its model-specific card documents training on
TinyStories for 100,000 iterations and reports a validation loss of 1.2968.
This is a genuine trained checkpoint, not the synthetic fixture produced by
`scripts/mk_test_model.py`.

The integration script verifies the downloaded checkpoint and matching
`tok512.bin` tokenizer against their pinned SHA-256 digests, converts the
llama2.c checkpoint to NexOS `.nxm` Q8_0, verifies its CRC and geometry, and
boots QEMU with the converted file at `/disk/MODEL.NXM`. The existing HTTP/TLS
test then asserts that the model is loaded and `/api/v1/ai/chat` returns tokens
from model inference. The normal synthetic-fixture test remains unchanged and
continues to run separately.

Run the end-to-end test from the repository root with:

```bash
python3 scripts/test_real_ai_model.py
```

The source checkpoint is 1,056,540 bytes and its tokenizer is 6,227 bytes.
Stories260K has 5 layers, width 64, 8 attention heads, 4 KV heads, and a
512-token context. Its maximum-context KV cache is 655,360 bytes
(`5 * 2 * 512 * 32 * 4`); `.nxm` conversion pads its non-32-aligned FFN width
with zero-valued hidden units for Q8_0 compatibility. The test log records the
converted file size, model geometry, generation token count, returned text,
and inference time when provided by the API.

This tiny model is a pipeline-validation fixture trained on a narrow story
dataset, not a capable general-purpose assistant. QEMU validates the ARM64
inference path but does not establish Raspberry Pi 4 boot compatibility,
physical memory pressure, or on-board performance. Those still require testing
on the actual Pi 4 hardware.
