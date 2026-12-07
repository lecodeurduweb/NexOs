//! DHCPv4 Client (Discover -> Offer -> Request -> Ack).

use super::eth::{Ipv4Addr, MacAddr};

pub const DHCP_CLIENT_PORT: u16 = 68;
pub const DHCP_SERVER_PORT: u16 = 67;
const DHCP_MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];

pub const DHCP_DISCOVER: u8 = 1;
pub const DHCP_OFFER: u8 = 2;
pub const DHCP_REQUEST: u8 = 3;
pub const DHCP_ACK: u8 = 5;
pub const DHCP_NAK: u8 = 6;

#[derive(Clone, Copy, Debug)]
pub struct DhcpOffer {
    pub msg_type: u8,
    pub xid: u32,
    pub your_ip: Ipv4Addr,
    pub server_ip: Ipv4Addr,
    pub subnet_mask: Ipv4Addr,
    pub router: Ipv4Addr,
    pub dns_server: Ipv4Addr,
    pub lease_secs: u32,
    pub renew_secs: u32,
    pub rebind_secs: u32,
}

pub fn build_discover(out: &mut [u8], mac: MacAddr, xid: u32) -> Option<usize> {
    if out.len() < 300 {
        return None;
    }
    build_base(out, mac, xid);
    let mut off = 240;
    // Option 53: DHCP Message Type = Discover (1)
    out[off..off + 3].copy_from_slice(&[53, 1, DHCP_DISCOVER]);
    off += 3;
    // Option 55: Parameter Request List (1=Subnet, 3=Router, 6=DNS)
    out[off..off + 9].copy_from_slice(&[55, 7, 1, 3, 6, 51, 54, 58, 59]);
    off += 9;
    // Option 255: End
    out[off] = 255;
    off += 1;
    // Pad to 300 bytes (BOOTP min 300)
    while off < 300 {
        out[off] = 0;
        off += 1;
    }
    Some(off)
}

pub fn build_request(
    out: &mut [u8],
    mac: MacAddr,
    xid: u32,
    requested_ip: Ipv4Addr,
    server_ip: Ipv4Addr,
) -> Option<usize> {
    if out.len() < 300 {
        return None;
    }
    build_base(out, mac, xid);
    let mut off = 240;
    // Option 53: DHCP Message Type = Request (3)
    out[off..off + 3].copy_from_slice(&[53, 1, DHCP_REQUEST]);
    off += 3;
    // Option 50: Requested IP Address
    out[off] = 50;
    out[off + 1] = 4;
    out[off + 2..off + 6].copy_from_slice(&requested_ip.0);
    off += 6;
    // Option 54: Server Identifier
    out[off] = 54;
    out[off + 1] = 4;
    out[off + 2..off + 6].copy_from_slice(&server_ip.0);
    off += 6;
    // Option 255: End
    out[off..off + 10].copy_from_slice(&[55, 7, 1, 3, 6, 51, 54, 58, 59, 255]);
    off += 10;
    while off < 300 {
        out[off] = 0;
        off += 1;
    }
    Some(off)
}

fn build_base(out: &mut [u8], mac: MacAddr, xid: u32) {
    for b in out.iter_mut().take(240) {
        *b = 0;
    }
    out[0] = 1; // BOOTREQUEST
    out[1] = 1; // Ethernet
    out[2] = 6; // HLEN
    out[3] = 0; // HOPS
    out[4..8].copy_from_slice(&xid.to_be_bytes());
    out[10..12].copy_from_slice(&0x8000u16.to_be_bytes()); // Broadcast flag
    out[28..34].copy_from_slice(&mac.0);
    out[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE);
}

