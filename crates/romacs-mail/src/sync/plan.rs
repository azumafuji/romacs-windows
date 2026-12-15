//! The pure sync planner: (stored map, server state, local state) → actions.
//!
//! Rules (each one an mbsync behaviour, minus every server delete):
//! - New mail is a server UID above the folder's high-water mark that no pair
//!   holds.  UIDs at or below the mark that no pair holds were seen before and
//!   are never fetched again (deleted locally, or skipped by mbsync).
//! - `two-way` merges `FRS` per flag against the last synced flags: a flag
//!   either side changed is changed on both.  Both sides changing the same
//!   flag from the same base agree, so there is no winner to pick.  `T` and
//!   `D` never travel up.
//! - A pair whose local file is gone is forgotten; nothing happens on the
//!   server.  A pair whose server message is gone keeps its row as a
//!   tombstone (UID 0), so the file is never taken for new local mail.
//! - `pull-push` uploads local files no row knows; `pull` and `two-way`
//!   never upload.

use super::flags::Flags;
use super::local::{LocalFile, marker_uid};
use super::mbsync::{MbsyncState, near_uid_of};
use crate::net::SyncMode;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
use std::path::PathBuf;

/// A local file's base paired with a server UID (0: local only, never uploaded),
/// and the flags both sides last agreed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub uid: u32,
    pub base: String,
    pub flags: Flags,
}

/// What the index remembers about one synced folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderState {
    pub uidvalidity: u32,
    pub highest: u32,
    pub pairs: Vec<Pair>,
}

impl FolderState {
    fn server_uids(&self) -> impl Iterator<Item = u32> {
        self.pairs.iter().map(|p| p.uid).filter(|&uid| uid != 0)
    }

    /// Flag fetches cover every live pair in two-way mode, only new mail otherwise.
    pub(super) fn fetch_floor(&self, mode: SyncMode) -> u32 {
        let above = self.highest.saturating_add(1);
        if mode != SyncMode::TwoWay {
            return above;
        }
        self.server_uids().fold(above, u32::min)
    }

    /// Keep server order for header fetches during adoption. A tombstone
    /// has no server UID.
    pub(super) fn unpaired<'a>(
        &self,
        remote: &'a [RemoteMsg],
    ) -> impl Iterator<Item = &'a RemoteMsg> {
        let mapped: FxHashSet<_> = self.server_uids().collect();
        remote.iter().filter(move |r| !mapped.contains(&r.uid))
    }
}

/// One server message as `UID FETCH (UID FLAGS)` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteMsg {
    pub uid: u32,
    pub flags: Flags,
}

/// A new server message: downloaded, or already `present` from a download
/// whose commit was lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMsg {
    pub uid: u32,
    pub flags: Flags,
    pub present: Option<LocalFile>,
}

/// Flag work on one pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagSync {
    pub uid: u32,
    pub base: String,
    pub path: PathBuf,
    pub push_add: Flags,
    pub push_remove: Flags,
    /// The local file's new flags, when it must be renamed.
    pub local: Option<Flags>,
    /// The agreed flags to remember.
    pub merged: Flags,
}

impl FlagSync {
    #[must_use]
    pub const fn pushes(&self) -> bool {
        !self.push_add.is_empty() || !self.push_remove.is_empty()
    }
}

/// Everything one folder pass would do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// New server messages, ascending UID.
    pub new: Vec<NewMsg>,
    pub flags: Vec<FlagSync>,
    pub uploads: Vec<LocalFile>,
    /// Rows to write as they are (tombstones).
    pub rows: Vec<Pair>,
    /// Bases whose rows go: their local file is gone.
    pub drop_rows: Vec<String>,
    /// Server messages at or below the mark that no pair holds (not fetched).
    pub skipped: usize,
}

/// Plan counts, as the dry run prints them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PlanCounts {
    pub downloads: usize,
    pub recovered: usize,
    pub uploads: usize,
    pub flag_pushes: usize,
    pub flag_pulls: usize,
    pub tombstones: usize,
    pub forgotten: usize,
    pub skipped: usize,
}

