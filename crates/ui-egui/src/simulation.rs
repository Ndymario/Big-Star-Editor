//! Simulate: the game itself playing the open level, which the host runs. Its screen is a window that takes the keyboard
//! once clicked, what is alive in it is drawn over the level (`canvas`), and an edit starts it again with the edit in.

use bigstar_protocol::{LevelId, SimulatedActor, SimulationFrame, SimulationState, sim_keys};
use egui::{Color32, Key, Pos2, Rect, Sense, StrokeKind, Vec2};

use crate::controls::{self, Button};
use crate::i18n::tr;
use crate::session::Session;
use crate::theme::Tokens;
use crate::{dialogs, icons};

/// How long after the last edit the game starts again, so that a run of edits starts it once.
const SETTLE_SECONDS: f64 = 0.4;
const SCREEN: Vec2 = Vec2::new(256.0, 192.0);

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
    /// The revisions of the level's areas the game was started with, those last seen, and when they last changed.
    pub started: Vec<(LevelId, u64)>,
    seen: Vec<(LevelId, u64)>,
    changed: f64,
    /// The window has yet to be given the keyboard.
    fresh: bool,
}

/// What is alive in the area a level view shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Live {
    pub camera: [f32; 4],
    pub actors: Vec<SimulatedActor>,
}

impl Simulation {
    pub fn new(level: LevelId, revisions: Vec<(LevelId, u64)>) -> Self {
        Self {
            level,
            state: SimulationState::Loading,
            keys: 0,
            screen: None,
            texture: None,
            started: revisions.clone(),
            seen: revisions,
            changed: 0.0,
            fresh: true,
        }
    }

    /// Whether the game has to start again for `revisions`: they are not what it plays, and have stopped changing.
    pub fn outdated(&mut self, revisions: Vec<(LevelId, u64)>, now: f64) -> bool {
        if self.seen != revisions {
            self.seen = revisions;
            self.changed = now;
        }
        self.seen != self.started && now - self.changed >= SETTLE_SECONDS
    }

    /// Takes the screen of a frame, and leaves the rest for the level it shows.
    pub fn take(&mut self, frame: SimulationFrame) -> (Option<String>, Live) {
        self.screen = Some(frame.screen);
        (frame.area, Live { camera: frame.camera, actors: frame.actors })
    }
}

/// The window with the game's screen, while a level is simulated. Closing it ends the simulation.
pub fn window(ctx: &egui::Context, session: &mut Session) {
    let Some(simulation) = &mut session.simulation else { return };
    let Some(view) = session.levels.get(&simulation.level) else { return };
    let title = view.snapshot.title.clone();
    // It opens in the canvas' top right corner, out of the way of where levels start.
    let corner = Rect::from_min_max(view.canvas.right_top() + Vec2::new(0.0, 8.0), ctx.content_rect().right_bottom());
    if let Some(rgba) = simulation.screen.take()
        && rgba.len() == (SCREEN.x * SCREEN.y) as usize * 4
    {
        let image = egui::ColorImage::from_rgba_unmultiplied([SCREEN.x as usize, SCREEN.y as usize], &rgba);
        match &mut simulation.texture {
            Some(texture) => texture.set(image, egui::TextureOptions::NEAREST),
            none => *none = Some(ctx.load_texture("bigstar:simulation", image, egui::TextureOptions::NEAREST)),
        }
    }
    let mut open = true;
    let mut restart = false;
    dialogs::window(tr!("simulation.title")).open(&mut open).resizable(false).beside(corner, SCREEN.x * 1.5).show(ctx, |ui| {
        ui.set_max_width(SCREEN.x * 1.5);
        ui.weak(title);
        let (rect, response) = ui.allocate_exact_size(SCREEN * 1.5, Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, tr!("simulation.screen")));
        if response.clicked() || std::mem::take(&mut simulation.fresh) {
            response.request_focus();
        }
        let playing = response.has_focus();
        if playing {
            // The arrows are Mario's, not a way to the next control. Escape and Tab still leave.
            let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
        }
        simulation.keys = ui.input(|input| KEYS.iter().filter(|(key, _)| playing && input.key_down(*key)).map(|(_, button)| button).sum());

        let painter = ui.painter_at(rect.expand(2.0));
        painter.rect_filled(rect, 0.0, Color32::BLACK);
        if let Some(texture) = &simulation.texture {
            painter.image(texture.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        if simulation.state == SimulationState::Loading {
            ui.put(Rect::from_center_size(rect.center(), Vec2::splat(32.0)), controls::Spinner::new());
        }
        let edge = if playing { Tokens::get(ui.ctx()).ring } else { ui.visuals().widgets.noninteractive.bg_stroke.color };
        painter.rect_stroke(rect, 0.0, egui::Stroke::new(2.0, edge), StrokeKind::Outside);

        if let SimulationState::Failed(why) = &simulation.state {
            ui.colored_label(Tokens::get(ui.ctx()).danger, why);
        }
        ui.weak(if playing { tr!("simulation.keys") } else { tr!("simulation.click_to_play") });
        restart = Button::new(tr!("simulation.restart")).with_icon(icons::REFRESH).small().show(ui).clicked();
        if restart {
            response.request_focus();
        }
    });
    if !open {
        session.stop_simulation();
    } else if restart {
        session.restart_simulation();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_start_the_game_again_once_they_settle() {
        let mut simulation = Simulation::new(1, vec![(1, 4)]);
        assert!(!simulation.outdated(vec![(1, 4)], 10.0), "nothing changed");
        assert!(!simulation.outdated(vec![(1, 5)], 11.0));
        assert!(!simulation.outdated(vec![(1, 6)], 11.3));
        assert!(!simulation.outdated(vec![(1, 6)], 11.6), "the second edit waits its own time");
        assert!(simulation.outdated(vec![(1, 6)], 11.8));
        simulation.started = vec![(1, 6)];
        assert!(!simulation.outdated(vec![(1, 6)], 20.0));
    }
}
