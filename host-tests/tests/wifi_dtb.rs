mod sync {
    pub struct SpinLock<T>(std::sync::Mutex<T>);

    impl<T> SpinLock<T> {
        pub const fn new(value: T) -> Self {
            Self(std::sync::Mutex::new(value))
        }

        pub fn lock(&self) -> std::sync::MutexGuard<'_, T> {
            self.0.lock().unwrap()
        }
    }
}

#[path = "../../drivers/dtb.rs"]
#[allow(dead_code)]
mod dtb;

fn word(buffer: &mut Vec<u8>, value: u32) {
    buffer.extend_from_slice(&value.to_be_bytes());
}

struct Tree {
    body: Vec<u8>,
    names: Vec<u8>,
}

impl Tree {
    fn node(&mut self, name: &str) {
        word(&mut self.body, 1);
        self.body.extend_from_slice(name.as_bytes());
        self.body.push(0);
        self.align();
    }

    fn align(&mut self) {
        self.body.resize(self.body.len().next_multiple_of(4), 0);
    }

    fn prop(&mut self, key: &str, value: &[u8]) {
        word(&mut self.body, 3);
        word(&mut self.body, value.len() as u32);
        word(&mut self.body, self.names.len() as u32);
        self.names.extend_from_slice(key.as_bytes());
        self.names.push(0);
        self.body.extend_from_slice(value);
        self.align();
    }

    fn cells(&mut self, key: &str, cells: &[u32]) {
        self.prop(
            key,
            &cells
                .iter()
                .flat_map(|x| x.to_be_bytes())
                .collect::<Vec<_>>(),
        );
    }

    fn finish(mut self) -> Option<dtb::WifiSdioInfo> {
        for _ in 0..4 {
            word(&mut self.body, 2);
        }
        word(&mut self.body, 9);
        let strings = 56 + self.body.len() as u32;
        let size = strings + self.names.len() as u32;
        let mut blob = Vec::new();
        for field in [
            0xd00dfeed,
            size,
            56,
            strings,
            40,
            17,
            16,
            0,
            self.names.len() as u32,
            self.body.len() as u32,
        ] {
            word(&mut blob, field);
        }
        blob.extend_from_slice(&[0; 16]);
        blob.extend(self.body);
        blob.extend(self.names);
        blob.resize(blob.len().next_multiple_of(8), 0);
        let aligned: Vec<u64> = blob
            .chunks_exact(8)
            .map(|x| u64::from_ne_bytes(x.try_into().unwrap()))
            .collect();
        dtb::parse(aligned.as_ptr() as usize).unwrap().wifi_sdio
    }
}

fn probe(host_status: &[u8], child_status: &[u8], function: u32) -> Option<dtb::WifiSdioInfo> {
    let mut tree = Tree {
        body: Vec::new(),
        names: Vec::new(),
    };
    tree.node("");
    tree.cells("#address-cells", &[1]);
    tree.cells("#size-cells", &[1]);
    tree.node("soc");
    tree.cells("#address-cells", &[1]);
    tree.cells("#size-cells", &[1]);
    tree.cells("ranges", &[0x7e000000, 0xfe000000, 0x01800000]);
    tree.node("mmcnr@7e300000");
    tree.prop("compatible", b"brcm,bcm2835-mmc\0brcm,bcm2835-sdhci\0");
    tree.cells("reg", &[0x7e300000, 0x100]);
    tree.cells("interrupts", &[0, 126, 4]);
    tree.cells("#address-cells", &[1]);
    tree.cells("#size-cells", &[0]);
    tree.prop("status", host_status);
    tree.node("wifi@1");
    tree.prop("compatible", b"brcm,bcm4329-fmac\0");
    tree.cells("reg", &[function]);
    tree.prop("status", child_status);
    tree.finish()
}

#[test]
fn enabled_wifi_child_uses_translated_sdio_parent_registers() {
    let wifi = probe(b"okay\0", b"okay\0", 1).unwrap();
    assert_eq!(
        (wifi.base, wifi.size, wifi.irq, wifi.function),
        (0xfe300000, 0x100, Some(158), 1)
    );
}

#[test]
fn disabled_nodes_and_wrong_function_are_not_discovered() {
    assert!(probe(b"disabled\0", b"okay\0", 1).is_none());
    assert!(probe(b"okay\0", b"disabled\0", 1).is_none());
    assert!(probe(b"okay\0", b"okay\0", 2).is_none());
}
