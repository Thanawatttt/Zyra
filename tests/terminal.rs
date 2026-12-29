#![cfg(unix)]

use std::{
    fs::File,
    io::{Read, Write},
    os::fd::FromRawFd,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn pseudo_terminal_renders_and_restores_after_resize() {
    let workspace = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir(data.path().join("zyra")).unwrap();
    std::fs::write(
        data.path().join("zyra/config.toml"),
        "[updates]\ncheck_on_start = false\n",
    )
    .unwrap();
    let mut master = -1;
    let mut slave = -1;
    let mut initial = libc::winsize {
        ws_row: 24,
        ws_col: 70,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // openpty initializes both descriptors on success and gives the child real TTY streams.
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::addr_of_mut!(initial),
            )
        },
        0
    );
    let mut master = unsafe { File::from_raw_fd(master) };
    let mut slave = unsafe { File::from_raw_fd(slave) };
    slave.write_all(b"previous shell output\r\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_zyra"))
        .args(["--workspace"])
        .arg(workspace.path())
        .env("XDG_DATA_HOME", data.path())
        .env("XDG_CONFIG_HOME", data.path())
        .env("TERM", "xterm-256color")
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave))
        .spawn()
        .unwrap();
    let mut reader = master.try_clone().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let drain = thread::spawn(move || {
        let mut data = [0; 4096];
        while let Ok(count) = reader.read(&mut data) {
            if count == 0 || tx.send(data[..count].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut rendered = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline && !rendered.windows(4).any(|s| s == b"Zyra") {
        if let Ok(bytes) = rx.recv_timeout(Duration::from_millis(50)) {
            rendered.extend(bytes);
        }
    }
    let resized = libc::winsize {
        ws_row: 14,
        ws_col: 40,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    assert_eq!(
        unsafe {
            libc::ioctl(
                std::os::fd::AsRawFd::as_raw_fd(&master),
                libc::TIOCSWINSZ,
                &resized,
            )
        },
        0
    );
    unsafe {
        libc::kill(child.id() as i32, libc::SIGWINCH);
    }
    thread::sleep(Duration::from_millis(100));
    master.write_all(b"\x04").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("TUI did not exit");
        }
        thread::sleep(Duration::from_millis(15));
    };
    drain.join().unwrap();
    for bytes in rx.try_iter() {
        rendered.extend(bytes);
    }
    assert!(status.success(), "{}", String::from_utf8_lossy(&rendered));
    let sequence = |needle: &[u8]| {
        rendered
            .windows(needle.len())
            .position(|bytes| bytes == needle)
            .unwrap()
    };
    let clear = b"\x1b[2J\x1b[1;1H";
    let alternate = b"\x1b[?1049h";
    let enter = sequence(alternate);
    assert!(sequence(b"previous shell output") < sequence(clear));
    assert!(sequence(clear) < enter);
    assert!(rendered[enter + alternate.len()..].starts_with(clear));
    assert!(rendered.windows(8).any(|s| s == b"\x1b[?1049l"));
}
