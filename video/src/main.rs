//! ACO Video: a calm video player for the ACO desktop.
//!
//! GStreamer plays the file (gst-libav covers practically every format) and
//! hands frames to GTK through gtk4paintablesink. The controls float over the
//! picture and fade out while playing; subtitles next to the file are loaded
//! automatically and long videos continue where they were stopped.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use aco_common::format_time;
use aco_common::player::{Event, Player};
use adw::prelude::*;
use gtk::{gdk, gio, glib};

const CSS: &str = "
.video-view { background: black; }
.video-controls { margin: 18px; padding: 6px 10px; border-radius: 14px; }
.video-controls scale { min-width: 120px; }
";
const SUBTITLES: &[&str] = &["srt", "ass", "ssa", "vtt", "sub"];
/// Videos longer than this remember where they were stopped.
const RESUME_MIN_SECONDS: f64 = 300.0;

struct App {
    player: Rc<Player>,
    window: adw::ApplicationWindow,
    stack: gtk::Stack,
    controls: gtk::Revealer,
    header: gtk::Revealer,
    play: gtk::Button,
    scale: gtk::Scale,
    elapsed: gtk::Label,
    remaining: gtk::Label,
    tracks_menu: gtk::MenuButton,
    file: RefCell<Option<PathBuf>>,
    hide_timer: RefCell<Option<glib::SourceId>>,
    dragging: Cell<bool>,
    positions: RefCell<HashMap<PathBuf, f64>>,
}

fn positions_file() -> PathBuf {
    aco_common::data_dir(aco_common::state_home(), "video").join("positions")
}

fn load_positions() -> HashMap<PathBuf, f64> {
    std::fs::read_to_string(positions_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.rsplit_once('\t'))
        .filter_map(|(p, s)| Some((PathBuf::from(p), s.parse().ok()?)))
        .collect()
}

impl App {
    fn open(self: &Rc<Self>, path: &Path) {
        self.remember();
        let subtitles = SUBTITLES
            .iter()
            .map(|e| path.with_extension(e))
            .find(|p| p.exists());
        self.player.open(path, subtitles.as_deref());
        *self.file.borrow_mut() = Some(path.to_owned());
        self.window.set_title(Some(
            &path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ));
        self.stack.set_visible_child_name("video");
        // Continue where the video was stopped (not in the first or last half minute).
        if let Some(&at) = self.positions.borrow().get(path) {
            let player = self.player.clone();
            glib::timeout_add_local_once(Duration::from_millis(400), move || {
                if player
                    .duration()
                    .is_some_and(|d| at > 30.0 && at < d - 30.0)
                {
                    player.seek(at);
                }
            });
        }
        self.show_controls();
    }

    /// Store the position of the current file (only for long videos).
    fn remember(&self) {
        let (Some(file), Some(at), Some(length)) = (
            self.file.borrow().clone(),
            self.player.position(),
            self.player.duration(),
        ) else {
            return;
        };
        if length < RESUME_MIN_SECONDS {
            return;
        }
        let mut positions = self.positions.borrow_mut();
        if at > length - 30.0 {
            positions.remove(&file);
        } else {
            positions.insert(file, at);
        }
        let text: String = positions
            .iter()
            .map(|(p, s)| format!("{}\t{s:.0}\n", p.display()))
            .collect();
        let _ = std::fs::write(positions_file(), text);
    }

    /// Next or previous video in the same folder.
    fn step(self: &Rc<Self>, delta: isize) {
        let Some(file) = self.file.borrow().clone() else {
            return;
        };
        let Some(dir) = file.parent() else { return };
        let list = aco_common::siblings(dir, "video/");
        let Some(index) = list.iter().position(|p| *p == file) else {
            return;
        };
        let next = index as isize + delta;
        if next >= 0 && (next as usize) < list.len() {
            self.open(&list[next as usize]);
        }
    }

    fn show_controls(self: &Rc<Self>) {
        self.controls.set_reveal_child(true);
        self.header.set_reveal_child(true);
        self.window.set_cursor(None::<&gdk::Cursor>);
        if let Some(id) = self.hide_timer.take() {
            id.remove();
        }
        let app = self.clone();
        let id = glib::timeout_add_local_once(Duration::from_millis(2500), move || {
            app.hide_timer.take();
            if app.player.is_playing() && !app.tracks_menu.is_active() {
                app.controls.set_reveal_child(false);
                app.header.set_reveal_child(false);
                app.window.set_cursor_from_name(Some("none"));
            }
        });
        *self.hide_timer.borrow_mut() = Some(id);
    }

