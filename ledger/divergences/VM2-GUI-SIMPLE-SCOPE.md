## Observable by a package: scoped GUI command bootstrap

| # | Scope | GNU | VM2 | Reason / evidence |
|---|---|---|---|---|
| VM2-GUI-SIMPLE-SCOPE | GUI `--gnu-lisp` loadup | GNU's dumped image normally supplies all of simple.el. | When `simple.el` loads only partially, the GUI separately evaluates the exact source forms for the line-motion command dependency group. The report keeps the partial load result and source line for each added definition. | [`load_line_command_definitions`](../../crates/romacs-vm-gui/src/loadup.rs) supplies the commands for `C-a` and `C-e`. [Loadup tests](../../crates/romacs-vm-gui/src/loadup/tests.rs) check that existing commands survive. | <!-- symbols: move-beginning-of-line, move-end-of-line, line-move, line-move-1, line-move-visual, goal-column, track-eol, temporary-goal-column, line-move-ignore-invisible -->
