extern crate alloc;

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use std::sync::Mutex;

#[macro_export]
macro_rules! klog {
    ($level:expr, $subsystem:expr, $format:literal $(, $arg:expr)* $(,)?) => {{
        let _ = ($level, $subsystem);
        let _ = format_args!($format $(, $arg)*);
    }};
}

mod log {
    pub enum LogLevel {
        Info,
    }
}

mod drivers {
    pub mod block {
        #[allow(dead_code)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum BlockError {
            OutOfBounds,
            ReadOnly,
            IoError,
            Unaligned,
            InvalidSize,
            NotReady,
        }

        #[allow(dead_code)]
        pub trait BlockDevice: Send {
            fn name(&self) -> &str;
            fn block_size(&self) -> usize;
            fn block_count(&self) -> u64;
            fn read_blocks(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), BlockError>;
            fn write_blocks(&mut self, lba: u64, buf: &[u8]) -> Result<(), BlockError>;
        }
    }
}

#[path = "../../drivers/block/sd_emmc2.rs"]
#[allow(dead_code, unused_imports)]
mod sd_emmc2;

use drivers::block::{BlockDevice, BlockError};
use sd_emmc2::EmmcBus;

const EMMC_BLKSIZECNT: usize = 0x04;
const EMMC_ARG1: usize = 0x08;
const EMMC_CMDTM: usize = 0x0C;
const EMMC_RESP0: usize = 0x10;
const EMMC_RESP1: usize = 0x14;
const EMMC_RESP2: usize = 0x18;
const EMMC_RESP3: usize = 0x1C;
const EMMC_DATA: usize = 0x20;
const EMMC_STATUS: usize = 0x24;
const EMMC_CONTROL1: usize = 0x2C;
const EMMC_INTERRUPT: usize = 0x30;
const EMMC_SLOTISR_VER: usize = 0xFC;

const INT_CMD_DONE: u32 = 1 << 0;
const INT_DATA_DONE: u32 = 1 << 1;
const INT_WRITE_RDY: u32 = 1 << 4;
const INT_READ_RDY: u32 = 1 << 5;
const INT_CARD_INTERRUPT: u32 = 1 << 8;
const INT_ERR: u32 = 1 << 15;
const INT_CMD_TIMEOUT: u32 = 1 << 16;
const INT_DATA_TIMEOUT: u32 = 1 << 20;
const CONTROL1_RESET_CMD: u32 = 1 << 25;
const CONTROL1_RESET_DATA: u32 = 1 << 26;

#[derive(Clone, Copy)]
enum InjectError {
    Command,
    Data,
}

struct MockState {
    high_capacity: bool,
    arg1: u32,
    ctl1: u32,
    status: u32,
    interrupt: u32,
    response: [u32; 4],
    rx_fifo: VecDeque<u32>,
    rx_words: usize,
    tx_words: usize,
    command_args: Vec<u32>,
    interrupt_acks: Vec<u32>,
    line_resets: Vec<u32>,
    fail_next: Option<InjectError>,
    reset_stuck: bool,
    inhibit_stuck: u32,
}

#[derive(Clone)]
struct MockBus(Arc<Mutex<MockState>>);

impl MockBus {
    fn new(high_capacity: bool) -> (Self, Arc<Mutex<MockState>>) {
        let state = Arc::new(Mutex::new(MockState {
            high_capacity,
            arg1: 0,
            ctl1: 0,
            status: 0,
            interrupt: 0,
            response: [0; 4],
            rx_fifo: VecDeque::new(),
            rx_words: 0,
            tx_words: 0,
            command_args: Vec::new(),
            interrupt_acks: Vec::new(),
            line_resets: Vec::new(),
            fail_next: None,
            reset_stuck: false,
            inhibit_stuck: 0,
        }));
        (Self(Arc::clone(&state)), state)
    }
}

