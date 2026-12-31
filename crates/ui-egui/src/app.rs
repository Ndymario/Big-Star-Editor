//! The application: which screen is showing and what its menus and buttons do. With a project open it is
//! `MainWindow`: the level list and the picker on the left, the documents in the middle, the properties on the right.

use std::sync::Arc;

use bigstar_client::{Connection, ConnectionState, Waker, WebSocket, websocket_url};
use bigstar_protocol::{DirectoryEntryKind, LevelId, ProjectSettings};
use egui::{Color32, Key, Modifiers, RichText, Ui, ViewportCommand};

use crate::canvas::{Art, TexturePool};
use crate::controls::{self, Button, Choice as _, Row, TextField, Width};
use crate::files::{FilesDock, OpenRequest};
use crate::i18n::{self, Language, tr, tr_n};
use crate::level_view::CanvasOptions;
use crate::motion;
use crate::picker::{self, PickerState};
use crate::services::{ROM_EXTENSIONS, Services, is_rom_name, rom_extension};
use crate::session::Session;
use crate::theme::{self, CustomTheme, Mode, Theme, Tokens};
use crate::theme_editor::{self, ThemeDraft};
use crate::tools::{self, Tools};
use crate::workspace::Workspace;
use crate::zoom_canvas::Grids;
use crate::{dialogs, icons, level_data, level_list, properties_ui};

/// Storage keys, so a shell can seed them.
pub const RECENT_HOSTS_KEY: &str = "recent_hosts";
pub const EMBEDDED_ROOT_KEY: &str = "embedded_root";
const RECENT_LIMIT: usize = 8;
const ICON: &[u8] = include_bytes!("../../../packaging/bigstar.png");

#[derive(Default)]
struct ConnectForm {
    host: String,
    token: String,
    root: String,
    recent: Vec<String>,
    error: Option<String>,
    loaded: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Leave {
    Project,
    Host,
}

/// A question waiting for the person, about edits that would be lost.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Leave(Leave),
    Close(LevelId),
    CloseSounds,
    CloseWorldMaps,
    Quit,
}

enum Action {
    Undo,
    Redo,
    History {
        undo: bool,
        steps: usize,
    },
    Save,
    Leave(Leave),
    OpenProject(String),
    Refresh,
    Browse(String),
    ChooseRom(String),
    UseCleanRom(String),
    /// Asks for the clean ROM with the system's file dialog.
    PickCleanRom,
    SaveRomAs,
    UploadRom,
    DownloadRom,
    CancelCleanRom,
}

/// The left panel's tabs.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Left {
    #[default]
    Levels,
    Layers,
    Palette,
    Filesystem,
    WorldMaps,
    Sounds,
}

/// The right-hand panel's two tabs.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Side {
    #[default]
    Properties,
    LevelData,
}

pub struct BigStarApp {
    services: Box<dyn Services>,
    form: ConnectForm,
    pub(crate) session: Option<Session>,
    /// What the workspace is remembered under: the host's address, or the embedded host's folder.
    host_key: String,
    confirm: Option<Confirm>,
    /// The person said the window may close with unsaved edits.
    allow_quit: bool,
    pub(crate) builds: crate::builds::Builds,
    /// The interface language, kept with the other per-machine choices.
    pub(crate) language: Language,
    /// The theme, kept with them.
    theme: Theme,
    /// The themes made or imported here, kept as soon as they are saved.
    custom_themes: Vec<CustomTheme>,
    /// The system's accent colour, as of this frame.
    accent: Option<Color32>,
    /// The system's light or dark mode, as of this frame, where it says.
    system: Option<egui::Theme>,
    /// The palette the style was last set from; `None` before the first frame.
    styled: Option<Tokens>,
    /// The change to the palette now in effect, under way or done; `None` before the first frame.
    fade: Option<Fade>,
    /// The Preferences window's choices while it is open.
    pub(crate) preferences: Option<Preferences>,
    /// The tab of the Preferences window last looked at, which it opens on again in this run.
    preferences_tab: PreferencesTab,
    /// Whether the About window is open.
    about: bool,
    /// The editor's icon for the About window, uploaded the first time it opens.
    about_icon: Option<egui::TextureHandle>,
    actions: Vec<Action>,
    textures: TexturePool,
    pub(crate) picker: PickerState,
    pub(crate) workspace: Workspace,
    pub(crate) tools: Tools,
    pub(crate) files: FilesDock,
    left: Left,
    layer_list: crate::layer_list::LayerListState,
    /// What is typed above the list of sounds.
    sound_filter: String,
    side: Side,
    /// The canvas toolbar's switches, the same on every canvas.
    canvas_options: CanvasOptions,
    /// How the simulation is played, as last stored.
    simulation: crate::simulation::Options,
    /// The graphics canvases' grid switches, as last stored.
    grids: Grids,
    /// The connection is the desktop's own host for a ROM on this machine, which holds nothing but that ROM.
    local_rom: bool,
    /// A ROM to upload has been asked for from a picker that answers later.
    awaiting_upload: bool,
    /// A theme to import has been asked for from a picker that answers later.
    awaiting_theme: bool,
    /// Level-data value cells being typed in.
    data_drafts: level_data::Drafts,
}

/// From one palette to another, over [`motion::SLOW`] from `start`.
struct Fade {
    from: Tokens,
    to: Tokens,
    start: f64,
}

/// Where the interface language is kept.
pub const LANGUAGE_KEY: &str = "language";
/// Where the choice of theme is kept, as [`Theme::stored`] writes it.
pub const THEME_KEY: &str = "theme";
/// Where the themes made or imported are kept, as [`theme::stored_themes`] writes them.
pub const CUSTOM_THEMES_KEY: &str = "custom_themes";
/// Where the canvas toolbar's switches are kept.
pub const CANVAS_OPTIONS_KEY: &str = "canvas_options";
/// Where how the simulation is played is kept.
pub const SIMULATION_KEY: &str = "simulation";
/// Where the graphics canvases' grid switches are kept.
pub const GRIDS_KEY: &str = "graphics_grids";

/// The Preferences window: the language is this machine's; the autosave interval and the backups kept are the open
/// project's, kept by its host.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Preferences {
    pub(crate) language: Language,
    pub(crate) theme: Theme,
    /// Whether the themes shown, and previewed, are the dark mode's or the light's.
    pub(crate) showing_dark: bool,
    pub(crate) autosave_minutes: u32,
    pub(crate) backups_kept: u32,
    /// The theme being edited, which the interface shows meanwhile.
    pub(crate) draft: Option<ThemeDraft>,
    /// Asking whether to delete the chosen theme.
    deleting: bool,
    /// The import box is open, with what has been pasted into it.
    importing: bool,
    pub(crate) import_text: String,
    /// What the last thing done to a theme came to, and whether it is a failure.
    notice: Option<String>,
    notice_failed: bool,
    /// Something had the keyboard last frame that Escape closes on its own, leaving this window open.
    escape_taken: bool,
}

impl Preferences {
    fn tell(&mut self, text: String, failed: bool) {
        self.notice = Some(text);
        self.notice_failed = failed;
    }
}

/// The Preferences window's tabs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum PreferencesTab {
    #[default]
    General,
    Appearance,
}

/// Wide enough for three theme cards and a scroll bar.
const PREFERENCES_WIDTH: f32 = 410.0;

/// The autosave interval and the backups kept, as Preferences shows them.
fn project_preferences(settings: Option<&ProjectSettings>) -> (u32, u32) {
    (settings.map_or(1, |s| s.autosave_minutes.max(1)), settings.map_or(10, |s| s.backups_kept.max(1)))
}

/// What applies to this computer and what to the open project.
fn general_tab(ui: &mut Ui, preferences: &mut Preferences, project: Option<&str>) {
    controls::section(ui, tr!("app.preferences.this_computer"), |ui| {
        egui::Grid::new("preferences-computer").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(tr!("preferences.language"));
            controls::drop_down("preference-language").selected_text(preferences.language.name()).show_ui(ui, |ui| {
                for language in Language::ALL {
                    ui.choice_value(&mut preferences.language, language, language.name());
                }
            });
            ui.end_row();
        });
    });
    ui.add_space(8.0);
    let title = project.map_or_else(|| tr!("app.preferences.this_project").to_owned(), |name| tr!("app.preferences.this_project_named", name));
    controls::section(ui, &title, |ui| {
        let open = project.is_some();
        egui::Grid::new("preferences-project").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(tr!("app.preferences.autosave_every"));
            ui.add_enabled(open, controls::number(&mut preferences.autosave_minutes).range(1..=60).suffix(" min"))
                .on_hover_text(tr!("app.preferences.autosave_hint"));
            ui.end_row();
            ui.label(tr!("app.preferences.keep_the_last"));
            ui.add_enabled(open, controls::number(&mut preferences.backups_kept).range(1..=100).suffix(tr!("app.preferences.backups_suffix")))
                .on_hover_text(tr!("app.preferences.backups_hint"));
            ui.end_row();
        });
        if !open {
            ui.weak(tr!("app.preferences.per_project"));
        }
    });
}

