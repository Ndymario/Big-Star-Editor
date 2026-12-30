//! Simulate: the game itself playing the open level, which the host runs. Its screen is a window that takes the keyboard
//! once clicked, or is pinned into the level where the game's camera is (`canvas`), which then scrolls along. What is
//! alive in the game is drawn over the level, and edits go into it as it plays.

use bigstar_protocol::{LevelId, SimulatedActor, SimulationFrame, SimulationState, sim_keys};
use egui::{Color32, Id, Key, Pos2, Rect, Sense, StrokeKind, Ui, Vec2};

use crate::controls::{self, Button};
use crate::i18n::tr;
use crate::session::Session;
use crate::theme::Tokens;
use crate::{dialogs, icons};

const SCREEN: Vec2 = Vec2::new(256.0, 192.0);
/// How large a pixel of the game is in the window, and in a level nobody has zoomed when the game is pinned into it.
pub const SCALE: f32 = 1.5;

const KEYS: [(Key, u16); 9] = [
    (Key::ArrowLeft, sim_keys::LEFT),
    (Key::ArrowRight, sim_keys::RIGHT),
    (Key::ArrowUp, sim_keys::UP),
    (Key::ArrowDown, sim_keys::DOWN),
    (Key::Z, sim_keys::B),
    (Key::X, sim_keys::Y),
    (Key::Q, sim_keys::L),
    (Key::W, sim_keys::R),
    (Key::Enter, sim_keys::START),
];

/// The level being simulated, as far as this frontend follows it.
pub struct Simulation {
    pub level: LevelId,
    pub state: SimulationState,
    /// The DS buttons held down in the window.
    pub keys: u16,
    /// The top screen as it last came, until it is uploaded.
    screen: Option<Vec<u8>>,
    texture: Option<egui::TextureHandle>,
    /// The revisions of the level's areas the game was last given.
    pub started: Vec<(LevelId, u64)>,
    /// The screen has yet to be given the keyboard.
    fresh: bool,
    /// The screen has the keyboard.
    pub playing: bool,
    /// A level drew the screen this frame, so the window need not.
    pub in_level: bool,
}

/// What is alive in the area a level view shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Live {
    pub camera: [f32; 4],
    pub actors: Vec<SimulatedActor>,
}

impl Live {
    /// What of the level the game shows.
    pub fn camera_rect(&self) -> Rect {
        let [left, top, width, height] = self.camera;
        Rect::from_min_size(Pos2::new(left, top), Vec2::new(width, height))
    }
}

impl Simulation {
    pub fn new(level: LevelId, revisions: Vec<(LevelId, u64)>) -> Self {
        Self {
            level,
            state: SimulationState::Loading,
            keys: 0,
            screen: None,
            texture: None,
            started: revisions,
            fresh: true,
            playing: false,
            in_level: false,
        }
    }

    /// Takes the screen of a frame, and leaves the rest for the level it shows.
    pub fn take(&mut self, frame: SimulationFrame) -> (Option<String>, Live) {
        self.screen = Some(frame.screen);
        (frame.area, Live { camera: frame.camera, actors: frame.actors })
    }

    /// Uploads the newest screen. Before anything is drawn, so that the screen and the camera are of one moment.
    pub fn upload(&mut self, ctx: &egui::Context) {
        if let Some(rgba) = self.screen.take()
            && rgba.len() == (SCREEN.x * SCREEN.y) as usize * 4
        {
            let image = egui::ColorImage::from_rgba_unmultiplied([SCREEN.x as usize, SCREEN.y as usize], &rgba);
            match &mut self.texture {
                Some(texture) => texture.set(image, egui::TextureOptions::NEAREST),
                none => *none = Some(ctx.load_texture("bigstar:simulation", image, egui::TextureOptions::NEAREST)),
            }
        }
    }

    /// The game's screen at `rect`, which plays while it has the keyboard. `opacity` lets what is under it show.
    pub fn show_screen(&mut self, ui: &mut Ui, rect: Rect, opacity: f32) {
        // One name wherever it is drawn, so it keeps the keyboard when it moves between the window and the level.
        let response = ui.interact(rect, Id::new("simulation-screen"), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, tr!("simulation.screen")));
        if response.clicked() || std::mem::take(&mut self.fresh) {
            response.request_focus();
        }
        self.playing = response.has_focus();
        if self.playing {
            // The arrows are Mario's, not a way to the next control. Escape and Tab still leave.
            let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
        }
        self.keys = ui.input(|input| KEYS.iter().filter(|(key, _)| self.playing && input.key_down(*key)).map(|(_, button)| button).sum());

        let painter = ui.painter_at(rect.expand(2.0));
        painter.rect_filled(rect, 0.0, Color32::BLACK.gamma_multiply(opacity));
        if let Some(texture) = &self.texture {
            let whole = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            painter.image(texture.id(), rect, whole, Color32::WHITE.gamma_multiply(opacity));
        }
        if self.state == SimulationState::Loading {
            ui.put(Rect::from_center_size(rect.center(), Vec2::splat(32.0)), controls::Spinner::new());
        }
        let edge = if self.playing { Tokens::get(ui.ctx()).ring } else { ui.visuals().widgets.noninteractive.bg_stroke.color };
        painter.rect_stroke(rect, 0.0, egui::Stroke::new(2.0, edge), StrokeKind::Outside);
    }
}

/// The window with the game's screen, while a level is simulated, or with only its buttons while the screen is pinned
/// into a level that is showing. Closing it ends the simulation.
pub fn window(ctx: &egui::Context, session: &mut Session) {
    let Some(simulation) = &mut session.simulation else { return };
    let Some(view) = session.levels.get(&simulation.level) else { return };
    let title = view.snapshot.title.clone();
    // It opens in the canvas' top right corner, out of the way of where levels start.
    let corner = Rect::from_min_max(view.canvas.right_top() + Vec2::new(0.0, 8.0), ctx.content_rect().right_bottom());
    let in_level = std::mem::take(&mut simulation.in_level);
    let pinned = &mut session.simulation_pinned;
    let mut open = true;
    let mut restart = false;
    dialogs::window(tr!("simulation.title")).open(&mut open).resizable(false).beside(corner, SCREEN.x * SCALE).show(ctx, |ui| {
        ui.set_max_width(SCREEN.x * SCALE);
        ui.weak(title);
        if !in_level {
            let (_, rect) = ui.allocate_space(SCREEN * SCALE);
            simulation.show_screen(ui, rect, 1.0);
        }
        if let SimulationState::Failed(why) = &simulation.state {
            ui.colored_label(Tokens::get(ui.ctx()).danger, why);
        }
        ui.weak(if simulation.playing { tr!("simulation.keys") } else { tr!("simulation.click_to_play") });
        ui.horizontal(|ui| {
            restart = Button::new(tr!("simulation.restart")).with_icon(icons::REFRESH).small().show(ui).clicked();
            let pin = Button::new(tr!("simulation.pin")).small().selected(*pinned).show(ui).on_hover_text(tr!("simulation.pin_hint")).clicked();
            *pinned ^= pin;
            // The level may have been scrolled away from the game, which then cannot be clicked.
            let find = in_level && !simulation.playing && Button::new(tr!("simulation.find")).small().show(ui).clicked();
            simulation.fresh |= restart || pin || find;
        });
    });
    if !open {
        session.stop_simulation();
    } else if restart {
        session.restart_simulation();
    }
}
