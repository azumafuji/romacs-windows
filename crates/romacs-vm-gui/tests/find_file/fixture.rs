use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm};
use std::{cell::RefCell, collections::VecDeque, path::PathBuf, rc::Rc};

pub(super) fn quoted(value: &str) -> String {
    serde_json::to_string(value).unwrap()
}
pub(super) struct Fixture {
    pub(super) root: PathBuf,
}
impl Fixture {
    pub(super) fn new(name: &str) -> Self {
        Self::in_directory(&std::env::temp_dir(), name)
    }
    pub(super) fn in_directory(directory: &std::path::Path, name: &str) -> Self {
        let root = directory.join(format!("romacs-find-file-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        Self { root }
    }
    pub(super) fn vm(&self) -> Vm {
        let mut vm = super::editing::workspace();
        vm.eval_source(&format!(
            "(setq default-directory {})",
            quoted(&format!("{}/", self.root.display()))
        ))
        .unwrap();
        vm
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
struct Keys {
    keys: VecDeque<HostEvent>,
    seen: Rc<RefCell<Vec<String>>>,
}
impl HostInput for Keys {
    fn input_pending(&mut self) -> bool {
        false
    }
    fn redisplay(&mut self, frame: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> {
        self.seen.borrow_mut().push(
            frame
                .frame
                .windows
                .last()
                .unwrap()
                .snapshot
                .text
                .utf8
                .clone(),
        );
        Ok(vec![])
    }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        self.keys
            .pop_front()
            .ok_or_else(|| "find-file host script exhausted".into())
    }
}
pub(super) fn attach(vm: &mut Vm, text: &str) -> Rc<RefCell<Vec<String>>> {
    let seen = Rc::new(RefCell::new(vec![]));
    vm.set_host_input(Some(Box::new(Keys {
        keys: text
            .chars()
            .map(|c| HostEvent::Key(CommandEvent::Character(c as i64)))
            .collect(),
        seen: seen.clone(),
    })));
    seen
}
