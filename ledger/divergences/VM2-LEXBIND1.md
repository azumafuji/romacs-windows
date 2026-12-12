## Observable by a package

| # | mechanism | GNU | romacs | why |
|---|---|---|---|---|
| VM2-LEXBIND1 | Default dialect without a file cookie | Pinned GNU 32.0.50 defaults `lexical-binding` to nil and loads a file without a cookie dynamically (`src/lread.c`, `get_lexical_binding`). | Fresh buffers default to t. Source loads use dynamic binding for absent or nil cookies, and lexical binding for a non-nil cookie. Dynamic files load from source. | Dynamic loading makes parameters visible to `symbol-value` and `eval` in packages such as evil-evilified-state and spaceline. The fresh-buffer default still differs. | <!-- symbols: lexical-binding, special-variable-p -->
