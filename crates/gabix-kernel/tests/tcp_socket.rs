use gabix_kernel::net::tcp::{
    write_segment_with_window, Endpoints, TcpSegment, FLAG_ACK, FLAG_FIN, FLAG_SYN,
};
use gabix_kernel::net::tcp_socket::{Outbound, TcpTable};
use gabix_kernel::sync::InterruptGuard;

const FLAG_RST: u8 = 0x04;

struct NoopGuard;

impl InterruptGuard for NoopGuard {
    fn enter() -> Self {
        Self
    }
}

#[test]
fn active_connect_write_retransmit_read_and_close() {
    let table: TcpTable<NoopGuard, u64> = TcpTable::new();
    let endpoints = Endpoints {
        local_ip: [10, 0, 2, 15],
        remote_ip: [10, 0, 2, 2],
        local_port: 49152,
        remote_port: 8080,
    };
    let peer = Endpoints {
        local_ip: endpoints.remote_ip,
        remote_ip: endpoints.local_ip,
        local_port: endpoints.remote_port,
        remote_port: endpoints.local_port,
    };

    let (client, syn) = table.connect(endpoints, 1000, 0).expect("SYN generated");
    assert_eq!(client.connect_result(), None);
    let parsed_syn = parse_outbound(&syn, endpoints.local_ip);
    assert_eq!(parsed_syn.header.sequence, 1000);
    assert_eq!(parsed_syn.header.flags & FLAG_SYN, FLAG_SYN);
    assert!(client.register_connect_waiter(1));

    // Peer sends SYN-ACK at t=50ms.
    let mut buf = [0u8; 128];
    let len = write_segment_with_window(&mut buf, peer, 5000, 1001, FLAG_SYN | FLAG_ACK, &[], 4096)
        .unwrap();
    let mut woken = Vec::new();
    let ack = table
        .receive(peer.local_ip, peer.remote_ip, &buf[..len], 50, |w| {
            woken.push(w)
        })
        .expect("final ACK generated");
    assert_eq!(woken, vec![1]);
    assert_eq!(client.connect_result(), Some(true));
    let parsed_ack = parse_outbound(&ack, endpoints.local_ip);
    assert_eq!(parsed_ack.header.acknowledgment, 5001);

    // Client writes data; simulate loss and verify RTO retransmission with same sequence.
    let (accepted, segs) = client.write(b"retransmit-me", 100).expect("writable");
    assert_eq!(accepted, 13);
    assert_eq!(segs.len(), 1);
    assert!(table.poll_retransmit(1099, |_| {}).is_empty());
    let retries = table.poll_retransmit(1100, |_| {});
    assert_eq!(retries.len(), 1);
    let retried = parse_outbound(&retries[0], endpoints.local_ip);
    assert_eq!(retried.header.sequence, 1001);
    assert_eq!(retried.payload, b"retransmit-me");

    // Peer ACKs the data and replies with '!'.
    let len =
        write_segment_with_window(&mut buf, peer, 5001, 1014, FLAG_ACK, b"!", 4096).unwrap();
    assert!(client.register_recv_waiter(2));
    woken.clear();
    let data_ack = table
        .receive(peer.local_ip, peer.remote_ip, &buf[..len], 1150, |w| {
            woken.push(w)
        })
        .expect("data ACK generated");
    assert_eq!(woken, vec![2]);
    assert_eq!(
        parse_outbound(&data_ack, endpoints.local_ip)
            .header
            .acknowledgment,
        5002
    );

    let mut out = [0u8; 4];
    assert_eq!(client.read(&mut out), Some(1));
    assert_eq!(out[0], b'!');
    assert!(table.poll_retransmit(5000, |_| {}).is_empty());
}

#[test]
fn active_connect_reset_reports_failure() {
    let table: TcpTable<NoopGuard, u64> = TcpTable::new();
    let endpoints = Endpoints {
        local_ip: [10, 0, 2, 15],
        remote_ip: [10, 0, 2, 2],
        local_port: 49153,
        remote_port: 8080,
    };
    let peer = Endpoints {
        local_ip: endpoints.remote_ip,
        remote_ip: endpoints.local_ip,
        local_port: endpoints.remote_port,
        remote_port: endpoints.local_port,
    };

    let (client, _syn) = table.connect(endpoints, 2000, 0).expect("SYN generated");
    assert_eq!(client.connect_result(), None);
    assert!(client.register_connect_waiter(9));

    let mut buf = [0u8; 64];
    let len = write_segment_with_window(&mut buf, peer, 0, 2001, FLAG_RST, &[], 0).unwrap();
    let mut woken = Vec::new();
    assert!(table
        .receive(peer.local_ip, peer.remote_ip, &buf[..len], 20, |w| woken.push(w))
        .is_none());
    assert_eq!(woken, vec![9]);
    assert_eq!(client.connect_result(), Some(false));
    assert!(!client.register_connect_waiter(9));
}

