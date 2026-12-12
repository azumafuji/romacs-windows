use std::path::PathBuf;

pub(super) fn vm_beside_relay() -> Result<PathBuf, String> {
    let invoked = std::env::args_os().next().map(PathBuf::from);
    let relay = match invoked {
        Some(path) if path.is_absolute() => path,
        _ => std::env::current_exe().map_err(|e| e.to_string())?,
    };
    find_vm(relay)
}

// Follow a launcher link in ~/.local/bin. Keep directory aliases for a
// directly invoked binary so the unit follows the installed release.
fn find_vm(relay: PathBuf) -> Result<PathBuf, String> {
    let binary = if relay.is_symlink() {
        relay
            .canonicalize()
            .map_err(|e| format!("{}: {e}", relay.display()))?
    } else {
        relay
    };
    let vm = binary.with_file_name("romacs-vm-gui");
    if !vm.is_file() {
        return Err(format!(
            "{}: no romacs-vm-gui beside the relay to start the service with",
            vm.display()
        ));
    }
    Ok(vm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn launcher_finds_the_installed_editor_even_with_a_different_editor_on_path() {
        let root =
            std::env::temp_dir().join(format!("romacs-relay-install-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let bin = root.join("release");
        fs::create_dir(&bin).unwrap();
        fs::write(bin.join("romacs-relay"), []).unwrap();
        fs::write(bin.join("romacs-vm-gui"), []).unwrap();
        fs::write(root.join("romacs-vm-gui"), []).unwrap();
        symlink("release/romacs-relay", root.join("romacs-relay")).unwrap();
        symlink("release", root.join("active")).unwrap();
        assert_eq!(
            find_vm(root.join("romacs-relay")).unwrap(),
            bin.canonicalize().unwrap().join("romacs-vm-gui")
        );
        assert_eq!(
            find_vm(root.join("active/romacs-relay")).unwrap(),
            root.join("active/romacs-vm-gui")
        );
        fs::remove_dir_all(root).unwrap();
    }
}