impl Plan {
    #[must_use]
    pub fn counts(&self) -> PlanCounts {
        let recovered = self.new.iter().filter(|n| n.present.is_some()).count();
        PlanCounts {
            downloads: self.new.len() - recovered,
            recovered,
            uploads: self.uploads.len(),
            flag_pushes: self.flags.iter().filter(|f| f.pushes()).count(),
            flag_pulls: self.flags.iter().filter(|f| f.local.is_some()).count(),
            tombstones: self.rows.iter().filter(|r| r.uid == 0).count(),
            forgotten: self.drop_rows.len(),
            skipped: self.skipped,
        }
    }
}

/// Plan one folder pass.  `remote` holds every server message from the
/// lowest paired UID up in `two-way`, and those above `state.highest`
/// otherwise.
#[must_use]
pub fn plan_folder(
    mode: SyncMode,
    state: &FolderState,
    remote: &[RemoteMsg],
    local: &[LocalFile],
) -> Plan {
    let mut plan = plan_pairs(mode, &state.pairs, remote, local);
    let mut fresh = Vec::new();
    for r in state.unpaired(remote) {
        if r.uid > state.highest {
            fresh.push(r);
        } else {
            plan.skipped += 1;
        }
    }
    if fresh.is_empty() && mode != SyncMode::PullPush {
        return plan;
    }
    fresh.sort_by_key(|r| r.uid);
    fresh.dedup_by_key(|r| r.uid);

    // A recovered download becomes paired before choosing uploads.
    let mut paired: FxHashSet<_> = state.pairs.iter().map(|p| p.base.as_str()).collect();
    let markers: FxHashMap<_, _> = local
        .iter()
        .filter(|f| !paired.contains(f.base.as_str()))
        .filter_map(|f| marker_uid(&f.base, state.uidvalidity).map(|uid| (uid, f)))
        .collect();
    for r in fresh {
        let present = markers.get(&r.uid).copied();
        if let Some(file) = present {
            paired.insert(&file.base);
        }
        plan.new.push(NewMsg {
            uid: r.uid,
            flags: r.flags.intersect(Flags::PULLED),
            present: present.cloned(),
        });
    }
    if mode == SyncMode::PullPush {
        plan.uploads = local
            .iter()
            .filter(|f| !paired.contains(f.base.as_str()))
            .cloned()
            .collect();
    }
    plan
}

fn plan_pairs(mode: SyncMode, pairs: &[Pair], remote: &[RemoteMsg], local: &[LocalFile]) -> Plan {
    let mut plan = Plan::default();
    if pairs.is_empty() {
        return plan;
    }
    let files: FxHashMap<_, _> = local.iter().map(|f| (f.base.as_str(), f)).collect();
    let flags = (mode == SyncMode::TwoWay).then(|| {
        remote
            .iter()
            .map(|r| (r.uid, r.flags))
            .collect::<FxHashMap<_, _>>()
    });
    for pair in pairs {
        let Some(file) = files.get(pair.base.as_str()) else {
            plan.drop_rows.push(pair.base.clone());
            continue;
        };
        if let Some(flags) = &flags
            && pair.uid != 0
        {
            match flags.get(&pair.uid) {
                Some(&server) => plan.flags.extend(merge_flags(pair, file, server)),
                None => plan.rows.push(Pair {
                    uid: 0,
                    ..pair.clone()
                }),
            }
        }
    }
    plan
}

fn merge_flags(pair: &Pair, file: &LocalFile, server: Flags) -> Option<FlagSync> {
    let m = Flags::TWO_WAY;
    let base = pair.flags.intersect(m);
    let here = file.flags.intersect(m);
    let there = server.intersect(m);
    if here == base && there == base {
        return None;
    }
    // Either side can add a new flag. Both must keep an old one.
    let added = here.union(there).minus(base);
    let merged = here.intersect(there).union(added);
    Some(FlagSync {
        uid: pair.uid,
        base: pair.base.clone(),
        path: file.path.clone(),
        push_add: merged.minus(there),
        push_remove: there.minus(merged),
        local: (merged != here).then(|| file.flags.minus(m).union(merged)),
        merged,
    })
}

