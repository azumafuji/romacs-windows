//! Deterministic, isolated display sessions for GUI test suites.
//!
//! Each suite mounts the same environment: an Xvfb over loopback TCP with
//! no `/tmp` lock, a headless labwc compositor with a private runtime
//! directory, or a rootful Xwayland over an abstract socket, each owned by
//! the caller's artifact root and torn down deterministically. See
//! [`DisplaySession`] for the ownership contract.

use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// The display tool NAME (`Xvfb`, `xauth`, `xdpyinfo`): from
/// `ROMACS_DISPLAY_TOOLS`, the directory the gate puts on its PATH, when that
/// is set, else from PATH. The host's own display server is never assumed.
pub fn display_tool(name: &str) -> Command {
    let tools = std::env::var_os("ROMACS_DISPLAY_TOOLS").map(PathBuf::from);
    Command::new(tools.map_or_else(|| PathBuf::from(name), |dir| dir.join(name)))
}

/// SPAWNED, with a missing tool named: where it was looked for and how to
/// supply it, not a bare ENOENT.
fn spawned<T>(name: &str, spawned: io::Result<T>) -> io::Result<T> {
    spawned.map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => io::Error::new(error.kind(), format!(
            "{name} not found {}: set ROMACS_DISPLAY_TOOLS to the gate's display tools",
            std::env::var("ROMACS_DISPLAY_TOOLS").map_or_else(|_| "on PATH".to_owned(), |dir| format!("in {dir}")))),
        _ => error,
    })
}

#[derive(Debug)]
pub struct DisplaySession {
    child: Option<Child>,
    env: Vec<(String, String)>,
    cleanup_dir: Option<PathBuf>,
    /// Keeps a `/proc/<pid>/fd/<n>` runtime address valid for the session's
    /// lifetime: the address resolves through this open descriptor, so the
    /// File must outlive every consumer of the env.
    _held_directory: Option<fs::File>,
}

impl DisplaySession {
    #[must_use]
    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }

    /// Launch a client with its own home and only this session's display.
    ///
    /// # Errors
    /// Fails if the private client directories cannot be created or secured.
    pub fn isolated_command(&self, root: &Path, program: &str) -> io::Result<Command> {
        let mut command = isolated_command(root, program)?;
        command.envs(self.env.iter().filter(|(_, value)| !value.is_empty())
            .map(|(key, value)| (key, value)));
        Ok(command)
    }
}

