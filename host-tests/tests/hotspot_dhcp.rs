use nexos_host_tests::hotspot::{dhcp_server::Server, ADDRESS};

const A: [u8; 6] = [2, 0, 0, 0, 0, 1];
const B: [u8; 6] = [2, 0, 0, 0, 0, 2];
const FIRST: [u8; 4] = [192, 168, 50, 100];

fn request(kind: u8, mac: [u8; 6], current: [u8; 4], options: &[u8]) -> Vec<u8> {
    let mut packet = vec![0; 240];
    packet[..4].copy_from_slice(&[1, 1, 6, 0]);
    packet[4..8].copy_from_slice(&[0x01, 0x02, 0x03, 0x04]);
    packet[12..16].copy_from_slice(&current);
    packet[28..34].copy_from_slice(&mac);
    packet[236..240].copy_from_slice(&[99, 130, 83, 99]);
    packet.extend_from_slice(&[53, 1, kind]);
    packet.extend_from_slice(options);
    packet.push(255);
    packet
}

fn selecting(ip: [u8; 4]) -> Vec<u8> {
    [[50, 4].as_slice(), &ip, &[54, 4], &ADDRESS].concat()
}

fn run(server: &mut Server, packet: &[u8], now: u64) -> [u8; 300] {
    let mut reply = [0; 300];
    assert_eq!(server.handle(packet, &mut reply, now, |_| false), Some(300));
    reply
}

#[test]
fn offer_ack_renew_expire_and_reuse() {
    assert!(Server::new(0).is_none());
    let mut server = Server::new(120).unwrap();
    let offer = run(&mut server, &request(1, A, [0; 4], &[]), 0);
    assert_eq!(offer[0], 2);
    assert_eq!(&offer[4..8], &[1, 2, 3, 4]);
    assert_eq!(offer[242], 2);
    assert_eq!(&offer[16..20], &FIRST);
    assert_eq!(
        &offer[245..273],
        &[
            192, 168, 50, 1, 1, 4, 255, 255, 255, 0, 3, 4, 192, 168, 50, 1, 6, 4, 192, 168, 50, 1,
            51, 4, 0, 0, 0, 120
        ]
    );
    let ack = run(&mut server, &request(3, A, [0; 4], &selecting(FIRST)), 1);
    assert_eq!(ack[242], 5);
    assert_eq!(run(&mut server, &request(3, A, FIRST, &[]), 100)[242], 5);
    assert_eq!(run(&mut server, &request(1, B, [0; 4], &[]), 122)[19], 101);
    assert_eq!(run(&mut server, &request(1, B, [0; 4], &[]), 220)[19], 100);
}

#[test]
fn conflicts_declines_and_bad_clients_are_contained() {
    let mut server = Server::new(120).unwrap();
    let mut reply = [0; 300];
    let discover = request(1, A, [0; 4], &[]);
    assert_eq!(
        server.handle(&discover, &mut reply, 5, |ip| ip == FIRST),
        Some(300)
    );
    assert_eq!(reply[19], 101);
    let ip = [192, 168, 50, 101];
    assert_eq!(
        run(&mut server, &request(3, B, [0; 4], &selecting(ip)), 6)[242],
        6
    );
    let packet = request(3, A, [0; 4], &selecting(ip));
    assert_eq!(
        server.handle(&packet, &mut reply, 7, |address| address == ip),
        Some(300)
    );
    assert_eq!(reply[242], 6);
    let offer = run(&mut server, &discover, 8);
    assert_eq!(offer[19], 100);
    assert_eq!(
        server.handle(
            &request(4, A, [0; 4], &selecting(FIRST)),
            &mut reply,
            9,
            |_| false
        ),
        None
    );
    assert_eq!(run(&mut server, &request(1, B, [0; 4], &[]), 10)[19], 102);
    assert_eq!(
        server.handle(&discover[..discover.len() - 1], &mut reply, 11, |_| false),
        None
    );
    assert_eq!(
        server.handle(&request(1, A, [0; 4], &[53, 1, 1]), &mut reply, 12, |_| {
            false
        }),
        None
    );
    assert_eq!(
        server.handle(
            &request(3, A, [0; 4], &[50, 4, 192, 168, 50, 100, 54, 4, 1, 2, 3, 4]),
            &mut reply,
            13,
            |_| false
        ),
        None
    );
}

#[test]
fn reservations_are_bounded_and_release_returns_an_address() {
    let mut server = Server::new(120).unwrap();
    let mut reply = [0; 300];
    let discover = request(1, A, [0; 4], &[]);
    assert_eq!(
        server.handle(
            &request(3, A, [0; 4], &[50, 4, 192, 168, 50, 100]),
            &mut reply,
            0,
            |_| false
        ),
        None
    );
    assert_eq!(run(&mut server, &discover, 0)[19], 100);
    assert_eq!(
        run(&mut server, &request(3, A, [0; 4], &selecting(FIRST)), 1)[242],
        5
    );
    for last in 2..=101 {
        let mac = [2, 0, 0, 0, 0, last];
        assert_eq!(
            run(&mut server, &request(1, mac, [0; 4], &[]), 2)[19],
            99 + last
        );
    }
    let next = request(1, [2, 0, 0, 0, 0, 102], [0; 4], &[]);
    assert_eq!(server.handle(&next, &mut reply, 3, |_| false), None);
    let release = request(7, A, FIRST, &[54, 4, 192, 168, 50, 1]);
    assert_eq!(server.handle(&release, &mut reply, 4, |_| false), None);
    assert_eq!(run(&mut server, &next, 5)[19], 100);
}