/// The mode, the theme drawn in it, and what can be done with that theme.
fn appearance_tab(
    ui: &mut Ui,
    preferences: &mut Preferences,
    custom: &[CustomTheme],
    accent: Option<Color32>,
    system: Option<egui::Theme>,
    action: &mut Option<ThemeAction>,
) {
    egui::Grid::new("preference-mode").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label(tr!("app.preferences.mode"));
        ui.horizontal(|ui| {
            for mode in Mode::ALL {
                if ui.choice_value(&mut preferences.theme.mode, mode, mode.name()).changed() {
                    preferences.showing_dark = preferences.theme.is_dark(system);
                }
            }
        });
        ui.end_row();
        // Following the system, which may turn dark on a schedule, each mode has its own theme to choose.
        if preferences.theme.mode == Mode::System {
            ui.label(tr!("app.preferences.theme_for"));
            ui.horizontal(|ui| {
                ui.choice_value(&mut preferences.showing_dark, false, tr!("app.preferences.light_mode"));
                ui.choice_value(&mut preferences.showing_dark, true, tr!("app.preferences.dark_mode"));
            });
            ui.end_row();
        }
    });
    ui.add_space(6.0);
    let dark = preferences.showing_dark;
    let chosen = preferences.theme.family(custom, dark);
    // The cards take what the rest leaves, so that the box Import opens leaves the window as it was.
    let mut footer = controls::Footer::new(ui, "preference-theme-actions", 130.0);
    let cards = footer.room_above(ui, 96.0);
    egui::ScrollArea::vertical().id_salt("preference-themes").max_height(cards).min_scrolled_height(cards).auto_shrink(false).show(ui, |ui| {
        egui::Grid::new("preference-themes").num_columns(3).spacing([8.0, 8.0]).show(ui, |ui| {
            for (index, family) in theme::all_themes(custom).enumerate() {
                let palette = preferences.theme.accented(family.variant(dark).clone(), accent);
                if controls::theme_card(ui, family.display_name(), &palette, chosen.id == family.id).clicked() {
                    preferences.theme.set_family(dark, family.id);
                    preferences.deleting = false;
                }
                if index % 3 == 2 {
                    ui.end_row();
                }
            }
        });
    });
    footer.start(ui);
    ui.add_enabled_ui(accent.is_some(), |ui| {
        controls::checkbox(ui, &mut preferences.theme.system_accent, tr!("app.preferences.system_accent"))
            .on_disabled_hover_text(tr!("app.preferences.system_accent_unknown"));
    });
    ui.add_space(4.0);
    // The buttons act on the theme as it stands, which a card clicked above may just have changed.
    let chosen = preferences.theme.family(custom, dark);
    controls::one_line(ui, RichText::new(tr!("app.preferences.selected", name = chosen.display_name())).strong(), 0.0);
    if preferences.deleting {
        ui.horizontal(|ui| {
            ui.label(tr!("app.preferences.delete_theme_question", name = chosen.display_name()));
            if Button::new(tr!("common.delete")).danger().show(ui).clicked() {
                *action = Some(ThemeAction::Delete);
            }
            if Button::new(tr!("app.preferences.keep")).show(ui).clicked() {
                preferences.deleting = false;
            }
        });
    } else {
        ui.horizontal(|ui| {
            if chosen.built_in {
                if Button::new(tr!("app.preferences.customize_theme")).show(ui).on_hover_text(tr!("app.preferences.customize_hint")).clicked() {
                    *action = Some(ThemeAction::Customize);
                }
            } else {
                if Button::new(tr!("app.preferences.edit_theme")).show(ui).clicked() {
                    *action = Some(ThemeAction::Edit);
                }
                if Button::new(tr!("app.preferences.duplicate_theme")).show(ui).clicked() {
                    *action = Some(ThemeAction::Customize);
                }
                if Button::new(tr!("app.preferences.delete_theme")).show(ui).clicked() {
                    preferences.deleting = true;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                controls::menu_button(ui, tr!("common.export"), |ui| {
                    if Button::menu(tr!("app.preferences.save_as_file")).show(ui).clicked() {
                        *action = Some(ThemeAction::Export);
                        ui.close();
                    }
                    if Button::menu(tr!("app.preferences.copy_as_json")).show(ui).clicked() {
                        *action = Some(ThemeAction::CopyJson);
                        ui.close();
                    }
                });
            });
        });
    }
    if Button::new(tr!("common.import")).selected(preferences.importing).show(ui).clicked() {
        preferences.importing = !preferences.importing;
    }
    if preferences.importing {
        // A whole theme is far taller than the window has room for, so it scrolls in a box of its own.
        let height = controls::code_field_height(ui, 4);
        egui::ScrollArea::vertical().id_salt("theme-json").max_height(height).min_scrolled_height(height).show(ui, |ui| {
            TextField::multiline(&mut preferences.import_text)
                .code()
                .hint(tr!("app.preferences.paste_hint"))
                .name(tr!("app.preferences.theme_json"))
                .show(ui);
        });
        ui.horizontal(|ui| {
            if Button::new(tr!("app.preferences.import_theme")).enabled(!preferences.import_text.trim().is_empty()).show(ui).clicked() {
                *action = Some(ThemeAction::ImportPasted);
            }
            if Button::new(tr!("app.preferences.choose_file")).show(ui).clicked() {
                *action = Some(ThemeAction::ChooseFile);
            }
        });
    }
    let failed = preferences.notice_failed;
    controls::notice_line(ui, &mut preferences.notice, failed);
    footer.end(ui);
}

/// What the buttons under the themes ask for, done once the window is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeAction {
    Customize,
    Edit,
    Delete,
    Export,
    CopyJson,
    ImportPasted,
    ChooseFile,
}

