## Observable by a package: save batch (WIP, not accepted)

| # | Scope | GNU | VM2 | Reason / evidence |
|---|---|---|---|---|
| VM2-SAVE-ATTRS | Local file attributes | GNU signals metadata errors such as `EACCES` and decodes account names with the system coding. On Linux it can read a symlink and its attributes through one `O_PATH` descriptor. | A failed metadata or link lookup returns `nil`. A non-UTF-8 user or group name yields a numeric ID. Separate path lookups can pair one symlink's attributes with a replacement's target. | See [`native_attributes`](../../crates/romacs-vm/src/prims/savejourney.rs) and [`file_attribute_identity`](../../crates/romacs-vm/src/prim/leaf/file_attributes.rs). [Filesystem tests](../../crates/romacs-vm/tests/filesystem.rs) cover named IDs and preservation of non-UTF-8 symlink targets. | <!-- symbols: file-attributes, directory-files-and-attributes -->
