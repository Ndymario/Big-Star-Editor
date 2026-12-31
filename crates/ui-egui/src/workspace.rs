//! The document workspace: a tab well holding the reusable Preview tab and one document per open level, documents
//! moved out to windows of their own, and what is open remembered per host and project. A port of `MainWindow`'s tab
//! and document handling (`openLevelEditor`, `detachEditor`, `saveWorkspaceState`, `restoreWorkspaceState`).

use crate::controls::{self, Button};
use std::collections::{BTreeMap, BTreeSet, HashMap};

use bigstar_protocol::{FileWrite, GraphicsSubject, LevelId};
use egui::{Id, RichText, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId, WidgetText};
use egui_dock::tab_viewer::OnCloseResponse;
use egui_dock::{DockArea, DockState, TabViewer};
use serde::{Deserialize, Serialize};

use crate::canvas::{self, TexturePool};
use crate::editors::EditorKind;
use crate::graphics_editor::{GraphicsAction, GraphicsDoc, GraphicsView, Pairing, pairing_key};
use crate::hex_editor::HexDoc;
use crate::history::Undoable;
use crate::i18n::tr;
use crate::level_view::{Item, Kind};
use crate::message_editor::{MessageAction, MessageDoc, MessageView};
use crate::module_viewer::{ModuleDoc, ModuleView};
use crate::resource_editor::{ResourceDoc, ResourceView};
use crate::services::Services;
use crate::session::FileRead;
use crate::session::Session;
use crate::sounds::{SoundAction, SoundPlayer};
use crate::tileset_editor::{TilesetAction, TilesetDoc, TilesetView};
use crate::world_map::{WorldMapDoc, WorldMapView};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocTab {
    /// Whatever level is picked in the level list, read-only.
    Preview,
    Level(LevelId),
    /// A file opened from the Filesystem dock, by its key in `Workspace::files`.
    File(u64),
    /// A tileset workspace, by its key in `Workspace::tilesets`: a level's tilesets and backgrounds, or an entry of the
    /// layer list.
    Tileset(u64),
    WorldMaps,
    /// The sound in `Workspace::sounds`.
    Sound,
}

/// A file open as a document, in the editor that understands it, or as hex.
pub struct FileDoc {
    pub path: String,
    /// What the editor that understands it is, when one does.
    pub kind: EditorKind,
    pub view: FileView,
    /// Companion files asked for and not arrived: (path, as the palette rather than the graphics, or as whichever it
    /// turns out to be).
    pub waiting: Vec<(String, Option<bool>)>,
    pub destination: Destination,
}

/// Where a document's edits are saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// The module that supplies the file, or the active one.
    Filesystem,
    /// The banner file NCPatcher's configuration names.
    Banner,
}

pub enum FileView {
    Hex(Box<HexDoc>),
    Graphics(Box<GraphicsDoc>, Box<GraphicsView>),
    /// A BMG; `compression` is the LZ wrapper it came in, put back on save.
    Messages {
        doc: Box<MessageDoc>,
        view: MessageView,
        compression: u8,
    },
    /// A uiStudio resource, the banner or the ROM metadata: pages of the graphics editor.
    Resource {
        doc: Box<ResourceDoc>,
        view: ResourceView,
        compression: u8,
    },
    /// An NCPatcher runtime module, read only.
    Module(Box<ModuleDoc>, ModuleView),
}

impl FileView {
    /// What the tab calls the editor.
    pub fn editor(&self) -> &'static str {
        match self {
            FileView::Hex(_) => tr!("workspace.editor.hex"),
            FileView::Graphics(..) => tr!("editors.graphics"),
            FileView::Messages { .. } => tr!("editors.messages"),
            FileView::Resource { doc, .. } => doc.title(),
            FileView::Module(..) => tr!("editors.runtime_module"),
        }
    }
}

impl FileDoc {
    pub fn dirty(&self) -> bool {
        match &self.view {
            FileView::Hex(doc) => doc.dirty(),
            FileView::Graphics(doc, _) => doc.dirty,
            FileView::Messages { doc, .. } => doc.dirty,
            FileView::Resource { doc, .. } => doc.dirty,
            FileView::Module(..) => false,
        }
    }

    /// Takes a companion file the editor asked for.
    pub fn companion(&mut self, path: &str, bytes: &[u8]) {
        let FileView::Graphics(doc, _) = &mut self.view else { return };
        let (arrived, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting).into_iter().partition(|(wanted, _)| wanted == path);
        self.waiting = waiting;
        for (_, palette) in arrived {
            match palette {
                Some(true) => doc.attach_palette(path, bytes),
                Some(false) => doc.set_companion_characters(Some(path.to_owned()), Some(bytes)),
                None => doc.attach(path, bytes),
            }
        }
    }
}

/// A palette or graphics file being opened while graphics editors that could take it are open: the person is asked
/// which to attach it to, or to open it on its own.
pub struct AttachPrompt {
    pub path: String,
    pub bytes: Vec<u8>,
    pub kind: EditorKind,
    pub metadata: bool,
    /// The open editors it can go to: their key and path.
    pub targets: Vec<(u64, String)>,
}

/// What a workspace remembers about a project between runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub documents: Vec<DocMemory>,
    /// The area of the document that was in front.
    pub active: Option<String>,
    pub preview: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocMemory {
    pub area: String,
    pub zoom: f32,
    pub pan: [f32; 2],
    pub detached: bool,
}

