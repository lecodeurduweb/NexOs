//! Raspberry Pi 4 (BCM2711) GENET v5 Gigabit Ethernet Driver.
//!
//! STATUS: Compiled; deterministic MMIO mock only. The mock does not validate
//! BCM2711 register behavior, DMA, PHY/link, or packet I/O; no Pi 4 hardware test
//! has been performed. See docs/RPI4_OFFICIAL_DRIVERS.md for provenance.
//! Discovered dynamically from DTB `compatible = "brcm,bcm2711-genet-v5"`.
//! Enforces 32-bit DMA descriptor addresses (`alloc_frame_below(0x1_0000_0000)`)
//! for BCM2711 peripheral DMA compatibility on 8 GiB boards.

#![allow(dead_code)]

use alloc::vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::drivers::net::{NetDevice, NetError, RxOutcome};
use crate::klog;
use crate::log::LogLevel;
use crate::memory::phys;

// GENET v5 register block offsets (from DTB base, typically 0xFD58_0000)
const SYS_REV_CTRL: usize = 0x000;
const SYS_PORT_CTRL: usize = 0x004;
const SYS_RBUF_FLUSH_CTRL: usize = 0x008;

const EXT_RGMII_OOB_CTRL: usize = 0x08C;

const INTRL2_0_STAT: usize = 0x200;
const INTRL2_0_SET: usize = 0x204;
const INTRL2_0_CLEAR: usize = 0x208;
const INTRL2_0_MASK_STATUS: usize = 0x20C;
const INTRL2_0_MASK_SET: usize = 0x210;
const INTRL2_0_MASK_CLEAR: usize = 0x214;
const INTRL2_1_OFFSET: usize = 0x40;
const DEFAULT_RING_IRQS: u32 = (1 << 13) | (1 << 16);
static IRQ_BASE: AtomicUsize = AtomicUsize::new(0);
static IRQ_LINE: AtomicU32 = AtomicU32::new(u32::MAX);

/// Acknowledge queue-16 completions without acquiring the network lock.
pub fn handle_irq(intid: u32) -> bool {
    if intid != IRQ_LINE.load(Ordering::Acquire) {
        return false;
    }
    let base = IRQ_BASE.load(Ordering::Relaxed);
    clear_completion_irq(base);
    true
}

fn clear_completion_irq(base: usize) {
    unsafe {
        let status = read_volatile((base + INTRL2_0_STAT) as *const u32);
        write_volatile(
            (base + INTRL2_0_CLEAR) as *mut u32,
            status & DEFAULT_RING_IRQS,
        );
    }
    crate::arch::dsb_sy();
}
const RBUF_CTRL: usize = 0x300;
const RBUF_64B_EN: u32 = 1 << 0;
const RBUF_ALIGN_2B: u32 = 1 << 1;
const OOB_LINK: u32 = 1 << 4;
const OOB_DISABLE: u32 = 1 << 5;
const RGMII_MODE_EN: u32 = 1 << 6;
const ID_MODE_DIS: u32 = 1 << 16;

const UMAC_CMD: usize = 0x808;
const UMAC_MAC0: usize = 0x80C;
const UMAC_MAC1: usize = 0x810;
const UMAC_MAX_FRAME_LEN: usize = 0x814;
const UMAC_TX_FLUSH: usize = 0xB34;
const UMAC_MIB_CTRL: usize = 0xD80;
const UMAC_MDF_CTRL: usize = 0xE50;
const UMAC_MDF_ADDR: usize = 0xE54;
const MDF_FILTER_COUNT: usize = 17;
const MDIO_CMD: usize = 0xE14;

// RDMA / TDMA descriptor & ring register bases
const RDMA_OFF: usize = 0x2000;
const TDMA_OFF: usize = 0x4000;
const DMA_RING_REG_BASE_OFF: usize = 0x0C00;
const DMA_RING_CFG_OFF: usize = 0x1040;
const DMA_CTRL_OFF: usize = 0x1044;
const DMA_STATUS_OFF: usize = 0x1048;
const DMA_SCB_BURST_OFF: usize = 0x104C;
const BCM2711_SCB_BURST: u32 = 8;
const DMA_DISABLED: u32 = 1;

const DEFAULT_RING_IDX: usize = 16;
const RING_REG_STRIDE: usize = 0x40;
const RING_DESC_COUNT: usize = 16;
const RX_BUF_SIZE: u32 = 2048;

// RDMA per-ring register offsets
const RDMA_WRITE_PTR: usize = 0x00;
const RDMA_PROD_INDEX: usize = 0x08;
const RDMA_CONS_INDEX: usize = 0x0C;
const RDMA_RING_BUF_SIZE: usize = 0x10;
const RDMA_START_ADDR: usize = 0x14;
const RDMA_END_ADDR: usize = 0x1C;
const RDMA_MBUF_DONE_THRESH: usize = 0x24;
const RDMA_XON_XOFF_THRESH: usize = 0x28;
const RDMA_READ_PTR: usize = 0x2C;

// TDMA per-ring register offsets
const TDMA_READ_PTR: usize = 0x00;
const TDMA_CONS_INDEX: usize = 0x08;
const TDMA_PROD_INDEX: usize = 0x0C;
const TDMA_RING_BUF_SIZE: usize = 0x10;
const TDMA_START_ADDR: usize = 0x14;
const TDMA_END_ADDR: usize = 0x1C;
const TDMA_MBUF_DONE_THRESH: usize = 0x24;
const TDMA_FLOW_PERIOD: usize = 0x28;
const TDMA_WRITE_PTR: usize = 0x2C;

