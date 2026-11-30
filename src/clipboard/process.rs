use std::ffi::OsStr;
use std::fmt;
use std::time::Duration;

use gtk::gio::{self, prelude::*};
use gtk::glib;

pub(super) const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub enum CommandError {
    Spawn(glib::Error),
    Io(glib::Error),
    Timeout,
    Exit(i32),
    TooLarge(usize),
    Allocation,
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(e) | Self::Io(e) => e.fmt(f),
            Self::Timeout => write!(f, "clipboard utility timed out"),
            Self::Exit(status) => write!(f, "clipboard utility failed (wait status {status})"),
            Self::TooLarge(limit) => write!(f, "clipboard output exceeds {limit} bytes"),
            Self::Allocation => write!(f, "could not allocate clipboard buffer"),
        }
    }
}

pub fn read(args: &[&str], limit: usize) -> Result<Vec<u8>, CommandError> {
    read_with_timeout(args, limit, TIMEOUT)
}

fn read_with_timeout(
    args: &[&str],
    limit: usize,
    timeout: Duration,
) -> Result<Vec<u8>, CommandError> {
    run(
        args,
        gio::SubprocessFlags::STDOUT_PIPE,
        timeout,
        |child, context, cancel| {
            let stdout = child.stdout_pipe().expect("stdout is piped");
            context.block_on(async {
                let mut data = Vec::new();
                loop {
                    let count = limit
                        .saturating_sub(data.len())
                        .saturating_add(1)
                        .min(64 * 1024);
                    let request_cancel = cancel.clone();
                    let chunk = gio::GioFuture::new(&stdout, move |stream, _, done| {
                        stream.read_bytes_async(
                            count,
                            glib::Priority::DEFAULT,
                            Some(&request_cancel),
                            move |result| {
                                done.resolve(result);
                            },
                        );
                    })
                    .await
                    .map_err(CommandError::Io)?;
                    if chunk.is_empty() {
                        return Ok(data);
                    }
                    if chunk.len() > limit - data.len() {
                        return Err(CommandError::TooLarge(limit));
                    }
                    let needed = data.len() + chunk.len();
                    if needed > data.capacity() {
                        let target = data.capacity().saturating_mul(2).max(needed).min(limit);
                        data.try_reserve_exact(target - data.len())
                            .map_err(|_| CommandError::Allocation)?;
                    }
                    data.extend_from_slice(&chunk);
                }
            })
        },
    )
}

pub fn write(args: &[&str], data: &glib::Bytes) -> Result<(), CommandError> {
    write_with_timeout(args, data, TIMEOUT)
}

fn write_with_timeout(
    args: &[&str],
    data: &glib::Bytes,
    timeout: Duration,
) -> Result<(), CommandError> {
    // Only observe the launcher process. Both tools can intentionally fork
    // an owner which keeps serving the selection after that launcher exits.
    run(
        args,
        gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_SILENCE,
        timeout,
        |child, context, cancel| {
            let (data, cancel) = (data.clone(), cancel.clone());
            context
                .block_on(gio::GioFuture::new(child, move |child, _, done| {
                    child.communicate_async(Some(&data), Some(&cancel), move |result| {
                        done.resolve(result)
                    });
                }))
                .map(|_| ())
                .map_err(CommandError::Io)
        },
    )
}

fn run<T>(
    args: &[&str],
    flags: gio::SubprocessFlags,
    timeout: Duration,
    io: impl FnOnce(&gio::Subprocess, &glib::MainContext, &gio::Cancellable) -> Result<T, CommandError>,
) -> Result<T, CommandError> {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let child = gio::Subprocess::newv(&argv, flags | gio::SubprocessFlags::STDERR_SILENCE)
        .map_err(CommandError::Spawn)?;
    let context = glib::MainContext::new();
    let cancel = gio::Cancellable::new();
    let timer_cancel = cancel.clone();
    let timer = glib::timeout_source_new(timeout, None, glib::Priority::DEFAULT, move || {
        timer_cancel.cancel();
        glib::ControlFlow::Break
    });
    timer.attach(Some(&context));
    let result = io(&child, &context, &cancel).and_then(|value| {
        let request_cancel = cancel.clone();
        context
            .block_on(gio::GioFuture::new(&child, move |child, _, done| {
                child.wait_async(Some(&request_cancel), move |result| done.resolve(result));
            }))
            .map_err(CommandError::Io)?;
        if child.is_successful() {
            Ok(value)
        } else {
            Err(CommandError::Exit(child.status()))
        }
    });
    timer.destroy();
    if result.is_err() {
        child.force_exit();
        if let Err(error) = child.wait(gio::Cancellable::NONE) {
            eprintln!("waypin: could not reap clipboard utility: {error}");
        }
    }
    // A command that finished in the same iteration as the deadline
    // succeeded; only a failure caused by the cancellation is a timeout.
    if result.is_err() && cancel.is_cancelled() {
        Err(CommandError::Timeout)
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hanging_read_is_timed_out_and_reaped() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let result = read_with_timeout(
            &[
                "/bin/sh",
                "-c",
                "echo $$ > \"$1\"; exec /bin/sleep 60",
                "sh",
                pid_file.to_str().unwrap(),
            ],
            1024,
            Duration::from_millis(350),
        );
        assert!(matches!(result, Err(CommandError::Timeout)), "{result:?}");
        let pid = std::fs::read_to_string(pid_file).unwrap();
        assert!(!std::path::Path::new("/proc").join(pid.trim()).exists());
    }

    #[test]
    fn writer_sends_eof_and_checks_status() {
        let data = glib::Bytes::from_static(b"clipboard");
        let result = write(
            &["/bin/sh", "-c", "read value; test \"$value\" = clipboard"],
            &data,
        );
        assert!(result.is_ok(), "{result:?}");
        assert!(matches!(
            write(&["/bin/sh", "-c", "exit 42"], &data),
            Err(CommandError::Exit(_) | CommandError::Io(_))
        ));
    }

    #[test]
    fn hanging_write_times_out() {
        let data = glib::Bytes::from_owned(vec![0; 1024 * 1024]);
        let result = write_with_timeout(&["/bin/sleep", "60"], &data, Duration::from_millis(150));
        assert!(matches!(result, Err(CommandError::Timeout)), "{result:?}");
    }

    #[test]
    fn output_limit_is_enforced_before_eof() {
        let result = read(&["/bin/sh", "-c", "printf 12345; exec /bin/sleep 60"], 4);
        assert!(
            matches!(result, Err(CommandError::TooLarge(4))),
            "{result:?}"
        );
        assert_eq!(read(&["/bin/sh", "-c", "printf 1234"], 4).unwrap(), b"1234");
    }
}