fn waker(ctx: &egui::Context) -> Waker {
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

/// `ws://host:port/ws` and `ws://host:port` both name a host; the transport wants the second.
fn host_base(address: &str) -> String {
    let trimmed = address.trim().trim_end_matches('/');
    trimmed.strip_suffix("/ws").unwrap_or(trimmed).trim_end_matches('/').to_owned()
}

fn join(directory: &str, name: &str) -> String {
    if directory.is_empty() { name.to_owned() } else { format!("{directory}/{name}") }
}

fn parent(directory: &str) -> String {
    directory.rsplit_once('/').map(|(head, _)| head.to_owned()).unwrap_or_default()
}

impl BigStarApp {
    pub fn new(services: Box<dyn Services>) -> Self {
        let language = services.load(LANGUAGE_KEY).map_or_else(Language::default, |code| Language::from_code(&code));
        i18n::set(language);
        let theme = services.load(THEME_KEY).map_or_else(Theme::default, |stored| Theme::parse(&stored));
        let custom_themes = services.load(CUSTOM_THEMES_KEY).map_or_else(Vec::new, |stored| theme::parse_stored_themes(&stored));
        let canvas_options = services.load(CANVAS_OPTIONS_KEY).and_then(|stored| serde_json::from_str(&stored).ok()).unwrap_or_default();
        let simulation = services.load(SIMULATION_KEY).and_then(|stored| serde_json::from_str(&stored).ok()).unwrap_or_default();
        let grids = services.load(GRIDS_KEY).and_then(|stored| serde_json::from_str(&stored).ok()).unwrap_or_default();
        Self {
            services,
            language,
            theme,
            custom_themes,
            accent: None,
            system: None,
            styled: None,
            fade: None,
            preferences: None,
            preferences_tab: PreferencesTab::default(),
            about: false,
            about_icon: None,
            form: ConnectForm::default(),
            session: None,
            host_key: String::new(),
            confirm: None,
            allow_quit: false,
            builds: crate::builds::Builds::default(),
            actions: Vec::new(),
            textures: TexturePool::default(),
            picker: PickerState::default(),
            workspace: Workspace::default(),
            tools: Tools::default(),
            files: FilesDock::default(),
            left: Left::default(),
            layer_list: Default::default(),
            sound_filter: String::new(),
            side: Side::default(),
            canvas_options,
            simulation,
            grids,
            data_drafts: level_data::Drafts::new(),
            local_rom: false,
            awaiting_upload: false,
            awaiting_theme: false,
        }
    }

    /// Starts on a connection that already exists (screenshots, tests).
    pub fn with_connection(services: Box<dyn Services>, conn: Box<dyn Connection>) -> Self {
        let mut app = Self::new(services);
        app.host_key = "local".to_owned();
        app.session = Some(Session::new(conn));
        app
    }

    /// A switch flipped on one canvas' toolbar is flipped on them all, and remembered; a level that arrives takes
    /// them as they stand.
    fn share_canvas_options(&mut self) {
        let Some(session) = &mut self.session else { return };
        if let Some(changed) = session.levels.values().map(|view| view.options).find(|options| *options != self.canvas_options) {
            self.canvas_options = changed;
            if let Ok(stored) = serde_json::to_string(&changed) {
                self.services.store(CANVAS_OPTIONS_KEY, &stored);
            }
        }
        session.canvas_options = self.canvas_options;
        for view in session.levels.values_mut() {
            view.options = self.canvas_options;
        }
    }

    /// How the simulation is played: handed to a new session, and remembered when it is changed.
    fn share_simulation_options(&mut self, ctx: &egui::Context) {
        let Some(session) = &mut self.session else { return };
        if session.simulation.is_none() {
            session.simulation_options = self.simulation.clone();
        } else if session.simulation_options != self.simulation && !ctx.input(|input| input.pointer.any_down()) {
            // Once a drag is over rather than at each step of it: the desktop writes its settings file.
            self.simulation = session.simulation_options.clone();
            if let Ok(stored) = serde_json::to_string(&self.simulation) {
                self.services.store(SIMULATION_KEY, &stored);
            }
        }
    }

    /// The graphics canvases' grid switches: handed to them on the first frame, and remembered when one is flipped.
    fn share_grids(&mut self, ctx: &egui::Context) {
        match Grids::stored(ctx) {
            None => self.grids.set(ctx),
            Some(grids) if grids != self.grids => {
                self.grids = grids;
                if let Ok(stored) = serde_json::to_string(&grids) {
                    self.services.store(GRIDS_KEY, &stored);
                }
            }
            Some(_) => {}
        }
    }

    /// Chooses the dark or the light mode of the theme, as Preferences would.
    pub fn set_dark(&mut self, dark: bool) {
        self.set_theme(Theme { mode: if dark { Mode::Dark } else { Mode::Light }, ..self.theme.clone() });
    }

    /// Chooses the theme, as Preferences would.
    pub fn set_theme(&mut self, theme: Theme) {
        self.services.store(THEME_KEY, &theme.stored());
        self.theme = theme;
    }

    fn store_custom_themes(&self) {
        if let Some(stored) = theme::stored_themes(&self.custom_themes) {
            self.services.store(CUSTOM_THEMES_KEY, &stored);
        }
    }

    /// Does what a button under the themes in Preferences asked for.
    fn theme_action(&mut self, ctx: &egui::Context, action: ThemeAction) {
        let Some(preferences) = &mut self.preferences else { return };
        let dark = preferences.showing_dark;
        let chosen = preferences.theme.family(&self.custom_themes, dark);
        match action {
            ThemeAction::Customize => preferences.draft = Some(ThemeDraft::copy_of(chosen, &preferences.theme, self.accent, dark)),
            ThemeAction::Edit => preferences.draft = Some(ThemeDraft::of(chosen, dark)),
            ThemeAction::Delete => {
                let id = chosen.id.to_owned();
                preferences.deleting = false;
                preferences.tell(tr!("app.preferences.deleted", name = chosen.display_name()), false);
                preferences.theme.forget(&id);
                self.custom_themes.retain(|theme| theme.id != id);
                self.store_custom_themes();
                let mut saved = self.theme.clone();
                if saved.forget(&id) {
                    self.set_theme(saved);
                }
            }
            ThemeAction::Export => {
                let suggested = theme::theme_file_name(chosen.name);
                let written = theme::theme_file(chosen)
                    .and_then(|file| self.services.save_file(tr!("app.preferences.export_theme"), &suggested, "json", file.as_bytes()));
                match written {
                    Ok(true) => preferences.tell(tr!("app.preferences.exported", name = chosen.display_name()), false),
                    Ok(false) => {}
                    Err(error) => preferences.tell(tr!("app.preferences.export_failed", error), true),
                }
            }
            ThemeAction::CopyJson => match theme::theme_file(chosen) {
                Ok(file) => {
                    ctx.copy_text(file);
                    preferences.tell(tr!("app.preferences.theme_copied").to_owned(), false);
                }
                Err(error) => preferences.tell(tr!("app.preferences.export_failed", error), true),
            },
            ThemeAction::ImportPasted => {
                let pasted = preferences.import_text.clone();
                self.import_theme(&pasted);
            }
            ThemeAction::ChooseFile => match self.services.open_file(tr!("app.preferences.import_theme"), &["json"]) {
                Some(Ok((_, bytes))) => self.import_theme_file(&bytes),
                Some(Err(error)) => preferences.tell(tr!("app.preferences.import_failed", error), true),
                None => {
                    self.awaiting_theme = self.services.pick_file_later(&["json"]);
                    // A picker that was backed out of never answers; this answer is not for it.
                    self.awaiting_upload &= !self.awaiting_theme;
                }
            },
        }
    }

    fn import_theme_file(&mut self, bytes: &[u8]) {
        match std::str::from_utf8(bytes) {
            Ok(text) => self.import_theme(text),
            Err(_) => self.report_theme_import(tr!("app.preferences.not_text").to_owned()),
        }
    }

    /// Keeps the theme `text` holds and chooses it, to be seen as it is, without the system's accent colour; what is
    /// pasted stays in its box if it is no theme, to be corrected.
    fn import_theme(&mut self, text: &str) {
        let mut imported = match theme::parse_theme_file(text) {
            Ok(imported) => imported,
            Err(error) => return self.report_theme_import(error),
        };
        imported.id = theme::new_theme_id(&self.custom_themes);
        imported.name = theme::distinct_name(&self.custom_themes, &imported.name, None);
        let (id, name) = (imported.id.clone(), imported.name.clone());
        self.custom_themes.push(imported);
        self.store_custom_themes();
        if let Some(preferences) = &mut self.preferences {
            preferences.theme.set_family(preferences.showing_dark, &id);
            preferences.theme.system_accent = false;
            preferences.importing = false;
            preferences.import_text.clear();
            preferences.tell(tr!("app.preferences.imported", name), false);
        }
    }

    fn report_theme_import(&mut self, error: String) {
        let message = tr!("app.preferences.import_failed", error);
        match (&mut self.preferences, &mut self.session) {
            (Some(preferences), _) => preferences.tell(message, true),
            // The window closed while a browser's picker was open.
            (None, Some(session)) => session.report(message),
            (None, None) => {}
        }
    }

    /// Keeps the theme being edited and chooses it, without the system's accent colour, which would hide its own.
    fn save_draft(&mut self) {
        let Some(preferences) = &mut self.preferences else { return };
        let Some(draft) = preferences.draft.take() else { return };
        let id = draft.editing.clone().unwrap_or_else(|| theme::new_theme_id(&self.custom_themes));
        let name = theme::distinct_name(&self.custom_themes, &draft.name, draft.editing.as_deref());
        preferences.showing_dark = draft.shown_dark;
        preferences.theme.set_family(draft.shown_dark, &id);
        preferences.theme.system_accent = false;
        preferences.tell(tr!("app.preferences.saved", name), false);
        let saved = CustomTheme { id, name, light: draft.light, dark: draft.dark };
        match self.custom_themes.iter_mut().find(|theme| theme.id == saved.id) {
            Some(existing) => *existing = saved,
            None => self.custom_themes.push(saved),
        }
        self.store_custom_themes();
    }

    /// The fonts once, and the style whenever the palette changes: as the system's mode changes, when the theme follows
    /// it, and with a theme chosen in Preferences while the window is open, before it is saved.
    fn style(&mut self, ctx: &egui::Context) {
        if self.styled.is_none() {
            ctx.set_fonts(crate::theme::fonts());
        }
        self.accent = self.services.accent_color().map(|[r, g, b]| Color32::from_rgb(r, g, b));
        self.system = self.services.dark_mode().map(|dark| if dark { egui::Theme::Dark } else { egui::Theme::Light }).or_else(|| ctx.system_theme());
        let draft = self.preferences.as_ref().and_then(|preferences| Some((preferences.draft.as_ref()?, preferences.showing_dark)));
        let tokens = match (&self.preferences, draft) {
            // Without the system's accent colour, which would hide the theme's own being edited.
            (_, Some((draft, dark))) => draft.palette(dark).clone(),
            (Some(preferences), None) => preferences.theme.tokens(&self.custom_themes, preferences.showing_dark, self.accent),
            (None, None) => self.theme.tokens(&self.custom_themes, self.theme.is_dark(self.system), self.accent),
        };
        let editing = draft.is_some();
        // The first palette is taken at once; a later one fades in from what is on screen, even halfway through a fade.
        let now = ctx.input(|i| i.time);
        let fade = match self.fade.take() {
            Some(fade) if fade.to == tokens => fade,
            // A colour being dragged in the theme editor keeps up with the pointer.
            Some(fade) if editing && fade.to.dark == tokens.dark => Fade { from: tokens.clone(), to: tokens, start: now - f64::from(motion::SLOW) },
            _ => Fade { from: self.styled.clone().unwrap_or_else(|| tokens.clone()), to: tokens, start: now },
        };
        let t = ((now - fade.start) as f32 / motion::SLOW).clamp(0.0, 1.0);
        if t < 1.0 {
            ctx.request_repaint();
        }
        let shown = fade.from.mix(&fade.to, egui::emath::easing::cubic_in_out(t));
        if self.styled.as_ref() != Some(&shown) {
            crate::theme::apply(ctx, &shown);
            self.styled = Some(shown);
        }
        self.fade = Some(fade);
    }

    pub fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    pub fn session_mut(&mut self) -> Option<&mut Session> {
        self.session.as_mut()
    }

    /// Whether a file is open as a document (screenshots).
    pub fn has_document(&self, path: &str) -> bool {
        self.workspace.files.values().any(|doc| doc.path == path)
    }

    /// Chooses what an open graphics document shows: its image/cell choice and sheet width (screenshots).
    pub fn choose_for_screenshot(&mut self, path: &str, primary: usize, width: usize) {
        if let Some(doc) = self.workspace.files.values_mut().find(|doc| doc.path == path)
            && let crate::workspace::FileView::Graphics(graphics, _) = &mut doc.view
        {
            graphics.set_primary(primary);
            graphics.set_width(width);
        }
    }

    /// Asks for the tileset workspace of an open level, by area (screenshots).
    pub fn open_tilesets_for_screenshot(&mut self, area: &str) {
        if let Some(session) = &mut self.session
            && let Some(level) = session.levels.values().find(|view| view.snapshot.area == area).map(|view| view.snapshot.level)
        {
            session.request_tileset_resources(bigstar_protocol::GraphicsSubject::Level(level));
        }
    }

    /// Shows the Layers tab of the left panel (screenshots).
    pub fn layer_list_for_screenshot(&mut self) {
        self.left = Left::Layers;
    }

    /// Brings a tab of every open tileset workspace forward: 0 Graphics … 6 Tileset layer (screenshots).
    pub fn tileset_tab_for_screenshot(&mut self, index: usize) {
        for (doc, _) in self.workspace.tilesets.values_mut() {
            if let Some((tab, _)) = crate::tileset_editor::TABS.get(index) {
                doc.tab = *tab;
            }
        }
    }

    /// Pairs an open graphics document with a palette from anywhere, as dropping it on its palette row would
    /// (screenshots).
    pub fn pair_for_screenshot(&mut self, path: &str, palette: &str) {
        if let Some(doc) = self.workspace.files.values_mut().find(|doc| doc.path == path) {
            doc.waiting.push((palette.to_owned(), Some(true)));
        }
        if let Some(session) = &mut self.session {
            session.read_file(palette, crate::session::FileRead::Companion);
        }
    }

    fn load_form(&mut self) {
        if self.form.loaded {
            return;
        }
        self.form.loaded = true;
        self.form.recent =
            self.services.load(RECENT_HOSTS_KEY).map(|v| v.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect()).unwrap_or_default();
        self.form.host = self.form.recent.first().cloned().unwrap_or_else(|| self.services.default_host());
        self.form.root = self.services.load(EMBEDDED_ROOT_KEY).unwrap_or_default();
        // A page the host handed out with its token is for that host.
        if let Some(token) = self.services.default_token() {
            self.form.token = token;
            self.form.host = self.services.default_host();
        }
    }

    fn remember_host(&mut self, host: &str) {
        self.form.recent.retain(|h| h != host);
        self.form.recent.insert(0, host.to_owned());
        self.form.recent.truncate(RECENT_LIMIT);
        self.services.store(RECENT_HOSTS_KEY, &self.form.recent.join("\n"));
    }

    /// Connects to a host as the connect screen's button would.
    pub fn connect_to_host(&mut self, ctx: &egui::Context, host: &str, token: &str) {
        self.form.host = host.to_owned();
        self.form.token = token.to_owned();
        self.connect_remote(ctx);
    }

    fn start(&mut self, conn: Box<dyn Connection>, host_key: String) {
        self.form.error = None;
        self.host_key = host_key;
        self.local_rom = false;
        self.workspace = Workspace::default();
        self.session = Some(Session::new(conn));
    }

    /// Asks for a `.nds` on this machine and opens it to edit directly, as NSMB Editor's Open ROM does: with the
    /// desktop's own host for it, which has no workspace.
    pub fn open_local_rom(&mut self, ctx: &egui::Context) {
        let Some(path) = self.services.pick_rom(tr!("app.dialog.open_rom")) else { return };
        match self.services.connect_local_roms(waker(ctx)) {
            Ok(conn) => {
                self.start(conn, format!("rom:{path}"));
                self.local_rom = true;
                if let Some(session) = &mut self.session {
                    session.open_rom(&path);
                }
            }
            Err(message) => self.form.error = Some(message),
        }
    }

    /// Asks for a ROM to send to the host and edit there.
    fn upload_rom(&mut self) {
        let Some(session) = &mut self.session else { return };
        match self.services.open_file(tr!("app.dialog.upload_rom"), ROM_EXTENSIONS) {
            Some(Ok((name, bytes))) => session.upload_rom(&name, &bytes),
            Some(Err(error)) => session.report(error),
            None => {
                self.awaiting_upload = self.services.pick_file_later(ROM_EXTENSIONS);
                // A picker that was backed out of never answers; this answer is not for it.
                self.awaiting_theme &= !self.awaiting_upload;
            }
        }
    }

    fn connect_remote(&mut self, ctx: &egui::Context) {
        let base = host_base(&self.form.host);
        if base.is_empty() {
            self.form.error = Some(tr!("app.connect.enter_address").to_owned());
            return;
        }
        self.remember_host(&base);
        let conn = WebSocket::connect(&websocket_url(&base, &self.form.token), &self.form.token, Some(waker(ctx)));
        self.start(Box::new(conn), base);
    }

    fn connect_embedded(&mut self, ctx: &egui::Context) {
        let root = self.form.root.trim().to_owned();
        if root.is_empty() {
            self.form.error = Some(tr!("app.connect.choose_folder").to_owned());
            return;
        }
        match self.services.connect_embedded(&root, waker(ctx)) {
            Ok(conn) => {
                self.services.store(EMBEDDED_ROOT_KEY, &root);
                self.start(conn, format!("embedded:{root}"));
                if let Some(session) = &mut self.session {
                    session.local_files = true;
                }
            }
            Err(message) => self.form.error = Some(message),
        }
    }

    /// Per-frame work that is not drawing: take in what the host sent, and follow it.
    pub fn logic(&mut self, ctx: &egui::Context) {
        i18n::set(self.language);
        if let Some(session) = &mut self.session
            && session.poll()
        {
            ctx.request_repaint();
        }
        if let Some(session) = &mut self.session
            && session.follow_simulation()
        {
            ctx.request_repaint();
        }
        if let Some(session) = &mut self.session
            && let Some(simulation) = &mut session.simulation
        {
            simulation.upload(ctx);
            // The game, a world map's song and the Music & Sound tab are never heard at once: the one started last is,
            // and the game is heard again once the others are done.
            let sound = session.simulation_options.sound;
            if std::mem::take(&mut simulation.claims_speakers) && sound {
                self.workspace.quiet();
            }
            simulation.speak(&*self.services, sound && !self.workspace.heard());
        }
        if self.awaiting_theme
            && let Some(picked) = self.services.take_picked_file()
        {
            self.awaiting_theme = false;
            match picked {
                Ok((_, bytes)) => self.import_theme_file(&bytes),
                Err(error) => self.report_theme_import(error),
            }
        }
        if let Some(reason) = self.session.as_ref().and_then(|s| s.ended.clone()) {
            self.form.error = Some(tr!("app.disconnected", reason));
            self.session = None;
        }
        // A ROM picked on this machine that would not open leaves nothing to show but the start screen and why.
        if self.local_rom
            && let Some(session) = &self.session
            && session.project.is_none()
            && let Some(notice) = session.notice.as_ref().filter(|notice| notice.error)
        {
            self.form.error = Some(notice.text.clone());
            self.session = None;
        }
        let Some(session) = &mut self.session else { return };
        if self.awaiting_upload
            && let Some(picked) = self.services.take_picked_file()
        {
            self.awaiting_upload = false;
            match picked {
                Ok((name, bytes)) => session.upload_rom(&name, &bytes),
                Err(error) => session.report(error),
            }
        }
        if let Some((name, bytes)) = session.downloaded.take()
            && let Err(error) = self.services.save_file(tr!("app.dialog.download_rom"), &name, rom_extension(&name), &bytes)
        {
            session.report(error);
        }
        self.workspace.sync(session);
        self.tools.take_bytes(session, &*self.services);
        self.tools.open_metadata(session);
        self.builds.follow(session);
        if let Some((bytes, target)) = session.banner.take() {
            self.workspace.open_banner(&bytes, &target);
        }
        // A world asked for from the World Maps tab: shown at once when the maps are here, else when they arrive.
        if let Some(world) = session.open_world {
            let maps = session.world_maps.take();
            if self.workspace.show_world_map(world, maps, session.project_epoch) {
                session.open_world = None;
            } else {
                session.request_world_maps();
            }
        }
        if let Some(resources) = session.tileset_resources.take() {
            let title = crate::layer_list::title(session, &resources.subject);
            match crate::tileset_editor::TilesetDoc::open(resources, &title) {
                Ok(doc) => self.workspace.open_tileset(doc),
                Err(error) => session.report(error),
            }
        }
        for request in self.files.follow(session, &*self.services) {
            let reads = match request {
                OpenRequest::Hex { path, bytes } => self.workspace.open_file(&path, &bytes, crate::editors::EditorKind::None, None, false),
                // A palette or graphics opened while an editor could take it may be meant for that editor.
                OpenRequest::Editor { path, bytes, kind, metadata } if self.workspace.offer_attach(&path, &bytes, kind, metadata) => Vec::new(),
                OpenRequest::Editor { path, bytes, kind, metadata } => {
                    open_editor(&*self.services, &mut self.workspace, session.filesystem.as_ref(), &path, &bytes, kind, metadata)
                }
            };
            for companion in reads {
                session.read_file(&companion, crate::session::FileRead::Companion);
            }
        }
        self.workspace.companions(session.take_file_reads(crate::session::FileRead::Companion));
        self.workspace.remember(session, &*self.services, &self.host_key);
        if self.confirm.is_none()
            && let Some(level) = self.workspace.asking_close.take()
        {
            self.confirm = Some(Confirm::Close(level));
        }
        if self.confirm.is_none() && std::mem::take(&mut self.workspace.sounds.asking_close) {
            self.confirm = Some(Confirm::CloseSounds);
        }
        if self.confirm.is_none() && std::mem::take(&mut self.workspace.asking_close_world_maps) {
            self.confirm = Some(Confirm::CloseWorldMaps);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        i18n::set(self.language);
        let ctx = ui.ctx().clone();
        self.style(&ctx);
        self.share_canvas_options();
        self.share_simulation_options(&ctx);
        self.share_grids(&ctx);
        self.logic(&ctx);
        if self.session.is_none() {
            self.load_form();
            self.connect_screen(ui, &ctx);
            return;
        }
        self.guard_quit(&ctx);
        self.shortcuts(&ctx);
        self.top_bar(ui);
        self.bottom_bar(ui);
        // The canvas takes keys only when nothing else wants them: no text field, no question waiting.
        let keyboard = !ctx.egui_wants_keyboard_input() && self.confirm.is_none() && self.workspace.asking_attach.is_none();
        let project_open = self.session.as_ref().is_some_and(|s| s.connected() && s.project.is_some());
        if project_open {
            self.left_panel(ui);
            if !self.workspace.without_properties() {
                self.right_panel(ui);
            }
        }
        egui::CentralPanel::default().show(ui, |ui| {
            let Some(session) = &mut self.session else { return };
            if !session.connected() {
                controls::loading(ui, tr!("app.connecting"));
            } else if session.project.is_some() {
                self.workspace.show(ui, session, &mut self.textures, keyboard, &*self.services);
            } else if session.has_workspace() {
                self.workspace_screen(ui);
            } else {
                self.rom_screen(ui);
            }
        });
        if let Some(session) = &mut self.session {
            self.workspace.show_detached(&ctx, session, &mut self.textures, keyboard);
            self.tools.show(&ctx, session, &mut self.workspace);
            self.builds.windows(&ctx, session);
            crate::simulation::window(&ctx, session);
        }
        self.preferences_window(&ctx);
        self.about_window(&ctx);
        if let Some(session) = &mut self.session {
            session.request_actor_draws();
        }
        self.clean_rom_window(&ctx);
        self.recovery_window(&ctx);
        self.confirm_window(&ctx);
        self.attach_window(&ctx);
        for action in std::mem::take(&mut self.actions) {
            self.apply(action);
        }
    }

    /// Closing the window with unsaved edits asks first.
    pub(crate) fn unsaved(&self) -> bool {
        self.session.as_ref().is_some_and(Session::dirty) || self.workspace.sounds.dirty() || self.workspace.world_maps_dirty()
    }

    fn guard_quit(&mut self, ctx: &egui::Context) {
        if self.unsaved() && !self.allow_quit && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm = Some(Confirm::Quit);
        }
    }

    fn connect_screen(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        /// How wide the two cards are.
        const WIDTH: f32 = 480.0;
        egui::CentralPanel::default().show(ui, |ui| {
            let side = ((ui.available_width() - WIDTH) / 2.0).max(0.0);
            ui.horizontal_top(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_width(WIDTH.min(ui.available_width()));
                    ui.add_space(56.0);
                    ui.heading(tr!("app.connect.title"));
                    if self.services.can_embed() {
                        ui.weak(tr!("app.connect.intro_embed"));
                    } else {
                        ui.weak(tr!("app.connect.intro_remote"));
                    }
                    ui.add_space(16.0);
                    let (mut embedded, mut remote, mut rom) = (false, false, false);
                    if self.services.can_embed() {
                        controls::section(ui, tr!("app.connect.section_rom"), |ui| {
                            ui.weak(tr!("app.connect.rom_description"));
                            ui.add_space(4.0);
                            rom = Button::new(tr!("app.connect.open_rom")).with_icon(icons::FILE).primary().show(ui).clicked();
                        });
                        ui.add_space(12.0);
                        controls::section(ui, tr!("app.connect.section_projects"), |ui| {
                            ui.weak(tr!("app.connect.projects_description"));
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let edit =
                                    TextField::new(&mut self.form.root).hint(tr!("app.connect.workspace_folder")).width(Width::Rest(170.0)).show(ui);
                                if Button::new(tr!("app.connect.browse")).with_icon(icons::FOLDER).show(ui).clicked()
                                    && let Some(folder) = self.services.pick_folder()
                                {
                                    self.form.root = folder;
                                }
                                embedded = Button::new(tr!("common.open")).primary().show(ui).clicked()
                                    || (edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
                            });
                        });
                        ui.add_space(12.0);
                    }
                    controls::section(ui, tr!("app.connect.section_host"), |ui| {
                        ui.weak(tr!("app.connect.host_description"));
                        ui.add_space(4.0);
                        egui::Grid::new("remote").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                            ui.label(tr!("app.connect.address"));
                            TextField::new(&mut self.form.host).name(tr!("app.connect.address")).show(ui);
                            ui.end_row();
                            ui.label(tr!("app.connect.token"));
                            let token = TextField::new(&mut self.form.token).name(tr!("app.connect.token")).password().show(ui);
                            remote = token.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            ui.end_row();
                        });
                        if !self.form.recent.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                ui.weak(tr!("app.connect.recent"));
                                for host in self.form.recent.clone() {
                                    if controls::link(ui, &host).clicked() {
                                        self.form.host = host;
                                    }
                                }
                            });
                        }
                        ui.add_space(4.0);
                        remote |= Button::new(tr!("app.connect.connect")).primary().show(ui).clicked();
                    });
                    if let Some(error) = &self.form.error {
                        ui.add_space(10.0);
                        controls::error_text(ui, error);
                    }
                    if rom {
                        self.open_local_rom(ctx);
                    } else if embedded {
                        self.connect_embedded(ctx);
                    } else if remote {
                        self.connect_remote(ctx);
                    }
                });
            });
        });
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        let services = &*self.services;
        let tools = &mut self.tools;
        let workspace = &mut self.workspace;
        let builds = &mut self.builds;
        let language = self.language;
        let theme = self.theme.clone();
        let system = self.system;
        let preferences = &mut self.preferences;
        let about = &mut self.about;
        // Only a host on this machine, the app's own, plays levels, and only with the simulator beside it.
        let local = self.local_rom || self.session.as_ref().is_some_and(|session| session.local_files);
        let can_simulate = local && self.services.can_simulate();
        egui::Panel::top("top").show(ui, |ui| {
            let Some(session) = &mut self.session else { return };
            let actions = &mut self.actions;
            let ctx = ui.ctx().clone();
            let idle = !session.busy();
            let rom_mode = session.rom_mode();
            let has_project = session.project.is_some();
            // What undo and redo would take back, for the Edit menu and the toolbar both.
            let (mut undo_names, mut redo_names, mut can_undo, mut can_redo, mut can_save) =
                session.level().map_or((Vec::new(), Vec::new(), false, false, false), |view| {
                    let s = &view.snapshot;
                    (s.undo_names.clone(), s.redo_names.clone(), idle && s.can_undo, idle && s.can_redo, idle && s.dirty)
                });
            // A graphics editor in front keeps its own history.
            if let Some(history) = workspace.editor_history() {
                (undo_names, redo_names, can_undo, can_redo) = history;
            }
            if workspace.sound_in_front() {
                can_save = workspace.sounds.dirty();
            }
            // A ROM opened without a workspace is the whole connection, so closing it ends the connection.
            let close_host = if session.has_workspace() {
                tr!("app.close_workspace")
            } else if has_project {
                tr!("app.close_rom")
            } else {
                tr!("app.disconnect")
            };
            // Within a workspace, closing what is open goes back to its projects.
            let close_project =
                (session.has_workspace() && has_project).then_some(if rom_mode { tr!("app.close_rom") } else { tr!("app.close_project") });
            let shortcut = |modifiers, key| egui::KeyboardShortcut::new(modifiers, key);

            ui.add_space(2.0);
            egui::MenuBar::new().style(controls::bar_style).ui(ui, |ui| {
                controls::bar_menu(ui, tr!("app.menu.file"), |ui| {
                    if has_project {
                        if Button::menu(tr!("common.save")).shortcut(&ctx, shortcut(Modifiers::COMMAND, Key::S)).enabled(can_save).show(ui).clicked()
                        {
                            actions.push(Action::Save);
                            ui.close();
                        }
                        if session.uploaded() {
                            let download = Button::menu(if session.undownloaded { tr!("app.download_rom_pending") } else { tr!("app.download_rom") })
                                .enabled(!session.downloading());
                            if download.show(ui).clicked() {
                                actions.push(Action::DownloadRom);
                                ui.close();
                            }
                        } else if rom_mode && Button::menu(tr!("app.save_rom_as")).show(ui).clicked() {
                            actions.push(Action::SaveRomAs);
                            ui.close();
                        }
                        ui.separator();
                        tools::level_file_items(ui, tools, session, services);
                        ui.separator();
                    }
                    if Button::menu(tr!("app.menu.preferences")).show(ui).clicked() {
                        let (autosave_minutes, backups_kept) = project_preferences(session.settings.as_ref());
                        *preferences = Some(Preferences {
                            language,
                            theme: theme.clone(),
                            showing_dark: theme.is_dark(system),
                            autosave_minutes,
                            backups_kept,
                            draft: None,
                            deleting: false,
                            importing: false,
                            import_text: String::new(),
                            notice: None,
                            notice_failed: false,
                            escape_taken: false,
                        });
                        ui.close();
                    }
                    ui.separator();
                    if let Some(close) = close_project
                        && Button::menu(close).show(ui).clicked()
                    {
                        actions.push(Action::Leave(Leave::Project));
                        ui.close();
                    }
                    if Button::menu(close_host).show(ui).clicked() {
                        actions.push(Action::Leave(Leave::Host));
                        ui.close();
                    }
                });
                if has_project {
                    controls::bar_menu(ui, tr!("app.menu.edit"), |ui| {
                        if Button::menu(tr!("common.undo")).shortcut(&ctx, shortcut(Modifiers::COMMAND, Key::Z)).enabled(can_undo).show(ui).clicked()
                        {
                            actions.push(Action::Undo);
                            ui.close();
                        }
                        let redo = shortcut(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
                        if Button::menu(tr!("common.redo")).shortcut(&ctx, redo).enabled(can_redo).show(ui).clicked() {
                            actions.push(Action::Redo);
                            ui.close();
                        }
                        ui.separator();
                        tools::find_items(ui, tools, session);
                    });
                    controls::bar_menu(ui, tr!("app.menu.view"), |ui| {
                        if Button::menu(tr!("app.menu.preview")).show(ui).clicked() {
                            workspace.show_preview_tab();
                            ui.close();
                        }
                        if Button::menu(tr!("app.output")).selected(builds.show_output).show(ui).clicked() {
                            builds.show_output = !builds.show_output;
                            ui.close();
                        }
                        // The world map view's axes, in its corner: only a world map has them.
                        // And whether that view may be turned and tipped past what the game's own camera does.
                        use crate::world_map::{GIZMO_KEY, LIMIT_KEY, set_view_switch, view_switch};
                        for (key, default, name, tip) in [
                            (GIZMO_KEY, true, tr!("app.menu.world_map_gizmo"), tr!("app.menu.world_map_gizmo_tip")),
                            (LIMIT_KEY, false, tr!("app.menu.world_map_limit"), tr!("app.menu.world_map_limit_tip")),
                        ] {
                            let on = view_switch(&ctx, services, key, default);
                            let item = Button::menu(name).selected(on).enabled(workspace.world_maps.is_some()).show(ui);
                            if item.on_hover_text(tip).on_disabled_hover_text(tr!("app.menu.world_map_gizmo_off")).clicked() {
                                set_view_switch(&ctx, services, key, !on);
                                ui.close();
                            }
                        }
                    });
                    if !rom_mode {
                        controls::bar_menu(ui, tr!("app.menu.build"), |ui| builds.build_menu(ui, session));
                    }
                    controls::bar_menu(ui, tr!("app.menu.tools"), |ui| tools::menu(ui, tools, session));
                }
                controls::bar_menu(ui, tr!("app.menu.help"), |ui| {
                    if Button::menu(tr!("app.menu.about")).show(ui).clicked() {
                        *about = true;
                        ui.close();
                    }
                });

                // What is open, at the far end of the bar; laid out from the right, so last first.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !has_project {
                        // Nothing open yet, so the way out stays in sight rather than only in the File menu.
                        if Button::new(close_host).quiet().show(ui).clicked() {
                            actions.push(Action::Leave(Leave::Host));
                        }
                    }
                    if let Some(project) = &session.project {
                        if session.uploaded() {
                            ui.weak(tr!("app.uploaded_rom")).on_hover_text(tr!("app.uploaded_rom_hint"));
                        } else if rom_mode {
                            ui.weak(tr!("app.rom")).on_hover_text(tr!("app.rom_hint"));
                        }
                        if let Some(title) = &project.game_title {
                            ui.weak(title);
                        }
                        ui.label(RichText::new(&project.name).strong()).on_hover_text(&project.path);
                    }
                    if !matches!(session.state, ConnectionState::Connected(_)) {
                        ui.label(tr!("app.connecting"));
                    }
                });
            });

            // The row stays when no document is active (the Preview tab, say), so switching tabs does not move everything
            // below it; its buttons just have nothing to act on.
            if has_project {
                let mut build = false;
                ui.horizontal(|ui| {
                    // Right-click either for every step, named; picking one takes it back and everything after it.
                    let history = |undo: bool, names: &[String], actions: &mut Vec<Action>, ui: &mut Ui| {
                        for (index, name) in names.iter().enumerate() {
                            if Button::menu(name).show(ui).clicked() {
                                actions.push(Action::History { undo, steps: index + 1 });
                                ui.close();
                            }
                        }
                    };
                    let undo = Button::new(tr!("common.undo")).with_icon(icons::UNDO).enabled(can_undo).show(ui);
                    if undo.clicked() {
                        actions.push(Action::Undo);
                    }
                    controls::context_menu(&undo, |ui| history(true, &undo_names, actions, ui));
                    let redo = Button::new(tr!("common.redo")).with_icon(icons::REDO).enabled(can_redo).show(ui);
                    if redo.clicked() {
                        actions.push(Action::Redo);
                    }
                    controls::context_menu(&redo, |ui| history(false, &redo_names, actions, ui));
                    if Button::new(tr!("common.save")).with_icon(icons::SAVE).enabled(can_save).show(ui).clicked() {
                        actions.push(Action::Save);
                    }
                    ui.separator();
                    // What this kind of project ends in, one press away: the ROM to take home, or the build to test.
                    if session.uploaded() {
                        let download = Button::new(if session.undownloaded { tr!("app.download_rom_pending") } else { tr!("app.download_rom") })
                            .with_icon(icons::SAVE)
                            .primary()
                            .enabled(!session.downloading())
                            .show(ui)
                            .on_hover_text(tr!("app.download_rom_hint"));
                        if download.clicked() {
                            actions.push(Action::DownloadRom);
                        }
                    } else if rom_mode {
                        if Button::new(tr!("app.save_rom_as")).with_icon(icons::FILE).show(ui).clicked() {
                            actions.push(Action::SaveRomAs);
                        }
                    } else {
                        build = Button::new(tr!("app.run_patcher"))
                            .with_icon(icons::PLAY)
                            .primary()
                            .enabled(!session.build.running)
                            .show(ui)
                            .on_hover_text(tr!("app.run_patcher_hint"))
                            .clicked();
                        crate::builds::Builds::variant_selector(ui, session);
                    }
                    if can_simulate {
                        let running = session.simulation.as_ref().map(|simulation| simulation.level);
                        let simulate = Button::new(tr!("app.simulate"))
                            .with_icon(icons::PLAY)
                            .enabled(session.active.is_some())
                            .selected(running.is_some() && running == session.active)
                            .show(ui)
                            .on_hover_text(tr!("app.simulate_hint"));
                        if simulate.clicked() {
                            if running == session.active { session.stop_simulation() } else { session.simulate() }
                        }
                    }
                    ui.separator();
                    let Some(snapshot) = session.level().map(|view| &view.snapshot) else {
                        ui.weak(tr!("app.no_level_open"));
                        return;
                    };
                    let summary = tr!(
                        "app.level_summary",
                        title = snapshot.title,
                        objects = snapshot.objects.len(),
                        sprites = snapshot.course.sprites.len(),
                        entrances = snapshot.course.entrances.len(),
                        revision = snapshot.revision
                    );
                    let count = snapshot.objects.len();
                    let over = bigstar_level::objects_over_stock_limit(count);
                    // Cut short rather than run off the window, sharing the rest of the row with the warnings there are.
                    let gap = ui.spacing().item_spacing.x;
                    let row = ui.available_width();
                    let sign = if over > 0 { icons::SIZE_SM + gap } else { 0.0 };
                    let glue = usize::from(snapshot.glue_error.is_some());
                    let share = |texts: usize| (row - sign + gap) / texts as f32 - gap;
                    // With no room for its words, the object warning is its sign alone, which says the rest on hover.
                    let worded = over > 0 && share(2 + glue) >= 48.0;
                    controls::one_line(ui, RichText::new(summary).weak(), row - share(1 + usize::from(worded) + glue));
                    if over > 0 {
                        let label = tr_n!("app.objects_over_limit", over);
                        let hint = tr!(
                            "app.objects_over_limit_hint",
                            count = i18n::grouped(count as i64),
                            over = i18n::grouped(over as i64),
                            limit = i18n::grouped(bigstar_level::STOCK_OBJECT_LIMIT as i64)
                        );
                        let sign = controls::warning_hint(ui, &hint);
                        if worded {
                            let reserve = if glue > 0 { (ui.available_width() + gap) / 2.0 } else { 0.0 };
                            controls::one_line(ui, RichText::new(label).color(Tokens::get(ui.ctx()).warning), reserve).on_hover_text(hint);
                        } else {
                            sign.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &label));
                        }
                    }
                    if let Some(error) = &snapshot.glue_error {
                        let warning = RichText::new(tr!("app.glue_error", error)).color(Tokens::get(ui.ctx()).warning);
                        controls::one_line(ui, warning, 0.0);
                    }
                });
                if build {
                    builds.run(session);
                }
            }
            ui.add_space(2.0);
        });
    }

    fn bottom_bar(&mut self, ui: &mut Ui) {
        let Some(session) = &mut self.session else { return };
        if self.builds.show_output {
            let builds = &mut self.builds;
            egui::Panel::bottom("output").resizable(true).default_size(180.0).show(ui, |ui| builds.output(ui, session));
        }
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                Button::new(tr!("app.output")).small().quiet().selected(self.builds.show_output).show(ui).clicked().then(|| {
                    self.builds.show_output = !self.builds.show_output;
                });
                if session.build.running {
                    ui.add(controls::Spinner::new());
                    ui.weak(&session.build.status);
                }
                // One line whatever it says, so the bar keeps its height and Dismiss stays in reach.
                let mut dismiss = false;
                if let Some(notice) = &session.notice {
                    let text = RichText::new(&notice.text);
                    let text = if notice.error { text.color(Tokens::get(ui.ctx()).danger) } else { text };
                    controls::one_line(ui, text, controls::HEIGHT_SM + ui.spacing().item_spacing.x);
                    dismiss =
                        Button::icon(icons::CLOSE).ghost().small().name(tr!("app.dismiss")).show(ui).on_hover_text(tr!("app.dismiss")).clicked();
                } else if let Some(last) = session.log.last() {
                    controls::one_line(ui, RichText::new(&last.text).weak(), 0.0);
                }
                if dismiss {
                    session.dismiss_notice();
                }
            });
        });
    }

    /// The level list and the picker.
    fn left_panel(&mut self, ui: &mut Ui) {
        let Some(session) = &mut self.session else { return };
        let ctx = ui.ctx().clone();
        egui::Panel::left("left").resizable(true).default_size(280.0).show(ui, |ui| {
            // As wide as it is dragged: egui fits a panel to what it holds, so a line of text alone would pull its edge
            // back to where the text wraps.
            ui.set_min_width(ui.available_width());
            controls::tabs(
                ui,
                "left",
                &mut self.left,
                &[
                    (Left::Levels, tr!("app.tab.levels")),
                    (Left::Layers, tr!("app.tab.layers")),
                    (Left::Palette, tr!("app.tab.palette")),
                    (Left::Filesystem, tr!("app.tab.filesystem")),
                    (Left::WorldMaps, tr!("app.tab.world_maps")),
                    (Left::Sounds, tr!("app.tab.sounds")),
                ],
            );
            ui.add_space(2.0);
            match self.left {
                Left::Filesystem => self.files.show(ui, session, &*self.services),
                Left::WorldMaps => {
                    if session.project.is_none() {
                        ui.weak(tr!("app.world_maps_need_a_rom"));
                    }
                    let shown = self.workspace.world_maps.as_ref().map(|(_, view)| view.world);
                    for world in (0..bigstar_formats::WORLD_MAP_COUNT).filter(|_| session.project.is_some()) {
                        let name = level_list::shown_name(&format!("World {}", world + 1));
                        if controls::Row::new(name).selected(shown == Some(world)).show(ui).clicked() {
                            session.open_world = Some(world);
                        }
                    }
                }
                Left::Layers => crate::layer_list::show(ui, session, &mut self.layer_list),
                Left::Sounds => {
                    if let Some(action) = crate::sounds::show(ui, session, &mut self.sound_filter, &self.workspace.sounds) {
                        self.workspace.sound(&*self.services, action);
                    }
                }
                Left::Levels => {
                    if let Some(path) = level_list::show(ui, session, self.workspace.previewed()) {
                        // A level row hands the person over to its file.
                        self.left = Left::Filesystem;
                        if !self.files.reveal(session.filesystem.as_ref(), &path) {
                            session.report(tr!("app.file_not_in_variant", path));
                        }
                    }
                }
                Left::Palette => match session.active.and_then(|level| session.levels.get_mut(&level)) {
                    Some(view) => {
                        let mut art = Art { ctx: &ctx, store: &session.textures, pool: &mut self.textures };
                        let modules = session.project_data.as_ref().map(|d| &d.modules);
                        picker::show(ui, view, &mut self.picker, modules, &mut art);
                    }
                    None => {
                        ui.weak(tr!("app.palette_empty"));
                    }
                },
            }
        });
    }

    /// The properties and level data of the active document. The panel stays while a project is open, whatever is in
    /// front but the world maps and the sounds, so moving between a level and a file does not resize everything in the
    /// middle.
    fn right_panel(&mut self, ui: &mut Ui) {
        let Some(session) = &mut self.session else { return };
        let level = session.active;
        let busy = session.busy();
        let rom_mode = session.rom_mode();
        let mut edit = None;
        let mut error = None;
        egui::Panel::right("properties").resizable(true).default_size(330.0).show(ui, |ui| {
            // As wide as it is dragged, as the left panel is.
            ui.set_min_width(ui.available_width());
            // The Level Data tab edits glue, which only the module's code reads; a ROM edited directly keeps it as it is.
            if rom_mode {
                self.side = Side::Properties;
                controls::tabs(ui, "side", &mut self.side, &[(Side::Properties, tr!("app.tab.properties"))]);
            } else {
                controls::tabs(
                    ui,
                    "side",
                    &mut self.side,
                    &[(Side::Properties, tr!("app.tab.properties")), (Side::LevelData, tr!("app.tab.level_data"))],
                );
            }
            ui.add_space(2.0);
            let Some(view) = level.and_then(|level| session.levels.get_mut(&level)) else {
                ui.weak(tr!("app.properties_empty"));
                return;
            };
            // Whichever tab is in front, a selection made on the canvas is what a right-click places next.
            view.sync_panel();
            match self.side {
                Side::Properties => {
                    let overlays = session.project_data.as_ref().and_then(|d| d.object_bank_overlays.as_ref());
                    let modules = session.project_data.as_ref().filter(|_| !rom_mode).map(|d| &d.modules);
                    edit = properties_ui::show(ui, view, overlays, modules, busy);
                }
                Side::LevelData => {
                    let modules = session.project_data.as_ref().map(|d| &d.modules);
                    // Scrolls sideways too: its value fields cannot shrink with the panel.
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        match level_data::show(ui, &view.snapshot, modules, &mut self.data_drafts, busy) {
                            Some(level_data::Outcome::Edit(made)) => edit = Some(made),
                            Some(level_data::Outcome::Error(message)) => error = Some(message),
                            None => {}
                        }
                    });
                }
            }
        });
        if let Some(level) = level
            && let Some(edit) = edit.filter(|_| !busy)
        {
            session.edit_level(level, edit);
        }
        if let Some(error) = error {
            session.report(error);
        }
    }

    fn workspace_screen(&mut self, ui: &mut Ui) {
        let Some(session) = &self.session else { return };
        let actions = &mut self.actions;
        // Only a host elsewhere needs a ROM sent to it; this computer's own opens one from the connect screen.
        let remote = !self.host_key.starts_with("embedded:");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.heading(tr!("app.projects"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if remote && Button::new(tr!("app.upload_rom")).with_icon(icons::FILE).show(ui).on_hover_text(tr!("app.upload_rom_hint")).clicked() {
                    actions.push(Action::UploadRom);
                }
                if Button::new(tr!("app.refresh")).with_icon(icons::REFRESH).show(ui).clicked() {
                    actions.push(Action::Refresh);
                }
            });
        });
        ui.add_space(4.0);
        if session.projects.is_empty() {
            controls::notice(ui, icons::FOLDER, tr!("app.no_projects"), tr!("app.no_projects_hint"));
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for project in &session.projects {
                controls::section(ui, "", |ui| {
                    ui.horizontal(|ui| {
                        if Button::new(RichText::new(&project.name).strong()).with_icon(icons::FOLDER).quiet().show(ui).clicked() {
                            actions.push(Action::OpenProject(project.path.clone()));
                        }
                        ui.weak(&project.path);
                    });
                });
            }
        });
    }

    /// What a connection with no workspace shows with no ROM open: a way to upload one.
    fn rom_screen(&mut self, ui: &mut Ui) {
        let Some(session) = &self.session else { return };
        ui.add_space(8.0);
        if let Some((done, total)) = session.upload {
            ui.heading(tr!("app.uploading_rom"));
            ui.add_space(8.0);
            ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).show_percentage());
            return;
        }
        // A ROM picked on this machine is opening, and one that fails goes back to the start screen: there is no page
        // for a desktop ROM connection without its ROM.
        if !self.local_rom {
            controls::notice(ui, icons::FILE, tr!("app.edit_a_rom"), tr!("app.edit_a_rom_hint"));
            if Button::new(tr!("app.upload_rom")).with_icon(icons::FILE).primary().show(ui).clicked() {
                self.actions.push(Action::UploadRom);
            }
        }
    }

    /// Choosing the clean ROM the project builds from, which `ncpatcher.yaml` does not name: asked for when a project
    /// opens without a usable one, and from the Build menu.
    fn clean_rom_window(&mut self, ctx: &egui::Context) {
        let Some(session) = &mut self.session else { return };
        let actions = &mut self.actions;
        let problem = session.settings.as_ref().and_then(|settings| settings.clean_rom_problem.clone());
        let clean_rom = session.settings.as_ref().map(|settings| settings.clean_rom.clone());
        let local_files = session.local_files;
        let Some(browser) = &mut session.browser else { return };
        let mut open = true;
        dialogs::window(tr!("app.dialog.clean_rom")).open(&mut open).default_width(460.0).show(ctx, |ui| {
            ui.label(problem.as_deref().unwrap_or(tr!("app.clean_rom.choose")));
            ui.weak(tr!("app.clean_rom.description"));
            ui.add_space(4.0);
            // The desktop's own host takes a ROM anywhere on this machine, so the system's dialog picks it.
            if local_files {
                if let Some(current) = clean_rom.as_deref().filter(|rom| !rom.is_empty()) {
                    ui.label(tr!("app.clean_rom.now", current));
                }
                dialogs::actions(ui, |ui| {
                    if Button::new(tr!("app.clean_rom.choose_rom")).primary().show(ui).clicked() {
                        actions.push(Action::PickCleanRom);
                    }
                });
                return;
            }
            ui.horizontal(|ui| {
                if Button::new(tr!("app.clean_rom.up")).with_icon(icons::ARROW_UP).small().enabled(!browser.path.is_empty()).show(ui).clicked() {
                    actions.push(Action::Browse(parent(&browser.path)));
                }
                ui.label(if browser.path.is_empty() { "/".to_owned() } else { format!("/{}", browser.path) });
            });
            ui.separator();
            egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| match &browser.listing {
                None => {
                    ui.add(controls::Spinner::new());
                }
                Some(listing) => {
                    for entry in &listing.entries {
                        let full = join(&listing.path, &entry.name);
                        match entry.kind {
                            DirectoryEntryKind::Directory => {
                                if Row::new(&entry.name).icon(icons::FOLDER).show(ui).clicked() {
                                    actions.push(Action::Browse(full));
                                }
                            }
                            DirectoryEntryKind::File if is_rom_name(&entry.name) => {
                                let chosen = browser.rom.as_deref() == Some(full.as_str());
                                if Row::new(&entry.name).icon(icons::FILE).selected(chosen).show(ui).clicked() {
                                    actions.push(Action::ChooseRom(full));
                                }
                            }
                            DirectoryEntryKind::File => {
                                ui.add_enabled_ui(false, |ui| Row::new(&entry.name).icon(icons::FILE).show(ui));
                            }
                        }
                    }
                }
            });
            dialogs::actions(ui, |ui| {
                if Button::new(tr!("app.clean_rom.use_this")).primary().enabled(browser.rom.is_some()).show(ui).clicked()
                    && let Some(rom) = browser.rom.clone()
                {
                    actions.push(Action::UseCleanRom(rom));
                }
            });
        });
        if !open {
            actions.push(Action::CancelCleanRom);
        }
    }

    /// The offer of what an interrupted session left autosaved.
    fn recovery_window(&mut self, ctx: &egui::Context) {
        let Some(session) = &mut self.session else { return };
        let Some(levels) = &session.recovery_offer else { return };
        let mut answer = None;
        dialogs::modal(ctx, "recovery", tr!("app.recovery.title"), 440.0, |ui| {
            ui.label(tr!("app.recovery.message", count = levels.len()));
            for level in levels {
                ui.weak(format!("• {}", level.title));
            }
            dialogs::actions(ui, |ui| {
                if Button::new(tr!("app.recovery.recover")).primary().show(ui).clicked() {
                    answer = Some(true);
                }
                if Button::new(tr!("app.recovery.discard")).show(ui).clicked() {
                    answer = Some(false);
                }
            });
        });
        if let Some(accept) = answer {
            session.answer_recovery(accept);
        }
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.about {
            return;
        }
        let mut open = true;
        let mut close = false;
        let icon = about_icon(ctx, &mut self.about_icon);
        dialogs::window(tr!("app.about.title")).open(&mut open).resizable(false).default_width(480.0).show(ctx, |ui| {
            dialogs::fit_width(ui, 480.0);
            ui.horizontal_top(|ui| {
                if let Some(icon) = icon {
                    ui.add(egui::Image::new((icon, egui::vec2(72.0, 72.0))));
                    ui.add_space(12.0);
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new(tr!("app.about.name_version", version = env!("CARGO_PKG_VERSION"))).strong().size(16.0));
                    ui.add_space(6.0);
                    ui.label(tr!("app.about.description"));
                    ui.add_space(6.0);
                    ui.label(tr!("app.about.thanks_community"));
                    ui.add_space(6.0);
                    ui.label(tr!("app.about.thanks_contributors"));
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.weak(tr!("app.about.built_with"));
                        ui.hyperlink_to("egui", "https://github.com/emilk/egui");
                        ui.weak(".");
                    });
                });
            });
            dialogs::actions(ui, |ui| {
                if Button::new(tr!("common.close")).primary().show(ui).clicked() {
                    close = true;
                }
            });
        });
        if close || !open {
            self.about = false;
        }
    }

    fn preferences_window(&mut self, ctx: &egui::Context) {
        let Some(preferences) = &mut self.preferences else { return };
        let session = self.session.as_ref();
        let project = session.and_then(|session| session.project.as_ref()).map(|project| project.name.as_str());
        let saved_project = project_preferences(session.and_then(|session| session.settings.as_ref()));
        let mut open = true;
        let mut answer = None;
        let mut action = None;
        let accent = self.accent;
        let system = self.system;
        let custom = &self.custom_themes;
        let (language, theme) = (self.language, &self.theme);
        let tab = &mut self.preferences_tab;
        // While a theme is being edited this window waits, so that nothing here can lose the edit.
        let idle = preferences.draft.is_none();
        // egui takes the focus away from a field as Escape arrives, so what had it is known from the last frame.
        let question = self.confirm.is_some() || self.workspace.asking_attach.is_some();
        let escape = !preferences.escape_taken && !question && ctx.input(|i| i.key_pressed(Key::Escape));
        // Both tabs are this tall, so that going from one to the other moves nothing; the rest of the window takes about 155.
        let height = (ctx.content_rect().height() - 170.0).clamp(320.0, 480.0);
        dialogs::window(tr!("app.preferences.title")).open(&mut open).resizable(false).show(ctx, |ui| {
            ui.add_enabled_ui(idle, |ui| {
                dialogs::fit_width(ui, PREFERENCES_WIDTH);
                controls::tabs(
                    ui,
                    "preferences",
                    tab,
                    &[
                        (PreferencesTab::General, tr!("app.preferences.tab_general")),
                        (PreferencesTab::Appearance, tr!("app.preferences.tab_appearance")),
                    ],
                );
                ui.add_space(8.0);
                ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
                    ui.set_min_height(height);
                    match *tab {
                        PreferencesTab::General => general_tab(ui, preferences, project),
                        PreferencesTab::Appearance => appearance_tab(ui, preferences, custom, accent, system, &mut action),
                    }
                });
                let project_changed = project.is_some() && (preferences.autosave_minutes, preferences.backups_kept) != saved_project;
                let changed = preferences.language != language || preferences.theme != *theme || project_changed;
                dialogs::actions(ui, |ui| {
                    if Button::new(tr!("common.save")).primary().enabled(changed).show(ui).clicked() {
                        answer = Some(true);
                    }
                    if Button::new(tr!("common.cancel")).show(ui).clicked() {
                        answer = Some(false);
                    }
                });
            });
        });
        if idle && escape {
            answer = Some(false);
        }
        if let Some(draft) = &mut preferences.draft {
            match theme_editor::window(ctx, draft, &mut preferences.showing_dark, dialogs::window_rect(ctx, tr!("app.preferences.title")))
                .or(escape.then_some(false))
            {
                Some(true) => self.save_draft(),
                Some(false) => {
                    preferences.showing_dark = draft.shown_dark;
                    preferences.draft = None;
                }
                None => {}
            }
        }
        // Escape closes what is open first: a field being typed in, or a list or a colour picker.
        if let Some(preferences) = &mut self.preferences {
            preferences.escape_taken = ctx.text_edit_focused() || egui::Popup::is_any_open(ctx);
        }
        if let Some(action) = action {
            self.theme_action(ctx, action);
        }
        match answer {
            Some(true) => {
                let Some(chosen) = self.preferences.take() else { return };
                self.language = chosen.language;
                self.services.store(LANGUAGE_KEY, chosen.language.code());
                self.set_theme(chosen.theme);
                if let Some(session) = self.session.as_mut().filter(|session| session.project.is_some()) {
                    session.set_preferences(chosen.autosave_minutes, chosen.backups_kept);
                }
            }
            Some(false) => self.preferences = None,
            None if !open && idle => self.preferences = None,
            None => {}
        }
    }

    /// Asks which open graphics editor a palette or graphics file being opened goes to, as NSMB Editor's palettes are
    /// chosen for any graphics; or opens it on its own.
    fn attach_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.workspace.asking_attach else { return };
        let name = prompt.path.rsplit(['/', '!']).next().unwrap_or(&prompt.path).to_owned();
        let (mut decision, mut cancelled) = (None, false);
        let (_, dismissed) = dialogs::modal(ctx, "attach", &tr!("app.attach.title", name), 460.0, |ui| {
            ui.label(tr!("app.attach.description"));
            ui.add_space(6.0);
            for (key, path) in &prompt.targets {
                if Row::new(tr!("app.attach.to", path)).icon(crate::icons::IMAGE).show(ui).clicked() {
                    decision = Some(Some(*key));
                }
            }
            dialogs::actions(ui, |ui| {
                if Button::new(tr!("app.attach.own")).show(ui).clicked() {
                    decision = Some(None);
                }
                if Button::new(tr!("common.cancel")).show(ui).clicked() {
                    cancelled = true;
                }
            });
        });
        if cancelled || (dismissed && decision.is_none()) {
            self.workspace.asking_attach = None;
        }
        let Some(decision) = decision else { return };
        let Some(prompt) = self.workspace.asking_attach.take() else { return };
        match decision {
            Some(key) => self.workspace.attach(key, &prompt.path, &prompt.bytes),
            None => {
                let listing = self.session.as_ref().and_then(|session| session.filesystem.as_ref());
                let reads = open_editor(&*self.services, &mut self.workspace, listing, &prompt.path, &prompt.bytes, prompt.kind, prompt.metadata);
                if let Some(session) = &mut self.session {
                    for companion in reads {
                        session.read_file(&companion, crate::session::FileRead::Companion);
                    }
                }
            }
        }
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(question) = self.confirm else { return };
        let undownloaded = self.session.as_ref().is_some_and(|session| session.undownloaded);
        let (text, leave) = match question {
            Confirm::Close(_) => (tr!("app.confirm.close_text"), tr!("app.confirm.close_leave")),
            Confirm::CloseSounds => (tr!("app.confirm.close_sounds_text"), tr!("app.confirm.close_leave")),
            Confirm::CloseWorldMaps => (tr!("app.confirm.close_world_maps_text"), tr!("app.confirm.close_leave")),
            Confirm::Quit if undownloaded => (tr!("app.confirm.quit_download_text"), tr!("app.confirm.quit_download_leave")),
            Confirm::Leave(_) if undownloaded => (tr!("app.confirm.leave_download_text"), tr!("app.confirm.leave_download_leave")),
            Confirm::Quit => (tr!("app.confirm.quit_text"), tr!("app.confirm.quit_leave")),
            Confirm::Leave(_) => (tr!("app.confirm.leave_text"), tr!("app.confirm.leave_leave")),
        };
        let mut decision = None;
        let (_, dismissed) = dialogs::modal(ctx, "unsaved", tr!("app.confirm.title"), 420.0, |ui| {
            ui.label(text);
            dialogs::actions(ui, |ui| {
                if Button::new(leave).danger().show(ui).clicked() {
                    decision = Some(true);
                }
                if Button::new(tr!("app.confirm.stay")).show(ui).clicked() {
                    decision = Some(false);
                }
            });
        });
        if dismissed && decision.is_none() {
            decision = Some(false);
        }
        match decision {
            Some(true) => {
                self.confirm = None;
                match question {
                    Confirm::Leave(target) => self.leave(target),
                    Confirm::Close(level) => {
                        if let Some(session) = &mut self.session {
                            self.workspace.discard_document(session, level);
                        }
                    }
                    Confirm::CloseSounds => self.workspace.discard_sounds(),
                    Confirm::CloseWorldMaps => self.workspace.discard_world_maps(),
                    Confirm::Quit => {
                        self.allow_quit = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        // A hex editor with the keyboard undoes its own typing.
        let level = self.session.as_ref().is_some_and(|s| s.active.is_some());
        let editor = self.workspace.editor_history().is_some();
        if !(level || editor) || self.confirm.is_some() || self.workspace.asking_attach.is_some() || crate::hex_editor::has_keyboard(ctx) {
            return;
        }
        // Redo first: Cmd+Shift+Z would otherwise also match Cmd+Z.
        let (redo, undo, save) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y),
                i.consume_key(Modifiers::COMMAND, Key::Z),
                i.consume_key(Modifiers::COMMAND, Key::S),
            )
        });
        if undo {
            self.actions.push(Action::Undo);
        }
        if redo {
            self.actions.push(Action::Redo);
        }
        if save {
            self.actions.push(Action::Save);
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::UploadRom => return self.upload_rom(),
            Action::SaveRomAs => {
                let suggested = self.session.as_ref().and_then(|s| s.project.as_ref()).map_or_else(|| "rom.nds".to_owned(), |p| p.name.clone());
                if let Some(path) = self.services.pick_save_path(tr!("app.dialog.save_rom_as"), &suggested, rom_extension(&suggested))
                    && let Some(session) = &mut self.session
                {
                    session.save_rom_as(&path);
                }
                return;
            }
            _ => {}
        }
        let step = match action {
            Action::Undo => Some((true, 1)),
            Action::Redo => Some((false, 1)),
            Action::History { undo, steps } => Some((undo, steps)),
            _ => None,
        };
        if let Some((undo, steps)) = step
            && self.workspace.editor_step(undo, steps)
        {
            return;
        }
        let Some(session) = &mut self.session else { return };
        match action {
            Action::Undo => session.undo(),
            Action::Redo => session.redo(),
            Action::History { undo, steps } => session.step_history(undo, steps),
            Action::Save if self.workspace.sound_in_front() => self.workspace.sounds.save(session),
            Action::Save => session.save(),
            Action::Leave(target) => self.request_leave(target),
            Action::OpenProject(path) => session.open_project(&path),
            Action::Refresh => session.list_projects(),
            Action::Browse(path) => {
                if let Some(browser) = &mut session.browser {
                    browser.listing = None;
                }
                session.browse(&path);
            }
            Action::ChooseRom(path) => {
                if let Some(browser) = &mut session.browser {
                    browser.rom = Some(path);
                }
            }
            Action::UseCleanRom(rom) => session.set_clean_rom(&rom),
            Action::PickCleanRom => {
                if let Some(rom) = self.services.pick_rom(tr!("app.dialog.clean_rom")) {
                    session.set_clean_rom(&rom);
                }
            }
            Action::DownloadRom => session.download_rom(),
            Action::CancelCleanRom => session.browser = None,
            Action::UploadRom | Action::SaveRomAs => {}
        }
    }

    fn request_leave(&mut self, target: Leave) {
        if self.unsaved() {
            self.confirm = Some(Confirm::Leave(target));
        } else {
            self.leave(target);
        }
    }

    fn leave(&mut self, target: Leave) {
        match target {
            Leave::Project => {
                if let Some(session) = &mut self.session {
                    for level in session.levels.keys().copied().collect::<Vec<_>>() {
                        session.close_level(level);
                    }
                    session.close_project();
                }
                self.workspace = Workspace::default();
            }
            Leave::Host => {
                self.session = None;
                self.workspace = Workspace::default();
            }
        }
    }
}