pub struct Workspace {
    pub dock: DockState<DocTab>,
    /// The level the Preview tab shows.
    pub preview: Option<LevelId>,
    /// The level picked for the Preview tab that is not drawn yet; the one before it stays up until it is, so the tab
    /// goes from one finished picture to the next.
    preview_next: Option<LevelId>,
    /// Documents in windows of their own.
    pub detached: BTreeSet<LevelId>,
    /// The detached document whose window has the focus, if one does.
    detached_focus: Option<LevelId>,
    /// The project the memory was last restored for, so it is restored once.
    restored_for: Option<String>,
    cameras: HashMap<String, (f32, [f32; 2])>,
    to_detach: BTreeSet<String>,
    to_activate: Option<String>,
    /// A finder's pick, selected once its level has arrived.
    pub to_select: Option<(String, Kind, usize)>,
    last_saved: Option<String>,
    /// A document whose unsaved edits the person is being asked about before it closes.
    pub asking_close: Option<LevelId>,
    /// The world maps' tab was closed with unsaved edits; the app asks before they are lost.
    pub asking_close_world_maps: bool,
    /// A palette or graphics file the person is being asked where to attach.
    pub asking_attach: Option<AttachPrompt>,
    pub files: BTreeMap<u64, FileDoc>,
    next_file: u64,
    /// Tileset workspaces, by key; at most one for each thing they edit.
    /// What is heard, and the document that plays it.
    pub sounds: SoundPlayer,
    pub tilesets: BTreeMap<u64, (TilesetDoc, TilesetView)>,
    next_tileset: u64,
    /// The world map editor, one for all eight worlds, and the project epoch it was opened in.
    pub world_maps: Option<(WorldMapDoc, WorldMapView)>,
    world_maps_epoch: u64,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            dock: DockState::new(vec![DocTab::Preview]),
            preview: None,
            preview_next: None,
            detached: BTreeSet::new(),
            detached_focus: None,
            restored_for: None,
            cameras: HashMap::new(),
            to_detach: BTreeSet::new(),
            to_activate: None,
            to_select: None,
            last_saved: None,
            asking_close: None,
            asking_close_world_maps: false,
            asking_attach: None,
            files: BTreeMap::new(),
            next_file: 1,
            sounds: SoundPlayer::default(),
            tilesets: BTreeMap::new(),
            next_tileset: 1,
            world_maps: None,
            world_maps_epoch: 0,
        }
    }
}

/// Where a project's memory is kept: per host and project, since the same path on two hosts is two projects.
pub fn memory_key(host: &str, project: &str) -> String {
    format!("workspace/{host}/{project}")
}

impl Workspace {
    /// Every document, in the tab well or in a window.
    pub fn documents(&self) -> Vec<LevelId> {
        let mut ids: Vec<LevelId> = self
            .dock
            .iter_all_tabs()
            .filter_map(|(_, tab)| match tab {
                DocTab::Level(id) => Some(*id),
                DocTab::Preview | DocTab::File(_) | DocTab::Tileset(_) | DocTab::WorldMaps | DocTab::Sound => None,
            })
            .collect();
        ids.extend(self.detached.iter().copied());
        ids
    }

    pub fn is_document(&self, level: LevelId) -> bool {
        self.detached.contains(&level) || self.dock.find_tab(&DocTab::Level(level)).is_some()
    }

    /// Brings a document forward, adding its tab if it has none.
    pub fn show_document(&mut self, level: LevelId) {
        if self.detached.contains(&level) {
            return;
        }
        let tab = DocTab::Level(level);
        if self.dock.find_tab(&tab).is_none() {
            self.push_tab(tab);
        }
        if let Some(path) = self.dock.find_tab(&tab) {
            let _ = self.dock.set_active_tab(path);
            self.dock.set_focused_node_and_surface(path.node_path());
        }
    }

    /// The level the Preview tab is showing or about to show: what the level list marks as picked.
    pub fn previewed(&self) -> Option<LevelId> {
        self.preview_next.or(self.preview)
    }

    pub fn show_preview_tab(&mut self) {
        if self.dock.find_tab(&DocTab::Preview).is_none() {
            self.push_tab(DocTab::Preview);
        }
        if let Some(path) = self.dock.find_tab(&DocTab::Preview) {
            let _ = self.dock.set_active_tab(path);
        }
    }

    /// Opens a file's bytes as a document, in its editor when it has one and as hex otherwise, or brings forward the one
    /// already open on that path. `pairing` is what the person paired it with last time; `metadata` says the file is
    /// NitroFS file 131, the ROM user metadata. Returns the companion files to read.
    pub fn open_file(&mut self, path: &str, bytes: &[u8], kind: EditorKind, pairing: Option<Pairing>, metadata: bool) -> Vec<String> {
        let existing = self.files.iter().find(|(_, doc)| doc.path == path && doc.destination == Destination::Filesystem).map(|(key, _)| *key);
        let mut reads = Vec::new();
        let key = match existing {
            Some(key) => key,
            None => {
                let mut waiting = Vec::new();
                let (compression, plain) = crate::editors::unwrap_with(bytes);
                let view = match kind {
                    EditorKind::Messages if MessageDoc::supports(&plain) => {
                        FileView::Messages { doc: Box::new(MessageDoc::open(path, &plain)), view: MessageView::default(), compression }
                    }
                    // The uiStudio resources and the ROM metadata are pages of the graphics editor; only when none of
                    // them claims the file does it go down the NNS G2D path.
                    EditorKind::Module if ModuleDoc::supports(&plain) => {
                        FileView::Module(Box::new(ModuleDoc::open(path, &plain)), ModuleView::default())
                    }
                    EditorKind::Graphics if ResourceDoc::supports(&plain, path, metadata) => {
                        FileView::Resource { doc: Box::new(ResourceDoc::open(path, &plain, metadata)), view: ResourceView::default(), compression }
                    }
                    EditorKind::Graphics if GraphicsDoc::supports(bytes, path) => {
                        let mut doc = GraphicsDoc::open(path, bytes);
                        if let Some(pairing) = pairing {
                            doc.restore_pairing(&pairing);
                            if doc.pairs_palette() {
                                waiting.extend(pairing.palette_files().into_iter().map(|p| (p, Some(true))));
                            }
                            waiting.extend(pairing.characters.filter(|_| doc.pairs_characters()).map(|p| (p, Some(false))));
                            reads.extend(waiting.iter().map(|(p, _)| p.clone()));
                        }
                        FileView::Graphics(Box::new(doc), Box::default())
                    }
                    _ => FileView::Hex(Box::new(HexDoc::new(bytes.to_vec()))),
                };
                self.insert_file(FileDoc { path: path.to_owned(), kind, view, waiting, destination: Destination::Filesystem })
            }
        };
        self.raise_file(key);
        reads
    }

