import os
import struct
import tempfile
import unittest

from scripts.convert_to_nxm import (
    convert_from_llama2c,
    encode_token_bytes,
    build_gpt2_bpe_vocab,
    pack_nxm_v1,
    verify_nxm_file,
)


def small_model(embedding_value=0.1):
    dim = 32
    hidden = 32
    vocab = [
        ("<pad>", -10.0),
        ("<bos>", -10.0),
        ("<eos>", -10.0),
        ("▁hello", 1.0),
        ("<0xC3>", 0.0),
    ]
    layer = {
        "rms_att": [1.0] * dim,
        "wq": [0.1] * (dim * dim),
        "wk": [0.1] * (dim * dim),
        "wv": [0.1] * (dim * dim),
        "wo": [0.1] * (dim * dim),
        "rms_ffn": [1.0] * dim,
        "w1": [0.1] * (hidden * dim),
        "w2": [0.1] * (dim * hidden),
        "w3": [0.1] * (hidden * dim),
    }
    return pack_nxm_v1(
        vocab,
        dim,
        hidden,
        1,
        2,
        2,
        16,
        10000.0,
        [embedding_value] * (len(vocab) * dim),
        [layer],
        [1.0] * dim,
        None,
    )


class NxmConverterTests(unittest.TestCase):
    def verify_bytes(self, data):
        with tempfile.NamedTemporaryFile(delete=False) as model_file:
            path = model_file.name
            model_file.write(data)
        try:
            return verify_nxm_file(path)
        finally:
            os.unlink(path)

    def test_valid_model_round_trips_with_crc(self):
        result = self.verify_bytes(small_model())
        self.assertEqual(result["vocab_size"], 5)
        self.assertEqual(result["dim"], 32)
        self.assertTrue(result["crc32_verified"])

    def test_verifier_rejects_bad_crc_and_missing_crc_flag(self):
        valid = small_model()
        corrupted = bytearray(valid)
        corrupted[-1] ^= 0x01
        with self.assertRaisesRegex(ValueError, "CRC-32 mismatch"):
            self.verify_bytes(corrupted)

        no_crc = bytearray(valid)
        struct.pack_into("<I", no_crc, 44, 0)
        with self.assertRaisesRegex(ValueError, "CRC-32 integrity flag is required"):
            self.verify_bytes(no_crc)

    def test_packer_rejects_non_finite_weights(self):
        with self.assertRaisesRegex(ValueError, "finite"):
            small_model(float("nan"))

    def test_sentencepiece_and_byte_fallback_encoding(self):
        self.assertEqual(encode_token_bytes("▁hello"), b" hello")
        self.assertEqual(encode_token_bytes("<0xC3>"), b"\xc3")
        self.assertEqual(encode_token_bytes("<0xZZ>"), b"<0xZZ>")

    def test_v2_header_carries_runtime_parameters_and_biases(self):
        dim = 32
        layer = {
            "rms_att": [1.0] * dim,
            "wq": [0.1] * (dim * dim),
            "wk": [0.1] * (dim * dim),
            "wv": [0.1] * (dim * dim),
            "bq": [0.01] * dim,
            "bk": [0.02] * dim,
            "bv": [0.03] * dim,
            "wo": [0.1] * (dim * dim),
            "rms_ffn": [1.0] * dim,
            "w1": [0.1] * (dim * dim),
            "w2": [0.1] * (dim * dim),
            "w3": [0.1] * (dim * dim),
        }
        data = pack_nxm_v1(
            [("<pad>", -10.0), ("<bos>", -10.0), ("<eos>", -10.0), ("a", 0.0), ("b", 0.0)],
            dim, dim, 1, 2, 2, 16, 1_000_000.0,
            [0.1] * (5 * dim), [layer], [1.0] * dim, None,
            bos_id=3, eos_id=4, rms_epsilon=1e-6,
        )
        result = self.verify_bytes(data)
        self.assertEqual(result["version"], 2)
        self.assertEqual(result["bos_id"], 3)
        self.assertEqual(result["eos_id"], 4)
        self.assertAlmostEqual(result["rms_epsilon"], 1e-6)

    def test_gpt2_byte_mapping_and_explicit_merge_ranks(self):
        self.assertEqual(encode_token_bytes("Ã©", gpt2_bpe=True), b"\xc3\xa9")
        vocab = build_gpt2_bpe_vocab(["a", "b", "ab", "<|special|>"], [1, 1, 1, 3], ["a b"])
        self.assertEqual(vocab[2][1], 0.0)
        self.assertLess(vocab[3][1], -3e38)

    def test_llama2c_requires_explicit_tokenizer(self):
        with self.assertRaisesRegex(ValueError, "requires the matching --tokenizer"):
            convert_from_llama2c("unused.bin", None)


if __name__ == "__main__":
    unittest.main()
