//! The escapes of strings a scanner has accepted.

use crate::scanner::{Cursor, Error, Surrogates};

const DECODE_POLL_BYTES: usize = 16 * 1024;

/// Outcome of [`decode_string_until`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeStop {
    Ok,
    Stopped,
}

/// Append to OUTPUT the decoded bytes of INSIDE, what stands between the
/// quotes of a string or key accepted by `Scanner::new`. A string whose
/// flags say it holds no escape is its own decoding and needs no call.
///
/// Only escapes are read: every other byte is copied as it is, so the
/// result is UTF-8 because the scanner checked INSIDE, and decoding such
/// a string cannot fail.
///
/// # Errors
/// An invalid escape or lone surrogate leaves OUTPUT unchanged. The error
/// position counts from INSIDE's first byte.
pub fn decode_string(inside: &[u8], output: &mut Vec<u8>) -> Result<(), Error> {
    let len = output.len();
    let result = rewrite(inside, output, Surrogates::Strict, Rewrite::All);
    if result.is_err() {
        output.truncate(len);
    }
    result
}

/// Like [`decode_string`], polling `stop` every 16 KiB so huge escaped strings
/// remain interruptible. Leaves `output` truncated to its entry length on stop
/// or error.
///
/// # Errors
///
/// Returns [`Error`] on invalid JSON escape sequences or lone surrogates.
pub fn decode_string_until(
    inside: &[u8],
    output: &mut Vec<u8>,
    stop: &mut impl FnMut() -> bool,
) -> Result<DecodeStop, Error> {
    let len = output.len();
    let result = rewrite_until(inside, output, Surrogates::Strict, Rewrite::All, stop);
    if !matches!(result, Ok(DecodeStop::Ok)) {
        output.truncate(len);
    }
    result
}

/// Which escapes give way to their character.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rewrite {
    All,
    Repaired,
}

/// Copy stretches between escapes at once.
pub(crate) fn rewrite(
    input: &[u8],
    output: &mut Vec<u8>,
    policy: Surrogates,
    which: Rewrite,
) -> Result<(), Error> {
    let _ = rewrite_until(input, output, policy, which, &mut || false)?;
    Ok(())
}

fn rewrite_until(
    input: &[u8],
    output: &mut Vec<u8>,
    policy: Surrogates,
    which: Rewrite,
    stop: &mut impl FnMut() -> bool,
) -> Result<DecodeStop, Error> {
    let mut cursor = Cursor { input, at: 0 };
    let mut from = 0;
    let mut chunk_budget = DECODE_POLL_BYTES;
    while cursor.at < input.len() {
        let limit = input.len().min(cursor.at.saturating_add(chunk_budget));
        let window = &input[cursor.at..limit];
        if let Some(plain) = window.iter().position(|&byte| byte == b'\\') {
            let prev_at = cursor.at;
            let slash = cursor.at + plain;
            cursor.at = slash + 1;
            let (scalar, repaired) = match cursor.escape(policy) {
                Ok(escape) => escape,
                Err(kind) => {
                    return Err(Error {
                        kind,
                        position: cursor.at,
                    });
                }
            };
            if which == Rewrite::All || repaired {
                output.extend_from_slice(&input[from..slash]);
                output.extend_from_slice(scalar.encode_utf8(&mut [0; 4]).as_bytes());
                from = cursor.at;
            }
            chunk_budget = chunk_budget.saturating_sub(cursor.at - prev_at);
            if chunk_budget == 0 {
                if stop() {
                    return Ok(DecodeStop::Stopped);
                }
                chunk_budget = DECODE_POLL_BYTES;
            }
        } else {
            cursor.at = limit;
            if limit < input.len() {
                if which == Rewrite::All {
                    output.extend_from_slice(&input[from..limit]);
                    from = limit;
                }
                if stop() {
                    return Ok(DecodeStop::Stopped);
                }
                chunk_budget = DECODE_POLL_BYTES;
            }
        }
    }
    output.extend_from_slice(&input[from..]);
    Ok(DecodeStop::Ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_string_until_polls_on_16kib_plain_chunks_before_escape() {
        let mut inside = vec![b'a'; 65_536];
        inside.extend_from_slice(b"\\n");
        let mut out = b"keep:".to_vec();
        let mut polls = 0usize;
        let step = decode_string_until(&inside, &mut out, &mut || {
            polls += 1;
            polls >= 2
        })
        .unwrap();
        assert_eq!(step, DecodeStop::Stopped);
        assert_eq!(polls, 2);
        assert_eq!(out, b"keep:");
    }
}
