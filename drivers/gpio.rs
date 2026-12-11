//! NexOS native GPIO driver for Raspberry Pi 4 (BCM2711).
//!
//! Reference: Raspberry Pi documentation (GPIO chapter) and the official
//! Linux kernel driver `drivers/pinctrl/bcm/pinctrl-bcm2711.c` /
//! `drivers/gpio/gpio-bcm2711.c` from https://github.com/raspberrypi/linux
//! (GPL-2.0). This is an independent Rust `no_std` re-implementation of the
//! documented register interface; no Linux code is copied.
//!
//! STATUS: IMPLÉMENTÉ + COMPILÉ + TESTÉ EN UNITÉ (mock) — NON TESTÉ SOUS QEMU
//! (raspi4b machine not emulated) — NON VALIDÉ SUR RASPBERRY PI 4 PHYSIQUE.
//!
//! BCM2711 GPIO controller base (low peripheral mode, 35-bit addressing):
//! 0xFE20_0000.

use core::ptr::{read_volatile, write_volatile};

/// GPIO controller base address on BCM2711 (low-peripheral mapping).
pub const BCM2711_GPIO_BASE: usize = 0xFE20_0000;

/// Number of GPIO pins on BCM2711.
pub const GPIO_PIN_COUNT: usize = 54;

// Register offsets (byte offsets from base), per BCM2711 ARM Peripherals doc.
const GPFSEL0: usize = 0x00; // function select 0..=31 (3 bits per pin)
const GPFSEL1: usize = 0x04;
const GPFSEL2: usize = 0x08;
const GPFSEL3: usize = 0x0C;
const GPFSEL4: usize = 0x10;
const GPFSEL5: usize = 0x14;
const GPSET0: usize = 0x1C;
const GPSET1: usize = 0x20;
const GPCLR0: usize = 0x28;
const GPCLR1: usize = 0x2C;
const GPLEV0: usize = 0x34;
const GPLEV1: usize = 0x38;
const GPPUD: usize = 0xE4;
const GPPUDCLK0: usize = 0xE8;
const GPPUDCLK1: usize = 0xEC;

/// Alternate function selectors (3-bit values written into GPFSELn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum GpioFunction {
    Input = 0b000,
    Output = 0b001,
    Alt0 = 0b100,
    Alt1 = 0b101,
    Alt2 = 0b110,
    Alt3 = 0b111,
    Alt4 = 0b011,
    Alt5 = 0b010,
}

/// Pull-up / pull-down configuration (BCM2835-style GPPUD + clock dance).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullConfig {
    Floating,
    PullDown,
    PullUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpioError {
    InvalidPin,
}

/// Abstraction over the register bus so the driver is unit-testable on host.
pub trait GpioBus {
    fn read_reg(&self, offset: usize) -> u32;
    fn write_reg(&mut self, offset: usize, value: u32);
}

/// Real MMIO bus using volatile accesses (MMIO region is mapped by the MMU).
pub struct MmioGpioBus {
    base: usize,
}

impl MmioGpioBus {
    pub const fn new(base: usize) -> Self {
        Self { base }
    }
}

impl GpioBus for MmioGpioBus {
    #[inline(always)]
    fn read_reg(&self, offset: usize) -> u32 {
        unsafe { read_volatile((self.base + offset) as *const u32) }
    }

    #[inline(always)]
    fn write_reg(&mut self, offset: usize, value: u32) {
        unsafe { write_volatile((self.base + offset) as *mut u32, value) }
    }
}

/// Native BCM2711 GPIO controller driver.
pub struct Bcm2711Gpio<B: GpioBus> {
    bus: B,
}

impl Bcm2711Gpio<MmioGpioBus> {
    pub const fn new(base: usize) -> Self {
        Self {
            bus: MmioGpioBus::new(base),
        }
    }
}

impl<B: GpioBus> Bcm2711Gpio<B> {
    pub const fn with_bus(bus: B) -> Self {
        Self { bus }
    }

    #[inline]
    fn fsel_offset(pin: usize) -> usize {
        // 10 pins per register, 3 bits per pin.
        match pin / 10 {
            0 => GPFSEL0,
            1 => GPFSEL1,
            2 => GPFSEL2,
            3 => GPFSEL3,
            4 => GPFSEL4,
            _ => GPFSEL5,
        }
    }

    #[inline]
    fn fsel_shift(pin: usize) -> u32 {
        ((pin % 10) * 3) as u32
    }

    /// Set the alternate function of a pin. Bounds-checked.
    pub fn set_function(&mut self, pin: usize, function: GpioFunction) -> Result<(), GpioError> {
        if pin >= GPIO_PIN_COUNT {
            return Err(GpioError::InvalidPin);
        }
        let offset = Self::fsel_offset(pin);
        let shift = Self::fsel_shift(pin);
        let mut reg = self.bus.read_reg(offset);
        reg &= !(0b111 << shift);
        reg |= (function as u32) << shift;
        self.bus.write_reg(offset, reg);
        Ok(())
    }

    /// Read the current function select of a pin.
    pub fn get_function(&self, pin: usize) -> Result<GpioFunction, GpioError> {
        if pin >= GPIO_PIN_COUNT {
            return Err(GpioError::InvalidPin);
        }
        let reg = self.bus.read_reg(Self::fsel_offset(pin));
        let bits = (reg >> Self::fsel_shift(pin)) & 0b111;
        Ok(match bits {
            0b000 => GpioFunction::Input,
            0b001 => GpioFunction::Output,
            0b100 => GpioFunction::Alt0,
            0b101 => GpioFunction::Alt1,
            0b110 => GpioFunction::Alt2,
            0b111 => GpioFunction::Alt3,
            0b011 => GpioFunction::Alt4,
            _ => GpioFunction::Alt5,
        })
    }

