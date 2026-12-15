use crate::engine::compile::regex_compile;
use crate::engine::compile::seal::validate_sealed_buffer;
use crate::engine::matcher::re_match;
use crate::engine::opcode::{RegexOp, jump_offset, jump_target, opcode_len, store_number};
use crate::engine::pattern::CompiledPattern;
use crate::engine::syntax::DefaultSyntaxLookup;
use strum::VariantArray;

#[test]
fn opcode_35_is_rejected_by_derived_decoder() {
    assert_eq!(RegexOp::from_repr(35), None);
    assert_eq!(RegexOp::from_byte(35), None);
}

#[test]
fn every_opcode_byte_matches_the_declared_variants() {
    for byte in u8::MIN..=u8::MAX {
        let declared = RegexOp::VARIANTS
            .iter()
            .copied()
            .find(|op| *op as u8 == byte);
        assert_eq!(RegexOp::from_repr(byte), declared, "opcode byte {byte}");
        assert_eq!(RegexOp::from_byte(byte), declared, "opcode byte {byte}");
    }
}

#[test]
fn invalid_opcode_cannot_be_sealed_and_fails_checked_matching() {
    let mut pattern = CompiledPattern::new();
    pattern.buffer = vec![35, RegexOp::Succeed as u8];
    assert!(!validate_sealed_buffer(&pattern));
    assert_eq!(opcode_len(&pattern.buffer, 0), None);
    assert!(re_match(&pattern, b"", 0, 0, &DefaultSyntaxLookup, 0).is_none());
}

#[test]
fn every_declared_opcode_is_accepted_at_a_validated_boundary() {
    for &op in RegexOp::VARIANTS {
        let mut pattern = CompiledPattern::new();
        // Zero operands give minimal literals/charsets and in-bounds
        // register, syntax and counter fields. No execution is requested.
        // Nastyloop requires a preceding NoOp, as GNU's compiler emits.
        pattern.buffer = vec![RegexOp::NoOp as u8, op as u8, 0, 0, 0, 0];
        let len = opcode_len(&pattern.buffer, 1).expect("declared opcode");
        pattern.buffer.truncate(len + 1);
        if matches!(
            op,
            RegexOp::Jump
                | RegexOp::OnFailureJump
                | RegexOp::OnFailureKeepStringJump
                | RegexOp::OnFailureJumpLoop
                | RegexOp::OnFailureJumpNastyloop
                | RegexOp::OnFailureJumpSmart
                | RegexOp::SucceedN
                | RegexOp::JumpN
        ) {
            store_number(
                &mut pattern.buffer,
                2,
                i16::try_from(len - 3).expect("short operand span"),
            );
        }
        pattern.buffer.push(RegexOp::Succeed as u8);
        assert!(validate_sealed_buffer(&pattern), "opcode {op:?}");
    }
}

#[test]
fn an_invalid_opcode_byte_in_a_literal_operand_remains_valid_data() {
    let mut pattern = CompiledPattern::new();
    pattern.buffer = vec![RegexOp::Exactn as u8, 1, 35, RegexOp::Succeed as u8];
    pattern.buffer_sealed = validate_sealed_buffer(&pattern);
    assert!(pattern.buffer_sealed);
    let (end, _) = re_match(&pattern, b"#", 0, 1, &DefaultSyntaxLookup, 0)
        .expect("literal byte 35 is data, not an opcode");
    assert_eq!(end, 1);
}

#[test]
fn short_jumps_use_the_end_of_the_offset_as_their_origin() {
    // Both endpoints can already exceed i16::MAX.
    let pc = 70_000;
    let origin = pc + 3;
    let mut code = vec![0; pc + 3];
    for (delta, target) in [(i16::MIN, origin - 32_768), (i16::MAX, origin + 32_767)] {
        assert_eq!(jump_offset(pc, target), Some(delta));
        store_number(&mut code, pc + 1, delta);
        assert_eq!(jump_target(&code, pc), target);
    }
    assert_eq!(jump_offset(pc, origin - 32_769), None);
    assert_eq!(jump_offset(pc, origin + 32_768), None);
}

