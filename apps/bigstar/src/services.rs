//! What the desktop gives the frontend: a settings file, file and folder dialogs, and a host in this process.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use bigstar_client::{Connection, HostInfo, InProcess, Waker};
use bigstar_host::Host;
use bigstar_ui_egui::{ROM_EXTENSIONS, Services, SoundFill, SoundOutput};

pub struct NativeServices {
    file: Option<PathBuf>,
    values: Mutex<BTreeMap<String, String>>,
    accent: crate::accent::Accent,
    simulator: bool,
}

/// `$XDG_CONFIG_HOME/bigstar/settings.json`, `%APPDATA%\bigstar\settings.json`, or the like.
fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("bigstar").join("settings.json"))
}

/// Beside the settings, there while the app starts on wgpu. Still there at the next start, it says the graphics driver
/// took the editor down before it could draw (main.rs).
pub fn start_marker() -> Option<PathBuf> {
    Some(settings_path()?.with_file_name("starting-wgpu"))
}

/// The file Blender edits, in a world's folder.
const BLENDER_FILE: &str = "world.blend";

/// Beside the settings: a folder for each world opened in Blender. A key is letters, digits, `-` and `_`.
fn blender_folder(key: &str) -> Result<PathBuf, String> {
    let plain = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let settings = settings_path().filter(|_| plain).ok_or("there is nowhere to keep files for Blender")?;
    Ok(settings.with_file_name("blender").join(key))
}

/// Puts `files` in the folder kept for `key`, and returns that folder.
fn fill_blender_folder(key: &str, files: &[(&str, &[u8])]) -> Result<PathBuf, String> {
    let folder = blender_folder(key)?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("could not make {}: {e}", folder.display()))?;
    for (name, bytes) in files {
        bigstar_core::write_file_atomically(&folder.join(name), bytes).map_err(|e| e.message)?;
    }
    Ok(folder)
}

/// Has Blender, without a window, build the file to edit from the others in `folder`. One made before is the person's
/// work: it is kept under the first free of `world-1.blend`, `world-2.blend` and so on.
pub(crate) fn build_blender_file(blender: &Path, folder: &Path) -> Result<PathBuf, String> {
    let made = folder.join(BLENDER_FILE);
    let failed = |e: std::io::Error| format!("could not keep {}: {e}", made.display());
    let kept = (1..).map(|number| folder.join(format!("world-{number}.blend"))).find(|kept| !kept.exists()).filter(|_| made.is_file());
    if let Some(kept) = &kept {
        std::fs::rename(&made, kept).map_err(failed)?;
    }
    // shortcut: the window waits the few seconds Blender takes; run it on a thread when that is felt.
    let ran = std::process::Command::new(blender)
        .args(["--background", "--factory-startup", "--python"])
        .arg(folder.join("build.py"))
        .output()
        .map_err(|e| format!("could not run {}: {e}", blender.display()));
    if made.is_file() {
        return Ok(made);
    }
    if let Some(kept) = &kept {
        std::fs::rename(kept, &made).map_err(failed)?;
    }
    let ran = ran?;
    let said = String::from_utf8_lossy(&ran.stderr);
    Err(format!("Blender did not make {}: {}", made.display(), said.lines().last().unwrap_or("it said nothing")))
}

/// Where the Blender the person selected is kept between runs.
const BLENDER_KEY: &str = "blender-program";

/// The program to run for what the person selected as Blender: on macOS the one inside the application. `None` when it
/// is not Blender.
pub(crate) fn blender_program(selected: &Path) -> Option<PathBuf> {
    let inside = selected.join("Contents/MacOS/Blender");
    // Windows' launcher does not wait for the Blender it starts, which is beside it.
    let beside = selected.with_file_name("blender.exe");
    let name = selected.file_name()?.to_string_lossy().to_lowercase();
    let program = match name.as_str() {
        _ if inside.is_file() => inside,
        "blender-launcher.exe" if beside.is_file() => beside,
        _ => selected.to_owned(),
    };
    (name.contains("blender") && program.is_file()).then_some(program)
}