impl EmmcBus for MockBus {
    fn read_reg(&self, off: usize) -> u32 {
        let mut state = self.0.lock().unwrap();
        match off {
            EMMC_SLOTISR_VER => 0x0003_0000,
            EMMC_STATUS => state.status,
            EMMC_CONTROL1 => state.ctl1,
            EMMC_INTERRUPT => {
                state.interrupt
                    | if state.interrupt & (INT_CMD_TIMEOUT | INT_DATA_TIMEOUT) != 0 {
                        INT_ERR
                    } else {
                        0
                    }
            }
            EMMC_RESP0 => state.response[0],
            EMMC_RESP1 => state.response[1],
            EMMC_RESP2 => state.response[2],
            EMMC_RESP3 => state.response[3],
            EMMC_DATA => {
                let word = state.rx_fifo.pop_front().unwrap_or(0);
                state.rx_words += 1;
                if state.rx_words == 128 {
                    if matches!(state.fail_next, Some(InjectError::Data)) {
                        state.fail_next = None;
                        state.interrupt |= INT_DATA_TIMEOUT | INT_CARD_INTERRUPT;
                        state.status |= 0x2;
                    } else {
                        state.interrupt |= INT_DATA_DONE;
                    }
                }
                word
            }
            _ => 0,
        }
    }

    fn write_reg(&mut self, off: usize, val: u32) {
        let mut state = self.0.lock().unwrap();
        match off {
            EMMC_ARG1 => state.arg1 = val,
            EMMC_CONTROL1 => {
                let resets = val & (CONTROL1_RESET_CMD | CONTROL1_RESET_DATA);
                if resets != 0 {
                    state.line_resets.push(resets);
                }
                if resets & CONTROL1_RESET_CMD != 0 && state.inhibit_stuck & 0x1 == 0 {
                    state.status &= !0x1;
                }
                if resets & CONTROL1_RESET_DATA != 0 && state.inhibit_stuck & 0x2 == 0 {
                    state.status &= !0x2;
                }
                state.status |= state.inhibit_stuck;
                state.ctl1 = if state.reset_stuck {
                    val & !(1 << 24)
                } else {
                    val & !(1 << 24 | CONTROL1_RESET_CMD | CONTROL1_RESET_DATA)
                } | (1 << 1);
            }
            EMMC_INTERRUPT => {
                state.interrupt_acks.push(val);
                state.interrupt &= !val;
            }
            EMMC_CMDTM => {
                let command = (val >> 24) & 0x3F;
                match command {
                    0 => state.interrupt |= INT_CMD_DONE,
                    2 => state.interrupt |= INT_CMD_DONE,
                    3 => {
                        state.response[0] = 0x1234_0000;
                        state.interrupt |= INT_CMD_DONE;
                    }
                    7 => state.interrupt |= INT_CMD_DONE | INT_DATA_DONE,
                    8 => {
                        state.response[0] = state.arg1;
                        state.interrupt |= INT_CMD_DONE;
                    }
                    9 => {
                        if state.high_capacity {
                            state.response[3] = 1 << 22;
                            state.response[1] = 0x3F_FFFF << 8;
                        } else {
                            state.response[2] = 9 << 8;
                            state.response[1] = 3 << 22;
                        }
                        state.interrupt |= INT_CMD_DONE;
                    }
                    16 => state.interrupt |= INT_CMD_DONE,
                    17 => {
                        let arg = state.arg1;
                        state.command_args.push(arg);
                        if matches!(state.fail_next, Some(InjectError::Command)) {
                            state.fail_next = None;
                            state.status |= 0x1;
                            state.interrupt |= INT_CMD_TIMEOUT | INT_CARD_INTERRUPT;
                            return;
                        }
                        state.rx_fifo = VecDeque::from(vec![0; 128]);
                        state.rx_words = 0;
                        state.interrupt |= INT_CMD_DONE | INT_READ_RDY;
                    }
                    24 => {
                        let arg = state.arg1;
                        state.command_args.push(arg);
                        state.tx_words = 0;
                        state.interrupt |= INT_CMD_DONE | INT_WRITE_RDY;
                    }
                    41 => {
                        state.response[0] =
                            (1 << 31) | if state.high_capacity { 1 << 30 } else { 0 };
                        state.interrupt |= INT_CMD_DONE;
                    }
                    55 => state.interrupt |= INT_CMD_DONE,
                    _ => state.interrupt |= INT_CMD_DONE,
                }
            }
            EMMC_DATA => {
                state.tx_words += 1;
                if state.tx_words == 128 {
                    if matches!(state.fail_next, Some(InjectError::Data)) {
                        state.fail_next = None;
                        state.interrupt |= INT_DATA_TIMEOUT | INT_CARD_INTERRUPT;
                        state.status |= 0x2;
                    } else {
                        state.interrupt |= INT_DATA_DONE;
                    }
                }
            }
            EMMC_BLKSIZECNT => {}
            _ => {}
        }
    }
}

