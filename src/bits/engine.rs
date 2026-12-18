//! Ordered Bit composition with a single final-output decision.
use super::{Bit, ByteCounts, Filtered, MAX_INPUT, OutputGuard, spool::Spool};
use crate::{Optimization, TOKENIZER, TOKENIZER_VERSION, Unmeasured, count_tokens};
use std::io::{self, Read, Seek, Write};

/// Runs the supplied Bits in order. Only the original and final candidate are
/// guarded and measured; intermediate expansions are allowed.
///
/// An empty list streams without buffering or loading the tokenizer. Large
/// inputs use anonymous temporary files and bounded copy buffers; if temporary
/// storage fails, the complete original is emitted instead.
///
/// ```
/// use tessbit::{Bit, FilterEngine, JsonBit, LogBit};
/// let bits: &[&dyn Bit] = &[&LogBit, &JsonBit];
/// let mut output = Vec::new();
/// FilterEngine::new(bits).filter(&b"[ 1, 2 ]"[..], &mut output).unwrap();
/// assert_eq!(output, b"[1,2]");
/// ```
pub struct FilterEngine<'a> {
    bits: &'a [&'a dyn Bit],
    guard: OutputGuard,
}

impl<'a> FilterEngine<'a> {
    pub fn new(bits: &'a [&'a dyn Bit]) -> Self {
        Self {
            bits,
            guard: OutputGuard::default(),
        }
    }

    pub fn with_guard(mut self, guard: OutputGuard) -> Self {
        self.guard = guard;
        self
    }

    /// Returns counts only after all selected bytes and the final flush succeed.
    pub fn filter(&self, input: impl Read, output: impl Write) -> io::Result<Filtered> {
        let mut result = self.filter_with_counter(input, output, count_tokens)?;
        if result.tokens.is_ok() {
            result.tokenizer = Some((TOKENIZER, TOKENIZER_VERSION));
        }
        Ok(result)
    }

    /// Injects an exact whole-text counter without assigning a tokenizer identity.
    /// The token guard counts before selecting output. The diagnostic byte guard
    /// preserves the legacy contract of counting only after successful output.
    pub fn filter_with_counter(
        &self,
        input: impl Read,
        output: impl Write,
        counter: impl FnMut(&str) -> Result<u64, Unmeasured>,
    ) -> io::Result<Filtered> {
        self.filter_with_limit(input, output, MAX_INPUT, counter)
    }

    pub(super) fn filter_with_limit(
        &self,
        mut input: impl Read,
        mut output: impl Write,
        limit: u64,
        mut counter: impl FnMut(&str) -> Result<u64, Unmeasured>,
    ) -> io::Result<Filtered> {
        if self.bits.is_empty() {
            let n = io::copy(&mut input, &mut output)?;
            return finish(output, n, n, Err(Unmeasured::StreamingPass));
        }
        let mut original = Vec::new();
        input.by_ref().take(limit + 1).read_to_end(&mut original)?;
        if original.len() as u64 > limit {
            return self.large(io::Cursor::new(original).chain(input), output);
        }
        if std::str::from_utf8(&original).is_err() {
            output.write_all(&original)?;
            return finish(
                output,
                original.len() as u64,
                original.len() as u64,
                Err(Unmeasured::InvalidUtf8),
            );
        }
        let mut candidate = None;
        for bit in self.bits {
            let mut next = Vec::new();
            bit.filter(candidate.as_deref().unwrap_or(&original), &mut next)?;
            candidate = Some(next);
        }
        let candidate = candidate.unwrap();
        let mut selected = if candidate.len() <= original.len() {
            &candidate
        } else {
            &original
        };
        let mut tokens = None;
        if self.guard == OutputGuard::Tokens {
            let measured = measure(&original, selected, &mut counter);
            if measured
                .as_ref()
                .is_ok_and(|counts| counts.output_tokens > counts.input_tokens)
            {
                selected = &original;
                tokens = Some(measured.map(|counts| Optimization {
                    input_tokens: counts.input_tokens,
                    output_tokens: counts.input_tokens,
                }));
            } else {
                tokens = Some(measured);
            }
        }
        output.write_all(selected)?;
        output.flush()?;
        let tokens = tokens.unwrap_or_else(|| measure(&original, selected, &mut counter));
        Ok(Filtered {
            bytes: ByteCounts {
                input_bytes: original.len() as u64,
                output_bytes: selected.len() as u64,
            },
            tokens,
            tokenizer: None,
        })
    }

    fn large(&self, mut input: impl Read, mut output: impl Write) -> io::Result<Filtered> {
        let Ok(mut original) = Spool::create() else {
            let n = io::copy(&mut input, &mut output)?;
            return finish(output, n, n, Err(Unmeasured::InputTooLarge));
        };
        let mut chunk = [0; 64 * 1024];
        let mut size = 0;
        loop {
            let n = match input.read(&mut chunk) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if n == 0 {
                break;
            }
            if original.write_all(&chunk[..n]).is_err() {
                original.rewind()?;
                // A failed append may have partially written the current chunk.
                copy_exact(&mut original.take(size), &mut output, size)?;
                output.write_all(&chunk[..n])?;
                let n = size + n as u64 + io::copy(&mut input, &mut output)?;
                return finish(output, n, n, Err(Unmeasured::InputTooLarge));
            }
            size += n as u64;
        }
        let mut candidate: Option<Spool> = None;
        for bit in self.bits {
            let Ok(mut next) = Spool::create() else {
                return replay(original, output, size);
            };
            let source = candidate.as_mut().unwrap_or(&mut original);
            source.rewind()?;
            let mut target = StorageWriter {
                spool: &mut next,
                failed: false,
            };
            let result = bit.filter_large(source, &mut target);
            if target.failed {
                return replay(original, output, size);
            }
            result?;
            candidate = Some(next);
        }
        let candidate = candidate.unwrap();
        // Both guards enforce the byte ceiling when exact token counting is
        // unavailable. This also covers a single large custom Bit.
        let selected = if candidate.len <= size {
            candidate
        } else {
            original
        };
        let output_size = selected.len;
        let mut selected = selected;
        selected.rewind()?;
        copy_exact(&mut selected, &mut output, output_size)?;
        finish(output, size, output_size, Err(Unmeasured::InputTooLarge))
    }
}

