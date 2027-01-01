//! Makes sure that the app runs only once where the desktop can't see to it: a snap may not claim a
//! name on the session bus. The first one to start listens on a socket, which the others use to ask
//! for its window.

use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

/// How long the first one may take from getting the lock to listening.
const PATIENCE: Duration = Duration::from_secs(2);
const STEP: Duration = Duration::from_millis(50);
/// Plenty for what the desktop hands out.
const LONGEST_TOKEN: u64 = 4096;

pub enum Start {
    First(First),
    /// Another one is running, and was asked to show its window.
    Running,
}

pub struct First {
    listener: UnixListener,
    /// Held for as long as the app runs. The system lets go of it even after a crash.
    lock: File,
}

/// `folder` has to be private to the user. `token` is what the desktop passed to this process as
/// proof that the user asked for a window.
pub fn start(folder: &Path, token: &str) -> io::Result<Start> {
    let socket = folder.join("texdesk.socket");
    let lock = File::create(folder.join("texdesk.lock"))?;
    match lock.try_lock() {
        Ok(()) => {
            // Left by one that is gone.
            match fs::remove_file(&socket) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let listener = UnixListener::bind(&socket)?;
            Ok(Start::First(First { listener, lock }))
        }
        Err(TryLockError::WouldBlock) => {
            ask(&socket, token)?;
            Ok(Start::Running)
        }
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn ask(socket: &Path, token: &str) -> io::Result<()> {
    let mut waited = Duration::ZERO;
    let mut stream = loop {
        match UnixStream::connect(socket) {
            Ok(stream) => break stream,
            Err(error) if waited >= PATIENCE => return Err(error),
            Err(_) => {
                std::thread::sleep(STEP);
                waited += STEP;
            }
        }
    };
    stream.write_all(token.as_bytes())?;
    stream.shutdown(Shutdown::Write)
}

impl First {
    /// Calls `show` on another thread, with the token, each time the app is started again.
    pub fn listen(self, show: impl Fn(String) + Send + 'static) {
        std::thread::spawn(move || {
            // Takes the lock along, which would end with this function otherwise.
            let Self {
                listener,
                lock: _lock,
            } = self;
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    std::thread::sleep(STEP);
                    continue;
                };
                let mut token = String::new();
                // Without a token the window can still be shown, if less reliably.
                let read = stream
                    .set_read_timeout(Some(PATIENCE))
                    .and_then(|()| stream.take(LONGEST_TOKEN).read_to_string(&mut token));
                if read.is_err() {
                    token.clear();
                }
                show(token);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn the_second_one_reaches_the_first() {
        let folder = tempfile::tempdir().unwrap();
        // What a crash leaves behind is no obstacle.
        drop(UnixListener::bind(folder.path().join("texdesk.socket")).unwrap());

        let Start::First(first) = start(folder.path(), "").unwrap() else {
            panic!("nothing else is running");
        };
        let (sender, receiver) = mpsc::channel();
        first.listen(move |token| sender.send(token).unwrap());
        for token in ["from the menu", ""] {
            assert!(matches!(
                start(folder.path(), token).unwrap(),
                Start::Running
            ));
            let asked = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(asked, token);
        }
    }

    #[test]
    fn the_next_one_is_first_again() {
        let folder = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            assert!(matches!(start(folder.path(), "").unwrap(), Start::First(_)));
        }
    }
}