fn isolated_command(root: &Path, program: impl AsRef<std::ffi::OsStr>) -> io::Result<Command> {
    let mut command = Command::new(program);
    command.env_clear().current_dir(root);
    for key in ["PATH", "ROMACS_GNU_SOURCE", "WGPU_BACKEND", "LD_LIBRARY_PATH"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    for (key, name) in [
        ("HOME", "home"), ("XDG_RUNTIME_DIR", "runtime"),
        ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state"),
        ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
        ("TMPDIR", "tmp"),
    ] {
        let path = root.join(name);
        fs::create_dir_all(&path)?;
        set_owner_only_dir_permissions(&path)?;
        command.env(key, path);
    }
    Ok(command)
}

impl Drop for DisplaySession {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(path) = self.cleanup_dir.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

/// Start an isolated 1280 by 800 display.
///
/// # Errors
/// Returns the setup or startup error from [`start_xvfb_with_size`].
pub fn start_xvfb(artifact_root: &Path) -> io::Result<DisplaySession> {
    start_xvfb_with_size(artifact_root, 1280, 800)
}

/// An isolated framebuffer large enough for every pixel of a scaled compositor.
///
/// # Errors
/// Fails for a zero dimension or when no private display can be prepared,
/// started and reached with its own authority file.
pub fn start_xvfb_with_size(
    artifact_root: &Path,
    width: u32,
    height: u32,
) -> io::Result<DisplaySession> {
    if width == 0 || height == 0 {
        return Err(io::Error::other("Xvfb dimensions must be positive"));
    }
    // X's conventional Unix socket and lock live below system /tmp. Package
    // and GUI tests deliberately never use that filesystem. Run Xvfb over
    // loopback TCP without a lock instead, and keep its cwd/logs in one exact
    // owned directory below the caller-provided workspace-local root.
    fs::create_dir_all(artifact_root)?;
    let base = 90 + (std::process::id() % 1000);
    let mut last_err = None;
    for offset in 0..8u32 {
        let display_number = base + offset * 1000;
        match start_xvfb_on(artifact_root, display_number, width, height) {
            Ok(session) => return Ok(session),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("no Xvfb display candidate worked")))
}

fn spawn_xvfb(
    session_dir: &Path,
    display_number: u32,
    width: u32,
    height: u32,
    authority_path: &Path,
    stderr_path: &Path,
) -> io::Result<Child> {
    let stdout = fs::File::create(session_dir.join("xvfb.stdout"))?;
    let stderr = fs::File::create(stderr_path)?;
    spawned(
        "Xvfb",
        display_tool("Xvfb")
            .args([format!(":{display_number}"), "-screen".into(), "0".into(), format!("{width}x{height}x24")])
            .args(["-nolisten", "unix", "-listen", "tcp", "-nolock", "-noreset"])
            .arg("-auth")
            .arg(authority_path)
            .current_dir(session_dir)
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .spawn(),
    )
}

fn start_xvfb_on(
    artifact_root: &Path,
    display_number: u32,
    width: u32,
    height: u32,
) -> io::Result<DisplaySession> {
    let port_number = u16::try_from(6000 + display_number)
        .map_err(|_| io::Error::other(format!("X display {display_number} has no TCP port")))?;
    let endpoint = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port_number);
    let display = format!("127.0.0.1:{display_number}");
    let session_dir = artifact_root.join(format!("xvfb-{}-{display_number}", std::process::id()));
    fs::create_dir(&session_dir)?;
    let mut pending = PendingXvfbSession::new(session_dir.clone());
    set_owner_only_dir_permissions(&session_dir)?;
    let stderr_path = session_dir.join("xvfb.stderr");
    let authority_path = session_dir.join("Xauthority");
    add_cookie(&authority_path, &display)?;
    pending.child = Some(spawn_xvfb(&session_dir, display_number, width, height, &authority_path, &stderr_path)?);
    if wait_for_authenticated_x11_display(
        pending.child.as_mut().expect("pending Xvfb owns its spawned child"),
        &display,
        &authority_path,
        Duration::from_secs(5),
    )? {
        return Ok(pending.into_session(x11_client_env(display, &authority_path)));
    }
    let diagnostics = read_log_tail(&stderr_path);
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("Xvfb did not come up on loopback display {display} ({endpoint}); stderr: {diagnostics}"),
    ))
}

/// Write a fresh MIT-MAGIC-COOKIE-1 for DISPLAY into the AUTHORITY file.
fn add_cookie(authority: &Path, display: &str) -> io::Result<()> {
    let mut cookie = [0_u8; 16];
    getrandom::fill(&mut cookie).map_err(|error| {
        io::Error::other(format!("failed to create Xauthority cookie: {error}"))
    })?;
    let cookie = format!("{:032x}", u128::from_be_bytes(cookie));
    let xauth = spawned("xauth", display_tool("xauth")
        .arg("-f")
        .arg(authority)
        .args(["add", display, "MIT-MAGIC-COOKIE-1", &cookie])
        .output())?;
    if !xauth.status.success() {
        let diagnostic = String::from_utf8_lossy(&xauth.stderr);
        return Err(io::Error::other(format!(
            "xauth failed for owned display {display}: {diagnostic}"
        )));
    }
    Ok(())
}

/// The environment an X11 client of a private server gets: DISPLAY and
/// its cookie, and no Wayland socket to wander onto.
fn x11_client_env(display: String, authority: &Path) -> Vec<(String, String)> {
    vec![
        ("DISPLAY".to_string(), display),
        ("XAUTHORITY".to_string(), path_to_string(authority)),
        // Winit 0.31 chooses Wayland before X11 and no longer reads
        // WINIT_UNIX_BACKEND. An inherited desktop socket must never
        // route private X tests onto the user's display.
        ("WAYLAND_DISPLAY".to_string(), String::new()),
        ("WAYLAND_SOCKET".to_string(), String::new()),
        ("GDK_BACKEND".to_string(), "x11".to_string()),
        locale_pin(),
    ]
}

