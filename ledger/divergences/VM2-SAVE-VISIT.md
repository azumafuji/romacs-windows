## Observable by a package

| # | mechanism | GNU | romacs | why |
|---|---|---|---|---|
| VM2-SAVE-VISIT | Visiting writes and saves by replacement | A handler or a callback can edit a buffer during a write and leave it marked saved. A precious save can mark the buffer saved before the rename has succeeded. | A visiting write checks the source, visit and edit tick before marking the buffer saved. A save by replacement defers that step until the rename succeeds. A newer visit can supersede the save. | An edit made after the write must still prompt for saving. A failed or interrupted replacement leaves the original file in place and the edited buffer modified. |