fn initialized_device(high_capacity: bool) -> (impl BlockDevice, Arc<Mutex<MockState>>) {
    let (bus, state) = MockBus::new(high_capacity);
    let mut device = sd_emmc2::Bcm2711Emmc2Generic::with_bus(bus, "host-test");
    device.init().unwrap();
    (device, state)
}

#[test]
fn sdhc_last_lba_is_not_truncated_and_invalid_ranges_are_rejected() {
    let (mut device, state) = initialized_device(true);
    let mut one_sector = [0; 512];

    assert_eq!(device.block_count(), 1u64 << 32);
    assert_eq!(device.read_blocks(u32::MAX as u64, &mut one_sector), Ok(()));
    assert_eq!(state.lock().unwrap().command_args.as_slice(), &[u32::MAX]);

    let mut two_sectors = [0; 1024];
    assert_eq!(
        device.read_blocks(u32::MAX as u64 - 1, &mut two_sectors),
        Ok(())
    );
    assert_eq!(
        &state.lock().unwrap().command_args[1..],
        &[u32::MAX - 1, u32::MAX]
    );
    assert_eq!(device.write_blocks(u32::MAX as u64, &[0; 512]), Ok(()));
    assert_eq!(state.lock().unwrap().command_args.last(), Some(&u32::MAX));

    let command_count = state.lock().unwrap().command_args.len();
    assert_eq!(
        device.read_blocks(1u64 << 32, &mut one_sector),
        Err(BlockError::OutOfBounds)
    );
    assert_eq!(
        device.read_blocks(u64::MAX, &mut one_sector),
        Err(BlockError::OutOfBounds)
    );
    assert_eq!(
        device.write_blocks(1u64 << 32, &[0; 512]),
        Err(BlockError::OutOfBounds)
    );
    assert_eq!(device.read_blocks(0, &mut []), Err(BlockError::InvalidSize));
    assert_eq!(state.lock().unwrap().command_args.len(), command_count);
}

#[test]
fn sdsc_uses_checked_byte_addressing() {
    let (mut device, state) = initialized_device(false);
    let mut sector = [0; 512];

    assert_eq!(device.block_count(), 16);
    assert_eq!(device.read_blocks(15, &mut sector), Ok(()));
    assert_eq!(state.lock().unwrap().command_args.as_slice(), &[15 * 512]);
    assert_eq!(
        device.read_blocks(16, &mut sector),
        Err(BlockError::OutOfBounds)
    );
    assert_eq!(state.lock().unwrap().command_args.len(), 1);
}

#[test]
fn command_error_acknowledges_only_details_and_resets_stuck_command_line() {
    let (mut device, state) = initialized_device(true);
    let mut sector = [0; 512];
    state.lock().unwrap().fail_next = Some(InjectError::Command);

    assert_eq!(device.read_blocks(5, &mut sector), Err(BlockError::IoError));
    {
        let state = state.lock().unwrap();
        assert!(state.interrupt_acks.contains(&INT_CMD_TIMEOUT));
        assert!(state.interrupt & INT_CARD_INTERRUPT != 0);
        assert!(!state.interrupt_acks.contains(&(INT_ERR | INT_CMD_TIMEOUT)));
        assert!(state.line_resets.contains(&CONTROL1_RESET_CMD));
        assert_eq!(state.status & 0x1, 0);
        assert_eq!(state.command_args.len(), 1);
        assert!(state
            .interrupt_acks
            .iter()
            .all(|ack| ack & INT_CARD_INTERRUPT == 0));
    }

    assert_eq!(device.read_blocks(5, &mut sector), Ok(()));
    let state = state.lock().unwrap();
    assert!(state.line_resets.contains(&CONTROL1_RESET_CMD));
    assert_eq!(state.status & 0x1, 0);
    assert!(state.interrupt & INT_CARD_INTERRUPT != 0);
}

