//! NexOS native GPIO driver for Raspberry Pi 4 (BCM2711).
//!
//! Reference: BCM2711 ARM Peripherals datasheet (RP-008248-DS) and the official
//! Linux kernel driver `drivers/pinctrl/bcm/pinctrl-bcm2835.c`
//! (`bcm2711_pull_config_set`) from https://github.com/raspberrypi/linux
//! (GPL-2.0). This is an independent Rust `no_std` re-implementation of the
//! documented register interface; no Linux code is copied.
//!
//! STATUS: IMPLÉMENTÉ — NON TESTÉ SOUS QEMU (raspi4b machine not emulated)
//! — NON VALIDÉ SUR RASPBERRY PI 4 PHYSIQUE.
//!
//! BCM2711 GPIO controller base (low peripheral mode, 35-bit addressing):
//! 0xFE20_0000.
//!
//! IMPORTANT (BCM2711 specific): pull-up/pull-down are NOT configured with the
//! legacy BCM2835 GPPUD/GPPUDCLK sequence. On BCM2711 they use the four
//! `GPIO_PUP_PDN_CNTRL_REG0..3` registers at offsets 0xE4/0xE8/0xEC/0xF0,
//! 2 bits per pin, 16 pins per register:
//!   00 = no resistor, 01 = pull-up, 10 = pull-down, 11 = reserved.

use core::ptr::{read_volatile, write_volatile};

/// GPIO controller base address on BCM2711 (low-peripheral mapping).
pub const BCM2711_GPIO_BASE: usize = 0xFE20_0000;

/// Number of usable GPIO pins on BCM2711 (GPIO0..=53 in the 54-pin header map).
pub const GPIO_PIN_COUNT: usize = 54;

// Register offsets (byte offsets from base), per BCM2711 ARM Peripherals doc.
const GPFSEL0: usize = 0x00; // function select, pins 0..=9   (3 bits per pin)
const GPFSEL1: usize = 0x04; // pins 10..=19
const GPFSEL2: usize = 0x08; // pins 20..=29
const GPFSEL3: usize = 0x0C; // pins 30..=39
const GPFSEL4: usize = 0x10; // pins 40..=49
const GPFSEL5: usize = 0x14; // pins 50..=53 (upper bits unused)
const GPSET0: usize = 0x1C;
const GPSET1: usize = 0x20;
const GPCLR0: usize = 0x28;
const GPCLR1: usize = 0x2C;
const GPLEV0: usize = 0x34;
const GPLEV1: usize = 0x38;
// BCM2711 pull-up/pull-down control registers (2 bits per pin, 16 pins/reg).
const GPIO_PUP_PDN_CNTRL_REG0: usize = 0xE4; // pins 0..=15
const GPIO_PUP_PDN_CNTRL_REG1: usize = 0xE8; // pins 16..=31
const GPIO_PUP_PDN_CNTRL_REG2: usize = 0xEC; // pins 32..=47
const GPIO_PUP_PDN_CNTRL_REG3: usize = 0xF0; // pins 48..=53 (upper bits reserved)

const PUP_PDN_MASK: u32 = 0b11;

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

/// Pull-up / pull-down configuration (BCM2711 GPIO_PUP_PDN_CNTRL_REGn encoding).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullConfig {
    Floating = 0b00,
    PullUp = 0b01,
    PullDown = 0b10,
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

    #[inline]
    fn pup_pdn_offset(pin: usize) -> usize {
        // 16 pins per register, 2 bits per pin (BCM2711).
        GPIO_PUP_PDN_CNTRL_REG0 + (pin / 16) * 4
    }

    #[inline]
    fn pup_pdn_shift(pin: usize) -> u32 {
        ((pin % 16) * 2) as u32
    }

    /// Set the alternate function of a pin. Bounds-checked.
    /// Read-modify-write preserves the neighbouring pin fields.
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
    /// GPSET is write-only set semantics: writing a bitmask never disturbs
    /// other pins.
    pub fn set_high(&mut self, pin: usize) -> Result<(), GpioError> {
        if pin >= GPIO_PIN_COUNT {
            return Err(GpioError::InvalidPin);
        }
        let offset = if pin < 32 { GPSET0 } else { GPSET1 };
        self.bus.write_reg(offset, 1u32 << (pin % 32));
        Ok(())
    }

    /// Drive a pin low (GPCLR write-only clear semantics).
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

    /// Configure pull-up / pull-down for a pin using the BCM2711
    /// `GPIO_PUP_PDN_CNTRL_REGn` registers (offsets 0xE4/0xE8/0xEC/0xF0,
    /// 2 bits per pin). Read-modify-write preserves all neighbouring pin
    /// fields. The legacy GPPUD/GPPUDCLK sequence is NOT used on BCM2711.
    pub fn set_pull(&mut self, pin: usize, pull: PullConfig) -> Result<(), GpioError> {
        if pin >= GPIO_PIN_COUNT {
            return Err(GpioError::InvalidPin);
        }
        let offset = Self::pup_pdn_offset(pin);
        let shift = Self::pup_pdn_shift(pin);
        let mut reg = self.bus.read_reg(offset);
        reg &= !(PUP_PDN_MASK << shift);
        reg |= (pull as u32) << shift;
        self.bus.write_reg(offset, reg);
        Ok(())
    }

    /// Read back the pull configuration of a pin.
    pub fn get_pull(&self, pin: usize) -> Result<PullConfig, GpioError> {
        if pin >= GPIO_PIN_COUNT {
            return Err(GpioError::InvalidPin);
        }
        let reg = self.bus.read_reg(Self::pup_pdn_offset(pin));
        let bits = (reg >> Self::pup_pdn_shift(pin)) & PUP_PDN_MASK;
        Ok(match bits {
            0b00 => PullConfig::Floating,
            0b01 => PullConfig::PullUp,
            0b10 => PullConfig::PullDown,
            _ => PullConfig::Floating, // 0b11 reserved
        })
    }
}