#[test]
fn sealing_checks_both_bytes_of_the_counter_at_the_execution_address() {
    let mut pattern = CompiledPattern::new();
    pattern.buffer = vec![
        RegexOp::SetNumberAt as u8,
        0,
        0,
        0,
        0,
        RegexOp::Succeed as u8,
    ];
    // Each two-byte counter must be readable from pc + 3 + delta.
    for (delta, valid) in [(-4, false), (-3, true), (0, true), (1, true), (2, false)] {
        store_number(&mut pattern.buffer, 1, delta);
        assert_eq!(validate_sealed_buffer(&pattern), valid, "offset {delta}");
    }
}

#[test]
fn compiler_rejects_unrepresentable_branches_and_group_numbers() {
    let long = "x".repeat(32_768);
    for source in [
        format!(r"\(?:{long}\)*"),
        format!(r"{long}\|y"),
        r"\(?2147483648:x\)".to_owned(),
    ] {
        let Err(error) = regex_compile(&source, false, false) else {
            panic!("accepted an unrepresentable operand");
        };
        assert_eq!(error.message, "Regular expression too big");
    }
}

#[test]
fn group_numbers_above_gnus_max_regnum_never_alias_lower_slots() {
    for source in [
        r"\(a\)\(?255:b\)\(c\)\(d\)",
        r"\(a\)\(?255:b\)\(?256:c\)\(?257:d\)",
    ] {
        let pattern = regex_compile(source, false, false).expect("high group numbers are legal");
        assert_eq!(pattern.re_nsub, 257);
        let (end, regs) =
            re_match(&pattern, b"abcd", 0, 4, &DefaultSyntaxLookup, 0).expect("match");
        assert_eq!(end, 4);
        assert_eq!((regs.start[0], regs.end[0]), (0, 4));
        assert_eq!((regs.start[1], regs.end[1]), (0, 1));
        assert_eq!((regs.start[255], regs.end[255]), (1, 2));
        assert_eq!(&regs.start[256..], &[-1, -1]);
        assert_eq!(&regs.end[256..], &[-1, -1]);
    }
}

#[test]
fn backward_search_accepts_the_full_signed_range() {
    use crate::engine::search::re_search;
    let pattern = regex_compile("a", false, false).expect("literal");
    let found = re_search(&pattern, b"abc", 3, isize::MIN, &DefaultSyntaxLookup, 0);
    assert_eq!(found.map(|(at, _)| at), Some(0));
}

#[test]
fn out_of_bounds_starts_cannot_become_match_registers() {
    use crate::engine::search::re_search;

    let pattern = regex_compile("", false, false).expect("empty");
    for start in [4, usize::MAX] {
        assert!(re_match(&pattern, b"abc", start, start, &DefaultSyntaxLookup, 0).is_none());
        assert!(re_search(&pattern, b"abc", start, -1, &DefaultSyntaxLookup, 0).is_none());
    }
}

#[test]
fn backreference_cannot_read_beyond_the_physical_input() {
    let pattern = regex_compile(r"\(a\)\1", false, false).expect("backreference");
    assert!(re_match(&pattern, b"a", 0, usize::MAX, &DefaultSyntaxLookup, 0).is_none());
}

#[test]
fn lazy_retry_marker_requires_a_preceding_no_op_boundary() {
    let mut pattern = CompiledPattern::new();
    for (prefix, valid) in [
        (vec![], false),
        (vec![RegexOp::NoOp as u8], true),
        (vec![RegexOp::Exactn as u8, 1, RegexOp::NoOp as u8], false),
    ] {
        pattern.buffer = prefix;
        pattern.buffer.extend_from_slice(&[
            RegexOp::OnFailureJumpNastyloop as u8,
            0,
            0,
            RegexOp::Succeed as u8,
        ]);
        assert_eq!(validate_sealed_buffer(&pattern), valid);
    }
}