#[test]
fn data_error_acknowledges_only_details_and_resets_stuck_data_line() {
    let (mut device, state) = initialized_device(true);
    let mut sector = [0; 512];
    state.lock().unwrap().fail_next = Some(InjectError::Data);

    assert_eq!(device.read_blocks(5, &mut sector), Err(BlockError::IoError));
    {
        let state = state.lock().unwrap();
        assert!(state.interrupt_acks.contains(&INT_DATA_TIMEOUT));
        assert!(state.interrupt & INT_CARD_INTERRUPT != 0);
        assert!(!state.interrupt_acks.contains(&(INT_ERR | INT_DATA_TIMEOUT)));
        assert!(state.line_resets.contains(&CONTROL1_RESET_DATA));
        assert_eq!(state.status & 0x2, 0);
        assert_eq!(state.command_args.len(), 1);
    }

    assert_eq!(device.read_blocks(5, &mut sector), Ok(()));
    let state = state.lock().unwrap();
    assert!(state.line_resets.contains(&CONTROL1_RESET_DATA));
    assert_eq!(state.status & 0x2, 0);
    assert!(state.interrupt & INT_CARD_INTERRUPT != 0);
}

#[test]
fn reset_completion_timeout_disables_further_io() {
    let (mut device, state) = initialized_device(true);
    let mut sector = [0; 512];
    {
        let mut state = state.lock().unwrap();
        state.fail_next = Some(InjectError::Command);
        state.reset_stuck = true;
    }

    assert_eq!(device.read_blocks(5, &mut sector), Err(BlockError::NotReady));
    let commands_after_failure = state.lock().unwrap().command_args.len();
    assert_eq!(
        device.read_blocks(5, &mut sector),
        Err(BlockError::NotReady)
    );
    assert_eq!(
        state.lock().unwrap().command_args.len(),
        commands_after_failure
    );
}

#[test]
fn inhibit_release_timeout_disables_further_io() {
    let (mut device, state) = initialized_device(true);
    let mut sector = [0; 512];
    {
        let mut state = state.lock().unwrap();
        state.fail_next = Some(InjectError::Command);
        state.inhibit_stuck = 0x1;
    }

    assert_eq!(device.read_blocks(5, &mut sector), Err(BlockError::NotReady));
    assert!(state
        .lock()
        .unwrap()
        .line_resets
        .contains(&CONTROL1_RESET_CMD));
    let commands_after_failure = state.lock().unwrap().command_args.len();
    assert_eq!(
        device.read_blocks(5, &mut sector),
        Err(BlockError::NotReady)
    );
    assert_eq!(
        state.lock().unwrap().command_args.len(),
        commands_after_failure
    );
}

#[test]
fn interrupted_write_returns_error_with_indeterminate_media_outcome() {
    let (mut device, state) = initialized_device(true);
    state.lock().unwrap().fail_next = Some(InjectError::Data);

    assert_eq!(
        device.write_blocks(5, &[0; 512]),
        Err(BlockError::IoError)
    );
    let state = state.lock().unwrap();
    assert_eq!(state.command_args.len(), 1);
    assert_eq!(state.tx_words, 128);
    assert!(state.line_resets.contains(&CONTROL1_RESET_DATA));
    assert_eq!(state.status & 0x2, 0);
}

#[test]
fn kernel_embedded_mmio_mock_still_passes() {
    assert_eq!(sd_emmc2::self_test_mock(), Ok(4096));
}
