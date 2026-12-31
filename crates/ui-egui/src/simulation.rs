//! Simulate: the game itself playing the open level, which the host runs. Its screen is a window that takes the keyboard
//! once clicked, or is pinned into the level where the game's camera is (`canvas`), which then scrolls along. What is
//! alive in the game is drawn over the level, and edits go into it as it plays.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use bigstar_protocol::{LevelId, SimulatedActor, SimulationFrame, SimulationState, sim_keys};
use egui::{Color32, Id, Key, Pos2, Rect, Sense, StrokeKind, Ui, Vec2};

use crate::controls::{self, Button};
use crate::i18n::tr;
use crate::services::{Services, SoundFill, SoundOutput};
use crate::session::Session;
use crate::theme::Tokens;
use crate::{dialogs, icons};

const SCREEN: Vec2 = Vec2::new(256.0, 192.0);
/// How large a pixel of the game is in the window, and in a level nobody has zoomed when the game is pinned into it.
pub const SCALE: f32 = 1.5;

/// The DS buttons and the keys that hold them down until the person chooses others.
const BUTTONS: [(u16, Key); 12] = [
    (sim_keys::LEFT, Key::ArrowLeft),
    (sim_keys::RIGHT, Key::ArrowRight),
    (sim_keys::UP, Key::ArrowUp),
    (sim_keys::DOWN, Key::ArrowDown),
    (sim_keys::B, Key::Z),
    (sim_keys::Y, Key::X),
    (sim_keys::A, Key::S),
    (sim_keys::X, Key::A),
    (sim_keys::L, Key::Q),
    (sim_keys::R, Key::W),
    (sim_keys::START, Key::Enter),
    (sim_keys::SELECT, Key::Backspace),
];

/// Samples a second, as the simulator sends them.
const SOUND_RATE: f32 = 48000.0;
/// How many samples wait to be played, so that a late frame is not heard as a gap: 60 milliseconds.
const CUSHION: usize = 2880;

/// How the simulation is played, which is kept between runs.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    /// The game's screen is drawn in the level it plays rather than in the window.
    pub pinned: bool,
    /// A warp to another area brings that area's tab forward.
    pub follow: bool,
    pub sound: bool,
    /// How loud the sound is, from 0 to 1.
    pub volume: f32,
    /// The name of the key for each of `BUTTONS`.
    pub keys: [String; 12],
}

impl Default for Options {
    fn default() -> Self {
        Self { pinned: false, follow: false, sound: true, volume: 0.25, keys: BUTTONS.map(|(_, key)| key.name().to_owned()) }
    }
}

impl Options {
    /// Gives a button a key. The button that had it takes this one's, so that no key does two things.
    fn bind(&mut self, button: usize, key: Key) {
        let had = self.keys.iter().position(|name| name == key.name()).unwrap_or(button);
        self.keys.swap(button, had);
        if let Some(name) = self.keys.get_mut(button) {
            key.name().clone_into(name);
        }
    }
}

/// Samples on their way to the speakers, left and right.
type Heard = Arc<Mutex<VecDeque<[f32; 2]>>>;

