//! Native hotspot network primitives. Call the DHCP engine only on a dedicated
//! AP interface once its driver and IPv4 receive/transmit paths are available.

pub mod dhcp_server;

pub const SSID: &str = "NexOS-Setup";
pub const ADDRESS: [u8; 4] = [192, 168, 50, 1];
pub const MASK: [u8; 4] = [255, 255, 255, 0];
pub const POOL_START: u8 = 100;
pub const POOL_END: u8 = 200;
