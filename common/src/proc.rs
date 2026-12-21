//! 다른 프로그램(tailscale 등)을 실행해 결과 받기.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// 명령을 실행해 표준 출력을 받는다. `limit` 안에 끝나지 않으면 종료시키고 `None`.
/// (서비스가 멈춰 있으면 명령이 끝나지 않을 수 있어서, 부르는 쪽까지 멈추지 않게 한다)
pub fn output_within(cmd: &mut Command, limit: Duration) -> Option<Vec<u8>> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let out = rx.recv_timeout(limit).ok();
    if out.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn shell(script: &str) -> Command {
        let mut c = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
        c.args([if cfg!(windows) { "/c" } else { "-c" }, script]);
        c
    }

    #[test]
    fn returns_output_or_gives_up() {
        let out = output_within(&mut shell("echo hello"), Duration::from_secs(10)).unwrap();
        assert_eq!(String::from_utf8_lossy(&out).trim(), "hello");
        assert!(output_within(&mut Command::new("miles-no-such-program"), Duration::from_secs(1)).is_none());

        // 끝나지 않는 명령은 정해진 시간만 기다린다
        let mut slow = if cfg!(windows) { Command::new("ping") } else { Command::new("sleep") };
        slow.args(if cfg!(windows) { &["-n", "20", "127.0.0.1"][..] } else { &["20"][..] });
        let t = Instant::now();
        assert!(output_within(&mut slow, Duration::from_millis(300)).is_none());
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}