    fn toggle_fullscreen(&self) {
        self.window.set_fullscreened(!self.window.is_fullscreen());
    }

    fn seek_by(&self, seconds: f64) {
        if let Some(position) = self.player.position() {
            self.player.seek(position + seconds);
        }
    }

    /// Audio and subtitle tracks of the current file, as a popover menu.
    fn fill_tracks(self: &Rc<Self>) {
        let (audio, text) = self.player.tracks();
        let menu = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .build();
        let section = |title: &str| {
            gtk::Label::builder()
                .label(title)
                .xalign(0.0)
                .css_classes(["heading"])
                .margin_top(6)
                .margin_start(6)
                .build()
        };
        let entry = |label: &str, active: bool| {
            let button = gtk::Button::builder().css_classes(["flat"]).build();
            let row = gtk::Box::builder().spacing(8).build();
            let check = gtk::Image::from_icon_name("object-select-symbolic");
            check.set_opacity(if active { 1.0 } else { 0.0 });
            row.append(&check);
            row.append(&gtk::Label::new(Some(label)));
            button.set_child(Some(&row));
            button
        };
        if audio > 1 {
            menu.append(&section("Tonspur"));
            let current = self.player.current_track("audio");
            for i in 0..audio {
                let button = entry(&self.player.track_name("audio", i), i == current);
                let app = self.clone();
                button.connect_clicked(move |_| {
                    app.player.set_track("audio", i);
                    app.fill_tracks();
                });
                menu.append(&button);
            }
        }
        menu.append(&section("Untertitel"));
        let current = self.player.current_track("text");
        let off = entry("Aus", text == 0 || current < 0);
        off.connect_clicked({
            let app = self.clone();
            move |_| app.player.set_subtitles(false)
        });
        menu.append(&off);
        for i in 0..text {
            let button = entry(&self.player.track_name("text", i), i == current);
            let app = self.clone();
            button.connect_clicked(move |_| {
                app.player.set_subtitles(true);
                app.player.set_track("text", i);
                app.fill_tracks();
            });
            menu.append(&button);
        }
        let load = entry("Aus Datei laden …", false);
        load.connect_clicked({
            let app = self.clone();
            move |_| {
                let app = app.clone();
                aco_common::open_files(
                    &app.window.clone(),
                    "Untertitel laden",
                    &[
                        "application/x-subrip",
                        "text/x-ssa",
                        "text/vtt",
                        "text/plain",
                    ],
                    move |files| {
                        if let Some(path) = files.first().and_then(|f| f.path()) {
                            app.player.set_external_subtitles(&path);
                        }
                    },
                );
            }
        });
        menu.append(&load);
        let popover = gtk::Popover::builder().child(&menu).build();
        self.tracks_menu.set_popover(Some(&popover));
    }
}

