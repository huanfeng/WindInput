use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Instant;

/// 对端每 `every` 慢慢吐一个字节，永不凑满。
fn trickler(every: Duration) -> TcpStream {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        while s.write_all(&[0]).is_ok() {
            std::thread::sleep(every);
        }
    });
    TcpStream::connect(addr).unwrap()
}

#[test]
fn trickle_cannot_outlive_total_deadline() {
    let s = trickler(Duration::from_millis(100));
    // 单次读超时 5 秒、总时限 0.5 秒：慢吐字节不能把一次 read_exact 拖过总时限
    let mut d = DeadlineStream::new(s, Duration::from_millis(500), Duration::from_secs(5));
    let t = Instant::now();
    let mut buf = [0u8; 100];
    let err = d.read_exact(&mut buf).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "{err}");
    assert!(
        t.elapsed() < Duration::from_millis(1500),
        "{:?}",
        t.elapsed()
    );
}

#[test]
fn silent_peer_hits_per_read_timeout_first() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let _keep = std::thread::spawn(move || {
        let (_s, _) = l.accept().unwrap();
        std::thread::sleep(Duration::from_secs(3));
    });
    let s = TcpStream::connect(addr).unwrap();
    let mut d = DeadlineStream::new(s, Duration::from_secs(10), Duration::from_millis(300));
    let t = Instant::now();
    assert!(d.read(&mut [0u8; 4]).is_err());
    assert!(t.elapsed() < Duration::from_secs(2));
}

#[test]
fn reads_and_writes_within_deadline_pass_through() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut b = [0u8; 5];
        s.read_exact(&mut b).unwrap();
        s.write_all(&b).unwrap();
    });
    let s = TcpStream::connect(addr).unwrap();
    let mut d = DeadlineStream::new(s, Duration::from_secs(5), Duration::from_secs(5));
    d.write_all(b"hello").unwrap();
    let mut b = [0u8; 5];
    d.read_exact(&mut b).unwrap();
    assert_eq!(&b, b"hello");
}