// UMAC_CMD bits
const CMD_TX_EN: u32 = 1 << 0;
const CMD_RX_EN: u32 = 1 << 1;
const CMD_SPEED_10: u32 = 0 << 2;
const CMD_SPEED_100: u32 = 1 << 2;
const CMD_SPEED_1000: u32 = 2 << 2;
const CMD_HALF_DUPLEX: u32 = 1 << 10;
const CMD_SW_RESET: u32 = 1 << 13;

// MDIO_CMD bits & MII registers
const MDIO_START_BUSY: u32 = 1 << 29;
const MDIO_READ_FAIL: u32 = 1 << 28;
const MDIO_READ: u32 = 1 << 27;
const MDIO_WRITE: u32 = 1 << 26;
const MDIO_PMD_SHIFT: u32 = 21;
const MDIO_REG_SHIFT: u32 = 16;
const MII_BMCR: u32 = 0;
const MII_BMSR: u32 = 1;
const MII_PHY_ID1: u32 = 2;
const MII_PHY_ID2: u32 = 3;
const BMCR_AUTONEG: u16 = 1 << 12;
const BMCR_POWER_DOWN: u16 = 1 << 11;
const BMCR_ISOLATE: u16 = 1 << 10;
const BMCR_RESTART_AUTONEG: u16 = 1 << 9;
const BMSR_NEGOTIATED_LINK: u16 = (1 << 2) | (1 << 5);
// Broadcom BCM54210E model match and Clause-22 shadow registers.
const BCM54210E_MODEL: u32 = 0x600D_84A0;
const BCM54XX_AUX_CONTROL: u32 = 0x18;
const BCM54XX_MISC_SHADOW: u16 = 7;
const BCM54XX_MISC_READ: u16 = (BCM54XX_MISC_SHADOW << 12) | BCM54XX_MISC_SHADOW;
const BCM54XX_RX_SKEW: u16 = 1 << 8;
const BCM54XX_SHADOW: u32 = 0x1C;
const BCM54XX_CLOCK_SHADOW: u16 = 3 << 10;
const BCM54XX_CLOCK_DATA: u16 = 0x03FF;
const BCM54XX_TX_DELAY: u16 = 1 << 9;
const BCM54XX_SHADOW_WRITE: u16 = 1 << 15;
const MII_ADVERTISE: u32 = 4;
const MII_LPA: u32 = 5;
const MII_CTRL1000: u32 = 9;
const MII_STAT1000: u32 = 10;

// Descriptor flags (length occupies bits [27:16])
const DMA_SOP: u32 = 1 << 13;
const DMA_EOP: u32 = 1 << 14;
const DMA_TX_APPEND_CRC: u32 = 1 << 6;
const DMA_TX_QTAG_MASK: u32 = 0x3F << 7;
const DMA_LEN_SHIFT: u32 = 16;
const DMA_RX_ERROR_MASK: u32 = 0x001F; // OV, CRC, RXER, NO, LG

#[repr(C)]
#[derive(Clone, Copy)]
struct GenetDmaDesc {
    length_status: u32,
    address_lo: u32,
    address_hi: u32,
}

pub struct Bcm2711Genet {
    base: usize,
    phy_id: Option<u8>,
    mac: [u8; 6],
    dtb_mac_set: bool,
    initialized: bool,
    tx_prod_idx: u32,
    rx_cons_idx: u32,
    rx_dropped: u64,
    tx_bufs: [u64; RING_DESC_COUNT],
    rx_bufs: [u64; RING_DESC_COUNT],
}

impl Bcm2711Genet {
    pub fn new(base: usize) -> Self {
        Self {
            base,
            phy_id: None,
            mac: [0; 6],
            dtb_mac_set: false,
            initialized: false,
            tx_prod_idx: 0,
            rx_cons_idx: 0,
            rx_dropped: 0,
            tx_bufs: [0; RING_DESC_COUNT],
            rx_bufs: [0; RING_DESC_COUNT],
        }
    }

    pub fn enable_completion_irq(&self, intid: u32) {
        if self.initialized {
            IRQ_BASE.store(self.base, Ordering::Relaxed);
            IRQ_LINE.store(intid, Ordering::Release);
            self.write32(INTRL2_0_CLEAR, DEFAULT_RING_IRQS);
            crate::drivers::gicv2::enable_irq(intid);
            self.write32(INTRL2_0_MASK_CLEAR, DEFAULT_RING_IRQS);
        }
    }

    pub fn set_mac_addr(&mut self, mac: [u8; 6]) {
        if mac != [0; 6] && mac[0] & 1 == 0 {
            self.mac = mac;
            self.dtb_mac_set = true;
        }
    }

    pub fn set_phy_id(&mut self, phy_id: u8) {
        if phy_id < 32 {
            self.phy_id = Some(phy_id);
        }
    }

    #[inline(always)]
    fn read32(&self, off: usize) -> u32 {
        unsafe { read_volatile((self.base + off) as *const u32) }
    }

    #[inline(always)]
    fn write32(&self, off: usize, val: u32) {
        unsafe { write_volatile((self.base + off) as *mut u32, val) }
    }

