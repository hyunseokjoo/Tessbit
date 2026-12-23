use std::io::{self, Read};

const EXIT: &[u8] = b"\n\x1etessbit-exit:";

pub const STDERR: &[u8] = b"\x1etessbit-stderr\n";

const MAX_TRAILER: usize = STDERR.len() + EXIT.len() + 4;

#[derive(Debug, Default, PartialEq)]
pub struct Ending {
    pub status: u8,
    pub clean: bool,
}

pub fn strip(bytes: &mut Vec<u8>) -> Ending {
    let Some((status, marked)) = exit_status(bytes) else {
        return Ending::default();
    };
    Ending {
        status,
        clean: status == 0 && !marked && !bytes.windows(STDERR.len()).any(|w| w == STDERR),
    }
}

fn exit_status(bytes: &mut Vec<u8>) -> Option<(u8, bool)> {
    let at = bytes.windows(EXIT.len()).rposition(|w| w == EXIT)?;
    let rest = &bytes[at + EXIT.len()..];
    let end = rest.iter().position(|&b| b == b'\n')?;
    let digits = &rest[..end];
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let code = std::str::from_utf8(digits).ok()?.parse().ok()?;
    bytes.drain(at..at + EXIT.len() + end + 1);
    let marked = bytes[..at].ends_with(STDERR);
    if marked {
        bytes.drain(at - STDERR.len()..at);
    }
    Some((code, marked))
}

pub struct Trailed<R> {
    inner: R,
    held: Vec<u8>,
    ended: bool,
    status: u8,
}

impl<R> Trailed<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            held: Vec::new(),
            ended: false,
            status: 0,
        }
    }

    pub fn status(&self) -> u8 {
        self.status
    }
}

impl<R: Read> Read for Trailed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let keep = if self.ended { 0 } else { MAX_TRAILER };
            if self.held.len() > keep {
                let n = (self.held.len() - keep).min(buf.len());
                buf[..n].copy_from_slice(&self.held[..n]);
                self.held.drain(..n);
                return Ok(n);
            }
            if self.ended {
                return Ok(0);
            }
            let mut chunk = [0; 64 * 1024];
            match self.inner.read(&mut chunk) {
                Ok(0) => {
                    self.status = strip(&mut self.held).status;
                    self.ended = true;
                }
                Ok(n) => self.held.extend_from_slice(&chunk[..n]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    const STATUS: &str = r"; printf '\n\036tessbit-exit:%d\n' $?; }";
    const RELAY: &str =
        r"filter --stderr --pipeline || { cat; printf '\036tessbit-stderr\n'; } ); } 3>&1";

    #[test]
    fn what_the_shell_snippets_write_is_what_the_reader_strips() {
        let failing_relay = format!("1>&3 3>&-; }} | ( false {RELAY}");
        for (script, shown, status, clean) in [
            (format!("{{ echo out{STATUS}"), "out\n", 0, true),
            (
                format!("{{ (echo out; exit 137){STATUS}"),
                "out\n",
                137,
                false,
            ),
            (
                format!("{{ {{ {{ echo out {failing_relay}{STATUS}"),
                "out\n",
                0,
                false,
            ),
            (
                format!("{{ {{ {{ (echo err >&2) 2>&1 {failing_relay}{STATUS}"),
                "err\n",
                0,
                false,
            ),
        ] {
            let output = Command::new("sh").args(["-c", &script]).output().unwrap();
            let mut bytes = output.stdout.clone();
            assert_eq!(strip(&mut bytes), Ending { status, clean }, "{script}");
            assert_eq!(String::from_utf8(bytes).unwrap(), shown, "{script}");
            let mut streamed = Trailed::new(&output.stdout[..]);
            let mut text = String::new();
            streamed.read_to_string(&mut text).unwrap();
            assert_eq!((text.as_str(), streamed.status()), (shown, status));
        }
    }
}
