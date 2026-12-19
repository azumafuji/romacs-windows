## Observable by a package

| # | mechanism | GNU | romacs | why |
|---|---|---|---|---|
| VM2-MULTIBYTE-UNDO | `set-buffer-multibyte` in a narrowed buffer | When the mode would change, `Fset_buffer_multibyte` in `src/buffer.c` sets `buffer-undo-list` to `t` before signaling `Changing multibyteness in a narrowed buffer` | Romacs signals the same error and leaves `buffer-undo-list` unchanged. A handler can still see the previous edits. Both editors leave undo alone when the mode already matches. | A rejected conversion must leave earlier edits available to undo. | <!-- symbols: set-buffer-multibyte, buffer-undo-list, narrow-to-region -->