    #[inline(always)]
    fn rdma_ring_off() -> usize {
        RDMA_OFF + DMA_RING_REG_BASE_OFF + DEFAULT_RING_IDX * RING_REG_STRIDE
    }

    #[inline(always)]
    fn tdma_ring_off() -> usize {
        TDMA_OFF + DMA_RING_REG_BASE_OFF + DEFAULT_RING_IDX * RING_REG_STRIDE
    }

    fn read_desc(&self, off: usize) -> GenetDmaDesc {
        GenetDmaDesc {
            length_status: self.read32(off),
            address_lo: self.read32(off + 4),
            address_hi: self.read32(off + 8),
        }
    }

    fn write_desc(&self, off: usize, desc: GenetDmaDesc) {
        self.write32(off + 4, desc.address_lo);
        self.write32(off + 8, desc.address_hi);
        self.write32(off, desc.length_status);
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), NetError> {
        let t_off = Self::tdma_ring_off();
        let mut timeout = 500_000u32;
        loop {
            let cons = self.read32(t_off + TDMA_CONS_INDEX) & 0xFFFF;
            let in_flight = ((self.tx_prod_idx as u16).wrapping_sub(cons as u16)) as usize;
            if in_flight < RING_DESC_COUNT {
                break;
            }
            if timeout == 0 {
                return Err(NetError::TxTimeout);
            }
            timeout -= 1;
            core::hint::spin_loop();
        }

        let idx = (self.tx_prod_idx as usize) % RING_DESC_COUNT;
        let buf_pa = self.tx_bufs[idx];
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buf_pa as *mut u8, frame.len());
        }
        crate::arch::mmu::dcache_clean_range(buf_pa as usize, frame.len());

        let desc = GenetDmaDesc {
            length_status: ((frame.len() as u32) << DMA_LEN_SHIFT)
                | DMA_TX_QTAG_MASK
                | DMA_SOP
                | DMA_EOP
                | DMA_TX_APPEND_CRC,
            address_lo: buf_pa as u32,
            address_hi: (buf_pa >> 32) as u32,
        };
        self.write_desc(TDMA_OFF + idx * 12, desc);
        crate::arch::dsb_sy();

        self.tx_prod_idx = (self.tx_prod_idx + 1) & 0xFFFF;
        self.write32(t_off + TDMA_PROD_INDEX, self.tx_prod_idx);
        Ok(())
    }

    fn mdio_read(&self, reg: u32) -> Option<u16> {
        self.mdio_transaction(reg, MDIO_READ)
    }

    fn mdio_transaction(&self, reg: u32, op: u32) -> Option<u16> {
        let phy_id = self.phy_id? as u32;
        let cmd = op | ((phy_id & 0x1F) << MDIO_PMD_SHIFT) | ((reg & 0x1F) << MDIO_REG_SHIFT);
        let clock = crate::arch::timer::read_cntfrq();
        let deadline = crate::arch::timer::read_cntpct().saturating_add((clock / 500).max(1));
        while self.read32(MDIO_CMD) & MDIO_START_BUSY != 0 {
            if crate::arch::timer::read_cntpct() >= deadline {
                return None;
            }
            core::hint::spin_loop();
        }
        self.write32(MDIO_CMD, cmd);
        self.write32(MDIO_CMD, cmd | MDIO_START_BUSY);
        let deadline = crate::arch::timer::read_cntpct().saturating_add((clock / 500).max(1));
        loop {
            let value = self.read32(MDIO_CMD);
            if value & MDIO_START_BUSY == 0 {
                return (op & MDIO_READ == 0 || value & MDIO_READ_FAIL == 0)
                    .then_some(value as u16);
            }
            if crate::arch::timer::read_cntpct() >= deadline {
                return None;
            }
            core::hint::spin_loop();
        }
    }

    fn mdio_write(&self, reg: u32, value: u16) -> Result<(), NetError> {
        self.mdio_transaction(reg, MDIO_WRITE | u32::from(value))
            .map(|_| ())
            .ok_or(NetError::HardwareError)
    }

    fn set_bcm54210e_rxid(&self) -> Result<bool, NetError> {
        // PHY supplies only the receive delay in rgmii-rxid mode.
        self.mdio_write(BCM54XX_AUX_CONTROL, BCM54XX_MISC_READ)?;
        let misc = self
            .mdio_read(BCM54XX_AUX_CONTROL)
            .ok_or(NetError::HardwareError)?;
        let update_rx = misc & BCM54XX_RX_SKEW == 0;
        if update_rx {
            let value = (misc & !7) | BCM54XX_MISC_SHADOW | BCM54XX_RX_SKEW;
            self.mdio_write(BCM54XX_AUX_CONTROL, BCM54XX_SHADOW_WRITE | value)?;
            self.mdio_write(BCM54XX_AUX_CONTROL, BCM54XX_MISC_READ)?;
            if self
                .mdio_read(BCM54XX_AUX_CONTROL)
                .ok_or(NetError::HardwareError)?
                & BCM54XX_RX_SKEW
                == 0
            {
                return Err(NetError::HardwareError);
            }
        }

        self.mdio_write(BCM54XX_SHADOW, BCM54XX_CLOCK_SHADOW)?;
        let clock = self
            .mdio_read(BCM54XX_SHADOW)
            .ok_or(NetError::HardwareError)?;
        let update_tx = clock & BCM54XX_TX_DELAY != 0;
        if update_tx {
            let data = clock & (BCM54XX_CLOCK_DATA & !BCM54XX_TX_DELAY);
            self.mdio_write(
                BCM54XX_SHADOW,
                BCM54XX_SHADOW_WRITE | BCM54XX_CLOCK_SHADOW | data,
            )?;
            self.mdio_write(BCM54XX_SHADOW, BCM54XX_CLOCK_SHADOW)?;
            if self
                .mdio_read(BCM54XX_SHADOW)
                .ok_or(NetError::HardwareError)?
                & BCM54XX_TX_DELAY
                != 0
            {
                return Err(NetError::HardwareError);
            }
        }
        Ok(update_rx || update_tx)
    }

    pub fn prepare_phy(&self) -> Result<(), NetError> {
        let first = self.mdio_read(MII_PHY_ID1).ok_or(NetError::HardwareError)?;
        let second = self.mdio_read(MII_PHY_ID2).ok_or(NetError::HardwareError)?;
        if (first, second) == (0, 0) || (first, second) == (u16::MAX, u16::MAX) {
            return Err(NetError::HardwareError);
        }
        let model = ((u32::from(first) << 16) | u32::from(second)) & !0x0F;
        let timing_changed = if model == BCM54210E_MODEL {
            self.set_bcm54210e_rxid()?
        } else {
            // An unrecognized PHY may have different vendor shadow registers.
            false
        };
        let control = self.mdio_read(MII_BMCR).ok_or(NetError::HardwareError)?;
        let active = (control & !(BMCR_POWER_DOWN | BMCR_ISOLATE)) | BMCR_AUTONEG;
        if active != control || timing_changed {
            self.mdio_write(MII_BMCR, active | BMCR_RESTART_AUTONEG)?;
            let observed = self.mdio_read(MII_BMCR).ok_or(NetError::HardwareError)?;
            if observed & (BMCR_AUTONEG | BMCR_POWER_DOWN | BMCR_ISOLATE) != BMCR_AUTONEG {
                return Err(NetError::HardwareError);
            }
        }
        klog!(
            LogLevel::Info,
            "genet",
            "Clause-22 PHY ID {:04x}:{:04x}",
            first,
            second
        );
        Ok(())
    }

    fn negotiated_link(&self) -> Option<(u32, bool)> {
        let _ = self.mdio_read(MII_BMSR);
        let status = self.mdio_read(MII_BMSR)?;
        if status & BMSR_NEGOTIATED_LINK != BMSR_NEGOTIATED_LINK {
            return None;
        }
        negotiated_mode(
            self.mdio_read(MII_ADVERTISE)?,
            self.mdio_read(MII_LPA)?,
            self.mdio_read(MII_CTRL1000)?,
            self.mdio_read(MII_STAT1000)?,
        )
    }

    fn configure_link(&self) -> bool {
        let mode = self.negotiated_link();
        let oob = self.read32(EXT_RGMII_OOB_CTRL);
        if let Some((speed, full_duplex)) = mode {
            let duplex = if full_duplex { 0 } else { CMD_HALF_DUPLEX };
            let command = speed | duplex | CMD_TX_EN | CMD_RX_EN;
            if command != self.read32(UMAC_CMD) {
                self.write32(UMAC_CMD, command);
                let mbps = match speed {
                    CMD_SPEED_1000 => 1000,
                    CMD_SPEED_100 => 100,
                    _ => 10,
                };
                klog!(
                    LogLevel::Info,
                    "genet",
                    "PHY negotiated {} Mbps {} duplex",
                    mbps,
                    if full_duplex { "full" } else { "half" }
                );
            }
            if oob & OOB_LINK == 0 {
                self.write32(EXT_RGMII_OOB_CTRL, oob | OOB_LINK);
            }
            true
        } else {
            if oob & OOB_LINK != 0 {
                self.write32(EXT_RGMII_OOB_CTRL, oob & !OOB_LINK);
                self.write32(UMAC_CMD, 0);
                klog!(
                    LogLevel::Warn,
                    "genet",
                    "PHY link lost or negotiation incomplete"
                );
            }
            false
        }
    }

    fn wait_us(us: u64) {
        let start = crate::arch::timer::read_cntpct();
        let ticks = (crate::arch::timer::read_cntfrq() * us).div_ceil(1_000_000);
        while crate::arch::timer::read_cntpct().wrapping_sub(start) < ticks {
            core::hint::spin_loop();
        }
    }

    fn stop_dma(&self, dma: usize) -> bool {
        self.write32(dma + DMA_CTRL_OFF, 0);
        let start = crate::arch::timer::read_cntpct();
        let timeout = (crate::arch::timer::read_cntfrq() / 100).max(1);
        while self.read32(dma + DMA_STATUS_OFF) & DMA_DISABLED == 0 {
            if crate::arch::timer::read_cntpct().wrapping_sub(start) >= timeout {
                return false;
            }
            core::hint::spin_loop();
        }
        crate::arch::dsb_sy();
        true
    }

    fn configure_rx_filters(&self) {
        let [_, _, _, a, b, c] = self.mac;
        let addresses = [
            [0xff; 6],                   // Ethernet broadcast, including DHCP
            self.mac,                    // Unicast
            [0x33, 0x33, 0, 0, 0, 1],    // IPv6 all-nodes
            [0x33, 0x33, 0xff, a, b, c], // IPv6 EUI-64 solicited-node
        ];
        let mut enabled = 0;
        for (index, [a, b, c, d, e, f]) in addresses.into_iter().enumerate() {
            let addr = UMAC_MDF_ADDR + index * 8;
            self.write32(addr, u16::from_be_bytes([a, b]) as u32);
            self.write32(addr + 4, u32::from_be_bytes([c, d, e, f]));
            enabled |= 1 << (MDF_FILTER_COUNT - index - 1);
        }
        self.write32(UMAC_MDF_CTRL, enabled);
    }

    pub fn free_rings(&mut self) {
        self.write32(INTRL2_0_MASK_SET, DEFAULT_RING_IRQS);
        if IRQ_BASE.load(Ordering::Relaxed) == self.base {
            IRQ_LINE.store(u32::MAX, Ordering::Release);
        }
        self.write32(UMAC_CMD, 0);
        let tx_stopped = self.stop_dma(TDMA_OFF);
        let rx_stopped = self.stop_dma(RDMA_OFF);
        self.initialized = false;
        if !tx_stopped || !rx_stopped {
            // Keep DMA-owned pages reserved if the engine did not stop.
            klog!(
                LogLevel::Error,
                "genet",
                "DMA stop timed out; retaining DMA buffers"
            );
            return;
        }
        for i in 0..RING_DESC_COUNT {
            if self.tx_bufs[i] != 0 {
                let _ = phys::free_frame(self.tx_bufs[i]);
                self.tx_bufs[i] = 0;
            }
            if self.rx_bufs[i] != 0 {
                let _ = phys::free_frame(self.rx_bufs[i]);
                self.rx_bufs[i] = 0;
            }
        }
        self.initialized = false;
    }

    pub fn init(&mut self) -> Result<(), NetError> {
        if self.phy_id.is_none()
            || self.initialized
            || self.rx_bufs.iter().any(|&p| p != 0)
            || self.tx_bufs.iter().any(|&p| p != 0)
        {
            return Err(NetError::HardwareError);
        }
        let rev = self.read32(SYS_REV_CTRL);
        let major = (rev >> 24) & 0x0F;
        if !matches!(major, 6 | 7) {
            return Err(NetError::HardwareError);
        }

        self.write32(INTRL2_0_MASK_SET, 0xFFFF_FFFF);
        self.write32(INTRL2_0_CLEAR, 0xFFFF_FFFF);
        self.write32(INTRL2_0_MASK_SET + INTRL2_1_OFFSET, 0xFFFF_FFFF);
        self.write32(INTRL2_0_CLEAR + INTRL2_1_OFFSET, 0xFFFF_FFFF);
        if !self.stop_dma(TDMA_OFF) || !self.stop_dma(RDMA_OFF) {
            klog!(
                LogLevel::Error,
                "genet",
                "Could not stop DMA before initialization"
            );
            return Err(NetError::HardwareError);
        }

        self.write32(SYS_PORT_CTRL, 3);
        // Keep the address provisioned by boot firmware before resetting the MAC.
        if !self.dtb_mac_set {
            let mac0 = self.read32(UMAC_MAC0);
            let mac1 = self.read32(UMAC_MAC1);
            self.mac = [
                ((mac0 >> 24) & 0xFF) as u8,
                ((mac0 >> 16) & 0xFF) as u8,
                ((mac0 >> 8) & 0xFF) as u8,
                (mac0 & 0xFF) as u8,
                ((mac1 >> 8) & 0xFF) as u8,
                (mac1 & 0xFF) as u8,
            ];
        }
        if self.mac == [0; 6] || self.mac[0] & 1 != 0 {
            return Err(NetError::HardwareError);
        }
        self.write32(SYS_RBUF_FLUSH_CTRL, 1 << 1);
        Self::wait_us(10);
        self.write32(SYS_RBUF_FLUSH_CTRL, 0);
        Self::wait_us(10);
        self.write32(UMAC_CMD, CMD_SW_RESET);
        Self::wait_us(2);
        self.write32(UMAC_CMD, 0);
        self.write32(UMAC_TX_FLUSH, 1);
        Self::wait_us(10);
        self.write32(UMAC_TX_FLUSH, 0);

        // Always program UMAC_MAC0/MAC1 with the active MAC (from DTB or firmware)
        self.write32(
            UMAC_MAC0,
            ((self.mac[0] as u32) << 24)
                | ((self.mac[1] as u32) << 16)
                | ((self.mac[2] as u32) << 8)
                | (self.mac[3] as u32),
        );
        self.write32(
            UMAC_MAC1,
            ((self.mac[4] as u32) << 8) | (self.mac[5] as u32),
        );

        self.configure_rx_filters();

        // The RX path consumes raw Ethernet frames without alignment or status prefix.
        let rbuf = self.read32(RBUF_CTRL) & !(RBUF_64B_EN | RBUF_ALIGN_2B);
        self.write32(RBUF_CTRL, rbuf);
        self.write32(UMAC_MAX_FRAME_LEN, 1536);
        self.write32(UMAC_MIB_CTRL, 0x7);
        self.write32(UMAC_MIB_CTRL, 0);

        // The allocator returns physical addresses; the kernel currently identity-maps RAM,
        // so those addresses are also valid CPU/cache-maintenance VAs. No IOMMU translation
        // is implemented, and DMA buffers are conservatively restricted below 4 GiB.
        for i in 0..RING_DESC_COUNT {
            let Some(tx) = phys::alloc_frame_below(0x1_0000_0000) else {
                self.free_rings();
                return Err(NetError::HardwareError);
            };
            self.tx_bufs[i] = tx;
            let Some(rx) = phys::alloc_frame_below(0x1_0000_0000) else {
                self.free_rings();
                return Err(NetError::HardwareError);
            };
            self.rx_bufs[i] = rx;
            crate::arch::mmu::dcache_invalidate_range(
                self.rx_bufs[i] as usize,
                RX_BUF_SIZE as usize,
            );
        }

        self.write32(RDMA_OFF + DMA_SCB_BURST_OFF, BCM2711_SCB_BURST);
        self.write32(TDMA_OFF + DMA_SCB_BURST_OFF, BCM2711_SCB_BURST);
        self.write32(RDMA_OFF + DMA_RING_CFG_OFF + 0x6C, 0); // Default RX ring timeout.

        for i in 0..RING_DESC_COUNT {
            let desc = GenetDmaDesc {
                length_status: RX_BUF_SIZE << DMA_LEN_SHIFT,
                address_lo: self.rx_bufs[i] as u32,
                address_hi: (self.rx_bufs[i] >> 32) as u32,
            };
            self.write_desc(RDMA_OFF + i * 12, desc);
        }
        crate::arch::dsb_sy();

        let r_off = Self::rdma_ring_off();
        let ring_words_end = (RING_DESC_COUNT as u32) * 3 - 1;
        self.write32(r_off + RDMA_WRITE_PTR, 0);
        // The ring pointers and bounds are split into low and high words.
        for offset in [0x04, 0x18, 0x20, 0x30] {
            self.write32(r_off + offset, 0);
        }
        self.write32(r_off + RDMA_READ_PTR, 0);
        self.write32(r_off + RDMA_PROD_INDEX, 0);
        self.write32(r_off + RDMA_CONS_INDEX, 0);
        self.write32(
            r_off + RDMA_RING_BUF_SIZE,
            ((RING_DESC_COUNT as u32) << 16) | RX_BUF_SIZE,
        );
        self.write32(r_off + RDMA_START_ADDR, 0);
        self.write32(r_off + RDMA_END_ADDR, ring_words_end);
        self.write32(r_off + RDMA_MBUF_DONE_THRESH, 1);
        self.write32(r_off + RDMA_XON_XOFF_THRESH, (5 << 16) | 16);

        let t_off = Self::tdma_ring_off();
        self.write32(t_off + TDMA_READ_PTR, 0);
        // The ring pointers and bounds are split into low and high words.
        for offset in [0x04, 0x18, 0x20, 0x30] {
            self.write32(t_off + offset, 0);
        }
        self.write32(t_off + TDMA_WRITE_PTR, 0);
        self.write32(t_off + TDMA_CONS_INDEX, 0);
        self.write32(t_off + TDMA_PROD_INDEX, 0);
        self.write32(
            t_off + TDMA_RING_BUF_SIZE,
            ((RING_DESC_COUNT as u32) << 16) | RX_BUF_SIZE,
        );
        self.write32(t_off + TDMA_START_ADDR, 0);
        self.write32(t_off + TDMA_END_ADDR, ring_words_end);
        self.write32(t_off + TDMA_MBUF_DONE_THRESH, 1);
        self.write32(t_off + TDMA_FLOW_PERIOD, 0);

        self.tx_prod_idx = 0;
        self.rx_cons_idx = 0;

        self.write32(RDMA_OFF + DMA_RING_CFG_OFF, 1 << DEFAULT_RING_IDX);
        self.write32(TDMA_OFF + DMA_RING_CFG_OFF, 1 << DEFAULT_RING_IDX);
        self.write32(RDMA_OFF + DMA_CTRL_OFF, (1 << (DEFAULT_RING_IDX + 1)) | 1);
        self.write32(TDMA_OFF + DMA_CTRL_OFF, (1 << (DEFAULT_RING_IDX + 1)) | 1);

        let oob = self.read32(EXT_RGMII_OOB_CTRL);
        self.write32(
            EXT_RGMII_OOB_CTRL,
            (oob & !(OOB_DISABLE | ID_MODE_DIS | OOB_LINK)) | RGMII_MODE_EN,
        );
        let link_up = self.configure_link();

        let phy_bmsr = self.mdio_read(MII_BMSR).unwrap_or(0);
        self.initialized = true;

        klog!(
            LogLevel::Info,
            "genet",
            "BCM2711 GENET v5 initialized at {:#x} rev={:#x} PHY={:?} MAC={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} BMSR={:#06x} negotiated_link={} [NON TESTÉ SUR MATÉRIEL]",
            self.base,
            rev,
            self.phy_id,
            self.mac[0],
            self.mac[1],
            self.mac[2],
            self.mac[3],
            self.mac[4],
            self.mac[5],
            phy_bmsr,
            link_up
        );
        Ok(())
    }
}

