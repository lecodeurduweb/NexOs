from pathlib import Path
import hashlib
from unittest.mock import patch
import shutil
import struct
import subprocess
import tempfile
import unittest

from scripts.mk_rpi4_sd import build_rpi4_sd_image, resolve_firmware_dir
from scripts.verify_rpi4_sd import verify_sd_image
from scripts.rpi4_firmware import FIRMWARE_SHA256


class FirmwareDirectoryTests(unittest.TestCase):
    def test_explicit_firmware_directory_must_contain_every_nonempty_asset(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            firmware = Path(temp_dir)
            (firmware / "overlays").mkdir()
            manifest_patch = patch.dict(FIRMWARE_SHA256, {
                name: hashlib.sha256(b"firmware").hexdigest() for name in FIRMWARE_SHA256
            })
            manifest_patch.start()
            self.addCleanup(manifest_patch.stop)
            for name in ("start4.elf", "fixup4.dat", "bcm2711-rpi-4-b.dtb"):
                (firmware / name).write_bytes(b"firmware")
            with self.assertRaisesRegex(ValueError, "overlays/disable-bt.dtbo"):
                resolve_firmware_dir(firmware)

            (firmware / "overlays" / "disable-bt.dtbo").write_bytes(b"")
            with self.assertRaisesRegex(ValueError, "Missing or empty"):
                resolve_firmware_dir(firmware)


@unittest.skipUnless(shutil.which("mcopy") and shutil.which("mmd"), "mtools is required")
class Rpi4SdImageTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp_dir = tempfile.TemporaryDirectory()
        cls.root = Path(cls.temp_dir.name)
        cls.firmware = cls.root / "firmware"
        (cls.firmware / "overlays").mkdir(parents=True)
        (cls.firmware / "start4.elf").write_bytes(b"firmware-test-data")
        (cls.firmware / "fixup4.dat").write_bytes(b"fixup-test-data")
        fdt = bytearray(72)
        fdt[:4] = b"\xd0\x0d\xfe\xed"
        struct.pack_into(">9I", fdt, 4, 72, 56, 72, 40, 17, 16, 0, 0, 16)
        struct.pack_into(">4I", fdt, 56, 1, 0, 2, 9)
        (cls.firmware / "bcm2711-rpi-4-b.dtb").write_bytes(fdt)
        (cls.firmware / "overlays" / "disable-bt.dtbo").write_bytes(fdt)
        cls.kernel = cls.root / "kernel8.img"
        kernel = bytearray(64)
        struct.pack_into("<Q", kernel, 8, 0x80000)
        kernel[0x38:0x3C] = b"ARM\x64"
        cls.kernel.write_bytes(kernel)
        cls.config = cls.root / "config.txt"
        cls.config.write_text(
            "arm_64bit=1\nenable_uart=1\nuart_2ndstage=1\n"
            "kernel=kernel8.img\ndtoverlay=disable-bt\ngpu_mem=64\n",
            encoding="ascii",
        )
        digests = {name: hashlib.sha256((cls.firmware / name).read_bytes()).hexdigest()
                   for name in FIRMWARE_SHA256}
        manifest_patch = patch.dict(FIRMWARE_SHA256, digests)
        manifest_patch.start()
        cls.addClassCleanup(manifest_patch.stop)
        cls.image = cls.root / "valid.img"
        build_rpi4_sd_image(
            str(cls.kernel),
            str(cls.config),
            str(cls.image),
            firmware_dir=cls.firmware,
            image_mib=258,
        )

    @classmethod
    def tearDownClass(cls):
        cls.temp_dir.cleanup()

    def copy_image(self, name):
        path = self.root / name
        shutil.copyfile(self.image, path)
        self.addCleanup(path.unlink)
        return path

    def replace_in_image(self, image, source, destination):
        subprocess.run(
            ["mcopy", "-o", "-i", f"{image}@@1048576", str(source), destination],
            check=True,
            stdout=subprocess.DEVNULL,
        )

    def test_valid_image_contains_required_assets_and_exact_kernel(self):
        self.assertGreaterEqual(verify_sd_image(str(self.image), str(self.kernel)), 65525)

    def test_verifier_rejects_missing_required_firmware(self):
        image = self.copy_image("missing.img")
        subprocess.run(
            ["mdel", "-i", f"{image}@@1048576", "::/start4.elf"],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        with self.assertRaisesRegex(AssertionError, "Missing required FAT32 file: START4.ELF"):
            verify_sd_image(str(image), str(self.kernel))

    def test_verifier_rejects_empty_firmware(self):
        image = self.copy_image("empty.img")
        empty = self.root / "empty.bin"
        empty.write_bytes(b"")
        self.replace_in_image(image, empty, "::/start4.elf")
        with self.assertRaisesRegex(AssertionError, "START4.ELF is empty"):
            verify_sd_image(str(image), str(self.kernel))

    def test_verifier_checks_overlay_and_kernel_reference(self):
        image = self.copy_image("invalid-overlay.img")
        invalid_overlay = self.root / "invalid.dtbo"
        invalid_overlay.write_bytes(b"not an FDT overlay")
        self.replace_in_image(image, invalid_overlay, "::/overlays/disable-bt.dtbo")
        with self.assertRaisesRegex(AssertionError, "disable-bt.dtbo is not a valid"):
            verify_sd_image(str(image), str(self.kernel))

        other_kernel = self.root / "other-kernel.img"
        other_kernel.write_bytes(b"not the built kernel")
        with self.assertRaisesRegex(AssertionError, "does not match"):
            verify_sd_image(str(self.image), str(other_kernel))

    def test_missing_dtb_overlay_and_kernel(self):
        image = self.copy_image("missing-required.img")
        for path in ("bcm2711-rpi-4-b.dtb", "overlays/disable-bt.dtbo", "kernel8.img"):
            with self.subTest(path=path):
                shutil.copyfile(self.image, image)
                subprocess.run(["mdel", "-i", f"{image}@@1048576", "::/" + path], check=True)
                with self.assertRaisesRegex(AssertionError, "Missing required FAT32 file"):
                    verify_sd_image(str(image), str(self.kernel))

    def test_nonempty_truncated_firmware_fails(self):
        image = self.copy_image("truncated.img")
        shortened = self.root / "short.elf"
        shortened.write_bytes((self.firmware / "start4.elf").read_bytes()[:-1])
        self.replace_in_image(image, shortened, "::/start4.elf")
        with self.assertRaisesRegex(AssertionError, "firmware SHA-256 mismatch"):
            verify_sd_image(str(image), str(self.kernel))

    def test_verifier_checks_uart_and_aarch64_configuration(self):
        image = self.copy_image("missing-uart.img")
        bad_config = self.root / "bad-config.txt"
        bad_config.write_text("arm_64bit=1\nkernel=kernel8.img\n", encoding="ascii")
        self.replace_in_image(image, bad_config, "::/config.txt")
        with self.assertRaisesRegex(AssertionError, "enable_uart=1"):
            verify_sd_image(str(image), str(self.kernel))


if __name__ == "__main__":
    unittest.main()
