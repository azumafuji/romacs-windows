## Observable by a package: save batch (WIP, not accepted)

| # | Scope | GNU | VM2 | Reason / evidence |
|---|---|---|---|---|
| VM2-SAVE-RENAME | Local `rename-file` with a fixnum overwrite argument | GNU asks for confirmation when the no-replace rename reports `EEXIST`. | Romacs signals an unsupported confirmation request and leaves the destination alone. If the no-replace operation itself is unavailable, the error propagates. | [`rename_staged`](../../crates/romacs-vm/src/prims/filesave.rs) handles `EXDEV` separately by copying and deleting. [Cross-device tests](../../crates/romacs-vm/tests/rename_across_devices.rs) compare files, directories and symlinks with GNU. | <!-- symbols: rename-file -->
