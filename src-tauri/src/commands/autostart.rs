//! Launch at login.
//!
//! This is an operating-system fact, not a value in `~/.zeidex/config`: the
//! truth is the registry value, the XDG desktop entry or the LaunchAgent on
//! disk. The UI reads it back after every write, so a policy that silently
//! removes the entry shows up as "inactive" instead of a switch that lies.
//!
//! The app starts hidden (see `tauri.conf.json`), which is what makes this
//! pleasant: signing in puts the launcher in the tray, one shortcut away,
//! instead of throwing a window in front of whatever the user is doing.
//!
//! Nothing here installs a service or a second executable. On Windows the entry
//! is `HKCU\...\Run`, on Linux an XDG autostart file, on macOS a user
//! LaunchAgent. Disabling removes exactly the entry this app created.

use std::path::Path;

use serde::Serialize;

/// The value name under the Windows `Run` key. It is the bundle's product name
/// on purpose: the NSIS uninstaller deletes `Run\<productName>` on removal, so a
/// different name would survive an uninstall. A constant, never user input.
#[allow(dead_code)] // Used on Windows; compiled everywhere so the shape is checked.
const WINDOWS_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager and Settings → Apps → Startup store the on/off state for
/// each `Run` value. Windows writes a 12-byte blob whose first byte is `0x02`
/// when enabled; deleting the value means "enabled", which is the state before
/// anyone ever touched it. Turning the app back on must clear a `0x03` here or
/// the switch would claim "on" while the system still refuses to launch it.
#[allow(dead_code)] // Used on Windows; compiled everywhere so the shape is checked.
const WINDOWS_APPROVED_KEY: &str =
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
#[allow(dead_code)] // Used on Windows; compiled everywhere so the shape is checked.
const WINDOWS_VALUE: &str = "Zeidex Search";
/// The name 0.5.x wrote. Kept so an upgrade removes the old entry instead of
/// leaving a second, stale launch at login behind.
#[allow(dead_code)] // Used on Windows; compiled everywhere so the shape is checked.
const WINDOWS_LEGACY_VALUE: &str = "Zeidex";
/// Reverse-DNS label of the macOS LaunchAgent; also the plist file name.
const MAC_LABEL: &str = "com.zeidexsoft.zeidex";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutostartStatus {
    pub supported: bool,
    pub enabled: bool,
    /// Human label for the mechanism ("Windows registry", "XDG autostart", …).
    pub mechanism: String,
    /// The registry key or file the entry lives in, when there is one.
    pub location: Option<String>,
    /// The executable the entry points at.
    pub command: String,
    /// A debug build points at `target/debug`; enabling it is a trap.
    pub development: bool,
    pub error: Option<String>,
}

#[tauri::command(async)]
pub fn autostart_status() -> AutostartStatus {
    let exe = std::env::current_exe().ok();
    platform::status(exe.as_deref())
}

/// Adds the app to the operating system's startup list on a fresh install, and
/// keeps an existing entry pointing at the executable that is running.
///
/// `first_launch` is the caller's "no config file existed" reading, taken before
/// `AppState` writes one. That makes this run exactly once per user profile: a
/// user who turns the entry off in Settings, or in the system's own startup list,
/// does not get it back on the next launch.
///
/// The repair half exists because an upgrade can move the executable. Moving a
/// per-user 0.5.x install to a per-machine 0.6.x install leaves the old `Run`
/// value pointing at `%LOCALAPPDATA%`, where the old binary still exists, so
/// sign-in would keep launching the old build while the user believes they run
/// the new one. The executable that is running is the one the user just started;
/// it wins.
///
/// A stale entry the user switched off in the system startup list is removed
/// instead of migrated: rewriting the value would clear Windows' own "off"
/// record and start launching at login against that choice.
///
/// A debug build points at `target/debug`; registering that would put a cargo
/// build in the startup list, so it is skipped. A failure is logged, never fatal:
/// losing the startup entry must not stop the launcher from opening.
pub fn reconcile(first_launch: bool) {
    if cfg!(debug_assertions) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if !exe.is_file() {
        return;
    }
    let result = if first_launch {
        platform::set(true, &exe)
    } else {
        platform::repair(&exe)
    };
    if let Err(err) = result {
        eprintln!("zeidex: startup entry: {err}");
    }
}