fn measure(
    original: &[u8],
    candidate: &[u8],
    counter: &mut impl FnMut(&str) -> Result<u64, Unmeasured>,
) -> Result<Optimization, Unmeasured> {
    let input = std::str::from_utf8(original).map_err(|_| Unmeasured::InvalidUtf8)?;
    let output = std::str::from_utf8(candidate).map_err(|_| Unmeasured::InvalidUtf8)?;
    crate::tokens::check_token_spans(input, output)?;
    Ok(Optimization {
        input_tokens: counter(input)?,
        output_tokens: counter(output)?,
    })
}

fn finish(
    mut output: impl Write,
    input_bytes: u64,
    output_bytes: u64,
    tokens: Result<Optimization, Unmeasured>,
) -> io::Result<Filtered> {
    output.flush()?;
    Ok(Filtered {
        bytes: ByteCounts {
            input_bytes,
            output_bytes,
        },
        tokens,
        tokenizer: None,
    })
}

fn copy_exact(input: &mut impl Read, output: &mut impl Write, expected: u64) -> io::Result<()> {
    if io::copy(input, output)? != expected {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

fn replay(mut original: Spool, mut output: impl Write, size: u64) -> io::Result<Filtered> {
    original.rewind()?;
    copy_exact(&mut original, &mut output, size)?;
    finish(output, size, size, Err(Unmeasured::InputTooLarge))
}

/// Distinguishes temporary-storage failures from errors raised by a custom Bit.
struct StorageWriter<'a> {
    spool: &'a mut Spool,
    failed: bool,
}

impl Write for StorageWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let result = self.spool.write(buf);
        self.failed |= result
            .as_ref()
            .is_err_and(|error| error.kind() != io::ErrorKind::Interrupted);
        result
    }
    fn flush(&mut self) -> io::Result<()> {
        let result = self.spool.flush();
        self.failed |= result
            .as_ref()
            .is_err_and(|error| error.kind() != io::ErrorKind::Interrupted);
        result
    }
}
