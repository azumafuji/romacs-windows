## Observable by a package

| # | mechanism | GNU | romacs | why |
|---|---|---|---|---|
| VM2-ORG-FILE-DRAWER | Org startup visibility | `org-startup-folded` defaults to `showeverything`. Applying subtree visibility to a file property can signal before the first heading. | Romacs interactive defaults select `nofold`. Built-in presentation shows a folded leading property drawer as an ellipsis. Only headings own subtree visibility. | Keep the document open and file IDs folded. TAB reveals editable text. Explicit `#+startup: showeverything` wins. See `org-presentation-edit-file-properties`. | <!-- symbols: org-startup-folded, org-cycle-set-visibility-according-to-property, org-fontify-drawers -->