    /// Asks where a file being opened goes, when it is a palette or graphics and an open graphics editor could take
    /// it. False when there is nothing to ask, and the file opens as usual.
    pub fn offer_attach(&mut self, path: &str, bytes: &[u8], kind: EditorKind, metadata: bool) -> bool {
        if kind != EditorKind::Graphics {
            return false;
        }
        let targets: Vec<(u64, String)> = self
            .files
            .iter()
            .filter(|(_, doc)| doc.path != path)
            .filter_map(|(key, doc)| match &doc.view {
                FileView::Graphics(graphics, _) if graphics.error.is_none() && graphics.attaches_as(path, bytes).is_some() => {
                    Some((*key, doc.path.clone()))
                }
                _ => None,
            })
            .collect();
        if targets.is_empty() {
            return false;
        }
        let bytes = bytes.to_vec();
        self.asking_attach = Some(AttachPrompt { path: path.to_owned(), bytes, kind, metadata, targets });
        true
    }

    /// Attaches a file to the graphics editor under `key`, as whichever of its palette or graphics it is, and brings
    /// that editor forward.
    pub fn attach(&mut self, key: u64, path: &str, bytes: &[u8]) {
        let Some(doc) = self.files.get_mut(&key) else { return };
        if let FileView::Graphics(graphics, _) = &mut doc.view {
            let role = graphics.attaches_as(path, bytes);
            // Graphics asked for before would otherwise arrive after and replace these; palettes are added alongside.
            doc.waiting.retain(|(wanted, waiting)| wanted != path && (role != Some(false) || *waiting != role));
            graphics.attach(path, bytes);
        }
        self.raise_file(key);
    }

    /// Opens the ROM banner in the banner page, saved to `target`, or brings forward the one already open.
    pub fn open_banner(&mut self, bytes: &[u8], target: &str) {
        let existing = self.files.iter().find(|(_, doc)| doc.destination == Destination::Banner).map(|(key, _)| *key);
        let key = existing.unwrap_or_else(|| {
            // The name is what tells the banner apart from any other file.
            let mut doc = ResourceDoc::open("banner.bin", bytes, false);
            doc.path = target.to_owned();
            let view = FileView::Resource { doc: Box::new(doc), view: ResourceView::default(), compression: 0 };
            self.insert_file(FileDoc {
                path: target.to_owned(),
                kind: EditorKind::Graphics,
                view,
                waiting: Vec::new(),
                destination: Destination::Banner,
            })
        });
        self.raise_file(key);
    }

    fn insert_file(&mut self, doc: FileDoc) -> u64 {
        let key = self.next_file;
        self.next_file += 1;
        self.files.insert(key, doc);
        key
    }

    /// Shows a sound in its document, or plays it there.
    pub fn sound(&mut self, services: &dyn Services, action: SoundAction) {
        self.sounds.act(services, action);
        self.raise(DocTab::Sound);
    }

    fn raise_file(&mut self, key: u64) {
        self.raise(DocTab::File(key));
    }

    fn raise(&mut self, tab: DocTab) {
        if self.dock.find_tab(&tab).is_none() {
            self.push_tab(tab);
        }
        if let Some(path) = self.dock.find_tab(&tab) {
            let _ = self.dock.set_active_tab(path);
            self.dock.set_focused_node_and_surface(path.node_path());
        }
    }

    /// The tileset workspace open on `subject` (tests).
    #[cfg(test)]
    pub fn tileset(&self, subject: &GraphicsSubject) -> Option<&(TilesetDoc, TilesetView)> {
        self.tilesets.values().find(|(doc, _)| doc.subject == *subject)
    }

    #[cfg(test)]
    pub fn tileset_mut(&mut self, subject: &GraphicsSubject) -> Option<&mut (TilesetDoc, TilesetView)> {
        self.tilesets.values_mut().find(|(doc, _)| doc.subject == *subject)
    }

    /// Brings the world map editor forward on `world`, taking `maps` when it is not open yet (an open one keeps its
    /// unsaved edits). Returns whether it is open: when not, the maps are to be asked for.
    pub fn show_world_map(&mut self, world: usize, maps: Option<bigstar_formats::WorldMaps>, epoch: u64) -> bool {
        if self.world_maps.is_none() {
            self.world_maps = maps.map(|maps| (WorldMapDoc::new(maps), WorldMapView::default()));
            self.world_maps_epoch = epoch;
        }
        let Some((_, view)) = &mut self.world_maps else { return false };
        view.show_world(world);
        if self.dock.find_tab(&DocTab::WorldMaps).is_none() {
            self.push_tab(DocTab::WorldMaps);
        }
        if let Some(path) = self.dock.find_tab(&DocTab::WorldMaps) {
            let _ = self.dock.set_active_tab(path);
            self.dock.set_focused_node_and_surface(path.node_path());
        }
        true
    }

    /// Opens a tileset workspace, or brings forward the one already open on the same thing; a fresh one replaces
    /// nothing that is open, so unsaved edits there are kept.
    pub fn open_tileset(&mut self, doc: TilesetDoc) {
        let key = match self.tilesets.iter().find(|(_, (open, _))| open.subject == doc.subject) {
            Some((&key, _)) => key,
            None => {
                let key = self.next_tileset;
                self.next_tileset += 1;
                self.tilesets.insert(key, (doc, TilesetView::default()));
                key
            }
        };
        let tab = DocTab::Tileset(key);
        if self.dock.find_tab(&tab).is_none() {
            self.push_tab(tab);
        }
        if let Some(path) = self.dock.find_tab(&tab) {
            let _ = self.dock.set_active_tab(path);
            self.dock.set_focused_node_and_surface(path.node_path());
        }
    }

    /// Hands companion files that arrived to the documents waiting for them.
    pub fn companions(&mut self, arrived: Vec<(String, Vec<u8>)>) {
        for (path, bytes) in arrived {
            for doc in self.files.values_mut() {
                doc.companion(&path, &bytes);
            }
        }
    }

