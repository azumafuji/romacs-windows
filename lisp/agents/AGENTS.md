# lisp/agents

Agent sessions, chat and board, harness drivers and the MCP bridge.

## Boundary

- Outside this directory, read sessions through the stable, autoloaded
  `romacs-agent-api.el`. Keep private `--` functions here.
- Keep imports acyclic. `romacs-agent.el` wires up the package.
  - `romacs-agent-session.el` starts and stops sessions. Plan and permission
    changes live in `romacs-agent-actions.el`.
  - Chat in `romacs-agent-log.el` loads core → blocks → render → source → draft.
- For a restored message, `romacs-agent-store.el` reads the saved queue.
  `romacs-agent-events.el` checks delivery using the old SQLite store
  and `romacs-agent-journal-file.el`. `romacs-agent-fold.el` restores
  the messages still waiting.
- For a child result, `romacs-agent-wake.el` decides when to wake the parent.
  `romacs-agent-tools--flush` batches results. In `romacs-agent-queue.el`,
  `romacs-agent--admit` queues the item and `romacs-agent--next-item`
  chooses the next message. `romacs-agent-delivery.el` checks whether
  the harness can take it.
- For a client request, find the method in `romacs-agent-service.el`.
  `lisp/agents/service/` handles peers, paging, lists, subscriptions,
  history, catalog and commands. The wire format is in `doc/agent-protocol.org`.
- For a tool call, start at `romacs-mcp.el` for listening and admission,
  `romacs-mcp-protocol.el` for dispatch or `romacs-mcp-peer.el` for replies.
  `romacs-agent-calls.el` records outcomes for retries after a restart.
- Keep domain bridges outside the session layers. Register context lazily
  with `romacs-agent-register-context-provider` and text rows with `romacs-agent-rows-define`.

## Contracts

- Each driver (e.g. `romacs-agent-codex.el`) owns its options and calls
  `romacs-agent-define-harness`. Decode records purely with `:decode` and
  `:decode-context`. Add a glyph in
  `romacs-agent-glyphs.el` and require the driver in `romacs-agent-session.el`.
  Workers discover it through `romacs-agent--driver-features`.
- Run hooks through `romacs-agent--run-hook` so draft admission can defer observers.
- Floating drafts live in `romacs-agent-composer.el`. Use the helpers in
  `romacs-agent-log-draft.el` to read (`romacs-agent-log--draft-raw`) or
  edit (`romacs-agent-log--edit-draft`) any draft.
- Keep full reasoning text in the buffer. Fold it with `buffer-invisibility-spec`
  in `romacs-agent-log-blocks.el` (summary, full or hide).
- Read the harness log through its driver. Keep the old SQLite store read-only.
  Romacs owns the answers, messages, queue and titles.

## Tests

- Run `make check-romacs-agent` or `tools/test-ert --module romacs-agent`.
- `romacs-agent-delegate-tests.el` exercises wakes during a busy turn,
  including delivery after the turn ends.
- See `romacs-agent-submit-admission-tests.el` for hooks and
  `romacs-agent-log-golden-tests.el` for transcript properties.

## Traps

- Desktop restore needs `romacs-agent-chat-mode` as an alias of `romacs-agent-log-mode`.
  Use `romacs-agent-chat-permission-mode` to change permission mode.
- `romacs-agent--restart` commits `pending-selection`. For all other restarts
  use `romacs-agent--relaunch`.