/// The editor's icon, scaled down once and smoothed: unlike the level art, it is not pixel art.
fn about_icon(ctx: &egui::Context, slot: &mut Option<egui::TextureHandle>) -> Option<egui::TextureId> {
    if slot.is_none() {
        let icon = image::load_from_memory_with_format(ICON, image::ImageFormat::Png).ok()?;
        let icon = icon.resize(144, 144, image::imageops::FilterType::Lanczos3).into_rgba8();
        let image = egui::ColorImage::from_rgba_unmultiplied([icon.width() as usize, icon.height() as usize], icon.as_raw());
        *slot = Some(ctx.load_texture("bigstar:icon", image, egui::TextureOptions::LINEAR));
    }
    slot.as_ref().map(egui::TextureHandle::id)
}

/// Opens a file in its editor, paired with what it was paired with last time, or at first with the palette and
/// graphics of its name in `listing`. Returns the companion files to read.
fn open_editor(
    services: &dyn Services,
    workspace: &mut crate::workspace::Workspace,
    listing: Option<&bigstar_protocol::FilesystemListing>,
    path: &str,
    bytes: &[u8],
    kind: crate::editors::EditorKind,
    metadata: bool,
) -> Vec<String> {
    let key = crate::graphics_editor::pairing_key(path);
    let pairing = services.load(&key).and_then(|text| serde_json::from_str(&text).ok()).or_else(|| {
        // Never paired before: the palette and graphics of the same name, which are usually the ones, until the
        // person says else.
        let files = || listing.map(|l| l.entries.iter().map(|e| e.path.as_str())).into_iter().flatten();
        let palettes: Vec<String> = crate::graphics_editor::namesake_palette(path, files()).into_iter().collect();
        let characters = crate::graphics_editor::namesake_graphics(path, files());
        (!palettes.is_empty() || characters.is_some()).then(|| crate::graphics_editor::Pairing { palettes, characters, ..Default::default() })
    });
    workspace.open_file(path, bytes, kind, pairing, metadata)
}

#[cfg(test)]
mod tests {
    use super::{host_base, join, parent};

    #[test]
    fn a_host_may_be_given_with_or_without_its_socket_path() {
        assert_eq!(host_base("ws://127.0.0.1:7878/ws"), "ws://127.0.0.1:7878");
        assert_eq!(host_base(" ws://example.org:7878/ "), "ws://example.org:7878");
        assert_eq!(host_base("wss://example.org/ws/"), "wss://example.org");
    }

    #[test]
    fn paths_join_and_split_at_the_root() {
        assert_eq!((join("", "a"), join("a/b", "c")), ("a".to_owned(), "a/b/c".to_owned()));
        assert_eq!((parent("a/b"), parent("a"), parent("")), ("a".to_owned(), String::new(), String::new()));
    }
}