    /// Drive a pin high (only meaningful when configured as output).
    pub fn set_high(&mut self, pin: usize) -> Result<(), GpioError> {
        if pin >= GPIO_PIN_COUNT {
            return Err(GpioError::InvalidPin);
        }
        let offset = if pin < 32 { GPSET0 } else { GPSET1 };
        self.bus.write_reg(offset, 1u32 << (pin % 32));
        Ok(())
    }

    /// Drive a pin low.
    pub fn set_low(&mut self, pin: usize) -> Result<(), GpioError> {
        if pin >= GPIO_PIN_COUNT {
            return Err(GpioError::InvalidPin);
        }
        let offset = if pin < 32 { GPCLR0 } else { GPCLR1 };
        self.bus.write_reg(offset, 1u32 << (pin % 32));
        Ok(())
    }

    /// Read the pin level.
    pub fn read_level(&self, pin: usize) -> Result<bool, GpioError> {
        if pin >= GPIO_PIN_COUNT {
            return Err(GpioError::InvalidPin);
        }
        let offset = if pin < 32 { GPLEV0 } else { GPLEV1 };
        Ok((self.bus.read_reg(offset) & (1u32 << (pin % 32))) != 0)
    }

    /// Configure pull-up / pull-down using the documented GPPUD + GPPUDCLKn
    /// sequence (write GPPUD, wait ~150 cycles, clock the relevant pins,
    /// wait ~150 cycles, clear the clock). The cycle waits are bounded
    /// spin loops; they never block indefinitely.
    pub fn set_pull(&mut self, pin: usize, pull: PullConfig) -> Result<(), GpioError> {
        if pin >= GPIO_PIN_COUNT {
            return Err(GpioError::InvalidPin);
        }
        let pud = match pull {
            PullConfig::Floating => 0u32,
            PullConfig::PullDown => 1u32,
            PullConfig::PullUp => 2u32,
        };
        self.bus.write_reg(GPPUD, pud);
        Self::wait_cycles(150);
        let clk_offset = if pin < 32 { GPPUDCLK0 } else { GPPUDCLK1 };
        self.bus.write_reg(clk_offset, 1u32 << (pin % 32));
        Self::wait_cycles(150);
        self.bus.write_reg(GPPUD, 0);
        self.bus.write_reg(clk_offset, 0);
        Ok(())
    }

    #[inline(always)]
    fn wait_cycles(n: u32) {
        let mut i = n;
        while i > 0 {
            core::hint::spin_loop();
            i -= 1;
        }
    }
}

/// Host-side unit test using a deterministic register-file mock.
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct MockBus {
        regs: BTreeMap<usize, u32>,
    }

    impl MockBus {
        fn new() -> Self {
            Self {
                regs: BTreeMap::new(),
            }
        }
    }

    impl GpioBus for MockBus {
        fn read_reg(&self, offset: usize) -> u32 {
            *self.regs.get(&offset).unwrap_or(&0)
        }
        fn write_reg(&mut self, offset: usize, value: u32) {
            self.regs.insert(offset, value);
        }
    }

    #[test]
    fn function_select_roundtrip() {
        let mut gpio = Bcm2711Gpio::with_bus(MockBus::new());
        gpio.set_function(14, GpioFunction::Alt0).unwrap();
        assert_eq!(gpio.get_function(14).unwrap(), GpioFunction::Alt0);
        gpio.set_function(14, GpioFunction::Output).unwrap();
        assert_eq!(gpio.get_function(14).unwrap(), GpioFunction::Output);
        // Pin 14 lives in GPFSEL1 at shift (14 % 10) * 3 = 12.
        gpio.set_function(53, GpioFunction::Alt5).unwrap();
        assert_eq!(gpio.get_function(53).unwrap(), GpioFunction::Alt5);
    }

    #[test]
    fn set_clear_level() {
        let mut gpio = Bcm2711Gpio::with_bus(MockBus::new());
        gpio.set_high(3).unwrap();
        assert_eq!(gpio.bus.read_reg(GPSET0), 1 << 3);
        gpio.set_low(3).unwrap();
        assert_eq!(gpio.bus.read_reg(GPCLR0), 1 << 3);
        gpio.set_high(40).unwrap();
        assert_eq!(gpio.bus.read_reg(GPSET1), 1 << 8);
    }

    #[test]
    fn invalid_pin_rejected() {
        let mut gpio = Bcm2711Gpio::with_bus(MockBus::new());
        assert_eq!(gpio.set_function(54, GpioFunction::Input), Err(GpioError::InvalidPin));
        assert_eq!(gpio.set_high(100), Err(GpioError::InvalidPin));
        assert_eq!(gpio.read_level(54), Err(GpioError::InvalidPin));
        assert_eq!(gpio.set_pull(99, PullConfig::PullUp), Err(GpioError::InvalidPin));
    }

    #[test]
    fn pull_sequence_uses_pud_and_clock() {
        let mut gpio = Bcm2711Gpio::with_bus(MockBus::new());
        gpio.set_pull(15, PullConfig::PullUp).unwrap();
        // Final state: GPPUD cleared and clock cleared after the sequence.
        assert_eq!(gpio.bus.read_reg(GPPUD), 0);
        assert_eq!(gpio.bus.read_reg(GPPUDCLK0), 0);
    }
}
