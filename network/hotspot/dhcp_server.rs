//! DHCPv4 packet and lease processing for a single directly attached AP subnet.
//! The caller supplies monotonic seconds and the AP's ARP conflict evidence.

use super::{ADDRESS, MASK, POOL_END, POOL_START};

const SLOT_COUNT: usize = (POOL_END - POOL_START + 1) as usize;
const COOKIE: [u8; 4] = [99, 130, 83, 99];
const OFFER_SECS: u64 = 30;
const DECLINE_SECS: u64 = 600;
const BOOTP_MINIMUM: usize = 300;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Free,
    Offered,
    Bound,
    Quarantined,
}

#[derive(Clone, Copy)]
struct Lease {
    state: State,
    mac: [u8; 6],
    until: u64,
}

impl Lease {
    const EMPTY: Self = Self {
        state: State::Free,
        mac: [0; 6],
        until: 0,
    };
}

struct Request {
    kind: u8,
    mac: [u8; 6],
    current: [u8; 4],
    requested: Option<[u8; 4]>,
    server: Option<[u8; 4]>,
}

impl Request {
    fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() < 240
            || packet[..4] != [1, 1, 6, 0]
            || packet[24..28] != [0; 4]
            || packet[236..240] != COOKIE
        {
            return None;
        }
        let mac: [u8; 6] = packet[28..34].try_into().ok()?;
        if mac == [0; 6] || mac[0] & 1 != 0 {
            return None;
        }
        let mut kind = None;
        let mut requested = None;
        let mut server = None;
        let mut options = &packet[240..];
        while let Some((&code, rest)) = options.split_first() {
            if code == 255 {
                return Some(Self {
                    kind: kind?,
                    mac,
                    current: packet[12..16].try_into().ok()?,
                    requested,
                    server,
                });
            }
            if code == 0 {
                options = rest;
                continue;
            }
            let (&len, rest) = rest.split_first()?;
            let (value, remaining) = rest.split_at_checked(len as usize)?;
            match code {
                53 if kind.is_none() && value.len() == 1 => kind = Some(value[0]),
                50 if requested.is_none() && value.len() == 4 => requested = value.try_into().ok(),
                54 if server.is_none() && value.len() == 4 => server = value.try_into().ok(),
                50 | 53 | 54 => return None,
                _ => {}
            }
            options = remaining;
        }
        None
    }
}

pub struct Server {
    slots: [Lease; SLOT_COUNT],
    lease_seconds: u32,
}

impl Server {
    pub fn new(lease_seconds: u32) -> Option<Self> {
        if lease_seconds < 60 {
            return None;
        }
        Some(Self {
            slots: [Lease::EMPTY; SLOT_COUNT],
            lease_seconds,
        })
    }

    /// Process one BOOTP payload. Returns a DHCP reply length, or None for
    /// ignored messages, releases, declines or exhausted address pools.
    pub fn handle(
        &mut self,
        packet: &[u8],
        out: &mut [u8],
        now: u64,
        mut conflicted: impl FnMut([u8; 4]) -> bool,
    ) -> Option<usize> {
        let request = Request::parse(packet)?;
        if out.len() < BOOTP_MINIMUM || request.server.is_some_and(|ip| ip != ADDRESS) {
            return None;
        }
        for lease in &mut self.slots {
            if lease.until <= now {
                *lease = Lease::EMPTY;
            }
        }
        let owner = self.slots.iter().position(|lease| {
            matches!(lease.state, State::Bound | State::Offered) && lease.mac == request.mac
        });
        let (kind, address) = match request.kind {
            1 if request.current == [0; 4] && request.server.is_none() => {
                let slot = owner.or_else(|| {
                    self.slots.iter().enumerate().position(|(slot, lease)| {
                        lease.state == State::Free && !conflicted(address(slot))
                    })
                })?;
                if self.slots[slot].state != State::Bound {
                    self.slots[slot] = Lease {
                        state: State::Offered,
                        mac: request.mac,
                        until: now.saturating_add(OFFER_SECS),
                    };
                }
                (2, address(slot))
            }
            3 => {
                let (ip, required_state) = if request.current == [0; 4] {
                    (
                        request.requested?,
                        if request.server.is_some() {
                            State::Offered
                        } else {
                            State::Bound
                        },
                    )
                } else {
                    if request.requested.is_some() || request.server.is_some() {
                        return None;
                    }
                    (request.current, State::Bound)
                };
                if request.current == [0; 4] && request.server.is_none() && owner.is_none() {
                    // INIT-REBOOT on our subnet with no record for the client.
                    if ip[..3] == ADDRESS[..3] && (POOL_START..=POOL_END).contains(&ip[3]) {
                        return None;
                    }
                }
                if let Some(slot) = owner.filter(|&slot| {
                    address(slot) == ip
                        && (self.slots[slot].state == required_state
                            || self.slots[slot].state == State::Bound)
                }) {
                    if self.slots[slot].state == State::Offered && conflicted(ip) {
                        self.slots[slot] = Lease {
                            state: State::Quarantined,
                            mac: [0; 6],
                            until: now.saturating_add(DECLINE_SECS),
                        };
                        (6, [0; 4])
                    } else {
                        self.slots[slot] = Lease {
                            state: State::Bound,
                            mac: request.mac,
                            until: now.saturating_add(u64::from(self.lease_seconds)),
                        };
                        (5, ip)
                    }
                } else {
                    (6, [0; 4])
                }
            }
            4 if request.server == Some(ADDRESS) && request.current == [0; 4] => {
                let slot = owner.filter(|&slot| request.requested == Some(address(slot)))?;
                self.slots[slot] = Lease {
                    state: State::Quarantined,
                    mac: [0; 6],
                    until: now.saturating_add(DECLINE_SECS),
                };
                return None;
            }
            7 if request.server == Some(ADDRESS) && request.requested.is_none() => {
                let slot = owner.filter(|&slot| {
                    self.slots[slot].state == State::Bound && request.current == address(slot)
                })?;
                self.slots[slot] = Lease::EMPTY;
                return None;
            }
            _ => return None,
        };

        out[..BOOTP_MINIMUM].fill(0);
        out[..3].copy_from_slice(&[2, 1, 6]);
        out[4..8].copy_from_slice(&packet[4..8]); // transaction ID
        out[10..12].copy_from_slice(&packet[10..12]); // broadcast flag
        if kind == 5 {
            out[12..16].copy_from_slice(&request.current);
        }
        out[28..34].copy_from_slice(&request.mac);
        out[16..20].copy_from_slice(&address);
        out[236..240].copy_from_slice(&COOKIE);
        out[240..249].copy_from_slice(&[
            53, 1, kind, 54, 4, ADDRESS[0], ADDRESS[1], ADDRESS[2], ADDRESS[3],
        ]);
        let mut end = 249;
        if kind != 6 {
            out[249..251].copy_from_slice(&[1, 4]);
            out[251..255].copy_from_slice(&MASK);
            out[255..261].copy_from_slice(&[3, 4, ADDRESS[0], ADDRESS[1], ADDRESS[2], ADDRESS[3]]);
            out[261..267].copy_from_slice(&[6, 4, ADDRESS[0], ADDRESS[1], ADDRESS[2], ADDRESS[3]]);
            out[267..269].copy_from_slice(&[51, 4]);
            out[269..273].copy_from_slice(&self.lease_seconds.to_be_bytes());
            end = 273;
        }
        out[end] = 255;
        Some(BOOTP_MINIMUM)
    }
}

fn address(slot: usize) -> [u8; 4] {
    [ADDRESS[0], ADDRESS[1], ADDRESS[2], POOL_START + slot as u8]
}
