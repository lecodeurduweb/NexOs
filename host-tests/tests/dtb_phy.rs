use nexos_host_tests::dtb;

fn append_word(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn append_name(out: &mut Vec<u8>, name: &str) {
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn append_property(structure: &mut Vec<u8>, strings: &mut Vec<u8>, name: &str, value: &[u8]) {
    let name_offset = strings.len() as u32;
    strings.extend_from_slice(name.as_bytes());
    strings.push(0);
    append_word(structure, 3);
    append_word(structure, value.len() as u32);
    append_word(structure, name_offset);
    structure.extend_from_slice(value);
    while structure.len() % 4 != 0 {
        structure.push(0);
    }
}

fn cells(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn genet_dtb() -> Vec<u8> {
    let mut structure = Vec::new();
    let mut strings = Vec::new();
    append_word(&mut structure, 1);
    append_name(&mut structure, "");
    append_property(&mut structure, &mut strings, "#address-cells", &cells(&[2]));
    append_property(&mut structure, &mut strings, "#size-cells", &cells(&[1]));

    append_word(&mut structure, 1);
    append_name(&mut structure, "ethernet@1000");
    append_property(
        &mut structure,
        &mut strings,
        "compatible",
        b"brcm,bcm2711-genet-v5\0",
    );
    append_property(
        &mut structure,
        &mut strings,
        "reg",
        &cells(&[0, 0x1000, 0x10000]),
    );
    append_property(&mut structure, &mut strings, "phy-handle", &cells(&[0x44]));
    append_property(&mut structure, &mut strings, "phy-mode", b"rgmii-rxid\0");
    append_property(
        &mut structure,
        &mut strings,
        "interrupts",
        &cells(&[0, 157, 4, 0, 158, 4]),
    );

    append_word(&mut structure, 1);
    append_name(&mut structure, "mdio");
    append_property(&mut structure, &mut strings, "#address-cells", &cells(&[1]));
    append_property(&mut structure, &mut strings, "#size-cells", &cells(&[0]));
    append_word(&mut structure, 1);
    append_name(&mut structure, "ethernet-phy@5");
    append_property(
        &mut structure,
        &mut strings,
        "compatible",
        b"ethernet-phy-ieee802.3-c22\0",
    );
    append_property(&mut structure, &mut strings, "reg", &cells(&[5]));
    append_property(&mut structure, &mut strings, "phandle", &cells(&[0x44]));
    for _ in 0..4 {
        append_word(&mut structure, 2);
    }
    append_word(&mut structure, 9);

    let reserve_offset = 40usize;
    let structure_offset = 56usize;
    let strings_offset = structure_offset + structure.len();
    let total_size = strings_offset + strings.len();
    let mut dtb = vec![0u8; total_size];
    for (offset, value) in [
        (0, 0xD00D_FEED),
        (4, total_size as u32),
        (8, structure_offset as u32),
        (12, strings_offset as u32),
        (16, reserve_offset as u32),
        (20, 17),
        (24, 16),
        (28, 0),
        (32, strings.len() as u32),
        (36, structure.len() as u32),
    ] {
        dtb[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    }
    dtb[structure_offset..strings_offset].copy_from_slice(&structure);
    dtb[strings_offset..].copy_from_slice(&strings);
    dtb
}

#[test]
fn resolves_genet_phy_address_through_device_tree_phandle() {
    let mut bytes = genet_dtb();
    let info = dtb::parse(bytes.as_mut_ptr() as usize).unwrap();
    assert_eq!(info.genet_base, Some(0x1000));
    assert_eq!(info.genet_size, 0x10000);
    assert_eq!(info.genet_phy_addr, Some(5));
    assert!(info.genet_rxid);
    assert_eq!(info.genet_irq, Some(189));
}
