//! Who this process runs as, and what files are to it.
//!
//! On Unix a user is a number, a file is its device and inode, and its owner
//! and mode say whose it is and who else may come in: std gives them, and
//! callers compare them. Windows has none of the four. Its side answers the
//! questions callers have of them, each about an open file, so that the file
//! asked about is the file used: is this the same file, is it mine, and is
//! it mine alone. The three are different questions, and no answer to one is
//! an answer to another. What cannot be told is an error, never a yes.
//!
//! Windows has no number for a user or a group, and none is made up: what
//! Lisp's `user-uid` is there is for its callers to say.
#[cfg(any(windows, test))]
#[path = "identity_rules.rs"]
mod rules;
#[cfg(unix)]
#[path = "identity_unix.rs"]
mod unix;
#[cfg(windows)]
#[path = "identity_windows.rs"]
mod windows;

#[cfg(unix)]
pub use unix::{egid, euid, gid, uid};
#[cfg(windows)]
pub use rules::Sid;
#[cfg(windows)]
pub use windows::{
    Account, Facts, FileId, FileKind, HeldDir, facts, file_id, hold_private_dir, is_private, me, mode_of, name_of, owner, own_account, private,
    runs_by_name, same_file,
};
#[cfg(windows)]
pub(super) use windows::{
    Others, has_own_rules, is_af_unix, is_link, make_private, make_private_dir, placed, rules_text, same_directory, set_rules_text, take_folder_rules,
    may_clear_read_only, withhold,
};
