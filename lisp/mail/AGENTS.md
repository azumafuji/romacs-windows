# lisp/mail

Mail UI for the `romacs-mail` daemon (NDJSON, `doc/mail-protocol.org`); thread lists page its read-only SQLite index.

## Boundary

- `lisp/mail/romacs-mail.el` owns options, `romacs-mail-account` expansion to
  wire JSON, the non-blocking socket and the read-only SQLite connection.
  Modes with `romacs-mail-keep-index-open` can still page rows after disconnect.
- `lisp/mail/romacs-mail-look.el` owns `romacs-mail-glyphs`, dates, tag chips and
  theme-derived faces. Selection uses `romacs-list-row` with a `minibuffer-prompt` bar.
  `romacs-mail-author-palette` separates senders whose addresses hash to the same
  hue in a thread. The tree binds it even when formatting outside its buffer.
- `lisp/mail/romacs-mail-commands.el`: shared commands (tags, `k`, `c` stash, raw,
  pipe, save, `s`, jump, sync), tag-count cache; views set the buffer-local
  `romacs-mail-target-function`.
- `lisp/mail/romacs-mail-home.el`: the `romacs-mail` dashboard (saved searches, async
  `count`, daemon Tags, `romacs-working` per account); a saved search's `:key`
  works under `j` (a popup of the searches), never as a top-level key.
- `lisp/mail/romacs-mail-search.el` pages threads in `romacs-list-rows-mode`. `s` previews
  as typed, `/` and `l` filter, `L` clears. `lisp/mail/romacs-mail-find.el` reads queries
  (`addresses`, `tag:`, `date:`) and shares marks, chips and hits with the tree.
- `lisp/mail/romacs-mail-show.el` opens single messages flat, others per `romacs-mail-thread-view`, and fetches `part`.
  `lisp/mail/romacs-mail-message.el` owns tags, headings, cached `mm-decode`/EPG bodies and folds.
- `lisp/mail/romacs-mail-html.el`: HTML email rendering in `romacs-browser` (`html` RPC, local PGP hardening, `romacs-mail-html-view-mode`).
- `lisp/mail/romacs-mail-tree.el` handles `tree` and `filter`. `RET` opens a message and marks it read.
  `lisp/mail/romacs-mail-tree-rows.el` folds, filters and pages rows, dimming context.
  `lisp/mail/romacs-mail-tree-format.el` draws the reply graph, snippets and tags.
- `lisp/mail/romacs-mail-send.el`: `romacs-mail-user-agent`, compose, reply/forward
  account matching, non-blocking outbox spool sending; `lisp/mail/romacs-mail-bridge.el` exposes public mail context/helpers.

## Contracts

- Never block on the daemon: async RPCs; startup is detached `make-process` + retry.
- Pass `search`'s `from`, `where`, `args` unchanged to `romacs-rows-sql`: no SQL in Lisp.
- `lisp/romacs/session/romacs-defaults.el`: `C-x m` and `read-mail-command` run `romacs-mail`,
  `mail-user-agent` is `romacs-mail-user-agent`; accounts are `romacs-mail-account`
  forms in user init.
- Keys follow notmuch 0.40's maps and meanings; extras sit on keys notmuch
  leaves free; the keymaps are the reference.  Deviations: show's `TAB` is
  next button, `RET` opens/folds, `H` opens HTML; tree fold `H`/`TAB`, only-author `O`; clear filter `L`;
  flat/tree `T`; flag/spam under `k`; unread jumps `}` `{`.  Not done: `e`, `B` `F` `b`, `Z` `U`.

## Tests

`tools/test-ert` on `test/romacs/lisp/mail/romacs-mail-tests.el` (fake daemon:
bind `romacs-mail-tests--capabilities` for new requests) and `...-e2e-tests.el`
(`ROMACS_MAIL_PROGRAM`); lint: `tools/romacs-lint`.

## Traps

- `h` is `keymap-popup`'s menu key (`?` too) in every map: binding it breaks `?`.
- `message-send-mail-function` gets `mail-header-separator` still in: call
  `mail-sendmail-undelimit-header`, strip `Fcc`; the daemon owns sent copies.
- Tree: a row shows read when its viewer sends the `unread` removal
  (`romacs-mail-tree-message-read`), skipping that `changed` (`romacs-mail-tree--own-changes`);
  others refetch `tree`, redrawn in place; the viewer keeps point and window start.
- A `tree` reply reads the index only; `snippets` events fill rows later and
  survive refetches: a cold disk never delays rows.  Never hard-code face
  colours or use the theme's dim/comment shade.
