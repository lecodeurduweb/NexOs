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

## Qwen2.5-0.5B-Instruct conversational candidate

The CI fixture also verifies `Qwen/Qwen2.5-0.5B-Instruct`, an instruction-tuned
Apache-2.0 model. It uses Bartowski's Q8_0 GGUF artifact for the official
weights:

- source: `bartowski/Qwen2.5-0.5B-Instruct-GGUF`
- source revision: `41ba88dbac95fed2528c92514c131d73eb5a174b`
- source file: `Qwen2.5-0.5B-Instruct-Q8_0.gguf`
- source size: `531068480` bytes
- source SHA-256: `25130A98AA782284A7DABEA0C23245B2FD371ED47244E79D78B8EC23245FDF96`
- official tokenizer SHA-256: `C0382117EA329CDF097041132F6D735924B697924D6F6FC3945713E96CE87539`
- NXM v2 size: `557883516` bytes
- NXM v2 SHA-256: `53C8613D6CADAD18401958D75CAAC6398D236FE646A7EDA0C990EFF54EA85B90`

Run the Qwen fixture from the repository root with:

```bash
python3 scripts/test_real_qwen_model.py
```

The full-size Qwen boot permits up to 300 seconds for its 557,883,516-byte NXM
to be streamed, integrity-checked, and loaded in QEMU before asserting that the
admin listeners are ready. Its chat and follow-up inference requests also have
a 1,800-second timeout for the real model's long context prefill; the smaller
fixtures retain their 6-second request bound and 45-second startup bound. To
keep full-model QEMU inference bounded, the
Qwen test checks a concise factual answer and a context-dependent follow-up,
allowing up to 8 generated tokens for the first answer and 4 for the follow-up,
then exercises single-token inference and the minimum benchmark. These limits
do not skip model-load, conversation, or persistence assertions; all requests
still use the real weights and tokenizer.

The fixture downloads and hashes the GGUF and tokenizer, converts the real
weights to NXM v2, verifies geometry and CRC-32, creates a 640 MiB FAT32 disk,
and boots NexOS in QEMU. It sends a French instruction and a follow-up through
`/api/v1/ai/chat`. This proves the conversational path and real-weight loading
in CI, but it does not prove physical Raspberry Pi 4 boot or throughput.
