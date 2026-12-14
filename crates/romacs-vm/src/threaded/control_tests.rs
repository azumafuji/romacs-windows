use super::*;

#[test]
fn frame_is_40_bytes_without_drop() {
    assert_eq!(std::mem::size_of::<Frame>(), 40);
    assert!(!std::mem::needs_drop::<Frame>());
}

#[test]
fn entry_cache_is_40_bytes_without_drop() {
    assert_eq!(std::mem::size_of::<EntryCache>(), 40);
    assert!(!std::mem::needs_drop::<EntryCache>());
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn hot_handlers_are_fetch_aligned() {
    use audited::*;
    let typed: [Handler; 44] = [
        t_mov, t_mov_wide, t_constant, t_constant_wide, t_unless, t_unless_wide, t_jump, t_map_call, t_map_next,
        t_car, t_cdr, t_add, t_sub, t_mul, t_inc, t_dec, t_less, t_greater, t_less_equal, t_greater_equal,
        t_equal, t_divide, t_null, t_consp, t_eq,
        t_bind_late, t_unbind_late, t_read_late, t_late_forwarded, t_write_late, t_read_cell, t_write_cell,
        t_cell, t_assign_global, t_bind, t_unbind, t_global, t_return, t_call, t_sealed_call, t_cold,
        t_closure, t_direct, t_direct_kernel,
    ];
    for handler in typed {
        assert_eq!((handler as usize) % 64, 0);
    }
}

/// Two instructions to a 64-byte line, none across one: what dispatch
/// reads is the handler and its operands, the rest is `inst::Cold`'s.
#[test]
fn inst_is_32_bytes() {
    assert_eq!(std::mem::size_of::<Inst>(), 32);
    assert_eq!(std::mem::align_of::<Inst>(), 32);
}

/// Rows left to the primitive, on purpose: each does its work in the
/// buffer, in text or by allocating, so a kernel saves little of a call.
/// A new row needs a kernel or a place here.
const GENERIC_BYTE_OPS: &[&str] = &[
    "current-column", "widen", "end-of-line", "forward-line", "set-buffer",
    "forward-word", "char-syntax", "nreverse", "skip-chars-forward", "skip-chars-backward", "set",
    "fset", "substring", "move-marker", "set-marker", "upcase",
    "downcase", "string=", "string<", "string-equal", "string-lessp", "elt", "rplaca", "rplacd",
    "buffer-substring", "delete-region", "narrow-to-region", "concat", "indent-to-column",
    "indent-to", "cdr-safe", "not",
];

#[test]
fn every_sealed_row_has_a_kernel_or_is_named_generic() {
    for (name, min, max) in crate::sealed::rows() {
        if GENERIC_BYTE_OPS.contains(&name) {
            continue;
        }
        let covered = (min..=max.min(3)).any(|argc| {
            code::kernel(crate::sealed::target(name, argc).expect("a row's own count"), argc).is_some()
        });
        assert!(covered, "{name} has no kernel and is not named generic");
    }
}

#[test]
fn inline_side_table_tracks_release_and_compaction() {
    let vm = Vm::new();
    let mut program = Program::default();
    let entry = EntryCache {
        world_version: 1,
        target: Value::UNBOUND,
        simple_arity: 0,
        cached: EntryTarget::None,
    };
    let mut instructions = Vec::new();
    for site in 0..3 {
        let mut inst = lower(&vm, Op::Return(0));
        inst.site = site;
        instructions.push(inst);
        program.entries.push(entry);
        program.inline_bodies.push(Some(InlineBody {
            primitive: None,
            left: InlineOperand::Immediate(Imm::literal(Value::integer(10 + site as i64).unwrap()).unwrap()),
            right: InlineOperand::Immediate(Imm::NIL),
        }));
    }
    program.code.push(Code::for_test(instructions[..2].to_vec()));
    program.code.push(Code::for_test(instructions[2..].to_vec()));
    program.retire_code(&[false, true]);
    assert!(program.inline_bodies[..2].iter().all(Option::is_none));
    assert_eq!(program.free_entries, [0, 1]);
    assert_eq!(program.entries.len(), 3, "retiring keeps the sites where they are");
    assert_eq!(program.code[1][0].site, 2);
    program.close_sites();
    assert_eq!(program.entries.len(), 1);
    assert_eq!(program.inline_bodies.len(), 1);
    assert_eq!(program.code[1][0].site, 0);
    assert!(program.free_entries.is_empty());
    // Immediate-only descriptor evaluation never dereferences the argument pointer.
    assert_eq!(
        program.inline_bodies[0].unwrap().evaluate(&[], false),
        Some(Value::integer(12).unwrap())
    );
    // Past half free, retiring closes the tables and keeps no free list.
    let dead = 3 * SPARE_SITES;
    let mut body = vec![instructions[0]; dead];
    for (site, inst) in body.iter_mut().enumerate() {
        inst.site = site + 1;
    }
    program.code.insert(0, Code::for_test(body));
    program.entries.resize(dead + 1, entry);
    program.inline_bodies.resize(dead + 1, None);
    program.retire_code(&[false, true, true]);
    assert_eq!(program.entries.len(), 1);
    assert_eq!(program.free_entries.capacity(), 0);
}

#[test]
fn forgotten_code_keeps_no_room_from_its_peak() {
    let mut program = Program::default();
    program.entries.reserve(SPARE_SITES * 64);
    program.inline_bodies.reserve(SPARE_SITES * 64);
    program.free_entries.reserve(SPARE_SITES * 64);
    program.forget_code();
    assert!(program.entries.capacity() <= SPARE_SITES && program.inline_bodies.capacity() <= SPARE_SITES
        && program.free_entries.capacity() <= SPARE_SITES);
}

fn empty_engine(vm: &mut Vm) -> Engine<'_> {
    Engine {
        vm,
        code: vec![],
        frames_base: 0,
        native_mark: None,
        apply_function: None,
        apply_mark: None,
        stack_used: 0,
        used_limit: 0,
        spread_end: 0,
        call_flags: 0,
        depth_base: 0,
        free_levels: 0,
        depth_offset: 1,
        regs: std::ptr::null_mut(),
        function: 0,
        dynamic: 0,
        error: None,
        fatal_image_failure: false,
        escape: None,
        escape_hooked: false,
        failed_eval_depth: None,
        leaf_fault: None,
        native_floor: 0,
        propagate: false,
        controls: vec![],
        controls_base: 0,
        budget: 0,
        entries: vec![],
        inline_bodies: vec![],
        free_entries: vec![],
        symbol_entries: [SymbolEntry::default(); SYMBOL_ENTRIES],
        park: None,
        #[cfg(debug_assertions)]
        resume: None,
    }
}