/// Own every partially-created Xvfb resource until startup transfers them to
/// a live `DisplaySession`. `std::process::Child` does not reap on drop, so the
/// explicit guard is required on every fallible setup/readiness edge.
struct PendingXvfbSession {
    child: Option<Child>,
    cleanup_dir: Option<PathBuf>,
}

impl PendingXvfbSession {
    fn new(cleanup_dir: PathBuf) -> Self {
        Self {
            child: None,
            cleanup_dir: Some(cleanup_dir),
        }
    }

    fn into_session(mut self, env: Vec<(String, String)>) -> DisplaySession {
        DisplaySession {
            child: self.child.take(),
            env,
            cleanup_dir: self.cleanup_dir.take(),
            _held_directory: None,
        }
    }
}

impl Drop for PendingXvfbSession {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(cleanup_dir) = self.cleanup_dir.take() {
            let _ = fs::remove_dir_all(cleanup_dir);
        }
    }
}

/// A headless Wayland session with a seat for native clipboard tests.
/// Software rendering is the default; set `ROMACS_TEST_LABWC_RENDERER=gles2`
/// (and, if needed, `WLR_RENDER_DRM_DEVICE`) for a compositor on the GPU, on
/// which a client's Vulkan presents: under pixman it gets no surface and
/// falls back to a software adapter.  A labwc built against another libc
/// than the host's mesa takes its drivers from `ROMACS_DISPLAY_MESA`, a
/// mesa install prefix (`mesa_env`).
///
/// # Errors
///
/// When the config cannot be written or labwc does not come up.
pub fn start_labwc(artifact_root: &Path, config: &str) -> io::Result<DisplaySession> {
    let config_path = artifact_root.join("rc.xml");
    fs::write(&config_path, config)?;
    let program = std::env::var_os("ROMACS_TEST_LABWC").unwrap_or_else(|| "labwc".into());
    let renderer = std::env::var("ROMACS_TEST_LABWC_RENDERER").unwrap_or_else(|_| "pixman".to_owned());
    let mut command = isolated_command(artifact_root, program)?;
    command.arg("--config").arg(config_path);
    if let Some(device) = std::env::var_os("WLR_RENDER_DRM_DEVICE") {
        command.env("WLR_RENDER_DRM_DEVICE", device);
    }
    if let Some(mesa) = std::env::var_os("ROMACS_DISPLAY_MESA") {
        command.envs(mesa_env(Path::new(&mesa)));
    }
    start_headless_wlroots(artifact_root, command, "labwc", &renderer)
}