pub fn parse_reply(buf: &[u8], expected_xid: u32, expected_mac: MacAddr) -> Option<DhcpOffer> {
    if buf.len() < 240 || buf[1] != 1 || buf[2] != 6 {
        return None;
    }
    if buf[0] != 2 {
        return None; // Not BOOTREPLY
    }
    let xid = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if xid != expected_xid {
        return None;
    }
    if buf[28..34] != expected_mac.0 {
        return None;
    }
    if buf[236..240] != DHCP_MAGIC_COOKIE {
        return None;
    }
    let your_ip = Ipv4Addr([buf[16], buf[17], buf[18], buf[19]]);
    let mut server_ip = Ipv4Addr::UNSPECIFIED;
    let mut subnet_mask = Ipv4Addr::UNSPECIFIED;
    let mut router = Ipv4Addr::UNSPECIFIED;
    let mut dns_server = Ipv4Addr::UNSPECIFIED;
    let mut lease_secs = None;
    let mut renew_secs = None;
    let mut rebind_secs = None;
    let mut seen = [false; 60];
    let mut msg_type = 0u8;
    let mut has_message_type = false;
    let mut has_server_id = false;
    let mut ended = false;

    let mut off = 240;
    while off < buf.len() {
        let code = buf[off];
        off += 1;
        if code == 0 {
            continue;
        }
        if code == 255 {
            ended = true;
            break;
        }
        if off >= buf.len() {
            return None;
        }
        let len = buf[off] as usize;
        off += 1;
        if off + len > buf.len() {
            return None;
        }
        let val = &buf[off..off + len];
        if matches!(code, 1 | 3 | 6 | 51 | 53 | 54 | 58 | 59) {
            if seen[code as usize] {
                return None;
            }
            seen[code as usize] = true;
        }
        match code {
            1 if len == 4 => subnet_mask = Ipv4Addr([val[0], val[1], val[2], val[3]]),
            3 if len >= 4 && len % 4 == 0 => router = Ipv4Addr([val[0], val[1], val[2], val[3]]),
            6 if len >= 4 && len % 4 == 0 => {
                dns_server = Ipv4Addr([val[0], val[1], val[2], val[3]])
            }
            51 if len == 4 => lease_secs = Some(u32::from_be_bytes(val.try_into().ok()?)),
            58 if len == 4 => renew_secs = Some(u32::from_be_bytes(val.try_into().ok()?)),
            59 if len == 4 => rebind_secs = Some(u32::from_be_bytes(val.try_into().ok()?)),
            53 if len == 1 && !has_message_type => {
                msg_type = val[0];
                has_message_type = true;
            }
            54 if len == 4 && !has_server_id => {
                server_ip = Ipv4Addr([val[0], val[1], val[2], val[3]]);
                has_server_id = true;
            }
            1 | 3 | 6 | 51 | 53 | 54 | 58 | 59 => return None,
            _ => {}
        }
        off += len;
    }

    if !ended
        || !has_server_id
        || !has_message_type
        || server_ip == Ipv4Addr::UNSPECIFIED
        || !matches!(msg_type, DHCP_OFFER | DHCP_ACK | DHCP_NAK)
        || (matches!(msg_type, DHCP_OFFER | DHCP_ACK) && your_ip == Ipv4Addr::UNSPECIFIED)
    {
        return None;
    }
    let lease_secs = match (msg_type, lease_secs) {
        (DHCP_NAK, lease) => lease.unwrap_or(0),
        (_, Some(lease @ 1..)) => lease,
        _ => return None,
    };
    let default_renew = lease_secs / 2;
    let default_rebind = (u64::from(lease_secs) * 7 / 8) as u32;
    let renew_secs = renew_secs.unwrap_or(default_renew);
    let rebind_secs = rebind_secs.unwrap_or(default_rebind);
    let (renew_secs, rebind_secs) =
        if 0 < renew_secs && renew_secs < rebind_secs && rebind_secs < lease_secs {
            (renew_secs, rebind_secs)
        } else {
            (default_renew, default_rebind)
        };
    Some(DhcpOffer {
        msg_type,
        xid,
        your_ip,
        server_ip,
        subnet_mask,
        router,
        dns_server,
        lease_secs,
        renew_secs,
        rebind_secs,
    })
}

pub fn build_renewal(
    out: &mut [u8],
    mac: MacAddr,
    xid: u32,
    ip: Ipv4Addr,
    broadcast: bool,
) -> Option<usize> {
    let packet = out.get_mut(..300)?;
    packet.fill(0);
    build_base(packet, mac, xid);
    if !broadcast {
        packet[10..12].fill(0);
    }
    packet[12..16].copy_from_slice(&ip.0);
    packet[240..253].copy_from_slice(&[53, 1, DHCP_REQUEST, 55, 7, 1, 3, 6, 51, 54, 58, 59, 255]);
    Some(300)
}