/// Blender's program where each system installs it, else `blender` on the PATH.
fn find_blender() -> Option<PathBuf> {
    let mut places: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        let inside = "Blender.app/Contents/MacOS/Blender";
        places.push(PathBuf::from("/Applications").join(inside));
        places.extend(std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications").join(inside)));
    }
    if cfg!(windows) {
        // One folder for each version installed: the newest by name.
        let installs = std::env::var_os("ProgramFiles").map(|files| PathBuf::from(files).join("Blender Foundation"));
        let mut versions: Vec<PathBuf> =
            installs.and_then(|folder| std::fs::read_dir(folder).ok()).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
        versions.sort();
        places.extend(versions.into_iter().rev().map(|version| version.join("blender.exe")));
    }
    let name = if cfg!(windows) { "blender.exe" } else { "blender" };
    places.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths).map(|folder| folder.join(name)));
    places.into_iter().find(|place| place.is_file())
}

impl NativeServices {
    /// Blender's program: the one `BIGSTAR_BLENDER` names, else the one selected before while it is still there, else
    /// the one found, else the one the person selects now.
    fn blender(&self) -> Result<PathBuf, String> {
        if let Some(named) = std::env::var_os("BIGSTAR_BLENDER") {
            return Ok(PathBuf::from(named));
        }
        let selected = self.load(BLENDER_KEY).map(PathBuf::from).filter(|program| program.is_file());
        if let Some(blender) = selected.or_else(find_blender) {
            return Ok(blender);
        }
        let dialog = rfd::FileDialog::new().set_title("Blender was not found. Select the Blender program");
        let dialog = if cfg!(windows) { dialog.add_filter("Blender", &["exe"]) } else { dialog };
        let picked = dialog.pick_file().ok_or("Blender was not found, and none was selected.")?;
        let blender = blender_program(&picked).ok_or_else(|| format!("{} is not Blender.", picked.display()))?;
        self.store(BLENDER_KEY, &blender.to_string_lossy());
        Ok(blender)
    }

    /// Has `ctx` redrawn when the system's accent colour or mode changes.
    pub fn wake(&self, ctx: egui::Context) {
        self.accent.wake_with(move || ctx.request_repaint());
    }

    pub fn load() -> Self {
        let file = settings_path();
        let values =
            file.as_ref().and_then(|path| std::fs::read(path).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self { file, values: Mutex::new(values), accent: crate::accent::Accent::watch(), simulator: bigstar_host::simulator_available() }
    }
}

impl Services for NativeServices {
    fn load(&self, key: &str) -> Option<String> {
        self.values.lock().ok()?.get(key).cloned()
    }

    fn store(&self, key: &str, value: &str) {
        let Ok(mut values) = self.values.lock() else { return };
        values.insert(key.to_owned(), value.to_owned());
        let Some(path) = &self.file else { return };
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| serde_json::to_vec_pretty(&*values).map_err(std::io::Error::other))
            .and_then(|bytes| std::fs::write(path, bytes));
        if let Err(error) = written {
            log::warn!("could not save settings to {}: {error}", path.display());
        }
    }

    fn can_embed(&self) -> bool {
        true
    }

    fn accent_color(&self) -> Option<[u8; 3]> {
        self.accent.color()
    }

    fn dark_mode(&self) -> Option<bool> {
        self.accent.dark()
    }

    fn connect_embedded(&self, root: &str, waker: Waker) -> Result<Box<dyn Connection>, String> {
        let host = Host::for_desktop(std::path::Path::new(root)).map_err(|e| e.message)?;
        let info = HostInfo { host_version: env!("CARGO_PKG_VERSION").to_owned(), workspace_name: host.workspace_name(), has_workspace: true };
        Ok(Box::new(InProcess::spawn(host.session(), info, Some(waker))))
    }

    fn connect_local_roms(&self, waker: Waker) -> Result<Box<dyn Connection>, String> {
        let host = Host::for_local_roms(bigstar_host::HostOptions::default());
        let info = HostInfo { host_version: env!("CARGO_PKG_VERSION").to_owned(), workspace_name: String::new(), has_workspace: false };
        Ok(Box::new(InProcess::spawn(host.session(), info, Some(waker))))
    }

    fn pick_rom(&self, title: &str) -> Option<String> {
        rfd::FileDialog::new()
            .set_title(title)
            .add_filter("Nintendo DS ROM", ROM_EXTENSIONS)
            .pick_file()
            .map(|path| path.to_string_lossy().into_owned())
    }

    fn pick_save_path(&self, title: &str, suggested: &str, extension: &str) -> Option<String> {
        rfd::FileDialog::new()
            .set_title(title)
            .set_file_name(suggested)
            .add_filter(extension, &[extension])
            .save_file()
            .map(|path| path.to_string_lossy().into_owned())
    }

