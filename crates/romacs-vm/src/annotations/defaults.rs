//! Lisp definitions and default property exclusions installed on first use.
pub(super) const YANK_EXCLUDED: &[&str] = &[
    "category",
    "field",
    "follow-link",
    "fontified",
    "font-lock-face",
    "help-echo",
    "intangible",
    "invisible",
    "keymap",
    "local-map",
    "mouse-face",
    "read-only",
    "yank-handler",
];

pub(super) fn annotation_definition(name: &str) -> Option<serde_json::Value> {
    Some(match name {
        "kill-region" => serde_json::json!([
            ["beg", "end", "&optional", "region"],
            ["kill-new", ["buffer-substring", "beg", "end"]],
            ["delete-region", "beg", "end"],
            "nil"
        ]),
        "kill-ring-save" => serde_json::json!([
            ["beg", "end", "&optional", "region"],
            ["kill-new", ["buffer-substring", "beg", "end"]]
        ]),
        "yank" => serde_json::json!([
            ["&optional", "arg"],
            ["setq", "this-command", ["quote", "yank"]],
            [
                "insert-for-yank",
                ["current-kill", ["if", "arg", ["1-", "arg"], 0]]
            ]
        ]),
        "insert-for-yank" => insert_for_yank(),
        "#:vm2-yank-finish" => finish_yank(),
        _ => return None,
    })
}


fn insert_for_yank() -> serde_json::Value {
    serde_json::json!([
        ["string"],
        [
            "while",
            "string",
            [
                "let",
                [
                    ["part", ["#:vm2-yank-part", "string"]],
                    ["start", ["point"]]
                ],
                ["setq", "yank-undo-function", "t"],
                [
                    "if",
                    ["aref", "part", 2],
                    ["funcall", ["aref", "part", 2], ["aref", "part", 1]],
                    ["insert", ["aref", "part", 1]]
                ],
                ["#:vm2-yank-finish", "start", ["point"], ["aref", "part", 0]],
                [
                    "setq",
                    "string",
                    [
                        "if",
                        ["aref", "part", 3],
                        ["substring", "string", ["aref", "part", 3]],
                        "nil"
                    ]
                ]
            ]
        ]
    ])
}

fn finish_yank() -> serde_json::Value {
    serde_json::json!([
        ["start", "end", "handler"],
        [
            "let",
            [[
                "exclude",
                ["if", ["car", ["cdr", ["cdr", "handler"]]], "nil", "t"]
            ]],
            [
                "when",
                "exclude",
                [
                    "dolist",
                    ["entry", "yank-handled-properties"],
                    [
                        "let",
                        [["at", "start"]],
                        [
                            "while",
                            ["<", "at", "end"],
                            [
                                "let",
                                [[
                                    "run",
                                    ["#:vm2-yank-property-run", "at", "end", ["car", "entry"]]
                                ]],
                                [
                                    "funcall",
                                    ["cdr", "entry"],
                                    ["aref", "run", 0],
                                    "at",
                                    ["aref", "run", 1]
                                ],
                                ["setq", "at", ["aref", "run", 1]]
                            ]
                        ]
                    ]
                ]
            ],
            ["#:vm2-yank-finalize", "start", "end", "handler", "exclude"]
        ]
    ])
}
