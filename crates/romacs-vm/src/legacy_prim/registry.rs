//! Legacy primitive ordinals in executable images. Keep this order, even
//! for retired names. New primitives use `defsubr!` in `src/prims/`.
macro_rules! legacy {
    ($($variant:ident = $name:literal,)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(usize)]
        pub(crate) enum Primitive { $($variant,)+ }
        pub(crate) const PRIMITIVES: &[(&str, Primitive)] = &[$(($name, Primitive::$variant),)+];
    };
}

pub(crate) const PRIMITIVES_FILE: &str = file!();

/// The gap probe names a primitive by its ordinal.
pub(crate) fn legacy_primitive_name(primitive: Primitive) -> &'static str {
    PRIMITIVES[primitive as usize].0
}

legacy! {
    Add = "+",
    Div = "/",
    Abs = "abs",
    Sub = "-",
    Mul = "*",
    Less = "<",
    Equal = "=",
    Inc = "1+",
    Dec = "1-",
    Cons = "cons",
    Car = "car",
    Cdr = "cdr",
    Length = "length",
    Nreverse = "nreverse",
    Apply = "apply",
    Throw = "throw",
    Signal = "signal",
    Vector = "vector",
    Aref = "aref",
    Aset = "aset",
    CopySequence = "copy-sequence",
    Assq = "assq",
    Setcar = "setcar",
    Setcdr = "setcdr",
    // The storage kernel under `insert' (prims/insdel.rs), which runs no hooks.
    Insert = "#:vm2-insert",
    // The storage kernel under `delete-region' (prims/insdel.rs), which runs no hooks.
    DeleteRegion = "#:vm2-delete-region",
    Substring = "buffer-substring-no-properties",
    SearchForward = "search-forward",
    Narrow = "narrow-to-region",
    Widen = "widen",
    CharToByte = "position-bytes",
    ByteToChar = "byte-to-position",
    GetProperty = "get-text-property",
    SetMultibyte = "set-buffer-multibyte",
    BufferString = "buffer-string",
    ByteString = "unibyte-string",
    EncodeUtf8 = "string-as-unibyte",
    DecodeUtf8 = "string-as-multibyte",
    StringToBytes = "string-to-unibyte",
    IsMultibyte = "multibyte-string-p",
    InsertFileBytes = "insert-file-contents-literally",
    EncodeBufferUtf8 = "buffer-encode-utf8",
    DecodeBufferUtf8 = "buffer-decode-utf8",
    ProcessLines = "process-lines",
    Format = "format",
    CacheStats = "eval-cache-stats",
    CacheClear = "eval-cache-clear",
    CacheEntries = "eval-cache-entries",
    Load = "load",
    Require = "require",
    Eval = "#:vm2-eval", // T2 defsubr now (prims/eval.rs); the ordinal stays.
    // `provide' is a T2 defsubr (prims/provide.rs) so it can run load hooks;
    // the row stays because legacy primitive references are table ordinals.
    Provide = "#:vm2-provide",
    Featurep = "featurep",
    Message = "#:vm2-message", // T2 defsubr now (prims/message.rs); the ordinal stays.
    List = "list",
    Member = "member",
    Nth = "nth",
    Stringp = "stringp",
    Null = "null",
    Nconc = "#:vm2-nconc", // T1 defsubr now (prims/fns_seq.rs); the ordinal stays.
    // T2 defsubrs (prims/expand_file_name.rs, prims/filesave.rs) so they can
    // call file name handlers; the rows stay because legacy primitive
    // references are table ordinals.
    ExpandFileName = "#:vm2-expand-file-name",
    FileDirectoryP = "#:vm2-file-directory-p",
    Max = "max",
    Boundp = "boundp",
    Defalias = "defalias",
    Get = "get",
    Put = "put",
    BareSymbol = "#:vm2-bare-symbol", // T1 defsubr now (prims/symbol_with_pos.rs); the ordinal stays.
    Eq = "eq",
    Memq = "memq",
    RawPropertiesAt = "text-properties-at",
    GetCharProperty = "get-char-property",
    BufferSubstring = "buffer-substring",
    // The storage kernel under `insert-and-inherit' (prims/insdel.rs), which runs no hooks.
    InsertInherit = "#:vm2-insert-and-inherit",
    KillNew = "kill-new",
    CurrentKill = "current-kill",
    YankPart = "#:vm2-yank-part",
    YankFinalize = "#:vm2-yank-finalize",
    YankPropertyRun = "#:vm2-yank-property-run",
    YankFontLockFace = "yank-handle-font-lock-face-property",
    YankCategory = "yank-handle-category-property",
    MakeMarker = "make-marker",
    SetMarker = "set-marker",
    CopyMarker = "copy-marker",
    MarkerPosition = "marker-position",
    MarkerBuffer = "marker-buffer",
    MarkerInsertionType = "marker-insertion-type",
    SetMarkerInsertionType = "set-marker-insertion-type",
    // The storage kernel under `insert-before-markers' (prims/insdel.rs), which runs no hooks.
    InsertBeforeMarkers = "#:vm2-insert-before-markers",
    MakeOverlay = "make-overlay",
    MoveOverlay = "move-overlay",
    DeleteOverlay = "delete-overlay",
    OverlayStart = "overlay-start",
    OverlayEnd = "overlay-end",
    OverlayGet = "overlay-get",
    OverlayPut = "overlay-put",
    OverlaysAt = "overlays-at",
    OverlaysIn = "overlays-in",
    NextOverlayChange = "next-overlay-change",
    RemoveOverlays = "remove-overlays",
    Consp = "consp",
    CarSafe = "car-safe",
    Symbolp = "symbolp",
    DefineError = "define-error",
    ErrorMessage = "error-message-string",
    // The hash primitives are a contiguous range (hash.rs).
    MakeHashTable = "make-hash-table",
    Gethash = "gethash",
    Puthash = "puthash",
    Remhash = "remhash",
    Clrhash = "clrhash",
    HashTableCount = "hash-table-count",
    HashTableP = "hash-table-p",
    HashTableTest = "hash-table-test",
    HashTableSize = "hash-table-size",
    HashTableWeakness = "hash-table-weakness",
    HashTableRehashSize = "hash-table-rehash-size",
    HashTableRehashThreshold = "hash-table-rehash-threshold",
    CopyHashTable = "copy-hash-table",
    DefineHashTableTest = "define-hash-table-test",
    HashTableKeys = "hash-table-keys",
    HashTableValues = "hash-table-values",
    HashTableContainsP = "hash-table-contains-p",
    HashNext = "#:vm2-hash-next",
    HashKeyAt = "#:vm2-hash-key",
    HashValueAt = "#:vm2-hash-value",
    Integerp = "integerp",
    Fixnump = "fixnump",
    Bignump = "bignump",
    LookingAt = "looking-at",
    StringMatch = "string-match",
    MatchString = "match-string",
    MatchBeginning = "match-beginning",
    MatchEnd = "match-end",
    MatchData = "match-data",
    ReSearchForward = "re-search-forward",
    ReSearchBackward = "re-search-backward",
    PosixLookingAt = "posix-looking-at",
    PosixStringMatch = "posix-string-match",
    PosixSearchForward = "posix-search-forward",
    PosixSearchBackward = "posix-search-backward",
    SyntaxTable = "syntax-table",
    StandardSyntaxTable = "standard-syntax-table",
    CopySyntaxTable = "copy-syntax-table",
    SetSyntaxTable = "set-syntax-table",
    ModifySyntaxEntry = "modify-syntax-entry",
    DisplayDefineFace = "#:vm2-defface",
    SelectedWindow = "selected-window",
    SelectedFrame = "selected-frame",
    WindowBuffer = "window-buffer",
    WindowStart = "window-start",
    WindowPoint = "window-point",
    FramePixelWidth = "frame-pixel-width",
    FramePixelHeight = "frame-pixel-height",
    Fset = "fset",
    WindowVscroll = "window-vscroll",
    SetWindowVscroll = "set-window-vscroll",
    DisplayError = "error",
    DeleteWindowInternal = "delete-window-internal",
    FrameSelectedWindow = "frame-selected-window",
    MinibufferWindow = "minibuffer-window",
    SetWindowMargins = "set-window-margins",
    SetWindowParameter = "set-window-parameter",
    SetWindowPoint = "set-window-point",
    SetWindowStart = "set-window-start",
    WindowTotalHeight = "window-total-height",
    SplitWindowInternal = "split-window-internal",
    WindowResizeApply = "window-resize-apply",
    SetWindowNewPixel = "set-window-new-pixel",
    WindowNewPixel = "window-new-pixel",
    WindowParent = "window-parent",
    WindowNextSibling = "window-next-sibling",
    WindowPrevSibling = "window-prev-sibling",
    WindowChild = "window-child",
    FrameRootWindow = "frame-root-window",
    Windowp = "windowp",
    WindowLiveP = "window-live-p",
    WindowParameter = "window-parameter",
    WindowParameters = "window-parameters",
    WindowMargins = "window-margins",
    WindowPixelWidth = "window-pixel-width",
    WindowPixelHeight = "window-pixel-height",
    WindowTotalWidth = "window-total-width",
    DefineKey = "define-key",
    MakeSparseKeymap = "make-sparse-keymap",
    Keymapp = "keymapp",
    // `lookup-key' is a T2 subr (prims/keymap.rs) so menu filters can run.
    LookupKey = "#:vm2-lookup-key",
    GlobalSetKey = "global-set-key",
    CurrentGlobalMap = "current-global-map",
    UseLocalMap = "use-local-map",
    Kbd = "kbd",
    MakeObsolete = "make-obsolete",
    MakeObsoleteVariable = "make-obsolete-variable",
    SetAdvertisedCallingConvention = "set-advertised-calling-convention",
    SymbolValue = "symbol-value",
    SpecialVariableP = "special-variable-p",
    MakeVariableBufferLocal = "make-variable-buffer-local",
    CustomVariableP = "custom-variable-p",
    DefvarBoundp = "#:vm2-defvar-boundp",
    DefvarSetDefault = "#:vm2-defvar-set-default",
    DefvarFileLocal = "#:vm2-defvar-file-local",
    DeepEqual = "equal",
    Min = "min",
    Append = "append",
    GetBuffer = "get-buffer",
    SwitchToBuffer = "switch-to-buffer",
    EmacsLispMode = "emacs-lisp-mode",
    MenuBarMode = "menu-bar-mode",
    ForceModeLineUpdate = "force-mode-line-update",
    LocateLibrary = "locate-library",
    Daemonp = "daemonp",
    DaemonInitialized = "daemon-initialized",
    Fboundp = "fboundp",
    Set = "set",
    Makunbound = "makunbound",
    MakeLocalVariable = "make-local-variable",
    TempBuffer = "#:vm2-temp-buffer",
    AutoloadDoLoad = "autoload-do-load",
    ReadHostEvent = "romacs--read-host-event",
    FormatModeLine = "format-mode-line",
    Macroexpand = "macroexpand",
    ClosureMetadata = "#:vm2-closure-metadata",
    ClosureDocument = "#:vm2-closure-document",
    MakeInterpretedClosure = "make-interpreted-closure",
    SearchBackward = "search-backward",
    EvalToplevel = "romacs--eval-toplevel",
}