/// The write behind `--register-startup` and `--unregister-startup`.
///
/// The installed-package gate in CI uses these flags to prove that the shipped
/// executable can add and remove its own startup entry without a desktop
/// session; they are also the supported way to do it from a script.
pub fn set_enabled(enabled: bool, exe: &Path) -> Result<(), String> {
    platform::set(enabled, exe)
}

/// Adds or removes the login entry and returns the state read back from the OS.
///
/// A write that "succeeds" but leaves no entry (group policy, a read-only home)
/// is reported as the state it actually has, not as the state we asked for.
#[tauri::command(async)]
pub fn autostart_set(enabled: bool) -> Result<AutostartStatus, String> {
    let exe = std::env::current_exe()
        .map_err(|err| format!("could not resolve the Zeidex executable: {err}"))?;
    if !exe.is_file() {
        return Err(format!(
            "the Zeidex executable is missing: {}",
            exe.display()
        ));
    }
    platform::set(enabled, &exe)?;
    Ok(platform::status(Some(&exe)))
}

fn status_with(
    exe: Option<&Path>,
    mechanism: &str,
    location: Option<String>,
    enabled: bool,
    error: Option<String>,
) -> AutostartStatus {
    AutostartStatus {
        supported: true,
        enabled,
        mechanism: mechanism.to_string(),
        location,
        command: exe
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        development: cfg!(debug_assertions),
        error,
    }
}

/// The `Run` value: the executable, quoted so a path with spaces stays one
/// argument, followed by `--autostart` so a login start can stay in the tray
/// while a normal double-click shows the window. A Windows path cannot contain a
/// double quote.
#[allow(dead_code)] // Used on Windows; tested on every host.
fn windows_value(exe: &Path) -> String {
    format!("\"{}\" --autostart", exe.display())
}

/// An XDG desktop entry. `Exec` follows the Desktop Entry spec: always quoted,
/// with the four characters the spec reserves inside quotes escaped.
#[allow(dead_code)] // Used on Linux; tested on every host.
fn desktop_entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=Zeidex Search\n\
         Comment=Offline launcher and document OCR studio\n\
         Exec={} --autostart\n\
         Icon=zeidex\n\
         Terminal=false\n\
         StartupNotify=false\n\
         X-GNOME-Autostart-enabled=true\n",
        desktop_quote(exe)
    )
}

#[allow(dead_code)] // Used on Linux; tested on every host.
fn desktop_quote(exe: &Path) -> String {
    let raw = exe.to_string_lossy();
    let mut quoted = String::with_capacity(raw.len() + 2);
    quoted.push('"');
    for character in raw.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '`' => quoted.push_str("\\`"),
            '$' => quoted.push_str("\\$"),
            _ => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

/// The data of a `REG_SZ` value from `reg query` output, or `None` when the
/// value is absent. The line looks like
/// `    Zeidex Search    REG_SZ    "C:\…\zeidex.exe" --autostart`; splitting on
/// the type keeps a path that happens to contain the value name from being
/// mistaken for the name.
#[allow(dead_code)] // Used on Windows; tested on every host.
fn parse_reg_sz(stdout: &str, name: &str) -> Option<String> {
    stdout
        .lines()
        .find(|line| line.contains(name) && line.contains("REG_SZ"))
        .and_then(|line| line.split("REG_SZ").nth(1))
        .map(|data| data.trim().to_string())
}

/// The enabled state of a `StartupApproved\Run` blob. `None` means no blob was
/// printed, which is "enabled" (the state before anyone touched Task Manager);
/// `Some(false)` means the first byte is not `0x02`, i.e. Windows has the entry
/// switched off.
#[allow(dead_code)] // Used on Windows; tested on every host.
fn parse_approval(stdout: &str, name: &str) -> Option<bool> {
    let hex = stdout
        .lines()
        .find(|line| line.contains(name) && line.contains("REG_BINARY"))
        .and_then(|line| line.split("REG_BINARY").nth(1))
        .map(str::trim)?;
    Some(
        hex.get(0..2)
            .is_some_and(|byte| byte.eq_ignore_ascii_case("02")),
    )
}

/// What a later launch should do with the entries it finds, separated from the
/// registry so the decision is testable on every host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // Used on Windows; tested on every host.
enum Repair {
    /// Leave the registry alone.
    Nothing,
    /// Remove the 0.5.x name and leave the current entry untouched.
    DropLegacy,
    /// Remove the stale entry: migrating a disabled one would undo the user's
    /// choice in Task Manager.
    Remove,
    /// Rewrite the entry for the running executable.
    Write,
}

/// The repair decision for a later launch.
///
/// `primary_current` says the `Zeidex Search` value names the running
/// executable; `approved` says the system startup list still allows whichever
/// entry exists. A stale entry that is switched off is removed, not migrated:
/// rewriting it would clear the `StartupApproved` blob and start launching at
/// login against the user's explicit choice.
#[allow(dead_code)] // Used on Windows; tested on every host.
fn plan_repair(
    primary: Option<&str>,
    legacy: Option<&str>,
    approved: bool,
    primary_current: bool,
) -> Repair {
    if primary.is_none() && legacy.is_none() {
        return Repair::Nothing;
    }
    if primary_current {
        return if legacy.is_none() {
            Repair::Nothing
        } else {
            Repair::DropLegacy
        };
    }
    if approved {
        Repair::Write
    } else {
        Repair::Remove
    }
}

/// A per-user LaunchAgent. It runs at login without an installer or an admin
/// prompt, and removing the file removes the behaviour.
#[allow(dead_code)] // Used on macOS; tested on every host.
fn launch_agent_plist(exe: &Path) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \x20 <key>Label</key>\n\
         \x20 <string>{MAC_LABEL}</string>\n\
         \x20 <key>ProgramArguments</key>\n\
         \x20 <array>\n\
         \x20   <string>{}</string>\n\
         \x20   <string>--autostart</string>\n\
         \x20 </array>\n\
         \x20 <key>RunAtLoad</key>\n\
         \x20 <true/>\n\
         \x20 <key>ProcessType</key>\n\
         \x20 <string>Interactive</string>\n\
         </dict>\n\
         </plist>\n",
        xml_escape(&exe.to_string_lossy())
    )
}