/// The environment that has a compositor load EGL, GBM and the DRI drivers
/// from the mesa installed under PREFIX.
fn mesa_env(prefix: &Path) -> [(&'static str, PathBuf); 3] {
    [
        ("__EGL_VENDOR_LIBRARY_FILENAMES", prefix.join("share/glvnd/egl_vendor.d/50_mesa.json")),
        ("GBM_BACKENDS_PATH", prefix.join("lib/gbm")),
        ("LIBGL_DRIVERS_PATH", prefix.join("lib/dri")),
    ]
}

/// A rootful Xwayland on COMPOSITOR's Wayland display, sized WIDTH by
/// HEIGHT: an X server with the GPU (DRI3 through glamor), which an Xvfb
/// lacks.  It takes the first display number from 90 that has no socket
/// file and no lock in `/tmp` and whose abstract socket is free, listens
/// only on that abstract socket, handed over with `-listenfd`, and writes
/// nothing below `/tmp`.  The binary is `ROMACS_TEST_XWAYLAND`, else
/// Xwayland on PATH.  Drop the session before COMPOSITOR.
///
/// # Errors
///
/// When no display number is free, Xwayland does not come up, or it made a
/// socket file or lock in `/tmp` after all.
#[cfg(target_os = "linux")]
pub fn start_xwayland(
    compositor: &DisplaySession, artifact_root: &Path, width: u32, height: u32,
) -> io::Result<DisplaySession> {
    let session_dir = artifact_root.join(format!("xwayland-{}", std::process::id()));
    fs::create_dir(&session_dir)?;
    let mut pending = PendingXvfbSession::new(session_dir.clone());
    set_owner_only_dir_permissions(&session_dir)?;
    let (number, listener) = claim_x_display(Path::new("/tmp"), "/tmp/.X11-unix/X")?;
    let display = format!(":{number}");
    let authority = session_dir.join("Xauthority");
    add_cookie(&authority, &display)?;
    let log_path = session_dir.join("xwayland.log");
    let log = fs::File::create(&log_path)?;
    let mut command = xwayland_command(compositor, &display, width, height, &listener, &authority);
    let child = command.current_dir(&session_dir)
        .stdout(Stdio::from(log.try_clone()?)).stderr(Stdio::from(log)).spawn();
    pending.child = Some(spawned("Xwayland", child)?);
    drop(listener);
    let ready = match pending.child.as_mut() {
        Some(child) => wait_for_authenticated_x11_display(child, &display, &authority, Duration::from_secs(8))?,
        None => false,
    };
    if !ready {
        return Err(io::Error::new(io::ErrorKind::TimedOut, format!(
            "Xwayland did not come up on {display}: {}", read_log_tail(&log_path))));
    }
    if let Some(made) = x_display_files(Path::new("/tmp"), number).into_iter().find(|path| path.exists()) {
        return Err(io::Error::other(format!("Xwayland made {} after all", made.display())));
    }
    Ok(pending.into_session(x11_client_env(display, &authority)))
}

/// The files an X server on display NUMBER would make below TMP: its
/// socket and its lock.
#[cfg(target_os = "linux")]
fn x_display_files(tmp: &Path, number: u32) -> [PathBuf; 2] {
    [tmp.join(format!(".X11-unix/X{number}")), tmp.join(format!(".X{number}-lock"))]
}

/// The first display number N from 90 with none of its files below TMP and
/// its abstract socket, ABSTRACT followed by N (`/tmp/.X11-unix/X` as
/// libxcb names it), bound here: the listener, which keeps the number ours.
#[cfg(target_os = "linux")]
fn claim_x_display(tmp: &Path, abstract_prefix: &str) -> io::Result<(u32, std::os::unix::net::UnixListener)> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener};
    for number in 90..1000 {
        if x_display_files(tmp, number).iter().any(|path| path.exists()) {
            continue;
        }
        let address = SocketAddr::from_abstract_name(format!("{abstract_prefix}{number}"))?;
        if let Ok(listener) = UnixListener::bind_addr(&address) {
            return Ok((number, listener));
        }
    }
    Err(io::Error::other("no free X display number from 90 to 999"))
}

/// Clear `FD_CLOEXEC` on FD inside the child only, so the listener stays
/// `O_CLOEXEC` in the parent and no concurrent spawn can inherit it.
#[cfg(target_os = "linux")]
fn inherit_fd_in_child(command: &mut Command, fd: std::os::fd::RawFd) {
    use std::os::fd::BorrowedFd;
    use std::os::unix::process::CommandExt;
    use rustix::io::{FdFlags, fcntl_getfd, fcntl_setfd};
    // SAFETY: UNSAFE(pre_exec clears FD_CLOEXEC on fd in the child only; no safe crate API clears CLOEXEC per-child, fd is the parent's open listener kept alive until spawn returns, and fcntl is async-signal-safe)
    unsafe {
        command.pre_exec(move || {
            let borrowed = BorrowedFd::borrow_raw(fd);
            let flags = fcntl_getfd(borrowed).map_err(io::Error::from)?;
            fcntl_setfd(borrowed, flags & !FdFlags::CLOEXEC).map_err(io::Error::from)
        });
    }
}

