use super::*;
use std::io::Cursor;

#[cfg(unix)]
#[test]
fn overflowing_append_falls_back_without_writing_the_spool() {
    let mut spool = Spool::create().unwrap();
    spool.len = u64::MAX;
    assert_eq!(
        spool.write(b"x").unwrap_err().raw_os_error(),
        Some(libc::EFBIG)
    );
    assert_eq!(spool.file.metadata().unwrap().len(), 0);
    let input = b"ERROR timeout\nERROR timeout\n";
    let mut output = Vec::new();
    let counts = with_spool(&input[..], &mut output, || Ok(spool)).unwrap();
    assert_eq!(output, input);
    assert_eq!(counts.input_bytes, input.len() as u64);
    assert_eq!(counts.output_bytes, input.len() as u64);
}

#[test]
fn creation_and_partial_append_failures_replay_without_gaps_or_duplicates() {
    struct Partial {
        bytes: Cursor<Vec<u8>>,
        remaining: usize,
    }
    impl Read for Partial {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.bytes.read(b)
        }
    }
    impl Seek for Partial {
        fn seek(&mut self, p: io::SeekFrom) -> io::Result<u64> {
            self.bytes.seek(p)
        }
    }
    impl Write for Partial {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.remaining == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            let n = b.len().min(self.remaining);
            self.remaining -= n;
            self.bytes.write(&b[..n])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let input = b"ERROR timeout\n".repeat(20_000);
    for fail_after in [0, 1, CHUNK - 1, CHUNK, CHUNK + 13, 3 * CHUNK + 3] {
        let mut output = Vec::new();
        let counts = with_spool(&input[..], &mut output, || {
            Ok(Partial {
                bytes: Cursor::new(Vec::new()),
                remaining: fail_after,
            })
        })
        .unwrap();
        assert_eq!(output, input, "partial append after {fail_after}");
        assert_eq!(
            counts,
            ByteCounts {
                input_bytes: input.len() as u64,
                output_bytes: input.len() as u64
            }
        );
    }
    let mut output = Vec::new();
    let counts = with_spool::<Cursor<Vec<u8>>>(&input[..], &mut output, || {
        Err(io::ErrorKind::PermissionDenied.into())
    })
    .unwrap();
    assert_eq!(output, input);
    assert_eq!(counts.input_bytes, counts.output_bytes);
}

#[test]
fn bounded_lines_match_original_run_rules_including_mixed_endings() {
    for a in ["", "x", "long message", "한글"] {
        for first in ["\n", "\r\n"] {
            for second in ["\n", "\r\n", ""] {
                for count in [1, 2, 3, 10] {
                    let input = format!("{}{a}{second}", format!("{a}{first}").repeat(count));
                    let mut expected = Vec::new();
                    super::super::write_runs(&input, &mut expected).unwrap();
                    for capacity in [1, 2, 7, CHUNK] {
                        let mut output = Vec::new();
                        let n = write_runs(
                            BufReader::with_capacity(capacity, input.as_bytes()),
                            &mut output,
                        )
                        .unwrap();
                        assert_eq!(output, expected, "{input:?} with chunk {capacity}");
                        assert_eq!(n, expected.len() as u64);
                    }
                }
            }
        }
    }
}

#[test]
fn line_cap_is_inclusive_and_compression_resumes_after_long_lines() {
    for length in [MAX_LINE - 1, MAX_LINE, MAX_LINE + 1, 4 * MAX_LINE] {
        for ending in ["\n", "\r\n"] {
            let line = format!("{}{ending}", "a".repeat(length - ending.len()));
            let input = format!("{line}{line}retry message\nretry message\n");
            let expected = if length <= MAX_LINE {
                format!(
                    "{} ×2{ending}retry message ×2\n",
                    "a".repeat(length - ending.len())
                )
            } else {
                format!("{line}{line}retry message ×2\n")
            };
            let mut output = Vec::new();
            let n =
                write_runs(BufReader::with_capacity(997, input.as_bytes()), &mut output).unwrap();
            assert_eq!(output, expected.as_bytes());
            assert_eq!(n, output.len() as u64);
        }
    }
}

#[test]
fn utf8_validation_handles_every_four_byte_split_and_incomplete_eof() {
    for padding in 0..4 {
        let input = format!("{}🦀", "a".repeat(CHUNK - padding));
        assert!(valid_utf8(&mut input.as_bytes()).unwrap());
        for truncate in 1..4 {
            assert!(!valid_utf8(&mut &input.as_bytes()[..input.len() - truncate]).unwrap());
        }
    }
}

#[test]
fn actual_output_errors_propagate_on_compression_and_fallback() {
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let input = b"repeated message\nrepeated message\n";
    for create in [true, false] {
        let error = with_spool(&input[..], &mut Broken, || {
            if create {
                Ok(Cursor::new(Vec::new()))
            } else {
                Err(io::ErrorKind::PermissionDenied.into())
            }
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }
}
