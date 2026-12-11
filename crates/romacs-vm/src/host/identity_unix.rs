//! Who this process runs as, by the numbers Unix gives users and groups.
use serde_json::json;
use super::super::record::{building, host_fact};

// HOST(pure): a process, user or system query
pub fn uid() -> u32 {
    let uid = rustix::process::getuid().as_raw();
    if building() {
        host_fact("uid", json!(uid));
    }
    uid
}

// HOST(pure): a process, user or system query
pub fn euid() -> u32 {
    let euid = rustix::process::geteuid().as_raw();
    if building() {
        host_fact("euid", json!(euid));
    }
    euid
}

// HOST(pure): a process, user or system query
pub fn gid() -> u32 {
    let gid = rustix::process::getgid().as_raw();
    if building() {
        host_fact("gid", json!(gid));
    }
    gid
}

// HOST(pure): a process, user or system query
pub fn egid() -> u32 {
    let egid = rustix::process::getegid().as_raw();
    if building() {
        host_fact("egid", json!(egid));
    }
    egid
}