    fn open_folder(&self, path: &str) -> Result<(), String> {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        std::process::Command::new(opener).arg(path).spawn().map(drop).map_err(|e| format!("could not run {opener}: {e}"))
    }

    fn can_simulate(&self) -> bool {
        self.simulator
    }

    fn can_use_blender(&self) -> bool {
        true
    }

    fn open_in_blender(&self, key: &str, files: &[(&str, &[u8])], fresh: bool) -> Result<String, String> {
        let blender = self.blender()?;
        let folder = fill_blender_folder(key, files)?;
        let edited = folder.join(BLENDER_FILE);
        let mut command = std::process::Command::new(&blender);
        // A file made before is the person's work: it is opened as it is unless they ask to start over, and then
        // Blender keeps the old one beside the new as its backup.
        if edited.is_file() && !fresh {
            // A file made before colours were shown as the game shows them is shown so too; it is not saved here.
            command.arg(&edited).args(["--python-expr", "import bpy; bpy.context.scene.view_settings.view_transform = 'Standard'"]);
        } else {
            command.arg("--python").arg(folder.join("build.py"));
        }
        command.spawn().map_err(|e| format!("could not run {}: {e}", blender.display()))?;
        Ok(edited.to_string_lossy().into_owned())
    }

    fn export_for_blender(&self, key: &str, files: &[(&str, &[u8])]) -> Result<String, String> {
        let blender = self.blender()?;
        let folder = fill_blender_folder(key, files)?;
        Ok(build_blender_file(&blender, &folder)?.to_string_lossy().into_owned())
    }

    fn blender_folder(&self, key: &str) -> Result<String, String> {
        let folder = blender_folder(key)?;
        if !folder.join(BLENDER_FILE).is_file() {
            return Err("There is no Blender file of this world yet: export it, or open it in Blender, first.".to_owned());
        }
        Ok(folder.to_string_lossy().into_owned())
    }

    fn read_from_blender(&self, key: &str) -> Result<String, String> {
        let blender = self.blender()?;
        let folder = blender_folder(key)?;
        let (edited, read) = (folder.join(BLENDER_FILE), folder.join("read.json"));
        if !edited.is_file() {
            return Err(format!("There is no {} yet: open the world in Blender first, and save it there.", edited.display()));
        }
        // What an earlier run wrote is not this run's answer.
        let _ = std::fs::remove_file(&read);
        // No window, none of the person's add-ons or startup file, and no script the file carries.
        // shortcut: the window waits the second or two Blender takes; run it on a thread when that is felt.
        let ran = std::process::Command::new(&blender)
            .args(["--background", "--factory-startup", "--disable-autoexec"])
            .arg(&edited)
            .arg("--python")
            .arg(folder.join("read.py"))
            .arg("--")
            .arg(&read)
            .output()
            .map_err(|e| format!("could not run {}: {e}", blender.display()))?;
        std::fs::read_to_string(&read).map_err(|_| {
            let said = String::from_utf8_lossy(&ran.stderr);
            format!("Blender did not read {}: {}", edited.display(), said.lines().last().unwrap_or("it said nothing"))
        })
    }

    fn play_sound(&self, fill: SoundFill) -> Result<Box<dyn SoundOutput>, String> {
        crate::sound::play(fill)
    }

    fn pick_folder(&self) -> Option<String> {
        rfd::FileDialog::new().set_title("Workspace folder").pick_folder().map(|path| path.to_string_lossy().into_owned())
    }

    fn save_file(&self, title: &str, suggested: &str, extension: &str, bytes: &[u8]) -> Result<bool, String> {
        let Some(path) = rfd::FileDialog::new().set_title(title).set_file_name(suggested).add_filter(extension, &[extension]).save_file() else {
            return Ok(false);
        };
        bigstar_core::write_file_atomically(&path, bytes).map(|()| true).map_err(|e| e.message)
    }

    fn open_file(&self, title: &str, extensions: &[&str]) -> Option<Result<(String, Vec<u8>), String>> {
        let dialog = rfd::FileDialog::new().set_title(title);
        let dialog = if extensions.is_empty() { dialog } else { dialog.add_filter(extensions.join(", "), extensions) };
        let path = dialog.pick_file()?;
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Some(std::fs::read(&path).map(|bytes| (name, bytes)).map_err(|e| format!("could not read {}: {e}", path.display())))
    }
}