fn build(gtk_app: &adw::Application) -> Result<Rc<App>, String> {
    let events: Rc<RefCell<Option<std::rc::Weak<App>>>> = Rc::default();
    let weak = events.clone();
    let player = Player::new(true, move |event| {
        let Some(app) = weak.borrow().as_ref().and_then(|w| w.upgrade()) else {
            return;
        };
        match event {
            Event::State(playing) => {
                app.play.set_icon_name(if playing {
                    "media-playback-pause-symbolic"
                } else {
                    "media-playback-start-symbolic"
                });
                app.show_controls();
            }
            Event::Finished => {
                app.positions
                    .borrow_mut()
                    .remove(&app.file.borrow().clone().unwrap_or_default());
                app.player.pause();
                app.player.seek(0.0);
            }
            Event::Streams => app.fill_tracks(),
            Event::Error(e) => {
                aco_common::toast(&app.stack, &format!("Kann nicht abgespielt werden: {e}"))
            }
            Event::Duration(_) => {}
        }
    })?;

    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .hexpand(true)
        .vexpand(true)
        .css_classes(["video-view"])
        .build();
    picture.set_paintable(player.paintable());

    // Controls floating at the bottom.
    let play = aco_common::icon_button(
        "media-playback-start-symbolic",
        "Abspielen / Pause (Leertaste)",
    );
    play.add_css_class("circular");
    let elapsed = gtk::Label::builder()
        .label("0:00")
        .css_classes(["numeric", "caption"])
        .build();
    let remaining = gtk::Label::builder()
        .label("0:00")
        .css_classes(["numeric", "caption"])
        .build();
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
    scale.set_hexpand(true);
    let volume = gtk::Scale::with_range(gtk::Orientation::Vertical, 0.0, 1.0, 0.02);
    volume.set_inverted(true);
    volume.set_size_request(-1, 120);
    volume.set_value(1.0);
    let volume_button = gtk::MenuButton::builder()
        .icon_name("audio-volume-high-symbolic")
        .tooltip_text("Lautstärke (↑ ↓)")
        .popover(&gtk::Popover::builder().child(&volume).build())
        .build();
    let tracks_menu = gtk::MenuButton::builder()
        .icon_name("media-view-subtitles-symbolic")
        .tooltip_text("Untertitel und Tonspur")
        .build();
    let fullscreen = aco_common::icon_button("view-fullscreen-symbolic", "Vollbild (F)");
    let bar = gtk::Box::builder()
        .spacing(10)
        .css_classes(["toolbar", "osd", "video-controls"])
        .build();
    for w in [
        play.upcast_ref::<gtk::Widget>(),
        elapsed.upcast_ref(),
        scale.upcast_ref(),
        remaining.upcast_ref(),
        volume_button.upcast_ref(),
        tracks_menu.upcast_ref(),
        fullscreen.upcast_ref(),
    ] {
        bar.append(w);
    }
    let controls = gtk::Revealer::builder()
        .child(&bar)
        .transition_type(gtk::RevealerTransitionType::Crossfade)
        .valign(gtk::Align::End)
        .reveal_child(true)
        .build();

    let open = aco_common::icon_button("document-open-symbolic", "Video öffnen (Strg + O)");
    let headerbar = adw::HeaderBar::builder()
        .css_classes(["osd", "flat"])
        .build();
    headerbar.pack_start(&open);
    let header = gtk::Revealer::builder()
        .child(&headerbar)
        .transition_type(gtk::RevealerTransitionType::Crossfade)
        .valign(gtk::Align::Start)
        .reveal_child(true)
        .build();

    let overlay = gtk::Overlay::builder().child(&picture).build();
    overlay.add_overlay(&controls);
    overlay.add_overlay(&header);

    let empty_open = gtk::Button::builder()
        .label("Video öffnen …")
        .css_classes(["pill", "suggested-action"])
        .halign(gtk::Align::Center)
        .build();
    let empty = adw::StatusPage::builder()
        .icon_name("video-x-generic-symbolic")
        .title("Video")
        .description("Ein Video hierher ziehen oder öffnen.")
        .child(&empty_open)
        .build();
    let empty_view = adw::ToolbarView::new();
    empty_view.add_top_bar(&adw::HeaderBar::new());
    empty_view.set_content(Some(&empty));

    let stack = gtk::Stack::new();
    stack.add_named(&empty_view, Some("empty"));
    stack.add_named(&overlay, Some("video"));
    let toasts = aco_common::toast_overlay(&stack);

    let window = adw::ApplicationWindow::builder()
        .application(gtk_app)
        .title("Video")
        .default_width(1024)
        .default_height(600)
        .content(&toasts)
        .build();

    let app = Rc::new(App {
        player: player.clone(),
        window: window.clone(),
        stack,
        controls,
        header,
        play: play.clone(),
        scale: scale.clone(),
        elapsed,
        remaining,
        tracks_menu,
        file: RefCell::default(),
        hide_timer: RefCell::default(),
        dragging: Cell::new(false),
        positions: RefCell::new(load_positions()),
    });
    *events.borrow_mut() = Some(Rc::downgrade(&app));

    // --- Wiring -----------------------------------------------------------------------------
    play.connect_clicked({
        let app = app.clone();
        move |_| app.player.toggle()
    });
    fullscreen.connect_clicked({
        let app = app.clone();
        move |_| app.toggle_fullscreen()
    });
    volume.connect_value_changed({
        let (app, button) = (app.clone(), volume_button.clone());
        move |s| {
            app.player.set_volume(s.value());
            button.set_icon_name(if s.value() <= 0.0 {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            });
        }
    });
    scale.connect_change_value({
        let app = app.clone();
        move |_, _, value| {
            // Skip the next progress update, so the knob does not jump back while dragging.
            app.dragging.set(true);
            app.player.seek(value);
            glib::Propagation::Proceed
        }
    });
    glib::timeout_add_local(Duration::from_millis(250), {
        let app = Rc::downgrade(&app);
        move || {
            let Some(app) = app.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if let (Some(p), Some(d)) = (app.player.position(), app.player.duration()) {
                if !app.dragging.replace(false) {
                    app.scale.set_range(0.0, d.max(1.0));
                    app.scale.set_value(p);
                }
                app.elapsed.set_label(&format_time(p));
                app.remaining.set_label(&format_time(d));
            }
            glib::ControlFlow::Continue
        }
    });
    glib::timeout_add_seconds_local(10, {
        let app = Rc::downgrade(&app);
        move || {
            let Some(app) = app.upgrade() else {
                return glib::ControlFlow::Break;
            };
            app.remember();
            glib::ControlFlow::Continue
        }
    });

    let open_dialog = {
        let app = app.clone();
        move || {
            let app2 = app.clone();
            aco_common::open_files(&app.window, "Video öffnen", &["video/*"], move |files| {
                if let Some(path) = files.first().and_then(|f| f.path()) {
                    app2.open(&path);
                }
            });
        }
    };
    let open_dialog = Rc::new(open_dialog);
    for button in [&open, &empty_open] {
        let open_dialog = open_dialog.clone();
        button.connect_clicked(move |_| open_dialog());
    }

    // Mouse: movement shows the controls, a click pauses, a double click goes full screen.
    let motion = gtk::EventControllerMotion::new();
    motion.connect_motion({
        let app = app.clone();
        move |_, _, _| app.show_controls()
    });
    overlay.add_controller(motion);
    let click = gtk::GestureClick::new();
    click.connect_released({
        let app = app.clone();
        move |gesture, presses, _, _| {
            if presses == 2 {
                app.toggle_fullscreen();
                app.player.toggle();
            } else if presses == 1 {
                app.player.toggle();
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        }
    });
    picture.add_controller(click);

    // Drop a file onto the window to play it.
    let drop = gtk::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
    drop.connect_drop({
        let app = app.clone();
        move |_, value, _, _| {
            if let Some(path) = value.get::<gio::File>().ok().and_then(|f| f.path()) {
                app.open(&path);
                return true;
            }
            false
        }
    });
    window.add_controller(drop);

    // Keyboard.
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let app = app.clone();
        move |_, key, _, modifiers| {
            let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            match key {
                gdk::Key::space | gdk::Key::k => app.player.toggle(),
                gdk::Key::Left => app.seek_by(if shift { -60.0 } else { -10.0 }),
                gdk::Key::Right => app.seek_by(if shift { 60.0 } else { 10.0 }),
                gdk::Key::Up => volume.set_value(volume.value() + 0.05),
                gdk::Key::Down => volume.set_value(volume.value() - 0.05),
                gdk::Key::f | gdk::Key::F11 => app.toggle_fullscreen(),
                gdk::Key::Escape if app.window.is_fullscreen() => {
                    app.window.set_fullscreened(false)
                }
                gdk::Key::m => app.player.set_muted(!app.player.muted()),
                gdk::Key::n => app.step(1),
                gdk::Key::p => app.step(-1),
                _ => return glib::Propagation::Proceed,
            }
            app.show_controls();
            glib::Propagation::Stop
        }
    });
    window.add_controller(keys);
    aco_common::action(gtk_app, &window, "open", &["<Primary>o"], {
        let open_dialog = open_dialog.clone();
        move || open_dialog()
    });

    window.connect_close_request({
        let app = app.clone();
        move |_| {
            app.remember();
            app.player.stop();
            glib::Propagation::Proceed
        }
    });
    Ok(app)
}

fn main() -> glib::ExitCode {
    aco_common::run("org.aco.Video", false, |gtk_app, files| {
        aco_common::style(CSS);
        match build(gtk_app) {
            Ok(app) => {
                if let Some(path) = files.first().and_then(|f| f.path()) {
                    app.open(&path);
                }
                app.window.present();
            }
            Err(e) => aco_common::fatal(gtk_app, "Video kann nicht abspielen", &e),
        }
    })
}