#[test]
fn malformed_callee_region_ops_cannot_consume_caller_controls() {
    for (op, kind, diagnostic) in [
        (
            Op::PopHandlers(1),
            ControlKind::Catch(Value::TRUE),
            "invalid image handler depth",
        ),
        (
            Op::LeaveProtect(0),
            ControlKind::Protect { end: 0 },
            "invalid image protect depth",
        ),
        (
            Op::ResumeExit,
            ControlKind::Resume {
                exit: Escape::Normal(Value::TRUE),
                diagnostic: None,
                marks: crate::mutator::QuitMarks::default(),
            },
            "invalid image resume depth",
        ),
    ] {
        let mut vm = Vm::new();
        vm.mutator.stack.grow(1);
        let mut e = empty_engine(&mut vm);
        e.regs = e.vm.mutator.stack.as_mut_ptr();
        e.controls.push(Control {
            kind,
            dest: 0,
            target: 0,
            dynamic: 0,
            registry: None,
        });
        e.controls_base = 1;
        assert_eq!(cold_exit_control(&mut e, op).err().as_deref(), Some(diagnostic));
        assert_eq!(e.controls.len(), 1, "callee consumed caller control");
    }
}

#[test]
fn normal_escape_cannot_cross_activation_floor() {
    let mut vm = Vm::new();
    let code = vec![lower(&vm, Op::Return(0))];
    let mut regs = [Value::NIL];
    let mut e = empty_engine(&mut vm);
    e.code.push(Code::for_test(code));
    e.regs = regs.as_mut_ptr();
    e.controls.push(Control {
        kind: ControlKind::Protect { end: 0 },
        dest: 0,
        target: 0,
        dynamic: 0,
        registry: None,
    });
    e.controls_base = 1;
    e.escape = Some(Escape::Normal(Value::TRUE));
    // A test's routing keeps no Value across it.
    assert!(orchestrate(Eng::lend(&mut e, lend::test_gc()), (), route_escape, routed).is_none());
    assert_eq!(e.error.as_deref(), Some("invalid image protect depth"));
    assert_eq!(e.controls.len(), 1);
}

