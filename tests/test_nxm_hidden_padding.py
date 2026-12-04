import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from convert_to_nxm import pack_nxm_v1, verify_nxm_file


class NxmHiddenPaddingTests(unittest.TestCase):
    def test_pads_non_aligned_ffn_without_changing_source_geometry(self):
        dim = 32
        hidden_dim = 35
        kv_dim = 32
        layer = {
            "rms_att": [1.0] * dim,
            "wq": [0.01] * (dim * dim),
            "wk": [0.01] * (kv_dim * dim),
            "wv": [0.01] * (kv_dim * dim),
            "wo": [0.01] * (dim * dim),
            "rms_ffn": [1.0] * dim,
            "w1": [0.01] * (hidden_dim * dim),
            "w2": [0.01] * (dim * hidden_dim),
            "w3": [0.01] * (hidden_dim * dim),
        }
        nxm = pack_nxm_v1(
            vocab=[("<unk>", 0.0), ("<s>", 0.0), ("</s>", 0.0), (" a", 0.0)],
            dim=dim,
            hidden_dim=hidden_dim,
            n_layers=1,
            n_heads=1,
            n_kv_heads=1,
            max_seq=8,
            rope_theta=10000.0,
            tok_emb=[0.01] * (4 * dim),
            layers=[layer],
            rms_final=[1.0] * dim,
            w_cls=None,
        )

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "padded.nxm"
            path.write_bytes(nxm)
            info = verify_nxm_file(str(path))

        self.assertEqual(info["hidden_dim"], 64)
        self.assertTrue(info["crc32_verified"])


if __name__ == "__main__":
    unittest.main()
