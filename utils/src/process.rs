//! Bounded subprocess execution for compilation and proof workers.

use std::{
    fs::File,
    io::{self, Read, Seek},
    process::{Command, Output, Stdio},
    time::Duration,
};
use wait_timeout::ChildExt;

/// Runs commands with captured output and a deadline, terminating their process group on Unix.
pub trait CommandOutput {
    /// Capture output without pipe backpressure, waiting at most `timeout` for the child.
    fn output_with_timeout(&mut self, timeout: Duration) -> io::Result<Output>;
}

impl CommandOutput for Command {
    fn output_with_timeout(&mut self, timeout: Duration) -> io::Result<Output> {
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        self.stdout(Stdio::from(stdout.try_clone()?));
        self.stderr(Stdio::from(stderr.try_clone()?));
        self.stdin(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            self.process_group(0);
        }
        let mut child = self.spawn()?;
        let status = match child.wait_timeout(timeout) {
            Ok(Some(status)) => status,
            result => {
                #[cfg(unix)]
                {
                    // SAFETY: the child is placed in its own group at spawn. Its PID is
                    // still reserved until wait() reaps it; this targets that group only.
                    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
                }
                #[cfg(not(unix))]
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().unwrap_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "{} exceeded {}s",
                            self.get_program().to_string_lossy(),
                            timeout.as_secs_f64()
                        ),
                    )
                }));
            }
        };
        Ok(Output {
            status,
            stdout: read_output(&mut stdout)?,
            stderr: read_output(&mut stderr)?,
        })
    }
}

/// Read a redirected output file from its beginning.
fn read_output(file: &mut File) -> io::Result<Vec<u8>> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn captures_output_and_terminates_descendants_on_timeout() {
        let output = Command::new("sh")
            .args(["-c", "printf out; printf err >&2"])
            .output_with_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(output.stdout, b"out");
        assert_eq!(output.stderr, b"err");
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("survived");
        let error = Command::new("sh")
            .args(["-c", "(sleep 0.3; touch \"$1\") & wait", "sh"])
            .arg(&marker)
            .output_with_timeout(Duration::from_millis(50))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        std::thread::sleep(Duration::from_millis(400));
        assert!(!marker.exists());
    }
}
