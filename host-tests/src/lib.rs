//! Host test harness that compiles the REAL NexOS kernel modules (no_std)
//! on the host target. No simplified copies: modules are included by path.

extern crate alloc;

// Real kernel code under test
#[path = "../../security/sha256.rs"]
pub mod sha256;

// Minimal stubs for the `crate::` dependencies of ai_core/format.rs.
// The module UNDER TEST (format.rs) is the real production file.
pub mod security {
    pub mod sha256 {
        pub use crate::sha256::crc32;
    }
}
pub mod filesystem {
    pub mod vfs {
        #[derive(Clone, Copy, Debug)]
        pub enum VfsError {
            NotMounted,
            NotFound,
            Io,
        }
    }
}
pub mod memory {
    pub mod ai_arena {
        #[derive(Clone, Copy, Debug)]
        pub enum AiArenaError {
            OutOfMemory,
            InvalidAlignment,
        }
    }
}

#[path = "../../network/eth.rs"]
pub mod network_eth;
pub use network_eth as eth;
#[path = "../../network/dhcp.rs"]
pub mod network_dhcp;

pub mod network {
    pub use crate::network_dhcp as dhcp;
    pub use crate::network_eth as eth;
}

pub mod sync {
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
pub mod dtb;

#[path = "../../ai_core/format.rs"]
pub mod nxm_format;

#[cfg(test)]
mod dhcp_tests {
    use super::network::dhcp::{
        build_discover, build_request, parse_reply, DHCP_ACK, DHCP_DISCOVER, DHCP_NAK,
        DHCP_OFFER, DHCP_REQUEST,
    };
    use super::network::eth::{Ipv4Addr, MacAddr};