impl NetDevice for Bcm2711Genet {
    fn name(&self) -> &str {
        "bcm2711-genet0"
    }

    fn mac_addr(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        if !self.initialized {
            return false;
        }
        self.configure_link()
    }

    fn send_frame(&mut self, frame: &[u8]) -> Result<(), NetError> {
        if !self.initialized {
            return Err(NetError::NotInitialized);
        }
        if frame.len() > 1518 {
            return Err(NetError::FrameTooLarge);
        }
        if !self.configure_link() {
            return Err(NetError::LinkDown);
        }
        self.transmit_frame(frame)
    }

    fn recv_frame(&mut self, out: &mut [u8]) -> Option<usize> {
        for _ in 0..RING_DESC_COUNT {
            match self.receive(out) {
                RxOutcome::Frame(len) => return Some(len),
                RxOutcome::Dropped => continue,
                _ => return None,
            }
        }
        None
    }

    fn receive(&mut self, out: &mut [u8]) -> RxOutcome {
        if !self.initialized {
            return RxOutcome::Fault(NetError::NotInitialized);
        }
        let r_off = Self::rdma_ring_off();
        let prod = self.read32(r_off + RDMA_PROD_INDEX) & 0xFFFF;
        if prod == (self.rx_cons_idx & 0xFFFF) {
            return RxOutcome::Empty;
        }

        if (prod as u16).wrapping_sub(self.rx_cons_idx as u16) as usize > RING_DESC_COUNT {
            return RxOutcome::Fault(NetError::HardwareError);
        }
        crate::arch::dsb_sy();
        let idx = (self.rx_cons_idx as usize) % RING_DESC_COUNT;
        let desc = self.read_desc(RDMA_OFF + idx * 12);
        let len = ((desc.length_status >> DMA_LEN_SHIFT) & 0x0FFF) as usize;
        let rx_err = (desc.length_status & DMA_RX_ERROR_MASK) != 0;
        let single_pkt = (desc.length_status & (DMA_SOP | DMA_EOP)) == (DMA_SOP | DMA_EOP);

        let copy_len = if !rx_err && single_pkt && (14..=1536).contains(&len) && len <= out.len() {
            crate::arch::mmu::dcache_invalidate_range(
                self.rx_bufs[idx] as usize,
                len.min(RX_BUF_SIZE as usize),
            );
            let n = len.min(out.len());
            if n > 0 {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        self.rx_bufs[idx] as *const u8,
                        out.as_mut_ptr(),
                        n,
                    );
                }
            }
            n
        } else {
            0
        };

        let reset = GenetDmaDesc {
            length_status: RX_BUF_SIZE << DMA_LEN_SHIFT,
            address_lo: self.rx_bufs[idx] as u32,
            address_hi: (self.rx_bufs[idx] >> 32) as u32,
        };
        self.write_desc(RDMA_OFF + idx * 12, reset);
        crate::arch::dsb_sy();

        self.rx_cons_idx = (self.rx_cons_idx + 1) & 0xFFFF;
        self.write32(r_off + RDMA_CONS_INDEX, self.rx_cons_idx);
        if copy_len > 0 {
            return RxOutcome::Frame(copy_len);
        }
        self.rx_dropped = self.rx_dropped.saturating_add(1);
        RxOutcome::Dropped
    }
}

