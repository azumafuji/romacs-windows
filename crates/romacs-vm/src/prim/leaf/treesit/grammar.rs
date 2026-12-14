//! Language remapping, grammar discovery, loading and the session cache.
use super::{Fault, Leaf, Out, R, Value, fixnum, native, ts};

type Grammar = (native::Language, Option<String>);

/// The languages loaded this session, by symbol name (GNU caches them for
/// the session, never closing a grammar).
static LANGUAGES: std::sync::Mutex<Vec<(String, Grammar)>> = std::sync::Mutex::new(Vec::new());

impl Leaf<'_> {
    /// `resolve_language_symbol`: LANGUAGE through `treesit-language-remap-alist`.
    pub(super) fn ts_remap(&mut self, language: Value) -> R<Value> {
        let alist = self.variable_or_nil("treesit-language-remap-alist")?;
        Ok(self.ts_assq(language, alist)?.and_then(|e| self.pair(e)).map_or(language, |(_, to)| to))
    }
    /// BASE's stem under `user-emacs-directory`'s tree-sitter/, expanded.
    fn ts_user_stem(&mut self, base: &[u8]) -> R<Vec<u8>> {
        let user = self.variable_or_nil("user-emacs-directory")?;
        let mut sub = b"tree-sitter/".to_vec();
        sub.extend_from_slice(base);
        self.ts_expand(&sub, user)
    }
    /// The library and function explicitly named for LANGUAGE.
    fn ts_grammar_override(&mut self, language: Value) -> R<Option<(Vec<u8>, Vec<u8>)>> {
        let overrides = self.variable_or_nil("treesit-load-name-override-list")?;
        for entry in self.ts_list_values(overrides) {
            let Some((lang, rest)) = self.pair(entry) else { return Err(Fault::Wrong("listp", entry)) };
            self.check_symbol(lang)?;
            if lang == language {
                let items = self.ts_list_values(rest);
                let library = items.first().copied().unwrap_or(Value::NIL);
                let function = items.get(1).copied().unwrap_or(Value::NIL);
                return Ok(Some((self.string_bytes(library)?, self.string_bytes(function)?)));
            }
        }
        Ok(None)
    }

    /// Cache only successful loads. The inner error is the Lisp data
    /// reported by `treesit-load-language-error`.
    pub(super) fn ts_load(&mut self, language: Value) -> R<std::result::Result<Grammar, Value>> {
        let name = self.symbol_name(language)?;
        if let Some((_, grammar)) = LANGUAGES.lock().unwrap().iter().find(|(n, _)| *n == name) {
            return Ok(Ok(grammar.clone()));
        }
        let loaded = self.ts_open_grammar(language, &name)?;
        if let Ok(grammar) = &loaded {
            LANGUAGES.lock().unwrap().push((name, grammar.clone()));
        }
        Ok(loaded)
    }

    fn ts_open_grammar(&mut self, language: Value, name: &str) -> R<std::result::Result<Grammar, Value>> {
        let extra = self.variable_or_nil("treesit-extra-load-path")?;
        if extra != Value::NIL && self.pair(extra).is_none() {
            return Err(Fault::Wrong("listp", extra));
        }
        let names = self.ts_grammar_override(language)?;
        let overridden = names.is_some();
        let (base, c_name) = names.unwrap_or_else(|| (
            format!("libtree-sitter-{name}").into_bytes(),
            format!("tree_sitter_{}", name.replace('-', "_")).into_bytes(),
        ));
        let mut stems = Vec::new();
        for dir in self.ts_list_values(extra) {
            stems.push(self.ts_expand(&base, dir)?);
        }
        stems.push(self.ts_user_stem(&base)?);
        let suffixes = self.variable_or_nil("dynamic-library-suffixes")?;
        let suffixes: Vec<Vec<u8>> = self.ts_list_values(suffixes).into_iter().filter_map(|s| self.string_bytes(s).ok()).collect();
        let mut errors = Vec::new();
        let mut opened = native::open_first(&stems, &suffixes, &mut errors);
        // Try bundled grammars between user and system directories,
        // unless the user named another library (VM2-TREESIT-BUNDLED).
        if opened.is_none() && !overridden
            && let Some(grammar) = ts::bundled_grammars().iter().find(|g| g.name == name)
        {
            let lang = native::Language::from_function(grammar.language);
            let file = crate::host::current_exe().ok().map(|p| p.to_string_lossy().into_owned());
            if lang.compatible() {
                return Ok(Ok((lang, file)));
            }
        }
        if opened.is_none() {
            opened = native::open_first(std::slice::from_ref(&base), &suffixes, &mut errors);
        }
        let Some((handle, library)) = opened else {
            let mut data = vec![self.intern("not-found")];
            for message in errors {
                data.push(self.make_string(message.into_bytes(), false));
            }
            return Ok(Err(self.list(&data)));
        };
        Ok(self.ts_dynamic_grammar(handle, &library, &c_name))
    }

    /// Resolve the grammar's exported function and check its ABI before caching.
    fn ts_dynamic_grammar(&mut self, handle: native::Library, library: &[u8], c_name: &[u8]) -> std::result::Result<Grammar, Value> {
        let (lang, file) = native::language_symbol(handle, c_name).map_err(|message| {
            let data = [self.intern("symbol-error"), self.make_string(message.into_bytes(), false)];
            self.list(&data)
        })?;
        if !lang.compatible() {
            let library = String::from_utf8_lossy(library);
            let message = format!("{library}'s ABI version is {}, but supported versions are {}-{}", lang.abi_version(), native::MIN_ABI_VERSION, native::ABI_VERSION);
            let data = [self.intern("language-grammar-version-mismatch"), self.string(&message)];
            return Err(self.list(&data));
        }
        Ok((lang, file))
    }

    /// `Fexpand_file_name` of NAME (bytes) under DIR, as host bytes.
    fn ts_expand(&mut self, name: &[u8], dir: Value) -> R<Vec<u8>> {
        let name = self.make_string(name.to_vec(), false);
        let expanded = self.vm.expand_file_name_legacy(name, dir).map_err(Fault::Error)?;
        self.file_name_bytes(expanded)
    }
    /// The grammar of LANGUAGE or its load error.
    pub(super) fn ts_language(&mut self, language: Value) -> R<native::Language> {
        match self.ts_load(language)? {
            Ok((lang, _)) => Ok(lang),
            Err(data) => {
                let condition = self.intern("treesit-load-language-error");
                Err(Fault::Signal(condition, data))
            }
        }
    }

    pub(crate) fn ts_language_available_p(&mut self, language: Value, detail: Value) -> Out {
        self.check_symbol(language)?;
        Ok(match (self.ts_load(language)?, detail == Value::NIL) {
            (Ok(_), true) => Value::TRUE,
            (Ok(_), false) => self.cons(Value::TRUE, Value::NIL),
            (Err(_), true) => Value::NIL,
            (Err(data), false) => self.cons(Value::NIL, data),
        })
    }
    pub(crate) fn ts_language_abi_version(&mut self, language: Value) -> Out {
        self.check_symbol(language)?;
        Ok(match self.ts_load(language)? {
            Ok((lang, _)) => fixnum(i64::from(lang.abi_version())),
            Err(_) => Value::NIL,
        })
    }
    /// The grammars linked into the executable (VM2-TREESIT-BUNDLED), each
    /// (:name LANGUAGE :url URL :commit COMMIT :abi VERSION), LANGUAGE a symbol.
    pub(crate) fn ts_bundled_grammars(&mut self) -> Out {
        let keys = [self.intern(":name"), self.intern(":url"), self.intern(":commit"), self.intern(":abi")];
        let mut out = Vec::new();
        for grammar in ts::bundled_grammars() {
            let abi = native::Language::from_function(grammar.language).abi_version();
            let plist = [keys[0], self.intern(grammar.name), keys[1], self.string(grammar.url),
                         keys[2], self.string(grammar.commit), keys[3], fixnum(i64::from(abi))];
            out.push(self.list(&plist));
        }
        Ok(self.list(&out))
    }
    pub(crate) fn ts_grammar_location(&mut self, language: Value) -> Out {
        self.check_symbol(language)?;
        Ok(match self.ts_load(language)? {
            Ok((_, Some(file))) => {
                // DECODE_FILE of the grammar's file name.
                let bytes = file.as_bytes();
                if bytes.is_ascii() { self.make_string(bytes.to_vec(), false) } else { self.make_string(crate::text::octets_as_multibyte(bytes).0, true) }
            }
            _ => Value::NIL,
        })
    }
}