    /// Takes a document out of the tab well into a window of its own.
    pub fn detach(&mut self, level: LevelId) {
        if let Some(path) = self.dock.find_tab(&DocTab::Level(level)) {
            self.dock.remove_tab(path);
        }
        self.detached.insert(level);
    }

    /// Puts a detached document back in the tab well.
    pub fn reattach(&mut self, level: LevelId) {
        if self.detached.remove(&level) {
            self.show_document(level);
        }
    }

    fn remove_document(&mut self, level: LevelId) {
        if let Some(path) = self.dock.find_tab(&DocTab::Level(level)) {
            self.dock.remove_tab(path);
        }
        self.detached.remove(&level);
        if self.detached_focus == Some(level) {
            self.detached_focus = None;
        }
    }

    /// Closes a document, asking first when it has unsaved edits.
    pub fn close_document(&mut self, session: &mut Session, level: LevelId) {
        if session.levels.get(&level).is_some_and(|view| view.snapshot.dirty) {
            self.asking_close = Some(level);
        } else {
            self.discard_document(session, level);
        }
    }

    /// Closes a document whatever it holds; the host drops its unsaved edits.
    pub fn discard_document(&mut self, session: &mut Session, level: LevelId) {
        self.remove_document(level);
        // The Preview tab may still be showing the same level. It shares the host's session, so edits being dropped
        // mean closing that session too and showing the level again as it was saved.
        if self.preview != Some(level) && self.preview_next != Some(level) {
            session.close_level(level);
        } else if let Some(view) = session.levels.get(&level)
            && view.snapshot.dirty
        {
            let area = view.snapshot.area.clone();
            session.close_level(level);
            session.preview_level(&area);
        }
    }

    /// Follows what arrived from the host: levels opened as documents or into the preview, views the host gave new
    /// ids, autosaves recovered, and remembered cameras for documents that have now arrived. Then decides which
    /// document is active.
    pub fn sync(&mut self, session: &mut Session) {
        for (old, new) in session.take_renamed() {
            for (_, tab) in self.dock.iter_all_tabs_mut() {
                if *tab == DocTab::Level(old) {
                    *tab = DocTab::Level(new);
                }
            }
            for (doc, _) in self.tilesets.values_mut() {
                if doc.subject == GraphicsSubject::Level(old) {
                    doc.subject = GraphicsSubject::Level(new);
                }
            }
            if self.preview == Some(old) {
                self.preview = Some(new);
            }
            if self.preview_next == Some(old) {
                self.preview_next = Some(new);
            }
            if self.detached.remove(&old) {
                self.detached.insert(new);
            }
        }
        for (level, opening) in session.take_opened() {
            match opening {
                crate::session::Opening::Document => self.show_document(level),
                crate::session::Opening::Preview => {
                    if let Some(skipped) = self.preview_next.replace(level)
                        && skipped != level
                        && self.preview != Some(skipped)
                        && !self.is_document(skipped)
                    {
                        session.close_level(skipped);
                    }
                    self.show_preview_tab();
                }
                _ => {}
            }
        }
        if let Some(area) = session.warped_to.take() {
            match self.documents().into_iter().find(|level| session.levels.get(level).is_some_and(|view| view.snapshot.area == area)) {
                Some(level) => self.show_document(level),
                None => session.open_level(&area),
            }
        }
        for area in session.take_recovered() {
            session.open_level(&area);
        }
        self.sounds.sync(session);
        // Documents whose levels are gone: the project closed, or the host refused them. An entry of the layer list
        // goes with its project.
        let levels = &session.levels;
        let project = session.project.is_some();
        self.tilesets.retain(|_, (doc, _)| doc.level().map_or(project, |level| levels.contains_key(&level)));
        if !project || self.world_maps_epoch != session.project_epoch {
            self.world_maps = None;
        }
        if std::mem::take(&mut session.world_maps_saved)
            && let Some((doc, _)) = &mut self.world_maps
        {
            doc.note_saved();
        }
        if let Some((maps, files, replaced)) = session.world_maps_imported.take()
            && let Some((doc, _)) = &mut self.world_maps
        {
            doc.import(maps, files, &replaced);
        }
        if std::mem::take(&mut session.world_maps_grown)
            && let Some((doc, _)) = &mut self.world_maps
        {
            doc.note_room();
        }
        if let Some(on) = session.world_maps_more.take()
            && let Some((doc, _)) = &mut self.world_maps
        {
            doc.note_more(on);
        }
        let world_maps = self.world_maps.is_some();
        let sound = self.sounds.open().is_some();
        let files = &self.files;
        let tilesets = &self.tilesets;
        self.dock.retain_tabs(|tab| match tab {
            DocTab::Level(level) => levels.contains_key(level),
            DocTab::File(key) => files.contains_key(key),
            DocTab::Tileset(key) => tilesets.contains_key(key),
            DocTab::WorldMaps => world_maps,
            DocTab::Preview => true,
            DocTab::Sound => sound,
        });
        self.detached.retain(|level| levels.contains_key(level));
        if self.preview.is_some_and(|level| !levels.contains_key(&level)) {
            self.preview = None;
        }
        if let Some(next) = self.preview_next
            && (self.preview.is_none() || !session.level_arriving(next))
        {
            self.preview_next = None;
            if session.levels.contains_key(&next)
                && let Some(old) = self.preview.replace(next)
                && old != next
                && !self.is_document(old)
            {
                session.close_level(old);
            }
        }
        // What was remembered or picked for levels that have now arrived.
        let documents = self.documents();
        for level in documents {
            let Some(view) = session.levels.get_mut(&level) else { continue };
            let area = view.snapshot.area.clone();
            if let Some((zoom, [x, y])) = self.cameras.remove(&area) {
                view.zoom = zoom;
                view.pan = Vec2::new(x, y);
                view.zoom_pinned = true;
                view.needs_fit = false;
            }
            if let Some((_, kind, index)) = self.to_select.as_ref().filter(|(wanted, _, _)| *wanted == area).cloned() {
                view.selection = vec![Item::new(kind, index)];
                self.to_select = None;
            }
            if self.to_detach.remove(&area) {
                self.detach(level);
            }
            if self.to_activate.as_ref() == Some(&area) {
                self.to_activate = None;
                self.show_document(level);
            }
        }
        session.active = self.active();
    }

