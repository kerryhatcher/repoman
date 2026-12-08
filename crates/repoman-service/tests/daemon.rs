//! End-to-end tests that run the real `repoman-service` binary on a temp `REPOMAN_HOME`.

use std::io::{Read, Write};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use repoman_core::client::{Client, connect_or_start_with};
use repoman_core::paths::Paths;
use repoman_core::testing::within;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_repoman-service");

fn tempdir() -> TempDir {
    tempfile::tempdir().unwrap()
}

/// A spawned daemon that is killed and reaped on drop if it is still running.
struct DaemonChild(Child);

impl DaemonChild {
    /// Waits for the process to exit, polling every 50 ms; panics after 5 s.
    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "daemon did not exit within 5 s");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Deref for DaemonChild {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl DerefMut for DaemonChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for DaemonChild {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// Asks the daemon on `socket` to shut down when dropped, ignoring errors.
struct StopOnDrop(PathBuf);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Ok(mut s) = std::os::unix::net::UnixStream::connect(&self.0) {
            let _ = s.write_all(b"{\"op\":\"hello\",\"version\":1}\n{\"op\":\"shutdown\"}\n");
            let _ = s.flush();
            // Wait for replies so the shutdown is processed before we go.
            let mut sink = Vec::new();
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = s.read_to_end(&mut sink);
        }
    }
}

fn command(home: &Path) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env("REPOMAN_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn spawn_daemon(home: &Path) -> DaemonChild {
    DaemonChild(command(home).spawn().unwrap())
}

/// Retries `Client::ping` until the daemon answers, for at most 5 s.
async fn wait_ready(paths: &Paths) -> Client {
    let client = Client::new(paths);
    within(async {
        while client.ping().await.is_err() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    client
}

#[tokio::test]
async fn daemon_serves_ping_and_stops_on_shutdown() {
    let t = tempdir();
    let paths = Paths::in_dir(t.path());
    let mut child = spawn_daemon(t.path());
    let c = wait_ready(&paths).await;
    within(c.shutdown()).await.unwrap();
    assert!(child.wait_exit().success());
    assert!(!paths.socket.exists());
    assert!(paths.db.exists());
}

#[tokio::test]
async fn second_daemon_exits_cleanly_when_one_runs() {
    let t = tempdir();
    let paths = Paths::in_dir(t.path());
    let _first = spawn_daemon(t.path());
    let c = wait_ready(&paths).await;

    let mut second = DaemonChild(
        command(t.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let status = second.wait_exit();
    let mut out = String::new();
    second
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    second
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert!(status.success(), "second daemon exited {status}: {out}");
    assert!(out.contains("already running"), "output was: {out}");

    within(c.shutdown()).await.unwrap();
}

#[tokio::test]
async fn client_auto_starts_daemon() {
    let t = tempdir();
    let paths = Paths::in_dir(t.path());
    let _stop = StopOnDrop(paths.socket.clone());
    let client = within(connect_or_start_with(&paths, Path::new(BIN)))
        .await
        .unwrap();
    within(client.ping()).await.unwrap();
    assert!(paths.log.exists());
    within(client.shutdown()).await.unwrap();
}

#[tokio::test]
async fn stale_socket_from_crashed_daemon_is_replaced() {
    let t = tempdir();
    let paths = Paths::in_dir(t.path());
    let mut child = spawn_daemon(t.path());
    wait_ready(&paths).await;
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(paths.socket.exists());

    let mut again = spawn_daemon(t.path());
    let c = wait_ready(&paths).await;
    within(c.ping()).await.unwrap();
    within(c.shutdown()).await.unwrap();
    assert!(again.wait_exit().success());
}

#[tokio::test]
async fn sigterm_shuts_down_cleanly() {
    let t = tempdir();
    let paths = Paths::in_dir(t.path());
    let mut child = spawn_daemon(t.path());
    wait_ready(&paths).await;
    let kill = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(kill.success());
    let status = child.wait_exit();
    assert!(status.success(), "daemon exited {status}");
    assert!(!paths.socket.exists());
}
