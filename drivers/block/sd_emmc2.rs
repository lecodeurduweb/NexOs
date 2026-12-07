//! Raspberry Pi 4 (BCM2711) EMMC2 / SDHCI Host Controller Driver.
//!
//! STATUS: Compiled; deterministic bus mock only. The mock does not validate
//! BCM2711 controller behavior, SD-card signaling, or physical media I/O; no Pi 4
//! hardware test has been performed (QEMU 7.2.22 lacks `raspi4b`).
//! Command/data failures trigger bounded recovery before returning. A failed
//! write may still have changed media, even when recovery succeeds.
//! Address discovered dynamically via DTB (`compatible = "brcm,bcm2711-emmc2"`).

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::ptr::{read_volatile, write_volatile};

use crate::drivers::block::{BlockDevice, BlockError};
use crate::klog;
use crate::log::LogLevel;

const EMMC_BLKSIZECNT: usize = 0x04;
const EMMC_ARG1: usize = 0x08;
const EMMC_CMDTM: usize = 0x0C;
const EMMC_RESP0: usize = 0x10;
const EMMC_RESP1: usize = 0x14;
const EMMC_RESP2: usize = 0x18;
const EMMC_RESP3: usize = 0x1C;
const EMMC_DATA: usize = 0x20;
const EMMC_STATUS: usize = 0x24;
const EMMC_CONTROL0: usize = 0x28;
const EMMC_CONTROL1: usize = 0x2C;
const EMMC_INTERRUPT: usize = 0x30;
const EMMC_IRPT_MASK: usize = 0x34;
const EMMC_IRPT_EN: usize = 0x38;
const EMMC_SLOTISR_VER: usize = 0xFC;

const CMD_CRC_CHECK: u32 = 1 << 19;
const CMD_INDEX_CHECK: u32 = 1 << 20;
const CMD_HAS_DATA: u32 = 1 << 21;
const RESP_R1: u32 = (2 << 16) | CMD_CRC_CHECK | CMD_INDEX_CHECK;
const RESP_R1B: u32 = RESP_R1 | (1 << 16);
const RESP_R2: u32 = (1 << 16) | CMD_CRC_CHECK;
const RESP_R3: u32 = 2 << 16;
const CMD_GO_IDLE: u32 = 0;
const CMD_ALL_SEND_CID: u32 = (2 << 24) | RESP_R2;
const CMD_SEND_REL_ADDR: u32 = (3 << 24) | RESP_R1; // R6 framing
const CMD_SELECT_CARD: u32 = (7 << 24) | RESP_R1B;
const CMD_SEND_IF_COND: u32 = (8 << 24) | RESP_R1; // R7 framing
const CMD_SEND_CSD: u32 = (9 << 24) | RESP_R2;
const CMD_SET_BLOCKLEN: u32 = (16 << 24) | RESP_R1;
const CMD_READ_SINGLE: u32 = (17 << 24) | CMD_HAS_DATA | RESP_R1 | (1 << 4);
const CMD_WRITE_SINGLE: u32 = (24 << 24) | CMD_HAS_DATA | RESP_R1;
const CMD_APP_CMD: u32 = (55 << 24) | RESP_R1;
const ACMD_SEND_OP_COND: u32 = (41 << 24) | RESP_R3;

const INT_CMD_DONE: u32 = 1 << 0;
const INT_DATA_DONE: u32 = 1 << 1;
const INT_WRITE_RDY: u32 = 1 << 4;
const INT_READ_RDY: u32 = 1 << 5;
const INT_ERR: u32 = 1 << 15;
const INT_COMMAND_TIMEOUT: u32 = 1 << 16;
const INT_DATA_TIMEOUT: u32 = 1 << 20;
const INT_TUNING_ERROR: u32 = 1 << 26;
const INT_COMMAND_ERRORS: u32 = INT_COMMAND_TIMEOUT | (1 << 17) | (1 << 18) | (1 << 19);
const INT_DATA_ERRORS: u32 =
    INT_DATA_TIMEOUT | (1 << 21) | (1 << 22) | (1 << 23) | (1 << 24) | (1 << 25) | INT_TUNING_ERROR;
const INT_ERROR_DETAIL_MASK: u32 = INT_COMMAND_ERRORS | INT_DATA_ERRORS;
const INT_ERROR_MASK: u32 = INT_ERR | INT_ERROR_DETAIL_MASK;
const INT_STATUS_MASK: u32 =
    INT_CMD_DONE | INT_DATA_DONE | INT_WRITE_RDY | INT_READ_RDY | INT_ERROR_DETAIL_MASK;
