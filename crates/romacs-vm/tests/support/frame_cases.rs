use super::gui_probe::{forms, printed};
use romacs_vm::Vm;

/// Run the forms in one VM, optionally evaluating BEFORE before each one.
/// The frame oracle records a dash for setup forms.
pub fn differences(
    vm: &mut Vm,
    probe: &str,
    expected: &[&str],
    before: Option<&str>,
    stale: &str,
) -> Vec<String> {
    let actual: Vec<String> = forms(probe)
        .map(|form| {
            if let Some(before) = before {
                vm.eval_source(before).unwrap();
            }
            if form.starts_with("(setq ") {
                vm.eval_source(form)
                    .map_or_else(|error| format!("setup failed: {error}"), |_| "-".to_owned())
            } else {
                printed(vm, form)
            }
        })
        .collect();
    assert_eq!(actual.len(), expected.len(), "{stale}");
    forms(probe)
        .zip(expected)
        .zip(&actual)
        .filter(|((_, gnu), romacs)| gnu != romacs)
        .map(|((form, gnu), romacs)| format!("{form}\n  GNU    {gnu}\n  Romacs {romacs}"))
        .collect()
}
