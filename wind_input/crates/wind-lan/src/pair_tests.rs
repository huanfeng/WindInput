use super::*;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

const DEK: &str = "q0ZfT2xvY2tlZF9ERUtfYmFzZTY0X3NlY3JldF8xMjM0NTY=";

fn grant() -> PairGrant {
    PairGrant {
        dek_b64: DEK.into(),
        host_device: "host-dev".into(),
    }
}

/// 单向转发，并把经过的字节全部记下。
fn pump(mut from: TcpStream, mut to: TcpStream, log: Option<Arc<Mutex<Vec<u8>>>>) {
    let mut buf = [0u8; 4096];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if let Some(log) = &log {
                    log.lock().unwrap().extend_from_slice(&buf[..n]);
                }
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
    let _ = to.shutdown(Shutdown::Write);
}

/// 跑一次配对：host 端经一层中继，返回 (host 结果, join 结果, host 写出的全部字节)。
fn run(
    host_code: &str,
    join_code: &str,
    budget: &mut AttemptBudget,
) -> (Result<(), PairError>, Result<PairGrant, PairError>, Vec<u8>) {
    run_gated(host_code, join_code, budget, &|| true)
}

/// 同 [`run`]，host 端带窗口闸门。
fn run_gated(
    host_code: &str,
    join_code: &str,
    budget: &mut AttemptBudget,
    open: &dyn Fn() -> bool,
) -> (Result<(), PairError>, Result<PairGrant, PairError>, Vec<u8>) {
    let host_l = TcpListener::bind("127.0.0.1:0").unwrap();
    let relay_l = TcpListener::bind("127.0.0.1:0").unwrap();
    let host_addr = host_l.local_addr().unwrap();
    let relay_addr = relay_l.local_addr().unwrap();

    let log = Arc::new(Mutex::new(Vec::new()));
    let relay_log = log.clone();
    let relay = thread::spawn(move || {
        let (j, _) = relay_l.accept().unwrap();
        let h = TcpStream::connect(host_addr).unwrap();
        let (j2, h2) = (j.try_clone().unwrap(), h.try_clone().unwrap());
        let up = thread::spawn(move || pump(j, h, None));
        let down = thread::spawn(move || pump(h2, j2, Some(relay_log)));
        up.join().unwrap();
        down.join().unwrap();
    });

    let code = join_code.to_string();
    let joiner = thread::spawn(move || join(TcpStream::connect(relay_addr).unwrap(), &code));
    let (s, _) = host_l.accept().unwrap();
    let host_res = host_gated(s, host_code, DEK, &grant(), budget, open);
    let join_res = joiner.join().unwrap();
    relay.join().unwrap();
    let bytes = log.lock().unwrap().clone();
    (host_res, join_res, bytes)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn correct_code_transfers_dek() {
    let mut budget = AttemptBudget::new();
    let (h, j, bytes) = run("123456", "123456", &mut budget);
    h.unwrap();
    assert_eq!(j.unwrap(), grant());
    // 线上只有密文。
    assert!(!contains(&bytes, DEK.as_bytes()));
    assert_eq!(budget.left(), 3);
}

#[test]
fn wrong_code_never_reveals_dek() {
    let mut budget = AttemptBudget::new();
    let (h, j, bytes) = run("123456", "654321", &mut budget);
    assert!(matches!(h, Err(PairError::BadCode)), "{h:?}");
    assert!(matches!(j, Err(PairError::BadCode)), "{j:?}");
    assert!(!bytes.is_empty());
    assert!(!contains(&bytes, DEK.as_bytes()));
    // 错码时 host 只发出 SPAKE2 消息（长度头 + 33 字节），没有任何授权密文。
    assert_eq!(bytes.len(), 2 + 33);
    assert_eq!(budget.left(), 2);
}

#[test]
fn three_wrong_attempts_exhaust() {
    let mut budget = AttemptBudget::new();
    for _ in 0..3 {
        let (h, _, _) = run("123456", "000000", &mut budget);
        assert!(matches!(h, Err(PairError::BadCode)), "{h:?}");
    }
    assert!(budget.exhausted());
    let (h, j, bytes) = run("123456", "123456", &mut budget);
    assert!(matches!(h, Err(PairError::Exhausted)), "{h:?}");
    assert!(j.is_err());
    assert!(bytes.is_empty());
}

#[test]
fn code_is_six_digits() {
    for _ in 0..200 {
        let c = new_code();
        assert_eq!(c.len(), 6, "{c}");
        assert!(c.bytes().all(|b| b.is_ascii_digit()), "{c}");
    }
    let offer = PairOffer::new();
    assert_eq!(offer.code.len(), 6);
    assert!(!offer.expired());
}

#[test]
fn grant_debug_hides_dek() {
    assert!(!format!("{:?}", grant()).contains(DEK));
}

#[test]
fn garbage_after_pake_counts_as_attempt() {
    // 对端完成 PAKE 后发来伪造的确认标签：按错码计次，host 不再发出任何东西。
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let peer = thread::spawn(move || {
        let mut s = TcpStream::connect(addr).unwrap();
        let (_, m) = Spake2::<Ed25519Group>::start_symmetric(
            &Password::new(b"000000"),
            &Identity::new(IDENTITY),
        );
        let mut msg = vec![0u8, 33];
        msg.extend_from_slice(&m);
        s.write_all(&msg).unwrap();
        let mut reply = [0u8; 35];
        s.read_exact(&mut reply).unwrap();
        let mut tag = vec![0u8, 32];
        tag.extend_from_slice(&[7u8; 32]);
        s.write_all(&tag).unwrap();
        let mut rest = Vec::new();
        let _ = s.read_to_end(&mut rest);
        rest
    });
    let (s, _) = l.accept().unwrap();
    let mut budget = AttemptBudget::new();
    let r = host(s, "123456", DEK, &grant(), &mut budget);
    assert!(matches!(r, Err(PairError::BadCode)), "{r:?}");
    assert_eq!(budget.left(), 2);
    assert!(peer.join().unwrap().is_empty());
}

#[test]
fn window_closing_mid_handshake_sends_no_grant() {
    // 闸门在连接开始时开着、到发授权前关上（如配对窗口恰在握手中途到期）。
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let open = || calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
    let mut budget = AttemptBudget::new();
    let (h, j, bytes) = run_gated("123456", "123456", &mut budget, &open);
    assert!(matches!(h, Err(PairError::Closed)), "{h:?}");
    assert!(j.is_err(), "{j:?}");
    assert!(!contains(&bytes, DEK.as_bytes()));
    // 只发出了 SPAKE2 消息，没有确认标签与授权密文。
    assert_eq!(bytes.len(), 2 + 33);
}

#[test]
fn closed_window_reads_nothing() {
    let mut budget = AttemptBudget::new();
    let (h, j, bytes) = run_gated("123456", "123456", &mut budget, &|| false);
    assert!(matches!(h, Err(PairError::Closed)), "{h:?}");
    assert!(j.is_err());
    assert!(bytes.is_empty());
    assert_eq!(budget.left(), 3);
}