/// Host-side unit tests using a deterministic register-file mock.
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
    fn function_select_roundtrip_all_banks() {
        let mut gpio = Bcm2711Gpio::with_bus(MockBus::new());
        gpio.set_function(14, GpioFunction::Alt0).unwrap();
        assert_eq!(gpio.get_function(14).unwrap(), GpioFunction::Alt0);
        gpio.set_function(14, GpioFunction::Output).unwrap();
        assert_eq!(gpio.get_function(14).unwrap(), GpioFunction::Output);
        // Pin 14 lives in GPFSEL1 at shift (14 % 10) * 3 = 12.
        gpio.set_function(53, GpioFunction::Alt5).unwrap();
        assert_eq!(gpio.get_function(53).unwrap(), GpioFunction::Alt5);
        gpio.set_function(0, GpioFunction::Input).unwrap();
        assert_eq!(gpio.get_function(0).unwrap(), GpioFunction::Input);
    }

    #[test]
    fn function_field_does_not_clobber_neighbours() {
        let mut gpio = Bcm2711Gpio::with_bus(MockBus::new());
        gpio.set_function(10, GpioFunction::Alt0).unwrap(); // GPFSEL1, shift 0
        gpio.set_function(11, GpioFunction::Alt5).unwrap(); // GPFSEL1, shift 3
        let reg = gpio.bus.read_reg(GPFSEL1);
        assert_eq!(reg & 0b111, GpioFunction::Alt0 as u32);
        assert_eq!((reg >> 3) & 0b111, GpioFunction::Alt5 as u32);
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
        assert_eq!(gpio.get_pull(54), Err(GpioError::InvalidPin));
    }

    #[test]
    fn pull_uses_bcm2711_pup_pdn_registers() {
        let mut gpio = Bcm2711Gpio::with_bus(MockBus::new());
        // Pin 15 -> REG0 (0xE4), shift (15 % 16) * 2 = 30, pull-up = 0b01.
        gpio.set_pull(15, PullConfig::PullUp).unwrap();
        assert_eq!(gpio.bus.read_reg(0xE4) & (0b11 << 30), 0b01 << 30);
        assert_eq!(gpio.get_pull(15).unwrap(), PullConfig::PullUp);
        // Pin 20 -> REG1 (0xE8), shift (20 % 16) * 2 = 8, pull-down = 0b10.
        gpio.set_pull(20, PullConfig::PullDown).unwrap();
        assert_eq!(gpio.bus.read_reg(0xE8) & (0b11 << 8), 0b10 << 8);
        // Pin 40 -> REG2 (0xEC), shift 16, floating = 0b00.
        gpio.set_pull(40, PullConfig::Floating).unwrap();
        assert_eq!(gpio.bus.read_reg(0xEC) & (0b11 << 16), 0);
        // Pin 53 -> REG3 (0xF0), shift (53 % 16) * 2 = 10, pull-up.
        gpio.set_pull(53, PullConfig::PullUp).unwrap();
        assert_eq!(gpio.bus.read_reg(0xF0) & (0b11 << 10), 0b01 << 10);
    }

    #[test]
    fn pull_field_does_not_clobber_neighbours() {
        let mut gpio = Bcm2711Gpio::with_bus(MockBus::new());
        gpio.set_pull(0, PullConfig::PullUp).unwrap();   // REG0 shift 0
        gpio.set_pull(1, PullConfig::PullDown).unwrap(); // REG0 shift 2
        let reg = gpio.bus.read_reg(GPIO_PUP_PDN_CNTRL_REG0);
        assert_eq!(reg & 0b11, 0b01);
        assert_eq!((reg >> 2) & 0b11, 0b10);
        // Reconfigure pin 0: pin 1 field must be preserved.
        gpio.set_pull(0, PullConfig::Floating).unwrap();
        let reg = gpio.bus.read_reg(GPIO_PUP_PDN_CNTRL_REG0);
        assert_eq!(reg & 0b11, 0b00);
        assert_eq!((reg >> 2) & 0b11, 0b10);
    }
}