#[test]
fn passive_listener_accepts_retransmits_and_tears_down() {
    let table: TcpTable<NoopGuard, u64> = TcpTable::new();
    assert!(table.port_available(8080));
    let listener = table.listen(8080, 4).expect("listener registered");
    assert!(!table.port_available(8080));
    assert!(listener.register_accept_waiter(10));

    let server_ip = [10, 0, 0, 1];
    let client_ip = [10, 0, 0, 2];
    let client_ep = Endpoints {
        local_ip: client_ip,
        remote_ip: server_ip,
        local_port: 3000,
        remote_port: 8080,
    };

    let mut buf = [0u8; 128];
    let len = write_segment_with_window(&mut buf, client_ep, 7, 0, FLAG_SYN, &[], 512).unwrap();
    let syn_ack = table
        .receive(client_ip, server_ip, &buf[..len], 100, |_| {})
        .expect("SYN-ACK generated");
    let syn_ack_seq = parse_outbound(&syn_ack, server_ip).header.sequence;

    // Final ACK promotes connection to accepted queue and wakes accept waiter.
    let len = write_segment_with_window(
        &mut buf,
        client_ep,
        8,
        syn_ack_seq.wrapping_add(1),
        FLAG_ACK,
        &[],
        512,
    )
    .unwrap();
    let mut woken = Vec::new();
    assert!(table
        .receive(client_ip, server_ip, &buf[..len], 120, |w| woken.push(w))
        .is_none());
    assert_eq!(woken, vec![10]);

    let stream = listener.pop_accepted().expect("connection accepted");
    let (accepted, segs) = stream.write(b"hello", 200).expect("server write");
    assert_eq!(accepted, 5);
    assert_eq!(segs.len(), 1);
    let seq = parse_outbound(&segs[0], server_ip).header.sequence;

    // Unacknowledged passive send retries at RTO with the same sequence number.
    assert!(table.poll_retransmit(1199, |_| {}).is_empty());
    let retries = table.poll_retransmit(1200, |_| {});
    assert_eq!(retries.len(), 1);
    let retry = parse_outbound(&retries[0], server_ip);
    assert_eq!(retry.header.sequence, seq);
    assert_eq!(retry.payload, b"hello");

    // Client ACKs payload and sends FIN; server closes and waits for FIN ACK.
    let len = write_segment_with_window(
        &mut buf,
        client_ep,
        8,
        seq.wrapping_add(5),
        FLAG_ACK | FLAG_FIN,
        &[],
        512,
    )
    .unwrap();
    let fin_ack = table
        .receive(client_ip, server_ip, &buf[..len], 1250, |_| {})
        .expect("ACK for client FIN");
    assert_eq!(
        parse_outbound(&fin_ack, server_ip).header.acknowledgment,
        9
    );
    let mut out = [0u8; 8];
    assert_eq!(stream.read(&mut out), Some(0));

    let server_fin = stream.close(1300).expect("server FIN");
    assert!(!stream.is_closed());
    assert!(stream.register_close_waiter(11));
    let fin_seq = parse_outbound(&server_fin, server_ip).header.sequence;

    let len = write_segment_with_window(
        &mut buf,
        client_ep,
        9,
        fin_seq.wrapping_add(1),
        FLAG_ACK,
        &[],
        512,
    )
    .unwrap();
    woken.clear();
    table.receive(client_ip, server_ip, &buf[..len], 1350, |w| woken.push(w));
    assert_eq!(woken, vec![11]);
    assert!(stream.is_closed());
}

fn parse_outbound<'a>(outbound: &'a Outbound, local_ip: [u8; 4]) -> TcpSegment<'a> {
    TcpSegment::parse(&outbound.bytes, local_ip, outbound.dst_ip).expect("valid TCP segment")
}