    const XID: u32 = 0x1234_5678;
    const MAC: MacAddr = MacAddr([0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);

    fn reply(msg_type: u8) -> [u8; 300] {
        let mut packet = [0u8; 300];
        packet[0] = 2;
        packet[1] = 1;
        packet[2] = 6;
        packet[4..8].copy_from_slice(&XID.to_be_bytes());
        packet[16..20].copy_from_slice(&[10, 77, 0, 2]);
        packet[28..34].copy_from_slice(&MAC.0);
        packet[236..240].copy_from_slice(&[99, 130, 83, 99]);
        let mut offset = 240;
        for option in [
            &[53, 1, msg_type][..],
            &[54, 4, 10, 77, 0, 1][..],
            &[1, 4, 255, 255, 255, 0][..],
            &[3, 4, 10, 77, 0, 1][..],
            &[6, 4, 10, 77, 0, 1][..],
            &[51, 4, 0, 0, 14, 16][..],
            &[255][..],
        ] {
            packet[offset..offset + option.len()].copy_from_slice(option);
            offset += option.len();
        }

        packet
    }

    #[test]
    fn client_retries_renews_rebinds_and_expires() {
        use super::network::dhcp::{Action, Client};
        let mut client = Client::default();
        assert!(matches!(client.tick(0, || XID), Some(Action::Discover(XID))));
        assert!(client.tick(999, || 0).is_none());
        assert!(matches!(client.tick(1000, || 0), Some(Action::Discover(XID))));
        assert!(matches!(client.receive(&reply(DHCP_OFFER), MAC, 1001), Some(Action::Request(XID, _))));
        assert!(matches!(client.receive(&reply(DHCP_ACK), MAC, 1002), Some(Action::Configure(_))));
        let t1 = 1_801_002;
        let t2 = 3_151_002;
        assert!(client.tick(t1 - 1, || 0).is_none());
        assert!(matches!(client.tick(t1, || 42), Some(Action::Renew { xid: 42, destination, .. })
            if destination == Ipv4Addr::new(10, 77, 0, 1)));
        assert!(matches!(client.tick(t2, || 0), Some(Action::Renew { xid: 42, destination, .. })
            if destination == Ipv4Addr::BROADCAST));
        assert!(matches!(client.tick(3_601_002, || 0), Some(Action::Clear)));
        assert!(matches!(client.tick(3_601_003, || 43), Some(Action::Discover(43))));
    }

    #[test]
    fn request_ignores_foreign_nak_and_acquisition_timeout_changes_transaction() {
        use super::network::dhcp::{Action, Client};
        let mut client = Client::default();
        client.tick(0, || XID);
        client.receive(&reply(DHCP_OFFER), MAC, 1);
        let mut nak = reply(DHCP_NAK);
        nak[248] = 77;
        assert!(client.receive(&nak, MAC, 2).is_none());
        assert!(matches!(client.tick(1001, || 0), Some(Action::Request(XID, _))));
        assert!(client.tick(30_001, || 0).is_none());
        assert!(matches!(client.tick(31_001, || 43), Some(Action::Discover(43))));
        assert!(client.receive(&reply(DHCP_OFFER), MAC, 31_002).is_none());
    }

    #[test]
    fn renewal_uses_ciaddr_without_selecting_options() {
        use super::network::dhcp::build_renewal;
        let mut packet = [0xff; 300];
        let ip = Ipv4Addr::new(10, 77, 0, 2);
        assert_eq!(build_renewal(&mut packet, MAC, XID, ip, false), Some(300));
        assert_eq!(&packet[10..12], &[0, 0]);
        assert_eq!(&packet[12..16], &ip.0);
        assert_eq!(&packet[240..253], &[53, 1, DHCP_REQUEST, 55, 7, 1, 3, 6, 51, 54, 58, 59, 255]);
    }

    #[test]
    fn discover_uses_client_identity_and_transaction_id() {
        let mut packet = [0u8; 300];
        let length = build_discover(&mut packet, MAC, XID).unwrap();
        assert_eq!(length, 300);
        assert_eq!(packet[0], 1);
        assert_eq!(packet[4..8], XID.to_be_bytes());
        assert_eq!(&packet[28..34], &MAC.0);
        assert_eq!(&packet[240..243], &[53, 1, DHCP_DISCOVER]);
    }

    #[test]
    fn request_contains_requested_ip_and_selected_server() {
        let requested_ip = Ipv4Addr::new(10, 77, 0, 2);
        let server_ip = Ipv4Addr::new(10, 77, 0, 1);
        let mut packet = [0u8; 300];
        let length = build_request(&mut packet, MAC, XID, requested_ip, server_ip).unwrap();
        assert_eq!(length, 300);
        assert_eq!(&packet[240..243], &[53, 1, DHCP_REQUEST]);
        assert_eq!(&packet[245..249], &requested_ip.0);
        assert_eq!(&packet[251..255], &server_ip.0);
    }

    #[test]
    fn parses_correlated_offer_ack_and_nak() {
        for kind in [DHCP_OFFER, DHCP_ACK, DHCP_NAK] {
            let parsed = parse_reply(&reply(kind), XID, MAC).unwrap();
            assert_eq!(parsed.msg_type, kind);
            assert_eq!(parsed.your_ip, Ipv4Addr::new(10, 77, 0, 2));
            assert_eq!(parsed.server_ip, Ipv4Addr::new(10, 77, 0, 1));
            assert_eq!(parsed.lease_secs, 3600);
        }
    }

    #[test]
    fn rejects_wrong_xid_mac_and_malformed_options() {
        let valid = reply(DHCP_OFFER);
        assert!(parse_reply(&valid, XID.wrapping_add(1), MAC).is_none());
        assert!(parse_reply(&valid, XID, MacAddr([2, 0, 0, 0, 0, 1])).is_none());

        let mut truncated = [0u8; 247];
        truncated[..240].copy_from_slice(&valid[..240]);
        truncated[240..243].copy_from_slice(&[53, 1, DHCP_OFFER]);
        truncated[243..].copy_from_slice(&[54, 4, 10, 77]);
        assert!(parse_reply(&truncated, XID, MAC).is_none());

        let mut duplicate_message = valid;
        duplicate_message[261..264].copy_from_slice(&[53, 1, DHCP_ACK]);
        assert!(parse_reply(&duplicate_message, XID, MAC).is_none());
    }
}