/// Plays what is heard at the speakers' own rate. The two clocks drift apart, so it plays up to half a percent faster
/// or slower to keep the cushion.
fn speaker(heard: Heard) -> SoundFill {
    let (mut playing, mut between) = (false, 0.0);
    Box::new(move |out, rate| {
        let Ok(mut heard) = heard.lock() else { return };
        playing |= heard.len() >= CUSHION;
        let ahead = (heard.len() as f32 / CUSHION as f32 - 1.0).clamp(-1.0, 1.0);
        let step = SOUND_RATE / rate as f32 * (1.0 + ahead * 0.005);
        for frame in out.iter_mut().filter(|_| playing) {
            let (Some(&[left, right]), Some(&[next_left, next_right])) = (heard.front(), heard.get(1)) else {
                playing = false;
                break;
            };
            *frame = [left + (next_left - left) * between, right + (next_right - right) * between];
            between += step;
            while between >= 1.0 {
                heard.pop_front();
                between -= 1.0;
            }
        }
    })
}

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
    /// The area whose tab was last brought forward.
    pub shown: Option<String>,
    heard: Heard,
    /// The speakers, or why they do not play. `None` while the sound is off.
    pub speakers: Option<Result<Box<dyn SoundOutput>, String>>,
    /// The screen has yet to be given the keyboard.
    fresh: bool,
    /// The screen has the keyboard.
    pub playing: bool,
    /// Started, or its sound turned on, since the app last looked: what else is playing then stops for it.
    pub claims_speakers: bool,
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
    pub fn new(level: LevelId, area: String, revisions: Vec<(LevelId, u64)>) -> Self {
        Self {
            level,
            state: SimulationState::Loading,
            keys: 0,
            screen: None,
            texture: None,
            started: revisions,
            shown: Some(area),
            heard: Heard::default(),
            speakers: None,
            fresh: true,
            playing: false,
            claims_speakers: true,
            in_level: false,
        }
    }

    /// Takes the screen of a frame, and leaves the rest for the level it shows.
    pub fn take(&mut self, frame: SimulationFrame) -> (Option<String>, Live) {
        self.screen = Some(frame.screen);
        (frame.area, Live { camera: frame.camera, actors: frame.actors })
    }

    /// Takes what the game sounded like since the last time, for the speakers if they are on.
    pub fn hear(&mut self, sound: &[u8], volume: f32) {
        let Ok(mut heard) = self.heard.lock() else { return };
        if matches!(self.speakers, Some(Ok(_))) {
            // Squared, because loudness is not heard in proportion.
            let gain = volume.clamp(0.0, 1.0).powi(2) / 32768.0;
            let sample = |low: u8, high: u8| f32::from(i16::from_le_bytes([low, high])) * gain;
            heard.extend(sound.as_chunks().0.iter().map(|&[a, b, c, d]| [sample(a, b), sample(c, d)]));
        }
        // Too far behind the picture: skip to where the speakers should be.
        if heard.len() > CUSHION * 4 {
            let late = heard.len() - CUSHION;
            heard.drain(..late);
        }
    }

    /// Turns the speakers on or off.
    pub fn speak(&mut self, services: &dyn Services, on: bool) {
        if !on {
            self.speakers = None;
            if let Ok(mut heard) = self.heard.lock() {
                heard.clear();
            }
        } else if let Some(Ok(output)) = &self.speakers {
            if let Some(why) = output.error() {
                self.speakers = Some(Err(why));
            }
        } else if self.speakers.is_none() {
            self.speakers = Some(services.play_sound(speaker(Arc::clone(&self.heard))));
        }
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
    pub fn show_screen(&mut self, ui: &mut Ui, rect: Rect, opacity: f32, options: &Options) {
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
        let held = |name: &str| Key::from_name(name).is_some_and(|key| ui.input(|input| input.key_down(key)));
        self.keys = BUTTONS.iter().zip(&options.keys).filter(|(_, name)| self.playing && held(name)).map(|((button, _), _)| button).sum();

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

/// Which key holds each DS button down. A click on one waits for the key to take its place.
fn key_menu(ui: &mut Ui, options: &mut Options) {
    let names = [
        tr!("simulation.button.left"),
        tr!("simulation.button.right"),
        tr!("simulation.button.up"),
        tr!("simulation.button.down"),
        tr!("simulation.button.jump"),
        tr!("simulation.button.run"),
        "A",
        "X",
        "L",
        "R",
        "Start",
        "Select",
    ];
    let id = Id::new("simulation-key");
    let waiting: Option<usize> = ui.data(|data| data.get_temp(id)).flatten();
    let mut next = waiting;
    // Escape and Tab are how the keyboard leaves the game.
    let pressed = ui.input(|input| {
        input.events.iter().find_map(|event| match event {
            egui::Event::Key { key, pressed: true, repeat: false, .. } if !matches!(key, Key::Escape | Key::Tab) => Some(*key),
            _ => None,
        })
    });
    egui::Grid::new("simulation-keys").num_columns(2).show(ui, |ui| {
        ui.weak(tr!("simulation.ds_button"));
        ui.weak(tr!("simulation.keyboard_key"));
        ui.end_row();
        for (index, name) in names.into_iter().enumerate() {
            ui.label(name);
            let mine = waiting == Some(index);
            let shown = if mine { tr!("simulation.press_a_key") } else { options.keys.get(index).map_or("", String::as_str) };
            let button = Button::new(shown).small().selected(mine).show(ui);
            if let Some(key) = pressed.filter(|_| mine) {
                options.bind(index, key);
                button.surrender_focus();
                next = None;
            } else if button.clicked() {
                // With the keyboard its own, the key does nothing to the level.
                button.request_focus();
                next = Some(index);
            } else if mine && !button.has_focus() {
                next = None;
            }
            if next == Some(index) {
                let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
                ui.memory_mut(|memory| memory.set_focus_lock_filter(button.id, filter));
            }
            ui.end_row();
        }
    });
    ui.data_mut(|data| data.insert_temp(id, next));
    if Button::new(tr!("simulation.default_keys")).small().show(ui).clicked() {
        options.keys = Options::default().keys;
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
    let options = &mut session.simulation_options;
    let mut open = true;
    let mut restart = false;
    dialogs::window(tr!("simulation.title")).open(&mut open).resizable(false).beside(corner, SCREEN.x * SCALE).show(ctx, |ui| {
        ui.set_max_width(SCREEN.x * SCALE);
        ui.weak(title);
        if !in_level {
            let (_, rect) = ui.allocate_space(SCREEN * SCALE);
            simulation.show_screen(ui, rect, 1.0, options);
        }
        if let SimulationState::Failed(why) = &simulation.state {
            ui.colored_label(Tokens::get(ui.ctx()).danger, why);
        }
        if let Some(Err(why)) = &simulation.speakers {
            controls::warning_text(ui, why);
        }
        if simulation.playing {
            let [left, right, _, _, jump, run, .., start, _] = &options.keys;
            ui.weak(tr!("simulation.keys", left, right, jump, run, start));
        } else {
            ui.weak(tr!("simulation.click_to_play"));
        }
        ui.horizontal_wrapped(|ui| {
            restart = Button::new(tr!("simulation.restart")).with_icon(icons::REFRESH).small().show(ui).clicked();
            let pin =
                Button::new(tr!("simulation.pin")).small().selected(options.pinned).show(ui).on_hover_text(tr!("simulation.pin_hint")).clicked();
            options.pinned ^= pin;
            let follow = Button::new(tr!("simulation.follow")).small().selected(options.follow).show(ui);
            options.follow ^= follow.on_hover_text(tr!("simulation.follow_hint")).clicked();
            let sound = Button::new(tr!("simulation.sound")).small().selected(options.sound).show(ui).clicked();
            options.sound ^= sound;
            simulation.claims_speakers |= sound;
            let keys = Button::new(tr!("simulation.controls")).small().show(ui);
            controls::popover(&keys, |ui| key_menu(ui, options));
            // The level may have been scrolled away from the game, which then cannot be clicked.
            let find = in_level && !simulation.playing && Button::new(tr!("simulation.find")).small().show(ui).clicked();
            simulation.fresh |= restart || pin || find;
        });
        if options.sound {
            ui.horizontal(|ui| {
                ui.label(tr!("simulation.volume"));
                let mut volume = f64::from(options.volume);
                if controls::slider(ui, &mut volume, 0.0..=1.0, 140.0, tr!("simulation.volume")).changed() {
                    options.volume = volume as f32;
                }
                ui.weak(format!("{:.0}%", options.volume * 100.0));
            });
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
    fn a_key_taken_from_another_button_leaves_it_this_ones() {
        let mut options = Options::default();
        options.bind(4, Key::Space);
        options.bind(5, Key::Space);
        assert_eq!(options.keys[4..6], ["X", "Space"]);
        for name in &options.keys {
            assert!(Key::from_name(name).is_some(), "{name} is read back");
        }
    }

    #[test]
    fn options_kept_before_there_was_a_volume_get_the_default() {
        let options: Options = serde_json::from_str(r#"{"pinned":true}"#).unwrap();
        assert_eq!((options.pinned, options.volume), (true, 0.25));
    }

    #[test]
    fn the_volume_quietens_what_is_heard() {
        struct Speakers;
        impl SoundOutput for Speakers {
            fn error(&self) -> Option<String> {
                None
            }
        }
        let mut simulation = Simulation::new(1, String::new(), Default::default());
        simulation.speakers = Some(Ok(Box::new(Speakers)));
        for volume in [0.0, 0.5, 1.0] {
            simulation.hear(&[0, 0x40, 0, 0xC0], volume);
        }
        assert_eq!(*simulation.heard.lock().unwrap(), [[0.0, 0.0], [0.125, -0.125], [0.5, -0.5]]);
    }

    #[test]
    fn the_speaker_waits_for_a_cushion_and_plays_at_the_devices_rate() {
        let heard = Heard::default();
        let mut fill = speaker(Arc::clone(&heard));
        let mut out = [[0.0; 2]; 441];
        heard.lock().unwrap().extend([[0.5, -0.5]; 100]);
        fill(&mut out, 44100);
        assert_eq!((out[0], heard.lock().unwrap().len()), ([0.0; 2], 100), "too little to begin with");
        heard.lock().unwrap().extend([[0.5, -0.5]; CUSHION - 100]);
        fill(&mut out, 44100);
        assert_eq!(out[440], [0.5, -0.5]);
        let left = heard.lock().unwrap().len();
        assert!((CUSHION - 481..=CUSHION - 479).contains(&left), "{left}: a hundredth of a second is 480 samples");
    }
}
