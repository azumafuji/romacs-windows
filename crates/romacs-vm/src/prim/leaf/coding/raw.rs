//! Unibyte input for raw-text and no-conversion.
use super::{CHUNK, CodingToken, Pass, coding_eol};
#[cfg(test)]
use super::{coding_decode_eol, coding_decoded_bytes, coding_source_tokens};

pub(super) fn coding_eol_bytes(bytes: &[u8], pass: &mut Pass) -> Option<usize> {
    coding_eol(bytes.iter().copied().map(CodingToken::Byte), pass)
}

/// Decode raw text directly into internal bytes, without a token per byte.
pub(super) fn decode_raw_bytes(bytes: &[u8], mode: usize, for_unibyte: bool, pass: &mut Pass) -> Vec<u8> {
    let mut extra = 0;
    if !for_unibyte {
        for chunk in bytes.chunks(CHUNK) {
            extra += chunk.iter().filter(|&&b| b >= 0x80).count();
            if !pass.check() {
                return Vec::new();
            }
        }
    }
    let mut out = Vec::with_capacity(bytes.len() + extra);
    if mode == 0 {
        for chunk in bytes.chunks(CHUNK) {
            if for_unibyte {
                out.extend_from_slice(chunk);
            } else {
                for &b in chunk {
                    push_raw(&mut out, b);
                }
            }
            if !pass.check() {
                break;
            }
        }
    } else if for_unibyte {
        decode_lines(bytes, mode, &mut out, pass, Vec::push);
    } else {
        decode_lines(bytes, mode, &mut out, pass, push_raw);
    }
    out
}

fn push_raw(out: &mut Vec<u8>, b: u8) {
    if b < 0x80 {
        out.push(b);
    } else {
        out.push(0xC0 | ((b >> 6) & 1));
        out.push(0x80 | (b & 0x3F));
    }
}

fn decode_lines(bytes: &[u8], mode: usize, out: &mut Vec<u8>, pass: &mut Pass, push: impl Fn(&mut Vec<u8>, u8)) {
    let (mut at, mut next) = (0, CHUNK);
    while at < bytes.len() {
        if at >= next {
            next = at + CHUNK;
            if !pass.check() {
                break;
            }
        }
        let b = bytes[at];
        if b == b'\r' {
            if mode == 2 {
                out.push(b'\n');
                at += 1;
                continue;
            }
            if mode == 1 && bytes.get(at + 1) == Some(&b'\n') {
                out.push(b'\n');
                at += 2;
                continue;
            }
        }
        push(out, b);
        at += 1;
    }
}

#[cfg(test)]
#[test]
fn coding_eol_bytes_matches_coding_eol() {
    let cases: &[(&[u8], Option<usize>)] = &[
        (b"", None),
        (b"plain ascii", None),
        (b"\n", Some(0)),
        (b"a\nb\n", Some(0)),
        (b"a\r\nb\r\n", Some(1)),
        (b"a\rb\r", Some(2)),
        (b"a\r\nb\n", Some(0)),
        (b"a\rb\r\n", Some(1)),
        (b"\r", Some(2)),
        (b"\x80\xff\r\n\x00", Some(1)),
    ];
    for &(bytes, expected) in cases {
        let tokens: Vec<_> = bytes.iter().copied().map(CodingToken::Byte).collect();
        let mut pass = Pass::new(crate::quit::NativeStop::never());
        assert_eq!(coding_eol_bytes(bytes, &mut pass), expected, "{bytes:?}");
        assert_eq!(coding_eol(tokens.into_iter(), &mut pass), expected, "{bytes:?}");
    }
}

#[cfg(test)]
#[test]
fn decode_raw_bytes_matches_token_pipeline() {
    let mut sample: Vec<u8> = (0u8..=255).collect();
    sample.extend_from_slice(b"\r\n\r\r\n\n\x80\r\n\xff\r");
    // Place a CRLF split right across a CHUNK boundary.
    let mut long = vec![b'a'; CHUNK - 1];
    long.extend_from_slice(b"\r\n\x80\xff\r\n");
    for input in [&sample[..], &long[..]] {
        let src = crate::lstring::StrView { bytes: input, chars: input.len(), multibyte: false };
        for mode in [0usize, 1, 2] {
            for for_unibyte in [false, true] {
                let mut p_fast = Pass::new(crate::quit::NativeStop::never());
                let fast = decode_raw_bytes(input, mode, for_unibyte, &mut p_fast);
                let mut p_tok = Pass::new(crate::quit::NativeStop::never());
                let tokens = coding_source_tokens(src, &mut p_tok);
                let tokens = coding_decode_eol(tokens, mode, &mut p_tok);
                let expected = coding_decoded_bytes(&tokens, for_unibyte, &mut p_tok);
                assert_eq!(fast, expected, "mode={mode} for_unibyte={for_unibyte} len={}", input.len());
            }
        }
    }
}

#[cfg(test)]
#[test]
fn decode_coding_string_unibyte_raw_and_undecided() {
    let mut vm = crate::Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source_raw(
        "(progn
           (define-coding-system-internal 'raw-text ?t 'raw-text nil t nil nil nil nil 0 nil nil nil)
           (define-coding-system-internal 'no-conversion ?= 'raw-text nil t nil nil nil nil 0 t nil 'unix))",
    )
    .unwrap();
    let sample = b"%PDF-1.5\n\x00\x80\xfe\xff\r\n";
    let unibyte =
        vm.allocate_object(crate::data::string_object(crate::data::LispString::from_bytes(sample.to_vec(), false)));
    let slot = vm.slot("sample-bytes");
    vm.set_var(slot, unibyte);
    let check = "(list
      (let ((s (decode-coding-string sample-bytes 'no-conversion)))
        (list (multibyte-string-p s) (length s) (aref s 10) (aref s 12) last-coding-system-used))
      (let ((s (decode-coding-string sample-bytes 'raw-text)))
        (list (multibyte-string-p s) (length s) (aref s 10) (aref s 12) last-coding-system-used))
      (let ((s (decode-coding-string sample-bytes 'raw-text-dos)))
        (list (multibyte-string-p s) (length s) (aref s 10) (aref s 12) last-coding-system-used))
      (let ((s (decode-coding-string sample-bytes 'undecided)))
        (list (multibyte-string-p s) (length s) (aref s 10) (aref s 12) last-coding-system-used)))";
    let out = vm.eval_source_raw(check).unwrap();
    assert_eq!(
        vm.display(out).unwrap(),
        "((nil 15 128 255 no-conversion) (t 15 4194176 4194303 raw-text-unix) (t 14 4194176 4194303 raw-text-dos) (nil 15 128 255 no-conversion))"
    );
}
