//! Legacy primitive ordinals in executable images. Keep this order, even
//! for retired names. Each row gives the Lisp name and its (minimum,
//! maximum) argument counts. None means unbounded.
//! New primitives use `defsubr!` in `src/prims/`.
macro_rules! legacy {
    ($($variant:ident = $name:literal, $arity:expr;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(usize)]
        pub(crate) enum Primitive { $($variant,)+ }
        pub(crate) const PRIMITIVES: &[(&str, Primitive)] = &[$(($name, Primitive::$variant),)+];
        impl Primitive {
            pub(crate) fn arity(self) -> (usize, Option<usize>) {
                const ARITIES: &[(u8, Option<u8>)] = &[$($arity,)+];
                let (min, max) = ARITIES[self as usize];
                (usize::from(min), max.map(usize::from))
            }
        }
    };
}

pub(crate) const PRIMITIVES_FILE: &str = file!();

/// The gap probe names a primitive by its ordinal.
pub(crate) fn legacy_primitive_name(primitive: Primitive) -> &'static str {
    PRIMITIVES[primitive as usize].0
}

legacy! {
    Add = "+", (0, None);
    Div = "/", (1, None);
    Abs = "abs", (1, Some(1));
    Sub = "-", (0, None);
    Mul = "*", (0, None);
    Less = "<", (1, None);
    Equal = "=", (1, None);
    Inc = "1+", (1, Some(1));
    Dec = "1-", (1, Some(1));
    Cons = "cons", (2, Some(2));
    Car = "car", (1, Some(1));
    Cdr = "cdr", (1, Some(1));
    Length = "length", (1, Some(1));
    Nreverse = "nreverse", (1, Some(1));
    Apply = "apply", (1, None);
    Throw = "throw", (2, Some(2));
    Signal = "signal", (1, Some(2));
    Vector = "vector", (0, None);
    Aref = "aref", (2, Some(2));
    Aset = "aset", (3, Some(3));
    CopySequence = "copy-sequence", (1, Some(1));
    Assq = "assq", (2, Some(2));
    Setcar = "setcar", (2, Some(2));
    Setcdr = "setcdr", (2, Some(2));
    // The storage kernel under `insert' (prims/insdel.rs), which runs no hooks.
    Insert = "#:vm2-insert", (0, None);
    // The storage kernel under `delete-region' (prims/insdel.rs), which runs no hooks.
    DeleteRegion = "#:vm2-delete-region", (2, Some(2));
    Substring = "buffer-substring-no-properties", (2, Some(2));
    SearchForward = "search-forward", (1, Some(4));
    Narrow = "narrow-to-region", (2, Some(2));
    Widen = "widen", (0, Some(0));
    CharToByte = "position-bytes", (1, Some(1));
    ByteToChar = "byte-to-position", (1, Some(1));
    GetProperty = "get-text-property", (2, Some(3));
    SetMultibyte = "set-buffer-multibyte", (1, Some(1));
    BufferString = "buffer-string", (0, Some(0));
    ByteString = "unibyte-string", (0, None);
    EncodeUtf8 = "string-as-unibyte", (1, Some(1));
    DecodeUtf8 = "string-as-multibyte", (1, Some(1));
    StringToBytes = "string-to-unibyte", (1, Some(1));
    IsMultibyte = "multibyte-string-p", (1, Some(1));
    InsertFileBytes = "insert-file-contents-literally", (1, Some(1));
    EncodeBufferUtf8 = "buffer-encode-utf8", (0, Some(0));
    DecodeBufferUtf8 = "buffer-decode-utf8", (0, Some(0));
    ProcessLines = "process-lines", (1, None);
    Format = "format", (1, None);
    CacheStats = "eval-cache-stats", (0, Some(0));
    CacheClear = "eval-cache-clear", (0, Some(0));
    CacheEntries = "eval-cache-entries", (0, Some(0));
    Load = "load", (1, Some(5));
    Require = "require", (1, Some(3));
    Eval = "#:vm2-eval", (1, Some(2)); // T2 defsubr now (prims/eval.rs); the ordinal stays.
    // `provide' is a T2 defsubr (prims/provide.rs) so it can run load hooks;
    // the row stays because legacy primitive references are table ordinals.
    Provide = "#:vm2-provide", (1, Some(2));
    Featurep = "featurep", (1, Some(2));
    Message = "#:vm2-message", (1, None); // T2 defsubr now (prims/message.rs); the ordinal stays.
    List = "list", (0, None);
    Member = "member", (2, Some(2));
    Nth = "nth", (2, Some(2));
    Stringp = "stringp", (1, Some(1));
    Null = "null", (1, Some(1));
    Nconc = "#:vm2-nconc", (0, None); // T1 defsubr now (prims/fns_seq.rs); the ordinal stays.
    // T2 defsubrs (prims/expand_file_name.rs, prims/filesave.rs) so they can
    // call file name handlers; the rows stay because legacy primitive
    // references are table ordinals.
    ExpandFileName = "#:vm2-expand-file-name", (1, Some(2));
    FileDirectoryP = "#:vm2-file-directory-p", (1, Some(1));
    Max = "max", (1, None);
    Boundp = "boundp", (1, Some(1));
    Defalias = "defalias", (2, Some(3));
    Get = "get", (2, Some(2));
    Put = "put", (3, Some(3));
    BareSymbol = "#:vm2-bare-symbol", (1, Some(1)); // T1 defsubr now (prims/symbol_with_pos.rs); the ordinal stays.
    Eq = "eq", (2, Some(2));
    Memq = "memq", (2, Some(2));
    RawPropertiesAt = "text-properties-at", (1, Some(2));
    GetCharProperty = "get-char-property", (2, Some(3));
    BufferSubstring = "buffer-substring", (2, Some(2));
    // The storage kernel under `insert-and-inherit' (prims/insdel.rs), which runs no hooks.
    InsertInherit = "#:vm2-insert-and-inherit", (0, None);
    KillNew = "kill-new", (1, Some(2));
    CurrentKill = "current-kill", (1, Some(2));
    YankPart = "#:vm2-yank-part", (1, Some(1));
    YankFinalize = "#:vm2-yank-finalize", (4, Some(4));
    YankPropertyRun = "#:vm2-yank-property-run", (3, Some(3));
    YankFontLockFace = "yank-handle-font-lock-face-property", (3, Some(3));
    YankCategory = "yank-handle-category-property", (3, Some(3));
    MakeMarker = "make-marker", (0, Some(0));
    SetMarker = "set-marker", (2, Some(3));
    CopyMarker = "copy-marker", (0, Some(2));
    MarkerPosition = "marker-position", (1, Some(1));
    MarkerBuffer = "marker-buffer", (1, Some(1));
    MarkerInsertionType = "marker-insertion-type", (1, Some(1));
    SetMarkerInsertionType = "set-marker-insertion-type", (2, Some(2));
    // The storage kernel under `insert-before-markers' (prims/insdel.rs), which runs no hooks.
    InsertBeforeMarkers = "#:vm2-insert-before-markers", (0, None);
    MakeOverlay = "make-overlay", (2, Some(5));
    MoveOverlay = "move-overlay", (3, Some(4));
    DeleteOverlay = "delete-overlay", (1, Some(1));
    OverlayStart = "overlay-start", (1, Some(1));
    OverlayEnd = "overlay-end", (1, Some(1));
    OverlayGet = "overlay-get", (2, Some(2));
    OverlayPut = "overlay-put", (3, Some(3));
    OverlaysAt = "overlays-at", (1, Some(2));
    OverlaysIn = "overlays-in", (2, Some(2));
    NextOverlayChange = "next-overlay-change", (1, Some(1));
    RemoveOverlays = "remove-overlays", (0, Some(4));
    Consp = "consp", (1, Some(1));
    CarSafe = "car-safe", (1, Some(1));
    Symbolp = "symbolp", (1, Some(1));
    DefineError = "define-error", (2, Some(3));
    ErrorMessage = "error-message-string", (1, Some(1));
    // The hash primitives are a contiguous range (hash.rs).
    MakeHashTable = "make-hash-table", (0, None);
    Gethash = "gethash", (2, Some(3));
    Puthash = "puthash", (3, Some(3));
    Remhash = "remhash", (2, Some(2));
    Clrhash = "clrhash", (1, Some(1));
    HashTableCount = "hash-table-count", (1, Some(1));
    HashTableP = "hash-table-p", (1, Some(1));
    HashTableTest = "hash-table-test", (1, Some(1));
    HashTableSize = "hash-table-size", (1, Some(1));
    HashTableWeakness = "hash-table-weakness", (1, Some(1));
    HashTableRehashSize = "hash-table-rehash-size", (1, Some(1));
    HashTableRehashThreshold = "hash-table-rehash-threshold", (1, Some(1));
    CopyHashTable = "copy-hash-table", (1, Some(1));
    DefineHashTableTest = "define-hash-table-test", (3, Some(3));
    HashTableKeys = "hash-table-keys", (1, Some(1));
    HashTableValues = "hash-table-values", (1, Some(1));
    HashTableContainsP = "hash-table-contains-p", (2, Some(2));
    HashNext = "#:vm2-hash-next", (2, Some(2));
    HashKeyAt = "#:vm2-hash-key", (2, Some(2));
    HashValueAt = "#:vm2-hash-value", (2, Some(2));
    Integerp = "integerp", (1, Some(1));
    Fixnump = "fixnump", (1, Some(1));
    Bignump = "bignump", (1, Some(1));
    LookingAt = "looking-at", (1, Some(2));
    StringMatch = "string-match", (2, Some(4));
    MatchString = "match-string", (1, Some(2));
    MatchBeginning = "match-beginning", (1, Some(1));
    MatchEnd = "match-end", (1, Some(1));
    MatchData = "match-data", (0, Some(3));
    ReSearchForward = "re-search-forward", (1, Some(4));
    ReSearchBackward = "re-search-backward", (1, Some(4));
    PosixLookingAt = "posix-looking-at", (1, Some(2));
    PosixStringMatch = "posix-string-match", (2, Some(4));
    PosixSearchForward = "posix-search-forward", (1, Some(4));
    PosixSearchBackward = "posix-search-backward", (1, Some(4));
    SyntaxTable = "syntax-table", (0, Some(0));
    StandardSyntaxTable = "standard-syntax-table", (0, Some(0));
    CopySyntaxTable = "copy-syntax-table", (0, Some(1));
    SetSyntaxTable = "set-syntax-table", (1, Some(1));
    ModifySyntaxEntry = "modify-syntax-entry", (2, Some(3));
    DisplayDefineFace = "#:vm2-defface", (2, Some(2));
    SelectedWindow = "selected-window", (0, Some(0));
    SelectedFrame = "selected-frame", (0, Some(0));
    WindowBuffer = "window-buffer", (0, Some(1));
    WindowStart = "window-start", (0, Some(1));
    WindowPoint = "window-point", (0, Some(1));
    FramePixelWidth = "frame-pixel-width", (0, Some(1));
    FramePixelHeight = "frame-pixel-height", (0, Some(1));
    Fset = "fset", (2, Some(2));
    WindowVscroll = "window-vscroll", (0, Some(2));
    SetWindowVscroll = "set-window-vscroll", (2, Some(4));
    DisplayError = "error", (1, None);
    DeleteWindowInternal = "delete-window-internal", (1, Some(1));
    FrameSelectedWindow = "frame-selected-window", (0, Some(1));
    MinibufferWindow = "minibuffer-window", (0, Some(1));
    SetWindowMargins = "set-window-margins", (2, Some(3));
    SetWindowParameter = "set-window-parameter", (3, Some(3));
    SetWindowPoint = "set-window-point", (2, Some(2));
    SetWindowStart = "set-window-start", (2, Some(3));
    WindowTotalHeight = "window-total-height", (0, Some(2));
    SplitWindowInternal = "split-window-internal", (4, Some(5));
    WindowResizeApply = "window-resize-apply", (0, Some(2));
    SetWindowNewPixel = "set-window-new-pixel", (2, Some(3));
    WindowNewPixel = "window-new-pixel", (0, Some(1));
    WindowParent = "window-parent", (0, Some(1));
    WindowNextSibling = "window-next-sibling", (0, Some(1));
    WindowPrevSibling = "window-prev-sibling", (0, Some(1));
    WindowChild = "window-child", (0, Some(1));
    FrameRootWindow = "frame-root-window", (0, Some(1));
    Windowp = "windowp", (1, Some(1));
    WindowLiveP = "window-live-p", (1, Some(1));
    WindowParameter = "window-parameter", (2, Some(2));
    WindowParameters = "window-parameters", (0, Some(1));
    WindowMargins = "window-margins", (0, Some(1));
    WindowPixelWidth = "window-pixel-width", (0, Some(1));
    WindowPixelHeight = "window-pixel-height", (0, Some(1));
    WindowTotalWidth = "window-total-width", (0, Some(2));
    DefineKey = "define-key", (3, Some(4));
    MakeSparseKeymap = "make-sparse-keymap", (0, Some(1));
    Keymapp = "keymapp", (1, Some(1));
    // `lookup-key' is a T2 subr (prims/keymap.rs) so menu filters can run.
    LookupKey = "#:vm2-lookup-key", (2, Some(3));
    GlobalSetKey = "global-set-key", (2, Some(2));
    CurrentGlobalMap = "current-global-map", (0, Some(0));
    UseLocalMap = "use-local-map", (1, Some(1));
    Kbd = "kbd", (1, Some(1));
    MakeObsolete = "make-obsolete", (3, Some(3));
    MakeObsoleteVariable = "make-obsolete-variable", (3, Some(4));
    SetAdvertisedCallingConvention = "set-advertised-calling-convention", (3, Some(3));
    SymbolValue = "symbol-value", (1, Some(1));
    SpecialVariableP = "special-variable-p", (1, Some(1));
    MakeVariableBufferLocal = "make-variable-buffer-local", (1, Some(1));
    CustomVariableP = "custom-variable-p", (1, Some(1));
    DefvarBoundp = "#:vm2-defvar-boundp", (1, Some(1));
    DefvarSetDefault = "#:vm2-defvar-set-default", (2, Some(2));
    DefvarFileLocal = "#:vm2-defvar-file-local", (1, Some(1));
    DeepEqual = "equal", (2, Some(2));
    Min = "min", (1, None);
    Append = "append", (0, None);
    GetBuffer = "get-buffer", (1, Some(1));
    SwitchToBuffer = "switch-to-buffer", (1, Some(3));
    EmacsLispMode = "emacs-lisp-mode", (0, Some(0));
    MenuBarMode = "menu-bar-mode", (0, Some(1));
    ForceModeLineUpdate = "force-mode-line-update", (0, Some(1));
    LocateLibrary = "locate-library", (1, Some(4));
    Daemonp = "daemonp", (0, Some(0));
    DaemonInitialized = "daemon-initialized", (0, Some(0));
    Fboundp = "fboundp", (1, Some(1));
    Set = "set", (2, Some(2));
    Makunbound = "makunbound", (1, Some(1));
    MakeLocalVariable = "make-local-variable", (1, Some(1));
    TempBuffer = "#:vm2-temp-buffer", (0, Some(1));
    AutoloadDoLoad = "autoload-do-load", (1, Some(3));
    ReadHostEvent = "romacs--read-host-event", (0, Some(2));
    FormatModeLine = "format-mode-line", (1, Some(4));
    Macroexpand = "macroexpand", (1, Some(2));
    ClosureMetadata = "#:vm2-closure-metadata", (6, Some(6));
    ClosureDocument = "#:vm2-closure-document", (2, Some(3));
    MakeInterpretedClosure = "make-interpreted-closure", (3, Some(5));
    SearchBackward = "search-backward", (1, Some(4));
    EvalToplevel = "romacs--eval-toplevel", (3, Some(3));
}

impl Primitive {
    pub(crate) fn accepts(self, argc: usize) -> bool {
        let (min, max) = self.arity();
        argc >= min && max.is_none_or(|limit| argc <= limit)
    }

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
            let bounds = crate::prim::arity(p.value());
            assert!(bounds.is_some_and(|(min, max)| max.is_none_or(|limit| min <= limit)), "{name}");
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