#[allow(dead_code)] // Used on macOS; tested on every host.
fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(target_os = "windows")]
mod platform {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Output;

    use super::{
        AutostartStatus, Repair, WINDOWS_APPROVED_KEY, WINDOWS_LEGACY_VALUE, WINDOWS_RUN_KEY,
        WINDOWS_VALUE, status_with, windows_value,
    };

    /// `reg.exe` is a console program. Spawning it from a GUI build without
    /// this flag flashes a console window for every toggle.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn run(args: &[&str]) -> Result<Output, String> {
        std::process::Command::new("reg")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|err| format!("could not run reg.exe: {err}"))
    }

    /// The value's data, or `None` when the name is absent.
    fn read(name: &str) -> Result<Option<String>, String> {
        let output = run(&["query", WINDOWS_RUN_KEY, "/v", name])?;
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            return Ok(super::parse_reg_sz(&stdout, name));
        }
        // 1 is "the value or key was not found", which is a valid "off".
        if output.status.code() == Some(1) {
            return Ok(None);
        }
        Err(format!(
            "reg query failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }

    /// Whether the stored command names this executable. Windows paths are
    /// case-insensitive, and the value is quoted, so a lowercased substring
    /// test is enough and does not trip over the quoting.
    fn targets(data: &str, exe: &Path) -> bool {
        data.to_lowercase()
            .contains(&exe.to_string_lossy().to_lowercase())
    }

    /// Whether the system's own startup list still allows this entry to run.
    /// An absent value means "never disabled", which is the state before anyone
    /// touches Task Manager; `0x02` is the enabled blob Windows writes.
    fn approved(name: &str) -> Result<bool, String> {
        let output = run(&["query", WINDOWS_APPROVED_KEY, "/v", name])?;
        if !output.status.success() {
            if output.status.code() == Some(1) {
                return Ok(true);
            }
            return Err(format!(
                "reg query failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(super::parse_approval(&stdout, name).unwrap_or(true))
    }

    /// Removes the "disabled" blob so the entry is enabled again. Deleting the
    /// value is the documented reset; `1` means it was already absent.
    fn clear_approval(name: &str) -> Result<(), String> {
        let output = run(&["delete", WINDOWS_APPROVED_KEY, "/v", name, "/f"])?;
        if output.status.success() || output.status.code() == Some(1) {
            return Ok(());
        }
        Err(format!(
            "could not re-enable the startup entry: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }

    /// Reads both names: the current one and the one 0.5.x wrote. An entry that
    /// points at a different copy is not "enabled" for this executable - the
    /// startup list would launch something else - and one the user switched off
    /// in the system's startup list is off here too.
    fn query_enabled(exe: Option<&Path>) -> Result<bool, String> {
        for name in [WINDOWS_VALUE, WINDOWS_LEGACY_VALUE] {
            let Some(data) = read(name)? else { continue };
            let matches = match exe {
                Some(exe) => targets(&data, exe),
                None => true,
            };
            if matches && approved(name)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn write_entry(name: &str, value: &str) -> Result<(), String> {
        let output = run(&[
            "add",
            WINDOWS_RUN_KEY,
            "/v",
            name,
            "/t",
            "REG_SZ",
            "/d",
            value,
            "/f",
        ])?;
        if output.status.success() {
            return Ok(());
        }
        Err(format!(
            "could not add the startup entry: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }

    fn remove_entry(name: &str) -> Result<(), String> {
        let output = run(&["delete", WINDOWS_RUN_KEY, "/v", name, "/f"])?;
        // 1 means the value was already absent, which is the state asked for.
        if output.status.success() || output.status.code() == Some(1) {
            return Ok(());
        }
        Err(format!(
            "could not remove the startup entry: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }

    pub fn status(exe: Option<&Path>) -> AutostartStatus {
        match query_enabled(exe) {
            Ok(enabled) => status_with(
                exe,
                "Windows registry",
                Some(WINDOWS_RUN_KEY.to_string()),
                enabled,
                None,
            ),
            Err(err) => status_with(
                exe,
                "Windows registry",
                Some(WINDOWS_RUN_KEY.to_string()),
                false,
                Some(err),
            ),
        }
    }

    pub fn set(enabled: bool, exe: &Path) -> Result<(), String> {
        if enabled {
            write_entry(WINDOWS_VALUE, &windows_value(exe))?;
            // A 0.5.x name would be a second launch at login; one is enough.
            remove_entry(WINDOWS_LEGACY_VALUE)?;
            // Switching the app on must also undo an "off" recorded in Task
            // Manager or Settings → Apps → Startup; otherwise the registry
            // value exists, this switch reads "on", and Windows still refuses
            // to launch the app. `repair` deliberately does not do this: an
            // entry the user switched off stays off across launches.
            clear_approval(WINDOWS_VALUE)?;
            return clear_approval(WINDOWS_LEGACY_VALUE);
        }
        remove_entry(WINDOWS_VALUE)?;
        remove_entry(WINDOWS_LEGACY_VALUE)
    }

    pub fn repair(exe: &Path) -> Result<(), String> {
        let primary = read(WINDOWS_VALUE)?;
        let legacy = read(WINDOWS_LEGACY_VALUE)?;
        let primary_current = primary.as_deref().is_some_and(|data| targets(data, exe));
        // `approved` describes the entry that exists: the current name wins
        // when both are present, because that is the one this app owns.
        let allowed = if primary.is_some() {
            approved(WINDOWS_VALUE)?
        } else if legacy.is_some() {
            approved(WINDOWS_LEGACY_VALUE)?
        } else {
            true
        };
        match super::plan_repair(
            primary.as_deref(),
            legacy.as_deref(),
            allowed,
            primary_current,
        ) {
            Repair::Nothing => Ok(()),
            Repair::DropLegacy => remove_entry(WINDOWS_LEGACY_VALUE),
            Repair::Remove => {
                remove_entry(WINDOWS_VALUE)?;
                remove_entry(WINDOWS_LEGACY_VALUE)
            }
            Repair::Write => set(true, exe),
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::{AutostartStatus, desktop_entry, status_with};

    fn desktop_path() -> Result<PathBuf, String> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(dirs::config_dir)
            .ok_or_else(|| "could not resolve the user configuration directory".to_string())?;
        Ok(base.join("autostart").join("zeidex.desktop"))
    }

    pub fn status(exe: Option<&Path>) -> AutostartStatus {
        match desktop_path() {
            Ok(path) => status_with(
                exe,
                "XDG autostart",
                Some(path.display().to_string()),
                path.is_file(),
                None,
            ),
            Err(err) => status_with(exe, "XDG autostart", None, false, Some(err)),
        }
    }

    pub fn set(enabled: bool, exe: &Path) -> Result<(), String> {
        apply(enabled, exe, &desktop_path()?)
    }

    /// Rewrites an entry that names an older copy of the executable. An AppImage
    /// that was moved to another folder leaves the old path behind; the entry
    /// would run nothing at login. An absent file means the user turned it off.
    pub fn repair(exe: &Path) -> Result<(), String> {
        let path = desktop_path()?;
        let Ok(existing) = fs::read_to_string(&path) else {
            return Ok(());
        };
        if existing == desktop_entry(exe) {
            return Ok(());
        }
        fs::write(&path, desktop_entry(exe))
            .map_err(|err| format!("could not write {}: {err}", path.display()))
    }

    fn apply(enabled: bool, exe: &Path, path: &Path) -> Result<(), String> {
        if enabled {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
            }
            return fs::write(path, desktop_entry(exe))
                .map_err(|err| format!("could not write {}: {err}", path.display()));
        }
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("could not remove {}: {err}", path.display())),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::{SystemTime, UNIX_EPOCH};

        #[test]
        fn the_desktop_entry_is_written_read_back_and_removed() {
            let base = std::env::temp_dir().join(format!(
                "zeidex-autostart-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos()
            ));
            let path = base.join("autostart").join("zeidex.desktop");
            let exe = Path::new("/opt/Zeidex Search/zeidex");

            apply(true, exe, &path).expect("write entry");
            assert!(path.is_file(), "the entry must exist");
            let written = fs::read_to_string(&path).expect("read entry");
            assert!(written.contains(r#"Exec="/opt/Zeidex Search/zeidex""#));
            assert!(written.contains("X-GNOME-Autostart-enabled=true"));

            apply(false, exe, &path).expect("remove entry");
            assert!(!path.exists(), "the entry must be gone");
            // Disabling twice is the state the user asked for, not an error.
            apply(false, exe, &path).expect("remove an absent entry");

            let _ = fs::remove_dir_all(&base);
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::{AutostartStatus, MAC_LABEL, launch_agent_plist, status_with};

    fn plist_path() -> Result<PathBuf, String> {
        dirs::home_dir()
            .map(|home| {
                home.join("Library")
                    .join("LaunchAgents")
                    .join(format!("{MAC_LABEL}.plist"))
            })
            .ok_or_else(|| "could not resolve the home directory".to_string())
    }

    pub fn status(exe: Option<&Path>) -> AutostartStatus {
        match plist_path() {
            Ok(path) => status_with(
                exe,
                "macOS LaunchAgent",
                Some(path.display().to_string()),
                path.is_file(),
                None,
            ),
            Err(err) => status_with(exe, "macOS LaunchAgent", None, false, Some(err)),
        }
    }

    pub fn set(enabled: bool, exe: &Path) -> Result<(), String> {
        let path = plist_path()?;
        if enabled {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
            }
            return fs::write(&path, launch_agent_plist(exe))
                .map_err(|err| format!("could not write {}: {err}", path.display()));
        }
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("could not remove {}: {err}", path.display())),
        }
    }

    /// Rewrites a plist that names an older copy of the executable. An absent
    /// file means the user removed the login item.
    pub fn repair(exe: &Path) -> Result<(), String> {
        let path = plist_path()?;
        let Ok(existing) = fs::read_to_string(&path) else {
            return Ok(());
        };
        if existing == launch_agent_plist(exe) {
            return Ok(());
        }
        fs::write(&path, launch_agent_plist(exe))
            .map_err(|err| format!("could not write {}: {err}", path.display()))
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
mod platform {
    use std::path::Path;

    use super::AutostartStatus;

    pub fn status(exe: Option<&Path>) -> AutostartStatus {
        AutostartStatus {
            supported: false,
            enabled: false,
            mechanism: "Unsupported".to_string(),
            location: None,
            command: exe
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
            development: cfg!(debug_assertions),
            error: Some("launch at login is not supported on this platform".to_string()),
        }
    }

    pub fn set(_enabled: bool, _exe: &Path) -> Result<(), String> {
        Err("launch at login is not supported on this platform".to_string())
    }

    pub fn repair(_exe: &Path) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{desktop_entry, launch_agent_plist, windows_value, xml_escape};

    #[test]
    fn a_run_value_is_parsed_out_of_reg_query_output() {
        // Real `reg query` shape, including CRLF: the type is the split point,
        // so a path that contains the value name cannot be mistaken for it.
        let output = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n\
                      \x20   Zeidex Search    REG_SZ    \"C:\\Program Files\\Zeidex Search\\zeidex.exe\" --autostart\r\n\r\n";
        assert_eq!(
            super::parse_reg_sz(output, "Zeidex Search").as_deref(),
            Some("\"C:\\Program Files\\Zeidex Search\\zeidex.exe\" --autostart")
        );
        assert_eq!(super::parse_reg_sz(output, "Another App"), None);
        assert_eq!(super::parse_reg_sz("", "Zeidex Search"), None);
    }

    #[test]
    fn a_startup_approved_blob_says_whether_windows_allows_the_entry() {
        let enabled = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run\r\n    Zeidex Search    REG_BINARY    020000000000000000000000\r\n";
        let disabled = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run\r\n    Zeidex Search    REG_BINARY    030000000000000000000000\r\n";
        let policy = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run\r\n    Zeidex Search    REG_BINARY    060000000000000000000000\r\n";
        assert_eq!(super::parse_approval(enabled, "Zeidex Search"), Some(true));
        assert_eq!(
            super::parse_approval(disabled, "Zeidex Search"),
            Some(false)
        );
        assert_eq!(super::parse_approval(policy, "Zeidex Search"), Some(false));
        // No blob: Windows has never been told to disable it.
        assert_eq!(super::parse_approval("", "Zeidex Search"), None);
    }

    #[test]
    fn repair_never_re_enables_an_entry_the_user_switched_off() {
        use super::{Repair, plan_repair};

        // No entry at all: the user turned it off; do not add one back.
        assert_eq!(plan_repair(None, None, true, false), Repair::Nothing);
        // The current entry is the running copy and there is no legacy value:
        // leave it alone, including a "disabled" blob in the startup list.
        assert_eq!(plan_repair(Some("new"), None, false, true), Repair::Nothing);
        // The current entry is fine but a 0.5.x name is a second launch: drop
        // the old name without touching the current one's state.
        assert_eq!(
            plan_repair(Some("new"), Some("old"), true, true),
            Repair::DropLegacy
        );
        // A stale entry that Windows still allows is repointed at the running
        // executable.
        assert_eq!(plan_repair(Some("old"), None, true, false), Repair::Write);
        // A stale entry the user disabled is removed, not migrated: rewriting
        // it would clear the "off" record and launch at login anyway.
        assert_eq!(plan_repair(Some("old"), None, false, false), Repair::Remove);
        // A lone 0.5.x name is migrated to the product name, or removed when
        // it is disabled.
        assert_eq!(plan_repair(None, Some("old"), true, false), Repair::Write);
        assert_eq!(plan_repair(None, Some("old"), false, false), Repair::Remove);
    }

    #[test]
    fn the_windows_value_is_the_bundles_product_name() {
        // The NSIS uninstaller deletes `Run\<productName>` on removal. If the
        // two names drift, uninstalling leaves the entry behind and the next
        // sign-in launches an executable that is no longer there.
        let config = include_str!("../../tauri.conf.json");
        let product = config
            .split("\"productName\": \"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("tauri.conf.json has a productName");
        assert_eq!(super::WINDOWS_VALUE, product);
        assert_ne!(super::WINDOWS_LEGACY_VALUE, product);
    }

    #[test]
    fn the_windows_value_quotes_a_path_with_spaces() {
        assert_eq!(
            windows_value(Path::new(r"C:\Program Files\Zeidex\zeidex.exe")),
            r#""C:\Program Files\Zeidex\zeidex.exe" --autostart"#
        );
    }

    #[test]
    fn the_desktop_entry_quotes_and_escapes_the_executable() {
        let entry = desktop_entry(Path::new("/home/u/My Apps/$zeidex`x/zeidex"));
        assert!(
            entry.contains(r#"Exec="/home/u/My Apps/\$zeidex\`x/zeidex" --autostart"#),
            "{entry}"
        );
        assert!(entry.contains("Terminal=false"));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));
    }

    #[test]
    fn the_launch_agent_is_a_plist_with_an_escaped_path() {
        let plist = launch_agent_plist(Path::new("/Applications/Zeidex & Co/zeidex"));
        assert!(
            plist.contains("<string>/Applications/Zeidex &amp; Co/zeidex</string>"),
            "{plist}"
        );
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<true/>"));
    }

    #[test]
    fn xml_escaping_covers_the_five_entities() {
        assert_eq!(
            xml_escape("a&b<c>d\"e'f"),
            "a&amp;b&lt;c&gt;d&quot;e&apos;f"
        );
    }
}
