## Observable by a package: save batch (WIP, not accepted)

| # | Scope | GNU | VM2 | Reason / evidence |
|---|---|---|---|---|
| VM2-SAVE-KEYDESC | Text properties on a string used as a key event | GNU copies the string with its properties and preserves them when joining event descriptions. | Both `single-key-description` on the event and `key-description` on a vector containing it return plain text. | [`describe`](../../crates/romacs-vm/src/prims/key_description.rs) keeps the bytes and multibyte flag. The same file's `key_description_gnu_oracle` covers compound events. | <!-- symbols: single-key-description, key-description -->
