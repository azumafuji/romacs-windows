## Observable by a package

| ID | Area | GNU behavior | Romacs behavior |
| --- | --- | --- | --- |
| VM2-BCALL1 | Function cell lookup during argument evaluation | GNU byte code reads the function cell after evaluating arguments (`src/bytecode.c`, Bcall). The interpreter reads it first. | A known ordinary call sees a change made by its arguments. A source call whose head was undefined at compilation waits until reached and checks the head first. If still undefined it signals `void-function` without argument effects. Compiled artifacts retain byte-code order. | This keeps late macro arguments intact and lets ordinary calls use direct dispatch. See `crates/romacs-vm/tests/call_heads.rs` and VM2-RESIDUAL-MACRO. | <!-- symbols: fset, defalias, advice-add, cl-letf, void-function, funcall -->
