//! `service_client.rs` 的帧读写与端点命名测试。
//!
//! 用 socketpair 起一对真实 UDS，钉住两件真会出事的约定：异步命令必须带
//! `ASYNC_FLAG`（否则服务端回 ACK，留在连接里被下一次请求误读），以及读帧按
//! 头部长度精确对齐（错位后整条连接报废）。

use super::*;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use wind_ipc::protocol::{CMD_IME_ACTIVATED, CMD_UIELEMENT_PAGE, CMD_UIELEMENT_QUERY};

fn socket_pair() -> (UnixStream, UnixStream) {
    let mut fds = [0i32; 2];
    // SAFETY: fds 是长度 2 的可写数组；socketpair 成功时填入两个有效 fd。
    let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) };
    assert_eq!(rc, 0, "socketpair 失败");
    // SAFETY: 两个 fd 由 socketpair 创建、所有权移交 UnixStream。
    unsafe {
        (
            UnixStream::from_raw_fd(fds[0]),
            UnixStream::from_raw_fd(fds[1]),
        )
    }
}

#[test]
fn async_frame_sets_async_flag_and_payload_length() {
    let (mut a, mut b) = socket_pair();
    send_async(&mut a, CMD_IME_ACTIVATED, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();

    let mut head = [0u8; 8];
    b.read_exact(&mut head).unwrap();
    let header = wind_ipc::codec::decode_header(&head).unwrap();
    // 字段先拷到局部：IpcHeader 是 packed 结构，直接取引用会触发 E0793。
    let (command, length, is_async) = (header.command, header.length, header.is_async());
    assert_eq!(command, CMD_IME_ACTIVATED);
    assert!(is_async, "异步命令必须带 ASYNC_FLAG");
    assert_eq!(length, 8);

    let mut body = [0u8; 8];
    b.read_exact(&mut body).unwrap();
    assert_eq!(body, [1, 2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn sync_frame_is_not_async() {
    let (mut a, mut b) = socket_pair();
    write_frame(&mut a, 0x0101, b"hi", false).unwrap();
    let frame = read_frame(&mut b).unwrap();
    assert_eq!(frame.len(), 8 + 2);
    let header = wind_ipc::codec::decode_header(&frame[..8]).unwrap();
    let is_async = header.is_async();
    assert!(!is_async);
    assert_eq!(&frame[8..], b"hi");
}

#[test]
fn read_frame_handles_back_to_back_frames() {
    let (mut a, mut b) = socket_pair();
    write_frame(&mut a, 1, b"abc", false).unwrap();
    write_frame(&mut a, 2, b"de", false).unwrap();

    let first = read_frame(&mut b).unwrap();
    let second = read_frame(&mut b).unwrap();
    let first_cmd = wind_ipc::codec::decode_header(&first[..8]).unwrap().command;
    let second_cmd = wind_ipc::codec::decode_header(&second[..8])
        .unwrap()
        .command;
    assert_eq!(first_cmd, 1);
    assert_eq!(&first[8..], b"abc");
    assert_eq!(second_cmd, 2);
    assert_eq!(&second[8..], b"de");
}

#[test]
fn empty_payload_round_trips() {
    let (mut a, mut b) = socket_pair();
    write_frame(&mut a, 0x0209, &[], false).unwrap();
    let frame = read_frame(&mut b).unwrap();
    assert_eq!(frame.len(), 8);
}

fn answer_protocol_probe(mut server: UnixStream, version: u16) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let frame = read_frame(&mut server).unwrap();
        let header = wind_ipc::codec::decode_header(&frame[..8]).unwrap();
        let command = header.command;
        assert_eq!(command, CMD_UIELEMENT_QUERY);
        let mut response = IpcHeader::new(CMD_UIELEMENT_PAGE, 0);
        response.version = version;
        server.write_all(&encode_header(&response)).unwrap();
    })
}

#[test]
fn protocol_probe_uses_existing_query_and_restores_timeout() {
    // 不新增握手命令：旧核心已有候选查询，应答头同时带回核心版本。
    let (client, server) = socket_pair();
    let worker = answer_protocol_probe(server, PROTOCOL_VERSION);
    let stream = complete_connection(client).unwrap();
    assert_eq!(stream.read_timeout().unwrap(), Some(READ_TIMEOUT));
    worker.join().unwrap();
}

#[test]
fn protocol_probe_accepts_same_major_minor_mismatch() {
    // 次版本不同只告警，保持原有兼容规则。
    let (client, server) = socket_pair();
    let worker = answer_protocol_probe(server, PROTOCOL_VERSION + 1);
    complete_connection(client).unwrap();
    worker.join().unwrap();
}

#[test]
fn protocol_probe_rejects_major_mismatch() {
    // 主版本不同在首次连接即报出版本错误，而不是等首个按键静默失败。
    let (client, server) = socket_pair();
    let incompatible = 0x2000 | (PROTOCOL_VERSION & 0x0FFF);
    let worker = answer_protocol_probe(server, incompatible);
    let err = complete_connection(client).unwrap_err();
    assert!(format!("{err:#}").contains("unsupported protocol version"));
    worker.join().unwrap();
}

#[test]
fn runtime_dir_honours_explicit_override() {
    // 用不存在的路径也能拼出结果：这里只钉「覆盖值原样生效」这一条。
    let key = "WIND_INPUT_RUNTIME_DIR";
    let old = std::env::var_os(key);
    // SAFETY: 单线程测试内设置/恢复环境变量；本文件其它用例不读该变量。
    unsafe { std::env::set_var(key, "/tmp/wind-ibus-test-rt") };
    assert_eq!(runtime_dir(), PathBuf::from("/tmp/wind-ibus-test-rt"));
    match old {
        Some(v) => unsafe { std::env::set_var(key, v) },
        None => unsafe { std::env::remove_var(key) },
    }
}

#[test]
fn socket_paths_live_under_runtime_dir() {
    assert_eq!(
        default_bridge_socket_path().file_name().unwrap(),
        "bridge.sock"
    );
    assert_eq!(
        default_push_socket_path().file_name().unwrap(),
        "bridge_push.sock"
    );
}

#[test]
fn retry_connect_waits_for_delayed_socket() {
    // socket 在服务启动后才出现；listener 通过 channel 保活到连接成功。
    let dir = std::env::temp_dir().join(format!("wind_ibus_retry_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bridge.sock");
    let server_path = path.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        let listener = std::os::unix::net::UnixListener::bind(&server_path).unwrap();
        tx.send(listener).unwrap();
    });

    let _stream = retry_connect(&path, Duration::from_secs(1)).unwrap();
    let _listener = rx.recv().unwrap();
    worker.join().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
