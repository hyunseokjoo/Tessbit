use serde_json::value::RawValue;
use std::borrow::Cow;
use std::io::{self, Write};

/// JSON whitespace compaction without normalizing literals or object order.
/// Inputs over the engine's processing limit stream unchanged.
#[derive(Debug, Default, Clone, Copy)]
pub struct JsonBit;

impl super::Bit for JsonBit {
    fn filter(&self, input: &[u8], output: &mut dyn Write) -> io::Result<()> {
        match std::str::from_utf8(input) {
            Ok(text) => output.write_all(&compact(text)),
            Err(_) => output.write_all(input),
        }
    }
}

pub(super) fn compact(text: &str) -> Cow<'_, [u8]> {
    // Validate without materializing a map or normalizing numeric literals.
    if serde_json::from_str::<&RawValue>(text).is_err() {
        return Cow::Borrowed(text.as_bytes());
    }
    let mut quoted = false;
    let mut escaped = false;
    let mut result = Vec::with_capacity(text.len());
    for b in text.bytes() {
        if escaped {
            escaped = false;
        } else if quoted && b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            quoted = !quoted;
        } else if !quoted && matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        result.push(b);
    }
    Cow::Owned(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_escapes_and_is_idempotent() {
        let source = r#"[ [ "a \" b", "c\\", 1.20e+02 ] ]"#;
        let expected = r#"[["a \" b","c\\",1.20e+02]]"#;
        assert_eq!(compact(source).as_ref(), expected.as_bytes());
        assert_eq!(compact(expected).as_ref(), expected.as_bytes());
    }

    #[test]
    fn invalid_json_is_unchanged() {
        for input in ["", "[ 2, ", "true false", "{ \"x\": 1, }", "   "] {
            assert_eq!(compact(input).as_ref(), input.as_bytes());
        }
    }
}