const CONTROL1_RESET_CMD: u32 = 1 << 25;
const CONTROL1_RESET_DATA: u32 = 1 << 26;

#[derive(Clone, Copy)]
enum RecoveryPhase {
    Command,
    Data,
}

pub trait EmmcBus: Send {
    fn read_reg(&self, off: usize) -> u32;
    fn write_reg(&mut self, off: usize, val: u32);
}

pub struct VolatileEmmcBus {
    base: usize,
}

impl EmmcBus for VolatileEmmcBus {
    #[inline(always)]
    fn read_reg(&self, off: usize) -> u32 {
        unsafe { read_volatile((self.base + off) as *const u32) }
    }
    #[inline(always)]
    fn write_reg(&mut self, off: usize, val: u32) {
        unsafe { write_volatile((self.base + off) as *mut u32, val) }
    }
}

pub struct Bcm2711Emmc2Generic<B: EmmcBus> {
    bus: B,
    label: &'static str,
    rca: u32,
    sectors: u64,
    sdhc: bool,
    initialized: bool,
}

pub type Bcm2711Emmc2 = Bcm2711Emmc2Generic<VolatileEmmcBus>;

impl Bcm2711Emmc2 {
    pub const fn new(base: usize) -> Self {
        Self {
            bus: VolatileEmmcBus { base },
            label: "emmc2-sd0",
            rca: 0,
            sectors: 0,
            sdhc: true,
            initialized: false,
        }
    }
}

impl<B: EmmcBus> Bcm2711Emmc2Generic<B> {
    pub const fn with_bus(bus: B, label: &'static str) -> Self {
        Self {
            bus,
            label,
            rca: 0,
            sectors: 0,
            sdhc: true,
            initialized: false,
        }
    }

    fn read_reg(&self, off: usize) -> u32 {
        self.bus.read_reg(off)
    }

    fn write_reg(&mut self, off: usize, val: u32) {
        self.bus.write_reg(off, val)
    }

    fn clear_pending_status(&mut self) {
        let pending = self.read_reg(EMMC_INTERRUPT) & INT_STATUS_MASK;
        if pending != 0 {
            self.write_reg(EMMC_INTERRUPT, pending);
        }
    }

    fn acknowledge_error_status(&mut self, status: u32) {
        let details = status & INT_ERROR_DETAIL_MASK;
        if details != 0 {
            // The error summary bit is read-only; clearing its detail clears the summary.
            self.write_reg(EMMC_INTERRUPT, details);
        }
    }

    fn recover_failure(
        &mut self,
        original_error: BlockError,
        phase: Option<RecoveryPhase>,
        status: u32,
    ) -> BlockError {
        self.acknowledge_error_status(status);
        self.clear_pending_status();
        let inhibit = self.read_reg(EMMC_STATUS) & 0x3;
        let reset = (if matches!(phase, Some(RecoveryPhase::Command))
            || status & INT_COMMAND_ERRORS != 0
            || inhibit & 0x1 != 0
        {
            CONTROL1_RESET_CMD
        } else {
            0
        }) | (if matches!(phase, Some(RecoveryPhase::Data))
            || status & INT_DATA_ERRORS != 0
            || inhibit & 0x2 != 0
        {
            CONTROL1_RESET_DATA
        } else {
            0
        });
        let recovery_failed = if reset != 0 {
            let ctl1 = self.read_reg(EMMC_CONTROL1);
            self.write_reg(EMMC_CONTROL1, ctl1 | reset);
            let mut timeout = 100_000u32;
            while self.read_reg(EMMC_CONTROL1) & reset != 0 {
                if timeout == 0 {
                    break;
                }
                timeout -= 1;
                core::hint::spin_loop();
            }
            timeout == 0 && self.read_reg(EMMC_CONTROL1) & reset != 0
        } else {
            false
        };
        let mut inhibit_timeout = 1_000_000u32;
        while !recovery_failed && self.read_reg(EMMC_STATUS) & 0x3 != 0 {
            if inhibit_timeout == 0 {
                break;
            }
            inhibit_timeout -= 1;
            core::hint::spin_loop();
        }
        if recovery_failed || self.read_reg(EMMC_STATUS) & 0x3 != 0 {
            self.initialized = false;
            BlockError::NotReady
        } else {
            original_error
        }
    }

