use super::{Fault, Leaf, Out, Value, Vm, data, hash};

impl Leaf<'_> {
    pub(crate) fn file_system_bytes(path: &str) -> std::io::Result<[i128; 3]> {
        let path = std::ffi::CString::new(path).map_err(|_| crate::host::c_error(libc::EINVAL))?;
        let usage = crate::host::statvfs(&path)?;
        let block = i128::from(usage.fragment);
        Ok([i128::from(usage.blocks) * block, i128::from(usage.free) * block, i128::from(usage.available.cast_signed()) * block])
    }

    /// Dired binds (FILE USERS . GROUPS) only around the named call for FILE.
    /// Other calls, including ones from advice, must not inherit its tables.
    pub(crate) fn file_attribute_name_tables(&mut self, filename: Value) -> Option<(Value, Value)> {
        let slot = *self.vm.names.get("romacs--file-attribute-names")?;
        let binding = self.vm.variable_value(slot).ok()?;
        let (file, names) = self.pair(binding)?;
        if file != filename { return None; }
        let (users, groups) = self.pair(names)?;
        let valid = |v| !Vm::image_value(v) && matches!(self.vm.object_if(v),
            Some(data::Object::HashTable(t)) if t.test == hash::Test::Eq && t.weakness == hash::Weakness::None);
        (users != groups && valid(users) && valid(groups)).then_some((users, groups))
    }

    /// Copy the listing's name. A peer can run while the other ID is resolved.
    #[cfg_attr(windows, expect(dead_code, reason = "Unix NSS uid/gid attribute lookups"))]
    pub(crate) fn cached_identity(&self, id: u32, table: Value) -> Option<Vec<u8>> {
        let value = self.vm.eq_hash_get(table, Value::expect_fixnum(id))?;
        let name = self.string_ref(value)?.as_str()?;
        (!name.as_bytes().contains(&0)).then(|| name.as_bytes().to_vec())
    }

    /// Only a new host name goes into TABLE. Return a fresh string for
    /// either source, or the numeric ID when the host supplied no name.
    #[cfg_attr(windows, expect(dead_code, reason = "Unix NSS uid/gid attribute lookups"))]
    pub(crate) fn file_attribute_identity(&mut self, id: u32, row: Option<Vec<u8>>, table: Value) -> Out {
        let key = Value::expect_fixnum(id);
        let Some(bytes) = row else { return Ok(key) };
        let multibyte = !bytes.is_ascii();
        if table != Value::NIL {
            let saved = self.make_string(bytes.clone(), multibyte);
            self.vm.declaration_hash_put(table, key, saved).map_err(Fault::Error)?;
        }
        Ok(self.make_string(bytes, multibyte))
    }

    /// The account name of user or GROUP ID, when it is UTF-8. A host
    /// lookup, which can block on NSS.
    #[cfg_attr(windows, expect(dead_code, reason = "Unix NSS uid/gid attribute lookups"))]
    pub(crate) fn identity_name(id: u32, group: bool, stop: &dyn Fn() -> bool) -> Option<Vec<u8>> {
        let mut buffer = 1024;
        loop {
            if stop() { return None; }
            let name = if group { crate::host::group_by_gid(id, buffer) }
                else { crate::host::user_by_uid(id, buffer).and_then(|entry| entry.name.ok_or(0)) };
            match name {
                Err(libc::ERANGE) if buffer < 1_048_576 => buffer *= 2,
                Ok(bytes) if std::str::from_utf8(&bytes).is_ok() => return Some(bytes),
                _ => return None,
            }
        }
    }
}

#[test]
fn file_system_bytes_rejects_embedded_nuls_before_stat() {
    let result = Leaf::file_system_bytes("/\0missing");
    assert!(result.is_err_and(|e| crate::host::c_number(&e) == Some(libc::EINVAL)));
}
