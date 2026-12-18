//! Anonymous, bounded-chunk storage shared by the engine and large log transform.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) struct Spool {
    pub(super) file: File,
    path: Option<PathBuf>,
    pub(super) len: u64,
}

impl Spool {
    pub(super) fn create() -> io::Result<Self> {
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
