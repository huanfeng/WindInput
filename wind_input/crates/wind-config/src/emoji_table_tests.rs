use super::*;

// 中途写失败既不能暴露半张词表，也不能占住文件名妨碍重试。
#[test]
fn failed_write_never_publishes_partial_table() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("词表.txt");
    let err = write_new_with(&path, |out| {
        out.write_all(b"partial")?;
        Err(std::io::Error::other("disk full"))
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "disk full");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    write_new(&path, "complete").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"complete");
}

// 检查完路径后别的进程可能抢先创建同名文件，发布时必须保留对方的内容。
#[test]
fn concurrent_creation_does_not_replace_the_winner() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("词表.txt");
    let err = write_new_with(&path, |out| {
        out.write_all(b"late")?;
        fs::write(&path, b"first")
    })
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&path).unwrap(), b"first");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

// 新建或导入词表必须保留字节序标记、全角空格和不同换行符，同名重试不能覆盖。
#[test]
fn new_file_keeps_bytes_and_refuses_an_existing_target() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unicode.txt");
    let raw = "\u{feff}# 保留\r\n测试\t甲　乙 丙\n";
    write_new(&path, raw).unwrap();
    assert_eq!(
        write_new(&path, "").unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&path).unwrap(), raw.as_bytes());
}