fn negotiated_mode(advertise: u16, lpa: u16, ctrl1000: u16, stat1000: u16) -> Option<(u32, bool)> {
    if ctrl1000 & (1 << 9) != 0 && stat1000 & (1 << 11) != 0 {
        return Some((CMD_SPEED_1000, true));
    }
    if ctrl1000 & (1 << 8) != 0 && stat1000 & (1 << 10) != 0 {
        return Some((CMD_SPEED_1000, false));
    }
    let common = advertise & lpa;
    [
        (8, CMD_SPEED_100, true),
        (7, CMD_SPEED_100, false),
        (6, CMD_SPEED_10, true),
        (5, CMD_SPEED_10, false),
    ]
    .into_iter()
    .find_map(|(bit, speed, full)| (common & (1 << bit) != 0).then_some((speed, full)))
}

/// Deterministic MMIO ring & MAC self-test for `Bcm2711Genet` (runs in QEMU without Pi 4 HW).
pub fn self_test_mock() -> Result<(), NetError> {
    if core::mem::size_of::<GenetDmaDesc>() != 12
        || negotiated_mode(1 << 8, 0, 1 << 9, 1 << 11) != Some((CMD_SPEED_1000, true))
        || negotiated_mode((1 << 8) | (1 << 5), (1 << 8) | (1 << 5), 0, 0)
            != Some((CMD_SPEED_100, true))
        || negotiated_mode(1 << 5, 1 << 5, 0, 0) != Some((CMD_SPEED_10, false))
        || negotiated_mode(0, 0, 0, 0).is_some()
    {
        return Err(NetError::HardwareError);
    }

    let mut mock_mmio = vec![0u32; 0x5400 / 4];
    let base = mock_mmio.as_mut_ptr() as usize;

    let mut genet = Bcm2711Genet::new(base);
    genet.set_phy_id(1);
    // Should reject uninitialized send & invalid rev=0
    if genet.send_frame(&[0u8; 64]) != Err(NetError::NotInitialized) {
        return Err(NetError::HardwareError);
    }
    if genet.init() != Err(NetError::HardwareError) {
        return Err(NetError::HardwareError);
    }

    // Populate GENET v5 revision & simulate DTB MAC address + simulated TX/RX ring
    unsafe {
        write_volatile((base + SYS_REV_CTRL) as *mut u32, 0x0600_0000);
        write_volatile((base + RDMA_OFF + DMA_STATUS_OFF) as *mut u32, DMA_DISABLED);
        write_volatile((base + TDMA_OFF + DMA_STATUS_OFF) as *mut u32, DMA_DISABLED);
    }
    let test_mac = [0xDC, 0xA6, 0x32, 0x11, 0x22, 0x33];
    genet.set_mac_addr(test_mac);
    genet.init()?;
    if unsafe { read_volatile((base + UMAC_CMD) as *const u32) } != 0 {
        genet.free_rings();
        return Err(NetError::HardwareError);
    }

    if genet.mac_addr() != test_mac {
        genet.free_rings();
        return Err(NetError::HardwareError);
    }
    // Check UMAC_MAC0/MAC1 registers were programmed
    let mac0 = unsafe { read_volatile((base + UMAC_MAC0) as *const u32) };
    let mac1 = unsafe { read_volatile((base + UMAC_MAC1) as *const u32) };
    if mac0 != 0xDCA6_3211
        || mac1 != 0x2233
        || genet.read32(UMAC_MDF_CTRL) != 0x1E000
        || genet.read32(UMAC_MDF_ADDR + 4) != 0xFFFF_FFFF
        || genet.read32(RDMA_OFF + DMA_SCB_BURST_OFF) != BCM2711_SCB_BURST
        || genet.read32(TDMA_OFF + DMA_SCB_BURST_OFF) != BCM2711_SCB_BURST
    {
        genet.free_rings();
        return Err(NetError::HardwareError);
    }

    genet.write32(INTRL2_0_STAT, DEFAULT_RING_IRQS | (1 << 23));
    clear_completion_irq(base);
    if genet.read32(INTRL2_0_CLEAR) != DEFAULT_RING_IRQS {
        genet.free_rings();
        return Err(NetError::HardwareError);
    }

    // Simulate TX frame
    let tx_pkt = [0xABu8; 64];
    if genet.send_frame(&tx_pkt) != Err(NetError::LinkDown) {
        genet.free_rings();
        return Err(NetError::HardwareError);
    }
    genet.transmit_frame(&tx_pkt)?;
    let prod = unsafe {
        read_volatile((base + Bcm2711Genet::tdma_ring_off() + TDMA_PROD_INDEX) as *const u32)
    };
    if prod != 1 {
        genet.free_rings();
        return Err(NetError::HardwareError);
    }

    // Producer/consumer arithmetic remains bounded when the 16-bit indices wrap.
    genet.tx_prod_idx = 0xFFFF;
    unsafe {
        write_volatile(
            (base + Bcm2711Genet::tdma_ring_off() + TDMA_CONS_INDEX) as *mut u32,
            0xFFF8,
        );
    }
    genet.transmit_frame(&tx_pkt)?;
    let wrapped_prod = unsafe {
        read_volatile((base + Bcm2711Genet::tdma_ring_off() + TDMA_PROD_INDEX) as *const u32)
    };
    if wrapped_prod != 0 {
        genet.free_rings();
        return Err(NetError::HardwareError);
    }

    // Simulate RX frame in ring slot 0
    let rx_pa = genet.rx_bufs[0];
    unsafe {
        core::ptr::copy_nonoverlapping(tx_pkt.as_ptr(), rx_pa as *mut u8, 64);
        crate::arch::mmu::dcache_clean_range(rx_pa as usize, 64);
    }
    genet.write_desc(
        RDMA_OFF,
        GenetDmaDesc {
            length_status: (64u32 << DMA_LEN_SHIFT) | DMA_SOP | DMA_EOP,
            address_lo: rx_pa as u32,
            address_hi: (rx_pa >> 32) as u32,
        },
    );
    unsafe {
        write_volatile(
            (base + Bcm2711Genet::rdma_ring_off() + RDMA_PROD_INDEX) as *mut u32,
            1,
        );
    }

    let mut rx_out = [0u8; 128];
    let n = genet
        .recv_frame(&mut rx_out)
        .ok_or(NetError::HardwareError)?;
    if n != 64 || rx_out[..64] != tx_pkt {
        genet.free_rings();
        return Err(NetError::HardwareError);
    }

    // A rejected descriptor is consumed and must not hide the following valid frame.
    let rx_pa1 = genet.rx_bufs[1];
    let rx_pa2 = genet.rx_bufs[2];
    unsafe {
        core::ptr::copy_nonoverlapping(tx_pkt.as_ptr(), rx_pa2 as *mut u8, 64);
        crate::arch::mmu::dcache_clean_range(rx_pa2 as usize, 64);
    }
    genet.write_desc(
        RDMA_OFF + 12,
        GenetDmaDesc {
            length_status: (64u32 << DMA_LEN_SHIFT) | DMA_SOP | DMA_EOP | 0x02,
            address_lo: rx_pa1 as u32,
            address_hi: (rx_pa1 >> 32) as u32,
        },
    );
    genet.write_desc(
        RDMA_OFF + 24,
        GenetDmaDesc {
            length_status: (64u32 << DMA_LEN_SHIFT) | DMA_SOP | DMA_EOP | (1 << 5),
            address_lo: rx_pa2 as u32,
            address_hi: (rx_pa2 >> 32) as u32,
        },
    );
    unsafe {
        write_volatile(
            (base + Bcm2711Genet::rdma_ring_off() + RDMA_PROD_INDEX) as *mut u32,
            3,
        );
    }
    let n = genet
        .recv_frame(&mut rx_out)
        .ok_or(NetError::HardwareError)?;
    if n != 64 || rx_out[..64] != tx_pkt || genet.recv_frame(&mut rx_out).is_some() {
        genet.free_rings();
        return Err(NetError::HardwareError);
    }

    genet.free_rings();
    Ok(())
}
