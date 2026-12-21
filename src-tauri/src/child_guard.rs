//! Makes sure a child process never outlives LLMeter, however LLMeter ends.
//!
//! `kill_on_drop` and `shutdown_all` only work while our own code still runs. A crash, a
//! force quit or `process::exit` skips both. On Unix each guarded child therefore gets a
//! tiny `sh` watchdog blocked on a pipe that only we hold open: when this process goes
//! away for any reason the kernel closes the pipe and the watchdog kills the child.
//! Elsewhere the guard does nothing and only normal shutdown stops the child.

#[must_use = "dropping the guard ends the protection"]
pub struct ChildGuard {
    #[cfg(unix)]
    watchdog: Option<std::process::Child>,
}

impl ChildGuard {
    #[cfg(unix)]
    pub fn new(child_pid: Option<u32>) -> Self {
        use std::process::{Command, Stdio};
        let watchdog = child_pid.and_then(|pid| {
            // Ctrl-C reaches the whole process group; the watchdog must survive it.
            Command::new("/bin/sh")
                .args(["-c", "trap '' INT TERM HUP; read _; kill -9 \"$1\"", "llmeter-watchdog"])
                .arg(pid.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| tracing::warn!(%err, "could not start the child watchdog"))
                .ok()
        });
        Self { watchdog }
    }

    #[cfg(not(unix))]
    pub fn new(_child_pid: Option<u32>) -> Self {
        Self {}
    }
}

/// The child has ended or is no longer ours to stop: retire the watchdog without letting it
/// fire, since the child's PID may be reused. (`kill` runs before `wait` closes the pipe.)
#[cfg(unix)]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut watchdog) = self.watchdog.take() {
            let _ = watchdog.kill();
            let _ = watchdog.wait();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    fn sleeper() -> Child {
        Command::new("sleep").arg("60").spawn().unwrap()
    }

    #[test]
    fn child_is_killed_when_the_owner_disappears() {
        let mut child = sleeper();
        let mut guard = ChildGuard::new(Some(child.id()));
        // What the kernel does when the owning process dies: close its end of the pipe.
        drop(guard.watchdog.as_mut().unwrap().stdin.take());
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5), "child survived its owner");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn dropping_the_guard_leaves_the_child_alone() {
        let mut child = sleeper();
        drop(ChildGuard::new(Some(child.id())));
        std::thread::sleep(Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
