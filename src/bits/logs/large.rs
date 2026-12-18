use crate::ByteCounts;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, Write},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const CHUNK: usize = 64 * 1024;
// Includes the line ending. Longer lines stream unchanged, then runs resume.
const MAX_LINE: usize = CHUNK;

struct Spool {
    file: File,
    path: Option<PathBuf>,
    len: u64,
}

impl Spool {
    fn create() -> io::Result<Self> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let path = std::env::temp_dir().join(format!(
                "tessbit-logs-{}-{}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            let mut options = OpenOptions::new();
            options.read(true).write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.custom_flags(0x04000100); // DELETE_ON_CLOSE | TEMPORARY
            }
            match options.open(&path) {
                Ok(file) => {
                    let mut spool = Self {
                        file,
                        path: Some(path),
                        len: 0,
                    };
                    #[cfg(unix)]
                    {
                        fs::remove_file(spool.path.as_ref().unwrap())?;
                        spool.path = None;
                    }
                    return Ok(spool);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }
}

impl Read for Spool {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}
impl Seek for Spool {
    fn seek(&mut self, position: io::SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}
impl Write for Spool {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        #[cfg(unix)]
        {
            let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
            // No signal state changes: do not append unless the current file limit permits it.
            if unsafe { libc::getrlimit(libc::RLIMIT_FSIZE, limit.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let limit = unsafe { limit.assume_init() }.rlim_cur;
            let end = self
                .len
                .checked_add(buf.len() as u64)
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EFBIG))?;
            if limit != libc::RLIM_INFINITY {
                // rlim_t is signed on FreeBSD; widen losslessly before checked normalization.
                let limit = u64::try_from(i128::from(limit))
                    .map_err(|_| io::Error::from_raw_os_error(libc::EFBIG))?;
                if end > limit {
                    return Err(io::Error::from_raw_os_error(libc::EFBIG));
                }
            }
        }
        let n = self.file.write(buf)?;
        self.len += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

pub(in crate::bits) fn filter(input: impl Read, output: &mut impl Write) -> io::Result<ByteCounts> {
    with_spool(input, output, Spool::create)
}

fn with_spool<S: Read + Write + Seek>(
    mut input: impl Read,
    output: &mut impl Write,
    create: impl FnOnce() -> io::Result<S>,
) -> io::Result<ByteCounts> {
    let Ok(mut spool) = create() else {
        let n = io::copy(&mut input, output)?;
        return Ok(ByteCounts {
            input_bytes: n,
            output_bytes: n,
        });
    };
    let mut chunk = [0; CHUNK];
    let mut size = 0;
    loop {
        let n = match input.read(&mut chunk) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 {
            break;
        }
        if spool.write_all(&chunk[..n]).is_err() {
            spool.rewind()?;
            // Ignore any partial append: the complete current chunk is still in memory.
            let replayed = io::copy(&mut spool.take(size), output)?;
            if replayed != size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            output.write_all(&chunk[..n])?;
            let total = size + n as u64 + io::copy(&mut input, output)?;
            return Ok(ByteCounts {
                input_bytes: total,
                output_bytes: total,
            });
        }
        size += n as u64;
    }
    spool.rewind()?;
    let valid = valid_utf8(&mut spool)?;
    spool.rewind()?;
    let written = if valid {
        write_runs(BufReader::with_capacity(CHUNK, spool), output)?
    } else {
        io::copy(&mut spool, output)?
    };
    Ok(ByteCounts {
        input_bytes: size,
        output_bytes: written,
    })
}

fn valid_utf8(input: &mut impl Read) -> io::Result<bool> {
    let mut bytes = [0; CHUNK + 3];
    let mut carry = 0;
    loop {
        let n = input.read(&mut bytes[carry..CHUNK + carry])?;
        if n == 0 {
            return Ok(carry == 0);
        }
        let len = carry + n;
        match std::str::from_utf8(&bytes[..len]) {
            Ok(_) => carry = 0,
            Err(error) if error.error_len().is_some() => return Ok(false),
            Err(error) => {
                carry = len - error.valid_up_to();
                bytes.copy_within(error.valid_up_to()..len, 0);
            }
        }
    }
}

#[derive(Default)]
struct Run {
    first: Vec<u8>,
    count: u64,
    original: u64,
    last_ending: usize,
}

fn split(line: &[u8]) -> (&[u8], &[u8]) {
    let ending = if line.ends_with(b"\r\n") {
        2
    } else {
        usize::from(line.ends_with(b"\n"))
    };
    line.split_at(line.len() - ending)
}

impl Run {
    fn push(&mut self, line: &mut Vec<u8>, output: &mut impl Write) -> io::Result<u64> {
        let (body, ending) = split(line);
        let (first_body, first_ending) = split(&self.first);
        let written = if self.count > 0
            && (body != first_body || (!ending.is_empty() && ending != first_ending))
        {
            self.flush(output)?
        } else {
            0
        };
        self.last_ending = ending.len();
        self.original += line.len() as u64;
        if self.count == 0 {
            std::mem::swap(&mut self.first, line);
        }
        self.count += 1;
        line.clear();
        Ok(written)
    }

    fn flush(&mut self, output: &mut impl Write) -> io::Result<u64> {
        if self.count == 0 {
            return Ok(0);
        }
        let (body, ending) = split(&self.first);
        let last = &ending[..self.last_ending];
        let suffix = format!(" ×{}", self.count);
        let compact_len = (body.len() + suffix.len() + last.len()) as u64;
        let written = if self.count > 1 && compact_len < self.original {
            output.write_all(body)?;
            output.write_all(suffix.as_bytes())?;
            output.write_all(last)?;
            compact_len
        } else {
            for _ in 1..self.count {
                output.write_all(&self.first)?;
            }
            output.write_all(body)?;
            output.write_all(last)?;
            self.original
        };
        self.first.clear();
        self.count = 0;
        self.original = 0;
        Ok(written)
    }
}

fn write_runs(mut input: impl BufRead, output: &mut impl Write) -> io::Result<u64> {
    let mut line = Vec::with_capacity(MAX_LINE);
    let mut run = Run::default();
    let mut oversized = false;
    let mut written = 0;
    loop {
        let bytes = input.fill_buf()?;
        if bytes.is_empty() {
            break;
        }
        let n = bytes
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |n| n + 1);
        let fragment = &bytes[..n];
        let ended = fragment.ends_with(b"\n");
        if oversized || n > MAX_LINE - line.len() {
            written += run.flush(output)?;
            output.write_all(&line)?;
            output.write_all(fragment)?;
            written += (line.len() + n) as u64;
            line.clear();
            oversized = !ended;
        } else {
            line.extend_from_slice(fragment);
            if ended {
                written += run.push(&mut line, output)?;
            }
        }
        input.consume(n);
    }
    if !line.is_empty() {
        written += run.push(&mut line, output)?;
    }
    written += run.flush(output)?;
    Ok(written)
}

#[cfg(test)]
mod tests;
