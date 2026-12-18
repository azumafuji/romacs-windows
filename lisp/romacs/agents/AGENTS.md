# lisp/romacs/agents

Agent sessions, chat, the board and the MCP bridge.

## Boundary

- `romacs-agent.el` starts the package. Keep imports acyclic. Other packages
  read sessions through `romacs-agent-api.el`. Keep private helpers here.
- `lisp/romacs/agents/session/` starts and stops sessions. Follow a prompt through
  `romacs-agent-submit.el`, `romacs-agent-queue.el` and `romacs-agent-delivery.el`.
  The queue chooses the next item. Delivery checks whether it can be written.
- `lisp/romacs/agents/chat/` draws events and edits drafts. In `lisp/romacs/agents/board/`,
  see `romacs-agent-board-mode.el` for commands, `romacs-agent-board-view.el`
  for rows and `romacs-agent-history-read.el` for saved transcripts.
- `lisp/romacs/agents/storage/` recovers queued messages. `romacs-agent-fold.el`
  checks delivery through `romacs-agent-events.el` and restores pending items.
  If a ring lost evidence of a write, keep the item and warn before resending.
- `lisp/romacs/agents/tasks/` handles delegation. `romacs-agent-wake.el` decides
  when to wake the parent and `romacs-agent-tools--flush` batches results.
- `lisp/romacs/agents/accounts/` selects providers and tracks usage. Each harness in
  `lisp/romacs/agents/drivers/` owns its options and its transcript format.
- `lisp/romacs/agents/service/` serves remote clients. Find the request method in
  `romacs-agent-service.el` and the wire format in `doc/agent-protocol.org`.
- For MCP, follow `romacs-mcp.el` → `romacs-mcp-protocol.el` → `romacs-mcp-peer.el`
  for admission, dispatch and replies. `lisp/romacs/agents/tools/` implements editor
  tools. `romacs-agent-calls.el` records outcomes for retries after a restart.

## Contracts

- Register each driver with `romacs-agent-define-harness`. Keep `:decode` pure.
  Read session state in `:decode-context`. Add its glyph in `romacs-agent-glyphs.el`
  and require it in `romacs-agent-session.el`. Workers use `romacs-agent--driver-features`.
- Register context lazily with `romacs-agent-register-context-provider`
  and text rows with `romacs-agent-rows-define`. Keep bridges out of session code.
- Run hooks through `romacs-agent--run-hook` so draft admission can defer observers.
- `romacs-agent-composer.el` owns floating drafts. Use `romacs-agent-log--draft-raw`
  and `romacs-agent-log--edit-draft` in `romacs-agent-log-draft.el` for either view.
- Preserve reasoning bodies. `romacs-agent-log-faces.el` fits short bold headings
  on one line. `romacs-agent-log-blocks.el` folds text with `buffer-invisibility-spec`.
- Read harness logs through their drivers. Keep the old SQLite store read-only.
  Romacs owns the answers, messages, queue and titles.

## Tests

- Run `make check-romacs-agent` or `tools/test-ert --module romacs-agent`.
- See `romacs-agent-submit-admission-tests.el` for hooks, `romacs-agent-ring-tests.el`
  for reconnects and `romacs-agent-delegate-tests.el` for delivery during a busy turn.
- `romacs-agent-log-golden-tests.el` checks transcript properties.

## Traps

- Desktop restore needs `romacs-agent-chat-mode` as an alias of `romacs-agent-log-mode`.
  Use `romacs-agent-chat-permission-mode` to change permission mode.
- `romacs-agent--restart` commits `pending-selection`. For all other restarts
  use `romacs-agent--relaunch`.