    /// Replaces a dock whose last tab was closed with a fresh one. egui_dock leaves such a dock with an emptied main
    /// surface that it still counts as focused, and asking it for the focused tab, or adding one, then panics.
    fn mend_dock(&mut self) {
        if self.dock.iter_all_tabs().next().is_none() {
            self.dock = DockState::new(Vec::new());
        }
    }

    fn push_tab(&mut self, tab: DocTab) {
        self.mend_dock();
        self.dock.push_to_first_leaf(tab);
    }

    /// The document in front: a focused detached window, else the focused tab when it is a document.
    fn active(&mut self) -> Option<LevelId> {
        if let Some(level) = self.detached_focus.filter(|level| self.detached.contains(level)) {
            return Some(level);
        }
        self.mend_dock();
        match self.dock.find_active_focused() {
            Some((_, DocTab::Level(level))) => Some(*level),
            _ => None,
        }
    }

    /// The graphics document in front, when it keeps its own undo: a tile sheet, a resource's picture or a tileset
    /// workspace. Undo and redo act on it rather than on a level.
    fn editor_in_front(&mut self) -> Option<&mut dyn Undoable> {
        self.mend_dock();
        let tab = *self.dock.find_active_focused()?.1;
        match tab {
            DocTab::Tileset(key) => self.tilesets.get_mut(&key).map(|(doc, _)| doc as &mut dyn Undoable),
            DocTab::WorldMaps => self.world_maps.as_mut().map(|(doc, _)| doc as &mut dyn Undoable),
            DocTab::File(key) => match &mut self.files.get_mut(&key)?.view {
                FileView::Graphics(doc, _) => Some(doc.as_mut()),
                FileView::Resource { doc, .. } => Some(doc.as_mut()),
                _ => None,
            },
            DocTab::Sound => self.sounds.editor(),
            _ => None,
        }
    }

    /// Whether the document that plays sounds is in front, so saving saves what is edited there.
    pub fn sound_in_front(&mut self) -> bool {
        self.mend_dock();
        self.dock.find_active_focused().is_some_and(|(_, tab)| *tab == DocTab::Sound)
    }

    /// Whether what is in front has nothing for the level's properties panel: the world maps, or the sounds.
    pub fn without_properties(&mut self) -> bool {
        self.active().is_none() && self.dock.find_active_focused().is_some_and(|(_, tab)| matches!(tab, DocTab::WorldMaps | DocTab::Sound))
    }

    /// Closes the document that plays sounds, with what was not saved there.
    pub fn discard_sounds(&mut self) {
        self.sounds.discard();
        if let Some(path) = self.dock.find_tab(&DocTab::Sound) {
            let _ = self.dock.remove_tab(path);
        }
    }

    pub fn world_maps_dirty(&self) -> bool {
        self.world_maps.as_ref().is_some_and(|(doc, _)| doc.dirty())
    }

    /// Closes the world maps, with what was not saved there.
    pub fn discard_world_maps(&mut self) {
        self.world_maps = None;
        if let Some(path) = self.dock.find_tab(&DocTab::WorldMaps) {
            let _ = self.dock.remove_tab(path);
        }
    }

    /// Whether the Music & Sound tab or a world map's song is heard.
    pub fn heard(&mut self) -> bool {
        let map = self.world_maps.as_mut().is_some_and(|(_, view)| view.take_heard());
        self.sounds.playing() || map
    }

    /// Stops both: the simulated game is about to be heard.
    pub fn quiet(&mut self) {
        self.sounds.stop();
        if let Some((_, view)) = &mut self.world_maps {
            view.quiet();
        }
    }

    /// The front editor's undo and redo steps, and whether each can be taken.
    pub fn editor_history(&mut self) -> Option<(Vec<String>, Vec<String>, bool, bool)> {
        let editor = self.editor_in_front()?;
        let (undo, redo) = editor.history_names();
        Some((undo, redo, editor.can_undo(), editor.can_redo()))
    }

    /// Takes `steps` undo (or redo) steps in the front editor. Returns whether there was one to take them in.
    pub fn editor_step(&mut self, undo: bool, steps: usize) -> bool {
        let Some(editor) = self.editor_in_front() else { return false };
        for _ in 0..steps {
            if undo {
                editor.undo();
            } else {
                editor.redo();
            }
        }
        true
    }

    /// What to remember about the open project.
    pub fn memory(&mut self, session: &Session) -> Memory {
        let active = self.active().and_then(|level| session.levels.get(&level)).map(|view| view.snapshot.area.clone());
        let documents = self
            .documents()
            .into_iter()
            .filter_map(|level| session.levels.get(&level).map(|view| (level, view)))
            .map(|(level, view)| DocMemory {
                area: view.snapshot.area.clone(),
                zoom: view.zoom,
                pan: [view.pan.x, view.pan.y],
                detached: self.detached.contains(&level),
            })
            .collect();
        Memory { documents, active, preview: self.dock.find_tab(&DocTab::Preview).is_some() }
    }