    fn send_cmd(&mut self, cmd: u32, arg: u32) -> Result<u32, BlockError> {
        let mut timeout = 1_000_000u32;
        let busy_response = (cmd & (3 << 16)) == (3 << 16);
        let inhibit_mask = if cmd & CMD_HAS_DATA != 0 || busy_response {
            0x3
        } else {
            0x1
        };
        while (self.read_reg(EMMC_STATUS) & inhibit_mask) != 0 {
            if timeout == 0 {
                let error = self.recover_failure(BlockError::NotReady, None, 0);
                return Err(error);
            }
            timeout -= 1;
            core::hint::spin_loop();
        }
        self.clear_pending_status();
        self.write_reg(EMMC_ARG1, arg);
        self.write_reg(EMMC_CMDTM, cmd);

        timeout = 1_000_000;
        loop {
            let irpt = self.read_reg(EMMC_INTERRUPT);
            if (irpt & INT_ERROR_MASK) != 0 {
                let error =
                    self.recover_failure(BlockError::IoError, Some(RecoveryPhase::Command), irpt);
                return Err(error);
            }
            if (irpt & INT_CMD_DONE) != 0 {
                self.write_reg(EMMC_INTERRUPT, INT_CMD_DONE);
                let response = self.read_reg(EMMC_RESP0);
                if busy_response {
                    self.wait_int(INT_DATA_DONE)?;
                }
                return Ok(response);
            }
            if timeout == 0 {
                let error =
                    self.recover_failure(BlockError::IoError, Some(RecoveryPhase::Command), 0);
                return Err(error);
            }
            timeout -= 1;
            core::hint::spin_loop();
        }
    }

    fn wait_int(&mut self, bit: u32) -> Result<(), BlockError> {
        let mut timeout = 2_000_000u32;
        loop {
            let irpt = self.read_reg(EMMC_INTERRUPT);
            if (irpt & INT_ERROR_MASK) != 0 {
                let phase = if bit == INT_CMD_DONE {
                    RecoveryPhase::Command
                } else {
                    RecoveryPhase::Data
                };
                let error = self.recover_failure(BlockError::IoError, Some(phase), irpt);
                return Err(error);
            }
            if (irpt & bit) != 0 {
                self.write_reg(EMMC_INTERRUPT, bit);
                return Ok(());
            }
            if timeout == 0 {
                let phase = if bit == INT_CMD_DONE {
                    RecoveryPhase::Command
                } else {
                    RecoveryPhase::Data
                };
                let error = self.recover_failure(BlockError::IoError, Some(phase), 0);
                return Err(error);
            }
            timeout -= 1;
            core::hint::spin_loop();
        }
    }

    fn parse_csd_sectors(&self) -> u64 {
        let r3 = self.read_reg(EMMC_RESP3);
        let r2 = self.read_reg(EMMC_RESP2);
        let r1 = self.read_reg(EMMC_RESP1);
        let csd_struct = (r3 >> 22) & 0x3;
        if csd_struct == 1 {
            // CSD v2.0 (SDHC/SDXC)
            // The SDHCI strips the trailing eight bits from a 136-bit response.
            // SD C_SIZE[69:48] therefore lands entirely in RESP1[29:8].
            let c_size = ((r1 >> 8) & 0x3F_FFFF) as u64;
            (c_size + 1) * 1024
        } else if csd_struct == 0 {
            // CSD v1.0 (SDSC)
            let read_bl_len = (r2 >> 8) & 0xF;
            let c_size = (((r2 & 0x3) as u64) << 10) | (((r1 >> 22) & 0x3FF) as u64);
            let c_size_mult = (r1 >> 7) & 0x7;
            let block_len = 1u64 << read_bl_len.min(11);
            let mult = 1u64 << (c_size_mult + 2);
            ((c_size + 1) * mult * block_len) / 512
        } else {
            0
        }
    }

