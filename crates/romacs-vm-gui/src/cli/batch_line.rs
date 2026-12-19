//! A GNU batch command line from the actions before `--batch` and the
//! arguments after it, as GNU's `sort_args` (emacs.c) orders them: the init
//! switches move to the front and every action keeps its place and its
//! operand, so none before `--batch` is lost.
use romacs_vm_gui::startup::StartupOption;

/// Move ARG, with its operand or, after `--`, every argument left in
/// REMAINING, to ACTIONS: what runs once the session starts.
pub(super) fn take_action(actions: &mut Vec<String>, arg: String, remaining: &mut impl Iterator<Item = String>) {
    let literal = arg == "--";
    let operand = StartupOption::takes_operand(&arg);
    actions.push(arg);
    if literal {
        actions.extend(remaining);
    } else if operand {
        actions.extend(remaining.next());
    }
}

/// ACTIONS as one command line, with QUICK when `-Q`
/// appears as an option, and other startup flags ahead of the actions.
///
/// # Errors
/// An action whose operand is missing, as GNU's `sort_args` reports it.
pub(super) fn order(actions: Vec<String>, mut quick: bool) -> Result<(bool, Vec<String>), String> {
    let mut args = Vec::with_capacity(actions.len());
    let mut init = Vec::new();
    let mut rest = actions.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--" => { args.push(arg); args.extend(rest.by_ref()); break; }
            "-Q" | "-quick" | "--quick" => quick = true,
            "-q" | "-no-init-file" | "--no-init-file" => {}
            "-no-site-file" | "--no-site-file" | "-no-x-resources" | "--no-x-resources" => init.push(arg),
            _ if StartupOption::takes_operand(&arg) => {
                let operand = rest.next().ok_or_else(|| format!("Option '{arg}' requires an argument"))?;
                args.extend([arg, operand]);
            }
            _ => args.push(arg),
        }
    }
    if !quick && !init.is_empty() { init.append(&mut args); args = init; }
    Ok((quick, args))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(ToString::to_string).collect()
    }

    fn ordered(before: &[&str], after: &[&str]) -> Result<(bool, Vec<String>), String> {
        order(strings(&[before, after].concat()), false)
    }

    #[test]
    fn actions_before_batch_run_first_in_order() {
        assert_eq!(ordered(&["--eval", "a", "-L", "lib", "-l", "f"], &["--eval", "b", "x"]),
                   Ok((false, strings(&["--eval", "a", "-L", "lib", "-l", "f", "--eval", "b", "x"]))));
    }

    #[test]
    fn init_switches_move_to_the_front_from_either_side() {
        assert_eq!(ordered(&["--eval", "a", "-no-site-file"], &["--eval", "b", "-Q"]),
                   Ok((true, strings(&["--eval", "a", "--eval", "b"]))));
        assert_eq!(ordered(&["-q"], &["+3", "f"]), Ok((false, strings(&["+3", "f"]))));
    }

    #[test]
    fn operands_and_literal_arguments_are_never_switches() {
        assert_eq!(ordered(&[], &["--eval", "-Q", "-l", "--", "-f", "-q"]),
                   Ok((false, strings(&["--eval", "-Q", "-l", "--", "-f", "-q"]))));
        assert_eq!(ordered(&["--"], &[]), Ok((false, strings(&["--"]))));
        assert_eq!(ordered(&[], &["--", "-Q", "--eval"]), Ok((false, strings(&["--", "-Q", "--eval"]))));
        assert_eq!(ordered(&["--eval=(princ 1)"], &[]), Ok((false, strings(&["--eval=(princ 1)"]))));
    }

    #[test]
    fn a_missing_operand_is_an_error_wherever_it_is() {
        assert_eq!(ordered(&[], &["--eval"]), Err("Option '--eval' requires an argument".into()));
        assert_eq!(ordered(&["--eval", "(princ 1)"], &["-L"]), Err("Option '-L' requires an argument".into()));
    }

    #[test]
    fn an_action_keeps_its_operand_even_when_it_reads_as_a_switch() {
        let mut actions = Vec::new();
        let mut rest = strings(&["--batch", "-Q"]).into_iter();
        take_action(&mut actions, "--eval".into(), &mut rest);
        assert_eq!((actions, rest.collect::<Vec<_>>()), (strings(&["--eval", "--batch"]), strings(&["-Q"])));
        let mut actions = Vec::new();
        take_action(&mut actions, "--".into(), &mut strings(&["--batch", "-Q"]).into_iter());
        assert_eq!(actions, strings(&["--", "--batch", "-Q"]));
    }
}
