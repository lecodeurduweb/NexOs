"""Pinned Raspberry Pi 4 boot firmware provenance and digests."""

FIRMWARE_VERSION = "1.20260915"
FIRMWARE_COMMIT = "6f0881cba8bea8ec24956a5718714730e9936ec5"
FIRMWARE_BASE_URL = (
    f"https://raw.githubusercontent.com/raspberrypi/firmware/{FIRMWARE_COMMIT}/boot/"
)
FIRMWARE_SHA256 = {
    "start4.elf": "560ead37044d849325755d3684ac1f74654b3ce6450604a42df6dd832cda9ede",
    "fixup4.dat": "d181d5055daebac22513d6904fa9ce21d1e99b852cc391af095ade6f0b45c400",
    "bcm2711-rpi-4-b.dtb": "75761b73c284e26623e4d1624bff13e67bce2ae620880efd81d6571a3739fcfb",
    "overlays/disable-bt.dtbo": "ea69d22dedc607fee75eec57d8a4cc0f0eab93cd75393e61a64c49fbac912d02",
}
