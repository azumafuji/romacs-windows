use super::{Fault, Leaf, Out, Value, Vm, data, hash};

impl Leaf<'_> {
    pub(crate) fn file_system_bytes(path: &str) -> std::io::Result<[i128; 3]> {
        let path = std::ffi::CString::new(path).map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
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

    pub(crate) fn file_attribute_identity(&mut self, id: u32, group: bool, names: Option<Value>) -> Out {
        let key = Value::expect_fixnum(id);
        if let Some(table) = names
            && let Some(value) = self.vm.eq_hash_get(table, key)
            && let Some(name) = self.string_ref(value).and_then(|s| s.as_str())
            && !name.as_bytes().contains(&0)
        {
            return Ok(self.make_string(name.as_bytes().to_vec(), !name.is_ascii()));
        }
        let Some(bytes) = identity_name(id, group) else { return Ok(key) };
        let multibyte = !bytes.is_ascii();
        if let Some(table) = names {
            let saved = self.make_string(bytes.clone(), multibyte);
            self.vm.declaration_hash_put(table, key, saved).map_err(Fault::Error)?;
        }
        Ok(self.make_string(bytes, multibyte))
    }
}

fn identity_name(id: u32, group: bool) -> Option<Vec<u8>> {
    let mut buffer = 1024;
    loop {
        let name = if group { crate::host::group_by_gid(id, buffer) }
            else { crate::host::user_by_uid(id, buffer).and_then(|entry| entry.name.ok_or(0)) };
        match name {
            Err(libc::ERANGE) if buffer < 1_048_576 => buffer *= 2,
            Ok(bytes) if std::str::from_utf8(&bytes).is_ok() => return Some(bytes),
            _ => return None,
        }
    }
}

#[test]
fn file_system_bytes_rejects_embedded_nuls_before_stat() {
    let result = Leaf::file_system_bytes("/\0missing");
    assert!(result.is_err_and(|e| e.raw_os_error() == Some(libc::EINVAL)));
}