/// The mark after a complete first pass: every server UID up to the highest
/// adopted one is now paired, downloaded or below the old mark, so a file
/// deleted locally later is not fetched again.  Only adoption may raise the
/// mark past downloads: an APPENDUID can sit above new mail not yet seen.
#[must_use]
pub fn adopted_mark(highest: u32, adopted: &[Pair]) -> u32 {
    adopted.iter().map(|p| p.uid).fold(highest, u32::max)
}

/// A folder whose UIDVALIDITY changed stops: its pairs no longer name the
/// server's messages, and fetching everything again would duplicate it.
///
/// # Errors
/// The message for the folder's status.
pub fn check_uidvalidity(state: &FolderState, server: u32) -> Result<(), String> {
    if state.uidvalidity == server {
        return Ok(());
    }
    Err(format!(
        "UIDVALIDITY changed from {} to {server}; folder stopped, nothing fetched",
        state.uidvalidity
    ))
}

/// First-pass adoption of a folder mbsync kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adoption {
    pub state: FolderState,
    /// Pairs taken from `.mbsyncstate`.
    pub from_state_file: usize,
    /// Local files no pair holds that mbsync already decided not to upload.
    pub local_only: usize,
    /// Local files left for Message-ID matching (or upload in `pull-push`).
    pub leftovers: Vec<LocalFile>,
}

/// Adopt from a parsed `.mbsyncstate`: far UID → near UID → file base, the
/// state line's flags as the agreed flags, `MaxPulledUid` as the mark.
///
/// # Errors
/// When the state file belongs to another UIDVALIDITY.
pub fn adopt_from_mbsync(
    st: &MbsyncState,
    uidvalidity: u32,
    local: &[LocalFile],
) -> Result<Adoption, String> {
    if st.far_uidvalidity != uidvalidity {
        return Err(format!(
            ".mbsyncstate is for UIDVALIDITY {}, the server now has {uidvalidity}",
            st.far_uidvalidity
        ));
    }
    let (mut pairs, taken) = mbsync_pairs(st, local);
    let from_state_file = pairs.len();
    let mut leftovers = Vec::new();
    for f in local.iter().filter(|f| !taken.contains(f.base.as_str())) {
        if near_uid_of(&f.base).is_some_and(|n| n <= st.max_pushed) {
            pairs.push(Pair {
                uid: 0,
                base: f.base.clone(),
                flags: f.flags,
            });
        } else {
            leftovers.push(f.clone());
        }
    }
    let local_only = pairs.len() - from_state_file;
    Ok(Adoption {
        state: FolderState {
            uidvalidity,
            highest: st.max_pulled,
            pairs,
        },
        from_state_file,
        local_only,
        leftovers,
    })
}

/// Match each near UID once. The remaining files still need an adoption decision.
fn mbsync_pairs<'a>(st: &MbsyncState, local: &'a [LocalFile]) -> (Vec<Pair>, FxHashSet<&'a str>) {
    let by_near: FxHashMap<u32, &LocalFile> = local
        .iter()
        .filter_map(|f| near_uid_of(&f.base).map(|n| (n, f)))
        .collect();
    let mut pairs = Vec::new();
    let mut taken: FxHashSet<&str> = FxHashSet::default();
    for e in &st.entries {
        if e.far == 0 || e.near == 0 {
            continue;
        }
        if let Some(f) = by_near.get(&e.near)
            && taken.insert(f.base.as_str())
        {
            pairs.push(Pair {
                uid: e.far,
                base: f.base.clone(),
                flags: e.flags,
            });
        }
    }
    (pairs, taken)
}

/// Adoption with no state file: every local file is a leftover.
#[must_use]
pub fn adopt_fresh(uidvalidity: u32, local: &[LocalFile]) -> Adoption {
    Adoption {
        state: FolderState {
            uidvalidity,
            highest: 0,
            pairs: Vec::new(),
        },
        from_state_file: 0,
        local_only: 0,
        leftovers: local.to_vec(),
    }
}

