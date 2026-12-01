use gabix_kernel::net::tcp::{
    write_segment_with_window, Endpoints, TcpSegment, FLAG_ACK, FLAG_PSH, FLAG_SYN,
};
use gabix_kernel::net::tcp_connection::TcpConnection;

#[test]
fn test_unacknowledged_data_retries_with_same_sequence() {
    let server = Endpoints {
        local_ip: [10, 0, 0, 1],
        remote_ip: [10, 0, 0, 2],
        local_port: 80,
        remote_port: 3000,
    };
    let client = Endpoints {
        local_ip: server.remote_ip,
        remote_ip: server.local_ip,
        local_port: server.remote_port,
        remote_port: server.local_port,
    };
    let mut packet = [0; 128];
    let len = write_segment_with_window(&mut packet, client, 7, 0, FLAG_SYN, &[], 512).unwrap();
    let syn = TcpSegment::parse(&packet[..len], client.local_ip, client.remote_ip).unwrap();
    let mut stream = TcpConnection::passive(server, [1; 6], 100, syn.header);
    let len = write_segment_with_window(&mut packet, client, 8, 101, FLAG_ACK, &[], 512).unwrap();
    stream.receive(TcpSegment::parse(&packet[..len], client.local_ip, client.remote_ip).unwrap());
    assert!(stream.established());
    stream.queue(FLAG_PSH, b"hello");
    let mut attempts = Vec::new();
    for now in [0, 999, 1000] {
        assert!(
            stream.transmit([2; 6], now, |_, sequence, payload, attempt| {
                assert_eq!(payload, b"hello");
                attempts.push((sequence, attempt));
                Some(true)
            })
        );
    }
    assert_eq!(attempts, [(101, 1), (101, 2)]);
}