    /// Writes the memory when it changed; restores it once per project, after its levels are listed.
    pub fn remember(&mut self, session: &mut Session, services: &dyn crate::Services, host: &str) {
        let Some(project) = session.project.as_ref().map(|p| p.path.clone()) else {
            self.restored_for = None;
            return;
        };
        let key = memory_key(host, &project);
        if self.restored_for.as_deref() != Some(project.as_str()) {
            if session.level_list.root.areas().is_empty() {
                return;
            }
            self.restored_for = Some(project);
            self.last_saved = None;
            let memory: Memory =
                services.load(&key).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Memory { preview: true, ..Memory::default() });
            self.restore(session, memory);
            return;
        }
        // Remembered levels still on their way are not forgotten in the meantime.
        if !self.cameras.is_empty() {
            return;
        }
        let memory = self.memory(session);
        let Ok(text) = serde_json::to_string(&memory) else { return };
        if self.last_saved.as_ref() != Some(&text) {
            services.store(&key, &text);
            self.last_saved = Some(text);
        }
    }

    fn restore(&mut self, session: &mut Session, memory: Memory) {
        if !memory.preview
            && let Some(path) = self.dock.find_tab(&DocTab::Preview)
        {
            self.dock.remove_tab(path);
        }
        for document in memory.documents {
            self.cameras.insert(document.area.clone(), (document.zoom, document.pan));
            if document.detached {
                self.to_detach.insert(document.area.clone());
            }
            session.open_level(&document.area);
        }
        self.to_activate = memory.active;
    }

    /// The tab well.
    pub fn show(&mut self, ui: &mut Ui, session: &mut Session, pool: &mut TexturePool, keyboard: bool, services: &dyn Services) {
        let mut files = std::mem::take(&mut self.files);
        let mut tilesets = std::mem::take(&mut self.tilesets);
        let mut sounds = std::mem::take(&mut self.sounds);
        let mut viewer = Viewer {
            session,
            services,
            preview: self.preview,
            pool,
            keyboard,
            close: Vec::new(),
            detach: Vec::new(),
            files: &mut files,
            closed_files: Vec::new(),
            tilesets: &mut tilesets,
            closed_tilesets: Vec::new(),
            world_maps: &mut self.world_maps,
            asking_close_world_maps: &mut self.asking_close_world_maps,
            level_choices: None,
            sounds: &mut sounds,
        };
        DockArea::new(&mut self.dock)
            .style(crate::theme::dock_style(ui))
            .show_close_buttons(true)
            .show_leaf_collapse_buttons(false)
            .show_inside(ui, &mut viewer);
        let Viewer { close, detach, session, closed_files, closed_tilesets, .. } = viewer;
        self.sounds = sounds;
        for key in closed_files {
            files.remove(&key);
        }
        self.files = files;
        for key in closed_tilesets {
            tilesets.remove(&key);
            if let Some(path) = self.dock.find_tab(&DocTab::Tileset(key)) {
                let _ = self.dock.remove_tab(path);
            }
        }
        self.tilesets = tilesets;
        for level in close {
            self.close_document(session, level);
        }
        for level in detach {
            self.detach(level);
        }
    }

    /// Each detached document in a window of its own: a native one on the desktop, a window inside the page in a
    /// browser.
    pub fn show_detached(&mut self, ctx: &egui::Context, session: &mut Session, pool: &mut TexturePool, keyboard: bool) {
        let mut reattach = Vec::new();
        let mut close = Vec::new();
        let mut focused = None;
        for level in self.detached.clone() {
            let Some(title) = session.levels.get(&level).map(|v| v.snapshot.title.clone()) else { continue };
            let builder =
                ViewportBuilder::default().with_title(tr!("workspace.detached_window_title", title = title)).with_inner_size([1000.0, 700.0]);
            ctx.show_viewport_immediate(ViewportId::from_hash_of(("bigstar-level", level)), builder, |ui, _| {
                let ctx = ui.ctx().clone();
                egui::Panel::top(Id::new(("detached-menu", level))).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if Button::new(tr!("workspace.move_back_to_main_window")).show(ui).clicked() {
                            reattach.push(level);
                        }
                        let dirty = session.levels.get(&level).is_some_and(|v| v.snapshot.dirty);
                        ui.label(RichText::new(if dirty { format!("{title} •") } else { title.clone() }).strong());
                    });
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    let mine = keyboard && session.active == Some(level);
                    document(ui, session, pool, level, mine);
                });
                if ctx.input(|i| i.viewport().focused == Some(true)) {
                    focused = Some(level);
                }
                if ctx.input(|i| i.viewport().close_requested()) {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    close.push(level);
                }
            });
        }
        if let Some(level) = focused {
            self.detached_focus = Some(level);
        } else if ctx.input(|i| i.viewport().focused == Some(true)) {
            // The main window has the focus back.
            self.detached_focus = None;
        }
        for level in reattach {
            self.reattach(level);
        }
        for level in close {
            self.close_document(session, level);
        }
    }
}

/// One document's canvas, sending what it does to the host.
fn document(ui: &mut Ui, session: &mut Session, pool: &mut TexturePool, level: LevelId, keyboard: bool) {
    let busy = session.busy();
    let Some(view) = session.levels.get_mut(&level) else {
        ui.weak(tr!("workspace.this_level_is_no_longer_open"));
        return;
    };
    let game = session.simulation.as_mut().filter(|_| session.simulation_options.pinned).map(|game| (game, &session.simulation_options));
    let out = canvas::show(ui, view, &session.textures, pool, busy, keyboard, game);
    for edit in out.edits {
        session.edit_level(level, edit);
    }
    if let Some(error) = out.error {
        session.report(error);
    }
}

struct Viewer<'a, 'f> {
    session: &'a mut Session,
    services: &'a dyn Services,
    preview: Option<LevelId>,
    files: &'f mut BTreeMap<u64, FileDoc>,
    closed_files: Vec<u64>,
    tilesets: &'f mut BTreeMap<u64, (TilesetDoc, TilesetView)>,
    closed_tilesets: Vec<u64>,
    world_maps: &'f mut Option<(WorldMapDoc, WorldMapView)>,
    asking_close_world_maps: &'f mut bool,
    /// The levels a map's node can open, gathered when the map is first drawn in a frame.
    level_choices: Option<Vec<(u16, String)>>,
    sounds: &'f mut SoundPlayer,
    pool: &'a mut TexturePool,
    keyboard: bool,
    close: Vec<LevelId>,
    detach: Vec<LevelId>,
}

impl TabViewer for Viewer<'_, '_> {
    type Tab = DocTab;

    fn id(&mut self, tab: &mut DocTab) -> Id {
        Id::new(("bigstar-doc", *tab))
    }