#[derive(Clone, Copy, Debug, Default)]
enum State {
    #[default]
    Init,
    Selecting,
    Requesting(DhcpOffer),
    Bound,
    Renewing,
    Rebinding,
}

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Discover(u32),
    Request(u32, DhcpOffer),
    Renew {
        xid: u32,
        ip: Ipv4Addr,
        destination: Ipv4Addr,
    },
    Configure(DhcpOffer),
    Clear,
}

#[derive(Default)]
pub struct Client {
    state: State,
    lease: Option<DhcpOffer>,
    xid: u32,
    acquired: u64,
    next_send: u64,
    acquisition_deadline: u64,
    retry_ms: u64,
}

impl Client {
    pub fn tick(&mut self, now: u64, mut new_xid: impl FnMut() -> u32) -> Option<Action> {
        if let Some(lease) = self.lease {
            let since_ack = now.saturating_sub(self.acquired);
            if since_ack >= u64::from(lease.lease_secs) * 1000 {
                self.reset(now);
                return Some(Action::Clear);
            }
            if matches!(self.state, State::Bound) && since_ack >= u64::from(lease.renew_secs) * 1000
            {
                self.state = State::Renewing;
                self.xid = new_xid();
                self.begin_retries(now);
            }
            if matches!(self.state, State::Renewing)
                && since_ack >= u64::from(lease.rebind_secs) * 1000
            {
                self.state = State::Rebinding;
                self.begin_retries(now);
            }
        }
        if matches!(self.state, State::Selecting | State::Requesting(_))
            && now >= self.acquisition_deadline
        {
            self.reset(now.saturating_add(1000));
            return None;
        }
        if now < self.next_send {
            return None;
        }
        if matches!(self.state, State::Init) {
            self.xid = new_xid();
            self.state = State::Selecting;
            self.acquisition_deadline = now.saturating_add(30_000);
            self.begin_retries(now);
        }
        let action = match self.state {
            State::Selecting => Action::Discover(self.xid),
            State::Requesting(offer) => Action::Request(self.xid, offer),
            State::Renewing | State::Rebinding => {
                let lease = self.lease?;
                Action::Renew {
                    xid: self.xid,
                    ip: lease.your_ip,
                    destination: if matches!(self.state, State::Rebinding) {
                        Ipv4Addr::BROADCAST
                    } else {
                        lease.server_ip
                    },
                }
            }
            _ => return None,
        };
        self.next_send = now.saturating_add(self.retry_ms);
        self.retry_ms = (self.retry_ms * 2).min(8000);
        Some(action)
    }

    pub fn receive(&mut self, packet: &[u8], mac: MacAddr, now: u64) -> Option<Action> {
        let reply = parse_reply(packet, self.xid, mac)?;
        let current = match self.state {
            State::Selecting
                if reply.msg_type == DHCP_OFFER && reply.subnet_mask != Ipv4Addr::UNSPECIFIED =>
            {
                self.state = State::Requesting(reply);
                self.acquisition_deadline = now.saturating_add(30_000);
                self.begin_retries(now);
                self.next_send = now.saturating_add(self.retry_ms);
                self.retry_ms *= 2;
                return Some(Action::Request(self.xid, reply));
            }
            State::Requesting(offer) if reply.server_ip == offer.server_ip => offer,
            State::Renewing if self.lease?.server_ip == reply.server_ip => self.lease?,
            State::Rebinding => self.lease?,
            _ => return None,
        };
        if reply.msg_type == DHCP_NAK {
            let had_lease = self.lease.is_some();
            self.reset(now.saturating_add(1000));
            return had_lease.then_some(Action::Clear);
        }
        if reply.msg_type != DHCP_ACK || reply.your_ip != current.your_ip {
            return None;
        }
        let mut lease = reply;
        if lease.subnet_mask == Ipv4Addr::UNSPECIFIED {
            lease.subnet_mask = current.subnet_mask;
        }
        if lease.router == Ipv4Addr::UNSPECIFIED {
            lease.router = current.router;
        }
        if lease.dns_server == Ipv4Addr::UNSPECIFIED {
            lease.dns_server = current.dns_server;
        }
        self.lease = Some(lease);
        self.acquired = now;
        self.state = State::Bound;
        Some(Action::Configure(lease))
    }

    fn begin_retries(&mut self, now: u64) {
        self.retry_ms = 1000;
        self.next_send = now;
    }

    fn reset(&mut self, next_send: u64) {
        *self = Self {
            next_send,
            ..Self::default()
        };
    }
}
