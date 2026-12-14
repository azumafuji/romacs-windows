//! c-mode faces of GNU's own xdisp.c, the whole buffer through jit-lock,
//! against pinned GNU: every `face` run. xdisp.c is read from the GNU
//! source tree `ROMACS_GNU_SOURCE` names; without one the test has nothing
//! to compare and passes. Both sessions run in one private HOME and
//! directory; the test compares exit status and stdout.
#[path = "support/installed.rs"]
mod installed;
use std::process::Command;

const SCRIPT: &str = r#";;; -*- lexical-binding: t -*-
;; `c-mode' aliases `c-ts-mode' (VM2-TS-DEFAULT); `objc-mode' exercises CC Mode in both.
(let ((auto-mode-alist '(("\\.c\\'" . objc-mode))))
  (with-current-buffer (find-file-noselect "xdisp.c")
    (jit-lock-register #'font-lock-fontify-region)
    (put-text-property (point-min) (point-max) 'fontified nil)
    (jit-lock-fontify-now (point-min) (point-max))
    (let ((pos (point-min)))
      (while (< pos (point-max))
        (let ((next (next-single-property-change pos 'face nil (point-max))))
          (when (get-text-property pos 'face)
            (prin1 (list pos next (get-text-property pos 'face))) (terpri))
          (setq pos next))))))
"#;

fn run(binary: &str, dir: &std::path::Path) -> (Option<i32>, String, String) {
    let output = Command::new(binary).args(["-Q", "--batch", "-l", "probe.el"]).current_dir(dir)
        .env("HOME", dir).env("XDG_CONFIG_HOME", dir.join("config")).env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_DATA_HOME", dir.join("data")).env("XDG_STATE_HOME", dir.join("state"))
        .output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    (output.status.code(), text(output.stdout), text(output.stderr))
}

#[test]
fn c_mode_faces_xdisp_c_as_pinned_gnu() {
    let Ok(source) = std::env::var("ROMACS_GNU_SOURCE") else { return };
    let xdisp = std::fs::read(std::path::Path::new(&source).join("src/xdisp.c")).unwrap();
    let gnu = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let root = std::env::temp_dir().join(format!("romacs-cc-xdisp-{}", std::process::id()));
    let run_in = |binary: &str, name: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("probe.el"), SCRIPT).unwrap();
        std::fs::write(dir.join("xdisp.c"), &xdisp).unwrap();
        run(binary, &dir)
    };
    let expected = run_in(&gnu, "gnu");
    let actual = run_in(installed::romacs(), "romacs");
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(expected.0, Some(0), "GNU: {}", expected.2);
    assert!(expected.1.lines().count() > 10_000, "GNU faced too little: {}", expected.1.len());
    let first = expected.1.lines().zip(actual.1.lines()).position(|(gnu, romacs)| gnu != romacs);
    assert_eq!((actual.0, first, actual.1.lines().count()), (expected.0, None, expected.1.lines().count()),
        "first differing run: {:?}; Romacs stderr: {}", first.map(|at| (expected.1.lines().nth(at), actual.1.lines().nth(at))), actual.2);
}