    fn title(&mut self, tab: &mut DocTab) -> WidgetText {
        match tab {
            DocTab::Preview => tr!("workspace.tab.preview").into(),
            DocTab::Level(level) => match self.session.levels.get(level) {
                Some(view) if view.snapshot.dirty => format!("{} •", view.snapshot.title).into(),
                Some(view) => view.snapshot.title.clone().into(),
                None => "…".into(),
            },
            DocTab::File(key) => match self.files.get(key) {
                Some(doc) => {
                    let name = doc.path.rsplit(['/', '!']).next().unwrap_or(&doc.path);
                    let dirty = if doc.dirty() { " •" } else { "" };
                    let editor = if doc.destination == Destination::Banner { tr!("workspace.tab.banner") } else { doc.view.editor() };
                    format!("{editor} — {name}{dirty}").into()
                }
                None => "…".into(),
            },
            DocTab::Tileset(key) => match self.tilesets.get(key) {
                Some((doc, _)) => format!("{} — {}", tr!("workspace.tab.layer"), doc.title).into(),
                None => "…".into(),
            },
            DocTab::WorldMaps => match &self.world_maps {
                Some((doc, _)) if doc.dirty() => format!("{} •", tr!("workspace.tab.world_maps")).into(),
                _ => tr!("workspace.tab.world_maps").into(),
            },
            DocTab::Sound => {
                let dirty = if self.sounds.dirty() { " •" } else { "" };
                format!("{} — {}{dirty}", tr!("workspace.tab.sound"), self.sounds.title()).into()
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut DocTab) {
        match *tab {
            DocTab::Level(level) => {
                let mine = self.keyboard && self.session.active == Some(level);
                document(ui, self.session, self.pool, level, mine);
            }
            DocTab::Preview => preview(ui, self.session, self.pool, self.preview),
            DocTab::Sound => self.sounds.ui(ui, self.session, self.services),
            DocTab::File(key) => {
                if let Some(doc) = self.files.get_mut(&key) {
                    file_document(ui, self.session, self.services, doc);
                }
            }
            DocTab::Tileset(key) => {
                let Some((doc, view)) = self.tilesets.get_mut(&key) else { return };
                match crate::tileset_editor::show(ui, doc, view, self.services) {
                    Some(TilesetAction::Save) => {
                        if save_tilesets(self.session, doc) {
                            self.closed_tilesets.push(key);
                        }
                    }
                    Some(TilesetAction::Close) => self.closed_tilesets.push(key),
                    None => {}
                }
            }
            DocTab::WorldMaps => {
                let Some((doc, view)) = self.world_maps.as_mut() else { return };
                let wanted = doc.maps.worlds.get(view.world).map(|world| view.files_wanted(world)).unwrap_or_default();
                for path in wanted {
                    self.session.read_file(&path, FileRead::WorldMap);
                }
                for (path, bytes) in self.session.take_file_reads(FileRead::WorldMap) {
                    if let Err(error) = view.take_file(&path, &bytes).map_err(|error| format!("{path}: {error}")) {
                        self.session.report(error);
                    }
                }
                let root = &self.session.level_list.root;
                let levels = self.level_choices.get_or_insert_with(|| crate::world_map::level_choices(root));
                // Files kept for this ROM or project are under its name, as far as that is plain letters.
                let name = self.session.project.as_ref().map_or("", |project| project.name.as_str());
                let key: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                view.muted = crate::world_map::view_switch(ui.ctx(), self.services, crate::world_map::MUTE_KEY, false);
                // The map's song and the Music & Sound tab are never heard at once: the one started last is.
                if view.take_started() {
                    self.sounds.stop();
                    self.session.request_sounds();
                }
                let archive = match (self.sounds.archive(0), self.session.sounds.first().and_then(|slot| slot.archive.as_ref())) {
                    (Some(edited), _) => Some(Ok(&**edited)),
                    (None, Some(Err(error))) => Some(Err(error.as_str())),
                    _ => None,
                };
                let song = doc.maps.worlds.get(view.world).and_then(|world| world.song);
                if let Some(error) = view.play_music(song, archive, self.sounds.playing(), self.services) {
                    self.session.report(error);
                }
                for error in doc.maps.worlds.get(view.world).map(|world| view.read_motions(world)).unwrap_or_default() {
                    self.session.report(error);
                }
                view.gizmo = crate::world_map::view_switch(ui.ctx(), self.services, crate::world_map::GIZMO_KEY, true);
                view.limited = crate::world_map::view_switch(ui.ctx(), self.services, crate::world_map::LIMIT_KEY, false);
                let shown = crate::world_map::show(ui, doc, view, levels, self.services, &key);
                if shown.grow {
                    self.session.grow_world_maps();
                }
                if let Some((path, files)) = shown.import {
                    self.session.import_world_maps(path, files);
                }
                if let Some(on) = shown.more {
                    self.session.set_world_map_save_patch(on);
                }
                if shown.save {
                    self.session.write_world_maps(doc.maps.clone());
                    // Together, so that they are one backup.
                    if !shown.files.is_empty() {
                        self.session.write_files(shown.files.into_iter().map(|(path, bytes)| FileWrite { path, bytes }).collect());
                    }
                }
                match shown.said {
                    Some(Ok(done)) => self.session.log_line(bigstar_protocol::LogLevel::Info, done),
                    Some(Err(error)) => self.session.report(error),
                    None => {}
                }
            }
        }
    }

    fn on_tab_button(&mut self, _tab: &mut DocTab, response: &egui::Response) {
        // The dock shows a grabbing hand over a tab; a tab is clicked far more often than it is dragged.
        if response.hovered() && response.ctx.dragged_id().is_none() {
            response.ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    fn on_close(&mut self, tab: &mut DocTab) -> OnCloseResponse {
        match *tab {
            // The workspace decides, after asking about unsaved edits.
            DocTab::Level(level) => {
                self.close.push(level);
                OnCloseResponse::Ignore
            }
            DocTab::Preview => OnCloseResponse::Close,
            DocTab::Sound if self.sounds.dirty() => {
                self.sounds.asking_close = true;
                OnCloseResponse::Ignore
            }
            DocTab::Sound => {
                self.sounds.close();
                OnCloseResponse::Close
            }
            DocTab::File(key) => {
                self.closed_files.push(key);
                OnCloseResponse::Close
            }
            DocTab::Tileset(key) => {
                self.closed_tilesets.push(key);
                OnCloseResponse::Close
            }
            DocTab::WorldMaps if self.world_maps.as_ref().is_some_and(|(doc, _)| doc.dirty()) => {
                *self.asking_close_world_maps = true;
                OnCloseResponse::Ignore
            }
            DocTab::WorldMaps => {
                *self.world_maps = None;
                OnCloseResponse::Close
            }
        }
    }

    fn context_menu(&mut self, ui: &mut Ui, tab: &mut DocTab, _path: egui_dock::NodePath) {
        if let DocTab::Level(level) = *tab {
            if Button::menu(tr!("workspace.move_to_new_window")).show(ui).clicked() {
                self.detach.push(level);
                ui.close();
            }
            if Button::menu(tr!("common.close")).show(ui).clicked() {
                self.close.push(level);
                ui.close();
            }
        }
    }

    fn allowed_in_windows(&self, _tab: &mut DocTab) -> bool {
        false
    }
}

/// Writes the files the tileset workspace changed into their modules, and a level's new references as an edit.
/// False, with the reason reported, when there is nothing it can save.
fn save_tilesets(session: &mut Session, doc: &TilesetDoc) -> bool {
    let writes = match doc.writes() {
        Ok(writes) => writes,
        Err(error) => {
            session.report(error);
            return false;
        }
    };
    let count = writes.len();
    if !writes.is_empty() {
        session.write_files(writes);
    }
    if let Some(level) = doc.level().filter(|_| doc.references_changed()) {
        session.edit_level(level, bigstar_protocol::LevelEdit::SetTilesetReferences { references: doc.references });
    }
    session.log.push(crate::session::LogLine { level: bigstar_protocol::LogLevel::Info, text: tr!("workspace.saved_graphics_files", count) });
    true
}

/// A file in its editor. Saving writes it into the module that supplies the file, or the active one.
fn file_document(ui: &mut Ui, session: &mut Session, services: &dyn Services, doc: &mut FileDoc) {
    let FileDoc { path, kind, view, waiting, destination } = doc;
    let save = |session: &mut Session, compression: u8, edited: Result<Vec<u8>, String>| {
        match edited.and_then(|bytes| crate::editors::wrap(compression, bytes)) {
            Ok(bytes) if *destination == Destination::Banner => session.write_banner(bytes),
            Ok(bytes) => session.write_file(path, bytes),
            Err(error) => {
                session.report(error);
                return false;
            }
        }
        true
    };
    let hex = match view {
        FileView::Hex(hex) => hex,
        FileView::Messages { doc, view, compression } => {
            for action in crate::message_editor::show(ui, doc, view, services) {
                match action {
                    MessageAction::Save => {
                        if save(session, *compression, doc.output()) {
                            doc.dirty = false;
                        }
                    }
                }
            }
            return;
        }
        FileView::Resource { doc, view, compression } => {
            if crate::resource_editor::show(ui, doc, view) && save(session, *compression, doc.output()) {
                doc.dirty = false;
            }
            return;
        }
        FileView::Module(doc, view) => {
            crate::module_viewer::show(ui, doc, view, services);
            return;
        }
        FileView::Graphics(graphics, state) => {
            for action in crate::graphics_editor::show(ui, graphics, state, services) {
                match action {
                    GraphicsAction::Load { path: companion, palette } => {
                        // There is one graphics file, and any number of palettes.
                        waiting.retain(|(wanted, p)| *wanted != companion && (palette != Some(false) || *p != palette));
                        waiting.push((companion.clone(), palette));
                        session.read_file(&companion, FileRead::Companion);
                    }
                    GraphicsAction::Remember => {}
                    GraphicsAction::Save => match (graphics.output(), graphics.companion_outputs()) {
                        (Ok(bytes), Ok(companions)) => {
                            session.write_file(path, bytes);
                            // A palette changed here belongs to the palette file it was read from.
                            for (palette, bytes) in companions {
                                session.write_file(&palette, bytes);
                            }
                            graphics.mark_saved();
                        }
                        (Err(error), _) | (_, Err(error)) => session.report(error),
                    },
                }
            }
            // Remembered as soon as it changes, so a sheet is paired and dialled in once.
            if let Ok(text) = serde_json::to_string(&graphics.pairing) {
                let key = pairing_key(path);
                if services.load(&key).as_deref() != Some(text.as_str()) {
                    services.store(&key, &text);
                }
            }
            return;
        }
    };
    let (path, kind) = (&*path, *kind);
    let remark =
        if kind == EditorKind::None { String::new() } else { tr!("workspace.hex_remark", editor = crate::editors::editor_name(kind).to_lowercase()) };
    if controls::document_header(ui, path, &remark, hex.dirty()) {
        session.write_file(path, hex.bytes.clone());
        hex.mark_saved();
    }
    crate::hex_editor::show(ui, hex, path, false);
}

fn preview(ui: &mut Ui, session: &mut Session, pool: &mut TexturePool, shown: Option<LevelId>) {
    let summary = |session: &Session| {
        let areas = session.level_list.root.areas();
        let available = areas.iter().filter(|a| a.available).count();
        let areas = areas.len();
        if session.project.is_none() {
            tr!("workspace.open_a_project_to_list_and_preview_levels").to_owned()
        } else if areas == 0 {
            tr!("workspace.this_project_has_no_levels").to_owned()
        } else {
            tr!("workspace.select_a_level", available, areas)
        }
    };
    match shown.and_then(|level| session.levels.get_mut(&level)) {
        Some(view) => canvas::show_preview(ui, view, &session.textures, pool),
        None => {
            ui.centered_and_justified(|ui| ui.weak(summary(session)));
        }
    }
}