#[test]
fn suspended_caller_regions_are_exclusive_forwarded_roots() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    for _ in 0..20 {
        vm.conses.push((Value::NIL, Value::NIL));
    }
    let tag = vm.list_value(&[Value::integer(17).unwrap()]);
    let payload = vm.list_value(&[Value::integer(42).unwrap()]);
    let conditions = vm.list_value(&[Value::integer(73).unwrap()]);
    let mut e = Engine {
        vm: &mut vm,
        code: vec![],
        frames_base: 0,
        native_mark: None,
        apply_function: None,
        apply_mark: None,
        stack_used: 0,
        used_limit: 0,
        spread_end: 0,
        call_flags: 0,
        depth_base: 0,
        free_levels: 0,
        depth_offset: 1,
        regs: std::ptr::null_mut(),
        function: 0,
        dynamic: 0,
        error: None,
        fatal_image_failure: false,
        escape: None,
        escape_hooked: false,
        failed_eval_depth: None,
        leaf_fault: None,
        native_floor: 0,
        propagate: false,
        controls: vec![Control {
            kind: ControlKind::Resume {
                exit: Escape::Throw(tag, payload),
                diagnostic: None,
                marks: crate::mutator::QuitMarks::default(),
            },
            dest: 0,
            target: 0,
            dynamic: 0,
            registry: None,
        }],
        controls_base: 4,
        budget: 0,
        entries: vec![],
        inline_bodies: vec![],
        free_entries: vec![],
        symbol_entries: [SymbolEntry::default(); SYMBOL_ENTRIES],
        park: None,
        #[cfg(debug_assertions)]
        resume: None,
    };
    e.controls.extend([
        Control {
            kind: ControlKind::Catch(tag),
            dest: 0,
            target: 0,
            dynamic: 0,
            registry: None,
        },
        Control {
            kind: ControlKind::Condition(conditions),
            dest: 0,
            target: 0,
            dynamic: 0,
            registry: None,
        },
        Control {
            kind: ControlKind::Resume {
                exit: Escape::Normal(payload),
                diagnostic: None,
                marks: crate::mutator::QuitMarks::default(),
            },
            dest: 0,
            target: 0,
            dynamic: 0,
            registry: None,
        },
    ]);
    e.controls.push(Control {
        kind: ControlKind::Resume {
            exit: Escape::Signal(conditions, payload),
            diagnostic: None,
            marks: crate::mutator::QuitMarks::default(),
        },
        dest: 0,
        target: 0,
        dynamic: 0,
        registry: None,
    });
    let mut roots = vec![];
    e.visit_values(&mut |v| roots.push(*v));
    assert_eq!(
        roots.len(),
        7,
        "each live handler Value must be traced once"
    );
    e.vm.collect(&mut roots);
    let mut forwarded = roots.into_iter();
    e.visit_values(&mut |v| *v = forwarded.next().unwrap());
    let ControlKind::Resume {
        exit: Escape::Throw(new_tag, new_payload),
        ..
    } = &e.controls[0].kind
    else {
        panic!("lost suspended exit")
    };
    assert_ne!(*new_tag, tag);
    assert_ne!(*new_payload, payload);
    assert_eq!(e.vm.display(*new_tag).unwrap(), "(17)");
    assert_eq!(e.vm.display(*new_payload).unwrap(), "(42)");
    assert_eq!(e.vm.heap_stats().collections, 1);
    assert_eq!(e.vm.heap_stats().reclaimed, 20);
    let mut after = Vec::new();
    e.visit_values(&mut |v| after.push(*v));
    assert_eq!(after.len(), 7);
    for (value, expected) in after
        .iter()
        .zip(["(17)", "(42)", "(17)", "(73)", "(42)", "(73)", "(42)"])
    {
        assert_eq!(e.vm.display(*value).unwrap(), expected);
    }
    for value in after {
        assert!(
            ![tag, payload, conditions].contains(&value),
            "handler Value did not move"
        );
    }
}
