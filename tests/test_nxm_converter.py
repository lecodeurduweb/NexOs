import os
import struct
import tempfile
import unittest

from scripts.convert_to_nxm import (
    convert_from_llama2c,
    encode_token_bytes,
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

    def test_llama2c_requires_explicit_tokenizer(self):
        with self.assertRaisesRegex(ValueError, "requires the matching --tokenizer"):
            convert_from_llama2c("unused.bin", None)


if __name__ == "__main__":
    unittest.main()