/// Xwayland, rootful on COMPOSITOR, listening only on LISTENER as DISPLAY:
/// given a listening descriptor it makes no socket and no lock of its own
/// (`-nolock` is root's only), which `start_xwayland` checks.
#[cfg(target_os = "linux")]
fn xwayland_command(
    compositor: &DisplaySession, display: &str, width: u32, height: u32,
    listener: &std::os::unix::net::UnixListener, authority: &Path,
) -> Command {
    use std::os::fd::AsRawFd;
    let program = std::env::var_os("ROMACS_TEST_XWAYLAND").unwrap_or_else(|| "Xwayland".into());
    let mut command = Command::new(program);
    command.env_clear()
        .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
        .envs(compositor.env.iter().filter(|(key, value)| {
            !value.is_empty() && matches!(key.as_str(), "WAYLAND_DISPLAY" | "XDG_RUNTIME_DIR")
        }).map(|(key, value)| (key.as_str(), value.as_str())))
        .arg(display)
        .args(["-geometry", &format!("{width}x{height}")])
        .args(["-listenfd", &listener.as_raw_fd().to_string()])
        .args(["-nolisten", "unix", "-nolisten", "local", "-noreset"])
        .arg("-auth").arg(authority);
    inherit_fd_in_child(&mut command, listener.as_raw_fd());
    command
}

fn start_headless_wlroots(
    artifact_root: &Path, mut command: Command, name: &str, renderer: &str,
) -> io::Result<DisplaySession> {
    set_owner_only_dir_permissions(artifact_root)?;
    let log_path = artifact_root.join(format!("{name}.log"));
    let log = fs::File::create(&log_path)?;
    let held_directory = fs::File::open(artifact_root)?;
    #[cfg(target_os = "linux")]
    let runtime = {
        use std::os::fd::AsRawFd;
        format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            held_directory.as_raw_fd()
        )
    };
    #[cfg(not(target_os = "linux"))]
    let runtime = artifact_root.to_string_lossy().into_owned();

    let child = command
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", renderer)
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .spawn()?;
    let mut pending = PendingWlrootsSession { child: Some(child) };
    let socket = wait_for_wlroots_socket(&mut pending, artifact_root, name, &log_path)?;
    Ok(pending.into_session(
        vec![
            ("XDG_RUNTIME_DIR".to_string(), runtime),
            ("WAYLAND_DISPLAY".to_string(), socket),
            locale_pin(),
        ],
        held_directory,
    ))
}

fn wait_for_wlroots_socket(
    pending: &mut PendingWlrootsSession, artifact_root: &Path, name: &str, log_path: &Path,
) -> io::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if pending
            .child
            .as_mut()
            .expect("pending compositor owns its child")
            .try_wait()?
            .is_some()
        {
            return Err(io::Error::other(format!(
                "{name} exited early: {}",
                read_log_tail(log_path)
            )));
        }
        if let Some(socket) = fs::read_dir(artifact_root)?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .find(|name| {
                name.to_string_lossy().starts_with("wayland-")
                    && Path::new(name).extension().is_none_or(|ext| ext != "lock")
            })
            .map(|name| name.to_string_lossy().into_owned())
        {
            return Ok(socket);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "{name} socket absent below {}: {}",
                    artifact_root.display(),
                    read_log_tail(log_path)
                ),
            ));
        }
        thread::sleep(Duration::from_millis(25));
    }
}

/// Own a partially-started compositor until its socket appears.
struct PendingWlrootsSession {
    child: Option<Child>,
}

impl PendingWlrootsSession {
    fn into_session(mut self, env: Vec<(String, String)>, held: fs::File) -> DisplaySession {
        DisplaySession {
            child: self.child.take(),
            env,
            cleanup_dir: None,
            _held_directory: Some(held),
        }
    }
}

impl Drop for PendingWlrootsSession {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_for_authenticated_x11_display(
    child: &mut Child,
    display: &str,
    authority: &Path,
    timeout: Duration,
) -> io::Result<bool> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            return Ok(false);
        }
        // A TCP listener can belong to another session, and listening alone
        // does not establish X11 readiness. Our fresh cookie identifies this
        // server. xdpyinfo is also used by the real session contract test.
        let mut probe = spawned("xdpyinfo", display_tool("xdpyinfo")
            .env("DISPLAY", display)
            .env("XAUTHORITY", authority)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn())?;
        let probe_deadline = deadline.min(Instant::now() + Duration::from_millis(250));
        let ready = (|| -> io::Result<bool> {
            while Instant::now() < probe_deadline {
                if let Some(status) = probe.try_wait()? {
                    return Ok(status.success());
                }
                thread::sleep(Duration::from_millis(10));
            }
            Ok(false)
        })();
        // Reap on success, timeout, and I/O error alike; Child has no Drop
        // cleanup. kill is harmless after try_wait has reaped an exited probe.
        let _ = probe.kill();
        let _ = probe.wait();
        if ready? {
            return Ok(child.try_wait()?.is_none());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(false)
}

