## Observable by a package: save batch (WIP, not accepted)

| # | Scope | GNU | VM2 | Reason / evidence |
|---|---|---|---|---|
| VM2-SAVE-TEMP | Local temporary names | GNU encodes the prefix with the file name coding system and calls `gen_tempname` with `GT_NOCREATE`. | Romacs requires a UTF-8 prefix and supports only UTF-8 or undecided file name coding. It draws six alphanumeric characters from `/dev/urandom`. | [`make_temp_name`](../../crates/romacs-vm/src/prims/filesave.rs) checks availability without reserving the name. [File save tests](../../crates/romacs-vm/tests/filesave.rs) check prefix handling, suffix length and that no file is created. | <!-- symbols: make-temp-name -->