impl Primitive {
    /// Tag 6 uses the legacy ordinal directly. Generated primitives start
    /// after the last legacy row (see `prim::descriptor`).
    pub(crate) const fn value(self) -> crate::Value {
        crate::Value::reference(self as usize, 6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tag-6 payload is both a table index and an enum discriminant.
    #[test]
    fn legacy_rows_are_aligned_with_their_enum_ordinals() {
        for (index, (name, p)) in PRIMITIVES.iter().enumerate() {
            assert_eq!(*p as usize, index, "PRIMITIVES row {index} ({name}) is not variant ordinal {index}");
            assert_eq!(p.value(), crate::Value::reference(index, 6));
            assert_eq!(crate::prim::legacy(p.value()), Some(*p));
            assert_eq!(crate::prim::name(p.value()), Some(*name));
        }
    }

    /// The build's independent scan must find every variant in declaration
    /// order, and help must jump to that variant's own source line.
    #[test]
    fn every_legacy_variant_has_its_row() {
        let lines: Vec<_> = include_str!("registry.rs").lines().collect();
        let sites = crate::prim::LEGACY_SITES;
        assert!(sites.len() > 200, "parsed only {} variants", sites.len());
        assert_eq!(sites.len(), PRIMITIVES.len());
        for (&line, (name, variant)) in sites.iter().zip(PRIMITIVES) {
            let declaration = format!("{variant:?} = {name:?},");
            assert!(lines[line as usize - 1].trim().starts_with(&declaration), "{declaration}");
        }
    }
}