/// Pair leftover local files with unpaired server UIDs by Message-ID, one to
/// one, within this folder.  The local flags become the agreed flags, so
/// adoption itself never writes to the server.
#[must_use]
pub fn match_by_message_id(
    leftovers: &[(LocalFile, Option<String>)],
    remote: &[(u32, Option<String>)],
) -> Vec<Pair> {
    let mut by_id: FxHashMap<&str, Vec<u32>> = FxHashMap::default();
    for (uid, mid) in remote {
        if let Some(mid) = mid {
            by_id.entry(mid.as_str()).or_default().push(*uid);
        }
    }
    for uids in by_id.values_mut() {
        uids.sort_unstable_by(|a, b| b.cmp(a));
    }
    let mut out = Vec::new();
    for (file, mid) in leftovers {
        if let Some(uid) = mid
            .as_deref()
            .and_then(|m| by_id.get_mut(m))
            .and_then(Vec::pop)
        {
            out.push(Pair {
                uid,
                base: file.base.clone(),
                flags: file.flags,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::mbsync::parse_mbsync_state;

    fn f(s: &str) -> Flags {
        Flags::from_letters(s)
    }

    fn file(base: &str, flags: &str) -> LocalFile {
        LocalFile {
            base: base.into(),
            flags: f(flags),
            path: PathBuf::from(format!("/m/cur/{base}:2,{flags}")),
        }
    }

    fn pair(uid: u32, base: &str, flags: &str) -> Pair {
        Pair {
            uid,
            base: base.into(),
            flags: f(flags),
        }
    }

    fn remote(uid: u32, flags: &str) -> RemoteMsg {
        RemoteMsg {
            uid,
            flags: f(flags),
        }
    }

    fn state(highest: u32, pairs: Vec<Pair>) -> FolderState {
        FolderState {
            uidvalidity: 5,
            highest,
            pairs,
        }
    }

    #[test]
    fn in_sync_folder_plans_nothing() {
        let st = state(2, vec![pair(1, "a", "S"), pair(2, "b", "")]);
        let local = [file("a", "S"), file("b", "")];
        let rem = [remote(1, "S"), remote(2, "")];
        for mode in [SyncMode::Pull, SyncMode::TwoWay, SyncMode::PullPush] {
            assert_eq!(plan_folder(mode, &st, &rem, &local), Plan::default());
        }
    }

    #[test]
    fn new_mail_above_the_mark_downloads_in_uid_order() {
        let st = state(2, vec![pair(1, "a", "S")]);
        let rem = [remote(9, "S\\"), remote(4, ""), remote(2, "")];
        let p = plan_folder(SyncMode::Pull, &st, &rem, &[file("a", "S")]);
        assert_eq!(p.new.iter().map(|n| n.uid).collect::<Vec<_>>(), vec![4, 9]);
        assert_eq!(p.new[1].flags, f("S"));
        assert_eq!(p.counts().downloads, 2);
    }

    #[test]
    fn unpaired_uid_below_the_mark_is_never_fetched() {
        let st = state(10, vec![pair(3, "a", "")]);
        let rem = [remote(3, ""), remote(7, ""), remote(11, "")];
        let p = plan_folder(SyncMode::TwoWay, &st, &rem, &[file("a", "")]);
        assert_eq!(p.new.iter().map(|n| n.uid).collect::<Vec<_>>(), vec![11]);
        assert_eq!(p.skipped, 1);
    }

    #[test]
    fn imap_star_quirk_returning_the_last_message_downloads_nothing() {
        let st = state(8, vec![pair(8, "a", "")]);
        let p = plan_folder(SyncMode::Pull, &st, &[remote(8, "")], &[file("a", "")]);
        assert!(p.new.is_empty());
    }

    #[test]
    fn download_whose_commit_was_lost_is_recovered_not_refetched() {
        let st = state(3, vec![]);
        let leftover = file("1700.R5U4.host", "S");
        let other_validity = file("1700.R6U5.host", "");
        let p = plan_folder(
            SyncMode::PullPush,
            &st,
            &[remote(4, "S"), remote(5, "")],
            &[leftover.clone(), other_validity.clone()],
        );
        assert_eq!(p.new[0].present.as_ref(), Some(&leftover));
        assert_eq!(p.new[1].present, None);
        assert_eq!(p.uploads, vec![other_validity]);
        let c = p.counts();
        assert_eq!((c.downloads, c.recovered), (1, 1));
    }

    #[test]
    fn local_flag_change_is_pushed() {
        let st = state(1, vec![pair(1, "a", "")]);
        let p = plan_folder(SyncMode::TwoWay, &st, &[remote(1, "")], &[file("a", "FS")]);
        assert_eq!(p.flags.len(), 1);
        let fs = &p.flags[0];
        assert_eq!(
            (fs.push_add, fs.push_remove, fs.local),
            (f("FS"), f(""), None)
        );
        assert_eq!(fs.merged, f("FS"));
    }

    #[test]
    fn server_flag_change_is_pulled_keeping_other_letters() {
        let st = state(1, vec![pair(1, "a", "S")]);
        let p = plan_folder(SyncMode::TwoWay, &st, &[remote(1, "F")], &[file("a", "PS")]);
        let fs = &p.flags[0];
        assert!(!fs.pushes());
        assert_eq!(fs.local, Some(f("FP")));
        assert_eq!(fs.merged, f("F"));
    }

    #[test]
    fn both_sides_changing_merge_per_flag() {
        // Local read it, server flagged it: both get both.
        let st = state(1, vec![pair(1, "a", "")]);
        let p = plan_folder(SyncMode::TwoWay, &st, &[remote(1, "F")], &[file("a", "S")]);
        let fs = &p.flags[0];
        assert_eq!((fs.push_add, fs.push_remove), (f("S"), f("")));
        assert_eq!(fs.local, Some(f("FS")));
        // Both marked it unread: only the remembered flags move.
        let st = state(1, vec![pair(1, "a", "S")]);
        let p = plan_folder(SyncMode::TwoWay, &st, &[remote(1, "")], &[file("a", "")]);
        let fs = &p.flags[0];
        assert!(!fs.pushes() && fs.local.is_none());
        assert_eq!(fs.merged, f(""));
        // Local unread, server answered: S removed up, R added down.
        let st = state(1, vec![pair(1, "a", "S")]);
        let p = plan_folder(SyncMode::TwoWay, &st, &[remote(1, "RS")], &[file("a", "")]);
        let fs = &p.flags[0];
        assert_eq!((fs.push_add, fs.push_remove), (f(""), f("S")));
        assert_eq!(fs.local, Some(f("R")));
    }

    #[test]
    fn deleted_and_draft_never_travel() {
        let st = state(1, vec![pair(1, "a", "")]);
        let p = plan_folder(SyncMode::TwoWay, &st, &[remote(1, "D")], &[file("a", "T")]);
        assert!(p.flags.is_empty());
    }

    #[test]
    fn flags_only_move_in_two_way() {
        let st = state(1, vec![pair(1, "a", "")]);
        for mode in [SyncMode::Pull, SyncMode::PullPush] {
            let p = plan_folder(mode, &st, &[remote(1, "S")], &[file("a", "F")]);
            assert!(p.flags.is_empty());
        }
    }

    #[test]
    fn deleted_locally_is_forgotten_not_deleted_on_server() {
        let st = state(2, vec![pair(1, "a", ""), pair(2, "b", "")]);
        let p = plan_folder(
            SyncMode::TwoWay,
            &st,
            &[remote(1, ""), remote(2, "")],
            &[file("b", "")],
        );
        assert_eq!(p.drop_rows, vec!["a".to_string()]);
        assert!(p.flags.is_empty() && p.new.is_empty());
    }

    #[test]
    fn gone_on_server_leaves_a_tombstone_never_uploaded() {
        let st = state(2, vec![pair(1, "a", "S"), pair(2, "b", "")]);
        let p = plan_folder(
            SyncMode::TwoWay,
            &st,
            &[remote(2, "")],
            &[file("a", "S"), file("b", "")],
        );
        assert_eq!(p.rows, vec![pair(0, "a", "S")]);
        let st = state(2, vec![pair(0, "a", "S"), pair(2, "b", "")]);
        let p = plan_folder(
            SyncMode::PullPush,
            &st,
            &[],
            &[file("a", "S"), file("b", "")],
        );
        assert!(p.uploads.is_empty());
    }

    #[test]
    fn pull_push_uploads_only_files_no_row_knows() {
        let st = state(4, vec![pair(4, "a", "S")]);
        let p = plan_folder(
            SyncMode::PullPush,
            &st,
            &[],
            &[file("a", "S"), file("sent1", "S")],
        );
        assert_eq!(p.uploads, vec![file("sent1", "S")]);
        for mode in [SyncMode::Pull, SyncMode::TwoWay] {
            let p = plan_folder(
                mode,
                &st,
                &[remote(4, "S")],
                &[file("a", "S"), file("sent1", "S")],
            );
            assert!(p.uploads.is_empty());
        }
    }

    const STATE: &str = "FarUidValidity 5\nNearUidValidity 99\nMaxPulledUid 30\nMaxPushedUid 3\n\n10 1 S\n20 2 FS\n25 9 S\n0 3 \n";

    #[test]
    fn adoption_from_state_file_maps_far_to_file_and_plans_zero() {
        let st = parse_mbsync_state(STATE).expect("state");
        let local = [
            file("t.1_1.h,U=1", "S"),
            file("t.1_2.h,U=2", "FS"),
            file("t.1_3.h,U=3", ""),
            file("t.1_4.h,U=4", ""),
        ];
        let a = adopt_from_mbsync(&st, 5, &local).expect("adopt");
        assert_eq!(a.state.highest, 30);
        assert_eq!(a.from_state_file, 2);
        assert_eq!(a.local_only, 1);
        assert_eq!(a.leftovers, vec![file("t.1_4.h,U=4", "")]);
        assert!(a.state.pairs.contains(&pair(20, "t.1_2.h,U=2", "FS")));
        assert!(a.state.pairs.contains(&pair(0, "t.1_3.h,U=3", "")));
        // Far UID 25's file is gone: below the mark, so not fetched again.
        let rem = [remote(10, "S"), remote(20, "FS"), remote(25, "S")];
        let p = plan_folder(SyncMode::TwoWay, &a.state, &rem, &local);
        assert_eq!(
            p.counts(),
            PlanCounts {
                skipped: 1,
                ..PlanCounts::default()
            }
        );
    }

    #[test]
    fn changed_uidvalidity_stops_the_folder() {
        let st = state(9, vec![pair(9, "a", "")]);
        assert!(check_uidvalidity(&st, 5).is_ok());
        let err = check_uidvalidity(&st, 6).unwrap_err();
        assert!(err.contains("from 5 to 6"), "{err}");
    }

    #[test]
    fn adoption_refuses_another_uidvalidity() {
        let st = parse_mbsync_state(STATE).expect("state");
        assert!(adopt_from_mbsync(&st, 6, &[]).is_err());
    }

    #[test]
    fn message_id_adoption_pairs_one_to_one_with_local_flags() {
        let leftovers = vec![
            (file("x", "S"), Some("m1@a".to_string())),
            (file("y", ""), Some("m1@a".to_string())),
            (file("z", ""), Some("m9@a".to_string())),
            (file("w", ""), None),
        ];
        let rem = vec![
            (7, Some("m1@a".to_string())),
            (8, Some("m1@a".to_string())),
            (9, None),
        ];
        let pairs = match_by_message_id(&leftovers, &rem);
        assert_eq!(pairs, vec![pair(7, "x", "S"), pair(8, "y", "")]);
        // Adopted with no state file: matched ones plan nothing, the rest download.
        let mut st = adopt_fresh(5, &[]).state;
        st.pairs = pairs;
        let rem = [remote(7, "S"), remote(8, "F"), remote(9, "")];
        let local = [file("x", "S"), file("y", ""), file("z", ""), file("w", "")];
        let p = plan_folder(SyncMode::Pull, &st, &rem, &local);
        assert_eq!(p.new.iter().map(|n| n.uid).collect::<Vec<_>>(), vec![9]);
        // After that pass the mark covers the adopted UIDs: a matched file
        // deleted locally later is forgotten, not downloaded again.
        st.highest = adopted_mark(9, &st.pairs);
        assert_eq!(st.highest, 9);
        assert_eq!(adopted_mark(3, &[pair(7, "x", ""), pair(0, "t", "")]), 7);
        let p = plan_folder(SyncMode::Pull, &st, &rem, &[file("y", ""), file("z", "")]);
        assert!(p.new.is_empty());
        assert_eq!(p.drop_rows, vec!["x".to_string()]);
    }
}