    /// Initialize EMMC2 controller and probe SD card.
    pub fn init(&mut self) -> Result<(), BlockError> {
        self.initialized = false;
        let ver = self.read_reg(EMMC_SLOTISR_VER);
        klog!(
            LogLevel::Info,
            "emmc2",
            "BCM2711 EMMC2 probe '{}' (SLOTISR_VER={:#x})",
            self.label,
            ver
        );

        let ctl1 = self.read_reg(EMMC_CONTROL1);
        self.write_reg(EMMC_CONTROL1, ctl1 | (1 << 24));
        let mut reset_ok = false;
        for _ in 0..100_000 {
            if (self.read_reg(EMMC_CONTROL1) & (1 << 24)) == 0 {
                reset_ok = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !reset_ok {
            return Err(BlockError::NotReady);
        }

        self.write_reg(EMMC_CONTROL0, 0);
        self.write_reg(EMMC_CONTROL1, (1 << 0) | (0x7 << 16) | (0xFA << 8));
        let mut clk_ok = false;
        for _ in 0..100_000 {
            if (self.read_reg(EMMC_CONTROL1) & (1 << 1)) != 0 {
                clk_ok = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !clk_ok {
            return Err(BlockError::NotReady);
        }
        let ctl1 = self.read_reg(EMMC_CONTROL1);
        self.write_reg(EMMC_CONTROL1, ctl1 | (1 << 2));

        self.write_reg(EMMC_IRPT_MASK, 0xFFFF_FFFF);
        self.write_reg(EMMC_IRPT_EN, 0);

        self.send_cmd(CMD_GO_IDLE, 0)?;
        let r7 = self.send_cmd(CMD_SEND_IF_COND, 0x1AA)?;
        if (r7 & 0xFFF) != 0x1AA {
            return Err(BlockError::NotReady);
        }

        let mut acmd_ocr = 0u32;
        let mut ready = false;
        for _ in 0..1000 {
            self.send_cmd(CMD_APP_CMD, 0)?;
            let ocr = self.send_cmd(ACMD_SEND_OP_COND, 0x41FF_8000)?;
            if (ocr & (1 << 31)) != 0 {
                acmd_ocr = ocr;
                ready = true;
                break;
            }
            for _ in 0..1000 {
                core::hint::spin_loop();
            }
        }
        if !ready {
            return Err(BlockError::NotReady);
        }
        self.sdhc = (acmd_ocr & (1 << 30)) != 0;

        let _cid = self.send_cmd(CMD_ALL_SEND_CID, 0)?;
        let r6 = self.send_cmd(CMD_SEND_REL_ADDR, 0)?;
        self.rca = r6 & 0xFFFF_0000;

        self.send_cmd(CMD_SEND_CSD, self.rca)?;
        self.sectors = self.parse_csd_sectors();
        if self.sectors == 0 {
            return Err(BlockError::NotReady);
        }

        self.send_cmd(CMD_SELECT_CARD, self.rca)?;
        if !self.sdhc {
            self.send_cmd(CMD_SET_BLOCKLEN, 512)?;
        }

        self.initialized = true;
        Ok(())
    }

    fn validate_request(&self, lba: u64, len: usize) -> Result<u64, BlockError> {
        if len == 0 || len % 512 != 0 {
            return Err(BlockError::InvalidSize);
        }
        let sectors = (len / 512) as u64;
        let end = lba.checked_add(sectors).ok_or(BlockError::OutOfBounds)?;
        if self.sectors == 0 || end > self.sectors {
            return Err(BlockError::OutOfBounds);
        }
        // SDHCI ARG1 is only 32 bits: prevent truncation of high LBAs and
        // byte-address multiplication overflow on SDSC cards.
        let last_lba = end - 1;
        if self.sdhc {
            if last_lba > u32::MAX as u64 {
                return Err(BlockError::OutOfBounds);
            }
        } else if last_lba > (u32::MAX as u64 / 512) {
            return Err(BlockError::OutOfBounds);
        }
        Ok(sectors)
    }

    fn command_address(&self, lba: u64) -> Result<u32, BlockError> {
        if self.sdhc {
            u32::try_from(lba).map_err(|_| BlockError::OutOfBounds)
        } else {
            let byte_address = lba.checked_mul(512).ok_or(BlockError::OutOfBounds)?;
            u32::try_from(byte_address).map_err(|_| BlockError::OutOfBounds)
        }
    }
}

impl<B: EmmcBus> BlockDevice for Bcm2711Emmc2Generic<B> {
    fn name(&self) -> &str {
        self.label
    }
    fn block_size(&self) -> usize {
        512
    }
    fn block_count(&self) -> u64 {
        self.sectors
    }
    fn read_blocks(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), BlockError> {
        if !self.initialized {
            return Err(BlockError::NotReady);
        }
        let secs = self.validate_request(lba, buf.len())?;

        for s in 0..secs {
            let cur_lba = lba + s;
            let addr = self.command_address(cur_lba)?;
            self.write_reg(EMMC_BLKSIZECNT, (1 << 16) | 512);
            self.send_cmd(CMD_READ_SINGLE, addr)?;
            self.wait_int(INT_READ_RDY)?;
            let sec_off = (s as usize) * 512;
            for w in 0..128 {
                let word = self.read_reg(EMMC_DATA);
                buf[sec_off + w * 4..sec_off + w * 4 + 4].copy_from_slice(&word.to_le_bytes());
            }
            self.wait_int(INT_DATA_DONE)?;
        }
        Ok(())
    }
    fn write_blocks(&mut self, lba: u64, buf: &[u8]) -> Result<(), BlockError> {
        if !self.initialized {
            return Err(BlockError::NotReady);
        }
        let secs = self.validate_request(lba, buf.len())?;

        for s in 0..secs {
            let cur_lba = lba + s;
            let addr = self.command_address(cur_lba)?;
            self.write_reg(EMMC_BLKSIZECNT, (1 << 16) | 512);
            self.send_cmd(CMD_WRITE_SINGLE, addr)?;
            self.wait_int(INT_WRITE_RDY)?;
            let sec_off = (s as usize) * 512;
            for w in 0..128 {
                let word = u32::from_le_bytes([
                    buf[sec_off + w * 4],
                    buf[sec_off + w * 4 + 1],
                    buf[sec_off + w * 4 + 2],
                    buf[sec_off + w * 4 + 3],
                ]);
                self.write_reg(EMMC_DATA, word);
            }
            self.wait_int(INT_DATA_DONE)?;
        }
        Ok(())
    }
}

/// Deterministic MMIO state-machine mock test for `Bcm2711Emmc2` (runs in QEMU without Pi 4 HW).
pub fn self_test_mock() -> Result<u64, BlockError> {
    struct MockEmmc {
        state: RefCell<MockState>,
    }
    struct MockState {
        arg1: u32,
        ctl1: u32,
        status: u32,
        irpt: u32,
        resp: [u32; 4],
        active_lba: usize,
        rx_fifo: VecDeque<u32>,
        tx_words: Vec<u32>,
        disk: Vec<u8>,
        inject_err_next: bool,
    }
    unsafe impl Send for MockEmmc {}

    impl EmmcBus for MockEmmc {
        fn read_reg(&self, off: usize) -> u32 {
            let mut st = self.state.borrow_mut();
            match off {
                EMMC_SLOTISR_VER => 0x0003_0000,
                EMMC_STATUS => st.status,
                EMMC_CONTROL1 => st.ctl1 & !(1 << 24),
                EMMC_INTERRUPT => {
                    st.irpt
                        | if st.irpt & INT_ERROR_DETAIL_MASK != 0 {
                            INT_ERR
                        } else {
                            0
                        }
                }
                EMMC_RESP0 => st.resp[0],
                EMMC_RESP1 => st.resp[1],
                EMMC_RESP2 => st.resp[2],
                EMMC_RESP3 => st.resp[3],
                EMMC_DATA => st.rx_fifo.pop_front().unwrap_or(0),
                _ => 0,
            }
        }
        fn write_reg(&mut self, off: usize, val: u32) {
            let mut st = self.state.borrow_mut();
            match off {
                EMMC_ARG1 => st.arg1 = val,
                EMMC_CONTROL1 => {
                    if val & CONTROL1_RESET_CMD != 0 {
                        st.status &= !0x1;
                    }
                    if val & CONTROL1_RESET_DATA != 0 {
                        st.status &= !0x2;
                    }
                    // CLK_STABLE=1, reset self-cleared.
                    st.ctl1 =
                        (val & !(1 << 24 | CONTROL1_RESET_CMD | CONTROL1_RESET_DATA)) | (1 << 1);
                }
                EMMC_INTERRUPT => st.irpt &= !(val & INT_STATUS_MASK),
                EMMC_CMDTM => {
                    let cmd = (val >> 24) & 0x3F;
                    if st.inject_err_next && (cmd == 17 || cmd == 24) {
                        st.inject_err_next = false;
                        st.irpt |= INT_COMMAND_TIMEOUT;
                        st.status |= 0x1;
                        return;
                    }
                    let checks = val & (CMD_CRC_CHECK | CMD_INDEX_CHECK);
                    let expected_checks = match cmd {
                        0 | 41 => 0,
                        2 | 9 => CMD_CRC_CHECK,
                        _ => CMD_CRC_CHECK | CMD_INDEX_CHECK,
                    };
                    if checks != expected_checks {
                        st.irpt |= INT_ERR;
                        return;
                    }
                    st.irpt |= INT_CMD_DONE;
                    match cmd {
                        8 => st.resp[0] = st.arg1,
                        41 => st.resp[0] = (1 << 31) | (1 << 30), // Ready + SDHC
                        3 => st.resp[0] = 0x1234_0000,
                        7 => st.irpt |= INT_DATA_DONE,
                        9 => {
                            // CSD v2.0 with C_SIZE=3 => 4096 sectors (2 MiB mock SD card)
                            st.resp[3] = 1 << 22;
                            st.resp[2] = 0;
                            st.resp[1] = 3 << 8;
                        }
                        17 => {
                            let lba = st.arg1 as usize;
                            st.active_lba = lba;
                            st.rx_fifo.clear();
                            let base = lba * 512;
                            for w in 0..128 {
                                let off = base + w * 4;
                                let word = u32::from_le_bytes([
                                    st.disk[off],
                                    st.disk[off + 1],
                                    st.disk[off + 2],
                                    st.disk[off + 3],
                                ]);
                                st.rx_fifo.push_back(word);
                            }
                            st.irpt |= INT_READ_RDY | INT_DATA_DONE;
                        }
                        24 => {
                            st.active_lba = st.arg1 as usize;
                            st.tx_words.clear();
                            st.irpt |= INT_WRITE_RDY | INT_DATA_DONE;
                        }
                        _ => st.resp[0] = 0,
                    }
                }
                EMMC_DATA => {
                    st.tx_words.push(val);
                    if st.tx_words.len() == 128 {
                        let base = st.active_lba * 512;
                        for w in 0..128 {
                            let word = st.tx_words[w];
                            st.disk[base + w * 4..base + w * 4 + 4]
                                .copy_from_slice(&word.to_le_bytes());
                        }
                        st.tx_words.clear();
                    }
                }
                _ => {}
            }
        }
    }

    let mock = MockEmmc {
        state: RefCell::new(MockState {
            arg1: 0,
            ctl1: 0,
            status: 0,
            irpt: 0,
            resp: [0; 4],
            active_lba: 0,
            rx_fifo: VecDeque::new(),
            tx_words: Vec::new(),
            disk: vec![0u8; 4096 * 512],
            inject_err_next: false,
        }),
    };

    let mut dev = Bcm2711Emmc2Generic::with_bus(mock, "emmc2-mock");
    // Must fail before init
    let mut sec = [0u8; 512];
    if dev.read_blocks(0, &mut sec) != Err(BlockError::NotReady) {
        return Err(BlockError::IoError);
    }

    dev.init()?;
    if dev.block_count() != 4096 {
        return Err(BlockError::IoError);
    }

    // Write + readback across LBA 5
    sec[0..11].copy_from_slice(b"EMMC2-MOCK!");
    dev.write_blocks(5, &sec)?;
    let mut rb = [0u8; 512];
    dev.read_blocks(5, &mut rb)?;
    if rb != sec {
        return Err(BlockError::IoError);
    }

    // Multi-block (2 sectors = 1024 B) write + readback across LBA 10..11
    let mut two = [0u8; 1024];
    for (i, b) in two.iter_mut().enumerate() {
        *b = ((i * 17) & 0xFF) as u8;
    }
    dev.write_blocks(10, &two)?;
    let mut two_rb = [0u8; 1024];
    dev.read_blocks(10, &mut two_rb)?;
    if two_rb != two {
        return Err(BlockError::IoError);
    }

    // Test zero-size, alignment, and range handling before touching hardware.
    if dev.read_blocks(0, &mut []) != Err(BlockError::InvalidSize)
        || dev.write_blocks(0, &[0; 511]) != Err(BlockError::InvalidSize)
        || dev.read_blocks(u64::MAX, &mut rb) != Err(BlockError::OutOfBounds)
        || dev.read_blocks(4096, &mut rb) != Err(BlockError::OutOfBounds)
    {
        return Err(BlockError::IoError);
    }

    // Inject a command error and verify it is acknowledged and a subsequent read recovers.
    dev.bus.state.borrow_mut().inject_err_next = true;
    if dev.read_blocks(5, &mut rb) != Err(BlockError::IoError) {
        return Err(BlockError::IoError);
    }
    rb.fill(0);
    dev.read_blocks(5, &mut rb)?;
    if rb != sec {
        return Err(BlockError::IoError);
    }

    if dev.write_blocks(4096, &sec) != Err(BlockError::OutOfBounds) {
        return Err(BlockError::IoError);
    }

    Ok(dev.block_count())
}