fn set_owner_only_dir_permissions(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn read_log_tail(path: &Path) -> String {
    match fs::read_to_string(path) {
        Ok(contents) => contents
            .lines()
            .rev()
            .take(12)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | "),
        Err(err) => format!("failed to read {}: {err}", path.display()),
    }
}

fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The locale every display session pins into its environment.
///
/// Runners that come up without `LANG` default to the C locale, which changes
/// coding and font behavior. `LC_ALL` outranks `LANG`/`LANGUAGE` in POSIX
/// precedence, so one assignment pins every consumer of the session env.
fn locale_pin() -> (String, String) {
    ("LC_ALL".to_string(), "C.UTF-8".to_string())
}

#[cfg(test)]
mod mesa_tests {
    use super::*;

    #[test]
    fn mesa_env_points_egl_gbm_and_dri_into_the_prefix() {
        let env = mesa_env(Path::new("/m"));
        assert_eq!(env, [
            ("__EGL_VENDOR_LIBRARY_FILENAMES", PathBuf::from("/m/share/glvnd/egl_vendor.d/50_mesa.json")),
            ("GBM_BACKENDS_PATH", PathBuf::from("/m/lib/gbm")),
            ("LIBGL_DRIVERS_PATH", PathBuf::from("/m/lib/dri")),
        ]);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod xwayland_tests {
    use super::*;

    /// A number whose socket file or lock exists is passed over, and so is
    /// one whose abstract socket another holds.
    #[test]
    fn claim_x_display_takes_the_first_number_free_everywhere() {
        let tmp = tempfile::tempdir().expect("temp dir");
        fs::create_dir(tmp.path().join(".X11-unix")).expect("socket dir");
        fs::write(tmp.path().join(".X11-unix/X90"), "").expect("socket file");
        fs::write(tmp.path().join(".X91-lock"), "").expect("lock");
        let prefix = format!("/romacs-infra-test-{}/X", std::process::id());
        let (first, _held) = claim_x_display(tmp.path(), &prefix).expect("a number");
        assert_eq!(first, 92);
        let (second, _) = claim_x_display(tmp.path(), &prefix).expect("another number");
        assert_eq!(second, 93);
    }

    /// `inherit_fd_in_child` passes the abstract listener only to its target
    /// child: an unrelated child does not inherit it, and once the target
    /// child exits and the parent drops the listener, the abstract address
    /// is immediately free to rebind.
    #[test]
    fn listener_fd_is_scoped_to_child_and_releases_abstract_address_after_drop() {
        use std::os::fd::AsRawFd;
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener};
        let tmp = tempfile::tempdir().expect("temp dir");
        let prefix = format!("/romacs-infra-fdscope-{}/X", std::process::id());
        let (number, listener) = claim_x_display(tmp.path(), &prefix).expect("claim");
        let addr = SocketAddr::from_abstract_name(format!("{prefix}{number}")).expect("addr");
        // An unrelated child spawned while `listener` is live must NOT inherit it.
        let mut bystander = Command::new("sleep").arg("10").spawn().expect("bystander");
        // The intended child inherits `listener` via `inherit_fd_in_child` and exits.
        let mut target = Command::new("sh");
        target.args(["-c", &format!("test -e /proc/$$/fd/{}", listener.as_raw_fd())]);
        inherit_fd_in_child(&mut target, listener.as_raw_fd());
        let status = target.status().expect("target");
        assert!(status.success(), "target child inherited listen fd");
        drop(listener);
        // Even while `bystander` is still alive, the abstract address is free!
        let rebound = UnixListener::bind_addr(&addr);
        let _ = bystander.kill();
        let _ = bystander.wait();
        assert!(rebound.is_ok(), "abstract address released despite live bystander: {rebound:?}");
    }
}
