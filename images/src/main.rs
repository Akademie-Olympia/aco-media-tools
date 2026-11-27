//! ACO Bilder: view, compare and lightly edit pictures.
//!
//! One picture at a time with zoom, or the whole folder as a gallery; select
//! a few and lay them side by side. Rotate and crop, save over the original
//! or as a copy; rename, move to the trash, copy, set as wallpaper, slideshow.
//! Pictures are decoded with gdk-pixbuf off the UI thread.

mod edit;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::gdk_pixbuf::Pixbuf;
use gtk::{gdk, gio, glib};

const CSS: &str = "
.image-view { background: @view_bg_color; }
.thumb { border-radius: 10px; }
.compare-name { padding: 6px; }
";
const ZOOM_STEPS: &[f64] = &[0.1, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0];
const SLIDESHOW: Duration = Duration::from_secs(4);

/// Decoded pixels that can cross threads: gdk-pixbuf decodes on a worker
/// thread, the UI thread wraps the bytes again without decoding twice.
struct Pixels {
    bytes: glib::Bytes,
    width: i32,
    height: i32,
    stride: i32,
    alpha: bool,
}

impl Pixels {
    /// Decode a file (turned upright by its EXIF orientation), optionally
    /// scaled to fit `max` for thumbnails.
    fn decode(path: &Path, max: Option<(i32, i32)>) -> Option<Self> {
        let pixbuf = match max {
            Some((w, h)) => Pixbuf::from_file_at_scale(path, w, h, true).ok()?,
            None => Pixbuf::from_file(path).ok()?,
        };
        let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
        Some(Self {
            bytes: pixbuf.read_pixel_bytes(),
            width: pixbuf.width(),
            height: pixbuf.height(),
            stride: pixbuf.rowstride(),
            alpha: pixbuf.has_alpha(),
        })
    }

    fn into_pixbuf(self) -> Pixbuf {
        Pixbuf::from_bytes(
            &self.bytes,
            gtk::gdk_pixbuf::Colorspace::Rgb,
            self.alpha,
            8,
            self.width,
            self.height,
            self.stride,
        )
    }
}

pub struct Viewer {
    window: adw::ApplicationWindow,
    stack: gtk::Stack,
    title: adw::WindowTitle,
    scroller: gtk::ScrolledWindow,
    picture: gtk::Picture,
    crop: edit::Crop,
    save: gtk::Button,
    gallery: gtk::FlowBox,
    compare: gtk::Box,
    files: RefCell<Vec<PathBuf>>,
    index: Cell<usize>,
    /// The picture as shown, with rotations and crops applied.
    pixbuf: RefCell<Option<Pixbuf>>,
    /// Zoom factor; None fits the window.
    zoom: Cell<Option<f64>>,
    edited: Cell<bool>,
    slideshow: RefCell<Option<glib::SourceId>>,
    gallery_dir: RefCell<Option<PathBuf>>,
}

impl Viewer {
    fn current(&self) -> Option<PathBuf> {
        self.files.borrow().get(self.index.get()).cloned()
    }

    /// Show `path` and make its folder the list for next/previous.
    pub fn open(self: &Rc<Self>, path: &Path) {
        if path.is_dir() {
            *self.files.borrow_mut() = aco_common::siblings(path, "image/");
            self.index.set(0);
            self.show_gallery();
            return;
        }
        let dir = path.parent().unwrap_or(Path::new("."));
        let files = aco_common::siblings(dir, "image/");
        let index = files.iter().position(|p| p == path).unwrap_or(0);
        *self.files.borrow_mut() = if files.is_empty() {
            vec![path.to_owned()]
        } else {
            files
        };
        self.index.set(index);
        self.load();
    }

    fn load(self: &Rc<Self>) {
        let Some(path) = self.current() else { return };
        self.stack.set_visible_child_name("view");
        self.crop.set_active(false);
        self.zoom.set(None);
        self.edited.set(false);
        self.save.set_visible(false);
        let count = self.files.borrow().len();
        self.title.set_title(
            &path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        self.title
            .set_subtitle(&format!("{} von {count}", self.index.get() + 1));
        let viewer = self.clone();
        glib::spawn_future_local(async move {
            let loaded = gio::spawn_blocking(move || Pixels::decode(&path, None)).await;
            match loaded {
                Ok(Some(pixels)) => {
                    *viewer.pixbuf.borrow_mut() = Some(pixels.into_pixbuf());
                    viewer.refresh();
                }
                _ => aco_common::toast(&viewer.stack, "Dieses Bild kann nicht geöffnet werden"),
            }
        });
    }

    /// Put the current pixbuf on screen at the current zoom.
    fn refresh(&self) {
        let Some(pixbuf) = self.pixbuf.borrow().clone() else {
            return;
        };
        self.picture
            .set_paintable(Some(&gdk::Texture::for_pixbuf(&pixbuf)));
        match self.zoom.get() {
            None => {
                self.picture.set_can_shrink(true);
                self.picture.set_content_fit(gtk::ContentFit::Contain);
                self.picture.set_size_request(-1, -1);
                self.scroller
                    .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
            }
            Some(z) => {
                self.picture.set_can_shrink(false);
                self.picture.set_content_fit(gtk::ContentFit::Fill);
                self.picture.set_size_request(
                    (f64::from(pixbuf.width()) * z) as i32,
                    (f64::from(pixbuf.height()) * z) as i32,
                );
                self.scroller
                    .set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
            }
        }
        self.crop.set_image_size(pixbuf.width(), pixbuf.height());
    }

    fn step(self: &Rc<Self>, delta: isize) {
        let len = self.files.borrow().len();
        if len == 0 || !self.confirm_discard() {
            return;
        }
        let next = (self.index.get() as isize + delta).rem_euclid(len as isize) as usize;
        self.index.set(next);
        self.load();
    }

    /// Current zoom (fit is measured from the picture's size on screen).
    fn effective_zoom(&self) -> f64 {
        if let Some(z) = self.zoom.get() {
            return z;
        }
        let Some(pixbuf) = self.pixbuf.borrow().clone() else {
            return 1.0;
        };
        let (w, h) = (
            f64::from(self.scroller.width()),
            f64::from(self.scroller.height()),
        );
        (w / f64::from(pixbuf.width()))
            .min(h / f64::from(pixbuf.height()))
            .min(1.0)
    }

    fn zoom_by(&self, direction: i32) {
        let now = self.effective_zoom();
        let next = if direction > 0 {
            ZOOM_STEPS.iter().copied().find(|z| *z > now + 0.01)
        } else {
            ZOOM_STEPS.iter().rev().copied().find(|z| *z < now - 0.01)
        };
        if let Some(z) = next {
            self.zoom.set(Some(z));
            self.refresh();
        }
    }

    fn set_zoom(&self, zoom: Option<f64>) {
        self.zoom.set(zoom);
        self.refresh();
    }

    fn rotate(&self, clockwise: bool) {
        let rotated = self.pixbuf.borrow().as_ref().and_then(|p| {
            p.rotate_simple(if clockwise {
                gtk::gdk_pixbuf::PixbufRotation::Clockwise
            } else {
                gtk::gdk_pixbuf::PixbufRotation::Counterclockwise
            })
        });
        if let Some(p) = rotated {
            *self.pixbuf.borrow_mut() = Some(p);
            self.mark_edited();
            self.refresh();
        }
    }

    fn apply_crop(&self) {
        let Some((x, y, w, h)) = self.crop.selection() else {
            return;
        };
        let cropped = self
            .pixbuf
            .borrow()
            .as_ref()
            .and_then(|p| p.new_subpixbuf(x, y, w, h).copy());
        if let Some(p) = cropped {
            *self.pixbuf.borrow_mut() = Some(p);
            self.crop.set_active(false);
            self.mark_edited();
            self.refresh();
        }
    }

    fn mark_edited(&self) {
        self.edited.set(true);
        self.save.set_visible(true);
    }

    /// Before leaving an edited picture: true when it is fine to go on.
    fn confirm_discard(self: &Rc<Self>) -> bool {
        if !self.edited.get() {
            return true;
        }
        let dialog = adw::AlertDialog::new(
            Some("Änderungen speichern?"),
            Some("Das Bild wurde gedreht oder zugeschnitten."),
        );
        dialog.add_response("discard", "Verwerfen");
        dialog.add_response("copy", "Als Kopie");
        dialog.add_response("save", "Überschreiben");
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        let viewer = self.clone();
        dialog.connect_response(None, move |_, response| {
            match response {
                "save" => viewer.save_to(false),
                "copy" => viewer.save_to(true),
                _ => {}
            }
            viewer.edited.set(false);
            viewer.save.set_visible(false);
        });
        dialog.present(Some(&self.window));
        false
    }

    /// Save the edited picture over the original or as "name (bearbeitet).ext".
    fn save_to(&self, copy: bool) {
        let (Some(path), Some(pixbuf)) = (self.current(), self.pixbuf.borrow().clone()) else {
            return;
        };
        let target = if copy {
            edit::copy_name(&path)
        } else {
            path.clone()
        };
        match edit::save(&pixbuf, &target) {
            Ok(()) => {
                self.edited.set(false);
                self.save.set_visible(false);
                aco_common::toast(
                    &self.stack,
                    if copy {
                        "Als Kopie gespeichert"
                    } else {
                        "Gespeichert"
                    },
                );
            }
            Err(e) => aco_common::toast(&self.stack, &format!("Nicht gespeichert: {e}")),
        }
    }

    fn rename(self: &Rc<Self>) {
        let Some(path) = self.current() else { return };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let entry = gtk::Entry::builder()
            .text(&name)
            .activates_default(true)
            .build();
        let stem_len = path
            .file_stem()
            .map_or(0, |s| s.to_string_lossy().chars().count()) as i32;
        entry.connect_map(move |e| e.select_region(0, stem_len));
        let dialog = adw::AlertDialog::new(Some("Umbenennen"), None);
        dialog.set_extra_child(Some(&entry));
        dialog.add_response("cancel", "Abbrechen");
        dialog.add_response("rename", "Umbenennen");
        dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("rename"));
        let viewer = self.clone();
        dialog.connect_response(Some("rename"), move |_, _| {
            let new_name = entry.text().trim().to_owned();
            if new_name.is_empty() || new_name.contains('/') {
                aco_common::toast(&viewer.stack, "Ungültiger Name");
                return;
            }
            let target = path.with_file_name(&new_name);
            if target.exists() {
                aco_common::toast(&viewer.stack, "Eine Datei mit diesem Namen gibt es schon");
                return;
            }
            match std::fs::rename(&path, &target) {
                Ok(()) => {
                    viewer.files.borrow_mut()[viewer.index.get()] = target.clone();
                    viewer.title.set_title(&new_name);
                }
                Err(e) => aco_common::toast(&viewer.stack, &format!("Nicht umbenannt: {e}")),
            }
        });
        dialog.present(Some(&self.window));
    }

    fn trash(self: &Rc<Self>) {
        let Some(path) = self.current() else { return };
        if let Err(e) = gio::File::for_path(&path).trash(gio::Cancellable::NONE) {
            aco_common::toast(&self.stack, &format!("Nicht gelöscht: {e}"));
            return;
        }
        self.edited.set(false);
        let mut files = self.files.borrow_mut();
        files.remove(self.index.get());
        let empty = files.is_empty();
        if self.index.get() >= files.len() && !empty {
            self.index.set(files.len() - 1);
        }
        drop(files);
        aco_common::toast(&self.stack, "In den Papierkorb verschoben");
        if empty {
            self.stack.set_visible_child_name("empty");
        } else {
            self.load();
        }
    }

    fn info(&self) {
        let Some(path) = self.current() else { return };
        let meta = std::fs::metadata(&path).ok();
        let size = meta.as_ref().map_or(0, |m| m.len());
        let modified = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| {
                glib::DateTime::from_unix_local(
                    t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64,
                )
                .ok()
            })
            .and_then(|d| d.format("%d.%m.%Y %H:%M").ok())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let dims = self
            .pixbuf
            .borrow()
            .as_ref()
            .map(|p| format!("{} × {} Pixel", p.width(), p.height()))
            .unwrap_or_default();
        let body = format!(
            "{dims}\n{:.1} MB\n{modified}\n{}",
            size as f64 / 1_048_576.0,
            path.display()
        );
        let dialog = adw::AlertDialog::new(Some("Informationen"), Some(&body));
        dialog.add_response("ok", "Schließen");
        dialog.present(Some(&self.window));
    }

    fn toggle_slideshow(self: &Rc<Self>) {
        if let Some(id) = self.slideshow.take() {
            id.remove();
            self.window.set_fullscreened(false);
            return;
        }
        self.window.set_fullscreened(true);
        let viewer = Rc::downgrade(self);
        let id = glib::timeout_add_local(SLIDESHOW, move || {
            let Some(v) = viewer.upgrade() else {
                return glib::ControlFlow::Break;
            };
            v.step(1);
            glib::ControlFlow::Continue
        });
        *self.slideshow.borrow_mut() = Some(id);
    }

    /// The folder as a grid of thumbnails; thumbnails load in the background.
    fn show_gallery(self: &Rc<Self>) {
        self.stack.set_visible_child_name("gallery");
        self.title
            .set_subtitle(&format!("{} Bilder", self.files.borrow().len()));
        let dir = self
            .files
            .borrow()
            .first()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        if *self.gallery_dir.borrow() == dir {
            return;
        }
        *self.gallery_dir.borrow_mut() = dir.clone();
        self.title.set_title(
            &dir.as_ref()
                .and_then(|d| d.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        while let Some(child) = self.gallery.first_child() {
            self.gallery.remove(&child);
        }
        for path in self.files.borrow().clone() {
            let picture = gtk::Picture::builder()
                .content_fit(gtk::ContentFit::Cover)
                .css_classes(["thumb"])
                .build();
            picture.set_size_request(200, 140);
            picture.set_overflow(gtk::Overflow::Hidden);
            let child = gtk::FlowBoxChild::builder()
                .child(&picture)
                .tooltip_text(
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
                .build();
            self.gallery.append(&child);
            glib::spawn_future_local(async move {
                if let Ok(Some(thumb)) =
                    gio::spawn_blocking(move || Pixels::decode(&path, Some((400, 280)))).await
                {
                    picture.set_paintable(Some(&gdk::Texture::for_pixbuf(&thumb.into_pixbuf())));
                }
            });
        }
    }

    /// Two to four selected pictures side by side.
    fn show_compare(self: &Rc<Self>) {
        let selected: Vec<PathBuf> = self
            .gallery
            .selected_children()
            .iter()
            .filter_map(|c| self.files.borrow().get(c.index() as usize).cloned())
            .collect();
        if selected.len() < 2 {
            return;
        }
        while let Some(child) = self.compare.first_child() {
            self.compare.remove(&child);
        }
        for path in selected.into_iter().take(4) {
            let column = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .hexpand(true)
                .build();
            let picture = gtk::Picture::builder()
                .content_fit(gtk::ContentFit::Contain)
                .vexpand(true)
                .build();
            picture.set_filename(Some(&path));
            column.append(&picture);
            column.append(
                &gtk::Label::builder()
                    .label(
                        path.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    )
                    .css_classes(["dim-label", "compare-name"])
                    .ellipsize(gtk::pango::EllipsizeMode::Middle)
                    .build(),
            );
            self.compare.append(&column);
        }
        self.stack.set_visible_child_name("compare");
        self.title.set_subtitle("Vergleich");
    }
}

fn build(app: &adw::Application) -> Rc<Viewer> {
    // --- Single picture -------------------------------------------------------------------
    let picture = gtk::Picture::builder().hexpand(true).vexpand(true).build();
    let crop = edit::Crop::new();
    let overlay = gtk::Overlay::builder().child(&picture).build();
    overlay.add_overlay(crop.widget());
    let scroller = gtk::ScrolledWindow::builder()
        .child(&overlay)
        .css_classes(["image-view"])
        .build();

    // --- Gallery and compare ------------------------------------------------------------------
    let gallery = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::Multiple)
        .activate_on_single_click(false)
        .homogeneous(true)
        .max_children_per_line(10)
        .column_spacing(10)
        .row_spacing(10)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .valign(gtk::Align::Start)
        .build();
    let compare = gtk::Box::builder()
        .spacing(12)
        .homogeneous(true)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    let empty_open = gtk::Button::builder()
        .label("Bild öffnen …")
        .css_classes(["pill", "suggested-action"])
        .halign(gtk::Align::Center)
        .build();
    let empty = adw::StatusPage::builder()
        .icon_name("image-x-generic-symbolic")
        .title("Bilder")
        .description("Ein Bild oder einen Ordner hierher ziehen oder öffnen.")
        .child(&empty_open)
        .build();

    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .build();
    stack.add_named(&empty, Some("empty"));
    stack.add_named(&scroller, Some("view"));
    stack.add_named(
        &gtk::ScrolledWindow::builder().child(&gallery).build(),
        Some("gallery"),
    );
    stack.add_named(&compare, Some("compare"));

    // --- Header bar ----------------------------------------------------------------------------
    let title = adw::WindowTitle::new("Bilder", "");
    let header = adw::HeaderBar::builder().title_widget(&title).build();
    let open = aco_common::icon_button("document-open-symbolic", "Öffnen (Strg + O)");
    let grid = aco_common::icon_button("view-grid-symbolic", "Galerie (G)");
    let compare_button = gtk::Button::builder()
        .label("Vergleichen")
        .sensitive(false)
        .build();
    let save = gtk::Button::builder()
        .label("Speichern")
        .css_classes(["suggested-action"])
        .visible(false)
        .build();
    let zoom_out = aco_common::icon_button("zoom-out-symbolic", "Verkleinern (−)");
    let zoom_fit = aco_common::icon_button(
        "zoom-fit-best-symbolic",
        "Einpassen (0) · Originalgröße (1)",
    );
    let zoom_in = aco_common::icon_button("zoom-in-symbolic", "Vergrößern (+)");
    let rotate = aco_common::icon_button("object-rotate-right-symbolic", "Drehen (R)");
    let crop_button = gtk::ToggleButton::builder()
        .icon_name("crop-symbolic")
        .tooltip_text("Zuschneiden (C)")
        .build();
    let menu = gio::Menu::new();
    menu.append(Some("Umbenennen …"), Some("win.rename"));
    menu.append(Some("Kopieren"), Some("win.copy"));
    menu.append(Some("Als Hintergrundbild"), Some("win.wallpaper"));
    menu.append(Some("Diashow"), Some("win.slideshow"));
    menu.append(Some("Informationen"), Some("win.info"));
    menu.append(Some("In den Papierkorb"), Some("win.trash"));
    let more = gtk::MenuButton::builder()
        .icon_name("view-more-symbolic")
        .menu_model(&menu)
        .build();
    header.pack_start(&open);
    header.pack_start(&grid);
    header.pack_start(&compare_button);
    header.pack_end(&more);
    header.pack_end(&save);
    header.pack_end(&crop_button);
    header.pack_end(&rotate);
    header.pack_end(&zoom_in);
    header.pack_end(&zoom_fit);
    header.pack_end(&zoom_out);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&aco_common::toast_overlay(&stack)));
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Bilder")
        .default_width(1100)
        .default_height(720)
        .content(&view)
        .build();

    let viewer = Rc::new(Viewer {
        window: window.clone(),
        stack,
        title,
        scroller,
        picture,
        crop,
        save: save.clone(),
        gallery: gallery.clone(),
        compare,
        files: RefCell::default(),
        index: Cell::new(0),
        pixbuf: RefCell::default(),
        zoom: Cell::new(None),
        edited: Cell::new(false),
        slideshow: RefCell::default(),
        gallery_dir: RefCell::default(),
    });

    // --- Wiring ------------------------------------------------------------------------------------
    let open_dialog = Rc::new({
        let viewer = viewer.clone();
        move || {
            let v = viewer.clone();
            aco_common::open_files(&viewer.window, "Bild öffnen", &["image/*"], move |files| {
                if let Some(path) = files.first().and_then(|f| f.path()) {
                    v.open(&path);
                }
            });
        }
    });
    for button in [&open, &empty_open] {
        let open_dialog = open_dialog.clone();
        button.connect_clicked(move |_| open_dialog());
    }
    grid.connect_clicked({
        let viewer = viewer.clone();
        move |_| {
            if viewer.stack.visible_child_name().as_deref() == Some("gallery") {
                viewer.load();
            } else {
                viewer.show_gallery();
            }
        }
    });
    gallery.connect_child_activated({
        let viewer = viewer.clone();
        move |_, child| {
            viewer.index.set(child.index() as usize);
            viewer.load();
        }
    });
    gallery.connect_selected_children_changed({
        let button = compare_button.clone();
        move |g| button.set_sensitive(g.selected_children().len() >= 2)
    });
    compare_button.connect_clicked({
        let viewer = viewer.clone();
        move |_| viewer.show_compare()
    });
    save.connect_clicked({
        let viewer = viewer.clone();
        move |_| {
            viewer.confirm_discard();
        }
    });
    zoom_out.connect_clicked({
        let viewer = viewer.clone();
        move |_| viewer.zoom_by(-1)
    });
    zoom_in.connect_clicked({
        let viewer = viewer.clone();
        move |_| viewer.zoom_by(1)
    });
    zoom_fit.connect_clicked({
        let viewer = viewer.clone();
        move |_| {
            viewer.set_zoom(if viewer.zoom.get().is_none() {
                Some(1.0)
            } else {
                None
            })
        }
    });
    rotate.connect_clicked({
        let viewer = viewer.clone();
        move |_| viewer.rotate(true)
    });
    crop_button.connect_toggled({
        let viewer = viewer.clone();
        move |b| {
            if b.is_active() {
                viewer.set_zoom(None);
            }
            viewer.crop.set_active(b.is_active());
        }
    });
    viewer.crop.connect_apply({
        let (viewer, crop_button) = (Rc::downgrade(&viewer), crop_button.clone());
        move || {
            if let Some(v) = viewer.upgrade() {
                v.apply_crop();
                crop_button.set_active(false);
            }
        }
    });

    // Ctrl + wheel zooms.
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    scroll.connect_scroll({
        let viewer = viewer.clone();
        move |controller, _, dy| {
            if controller
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK)
            {
                viewer.zoom_by(if dy < 0.0 { 1 } else { -1 });
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    viewer.scroller.add_controller(scroll);

    // Drop files or folders onto the window.
    let drop = gtk::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
    drop.connect_drop({
        let viewer = viewer.clone();
        move |_, value, _, _| {
            if let Some(path) = value.get::<gio::File>().ok().and_then(|f| f.path()) {
                viewer.open(&path);
                return true;
            }
            false
        }
    });
    window.add_controller(drop);

    // Actions with shortcuts.
    let v = viewer.clone();
    let act = |name: &str, accels: &[&str], f: Box<dyn Fn()>| {
        aco_common::action(app, &window, name, accels, f)
    };
    act(
        "open",
        &["<Primary>o"],
        Box::new({
            let o = open_dialog.clone();
            move || o()
        }),
    );
    act(
        "next",
        &["Right", "Page_Down"],
        Box::new({
            let v = v.clone();
            move || v.step(1)
        }),
    );
    act(
        "previous",
        &["Left", "Page_Up"],
        Box::new({
            let v = v.clone();
            move || v.step(-1)
        }),
    );
    act(
        "zoom-in",
        &["plus", "KP_Add", "<Primary>plus"],
        Box::new({
            let v = v.clone();
            move || v.zoom_by(1)
        }),
    );
    act(
        "zoom-out",
        &["minus", "KP_Subtract", "<Primary>minus"],
        Box::new({
            let v = v.clone();
            move || v.zoom_by(-1)
        }),
    );
    act(
        "zoom-fit",
        &["0"],
        Box::new({
            let v = v.clone();
            move || v.set_zoom(None)
        }),
    );
    act(
        "zoom-original",
        &["1"],
        Box::new({
            let v = v.clone();
            move || v.set_zoom(Some(1.0))
        }),
    );
    act(
        "rotate-right",
        &["r"],
        Box::new({
            let v = v.clone();
            move || v.rotate(true)
        }),
    );
    act(
        "rotate-left",
        &["<Shift>r"],
        Box::new({
            let v = v.clone();
            move || v.rotate(false)
        }),
    );
    act(
        "crop",
        &["c"],
        Box::new({
            let b = crop_button.clone();
            move || b.set_active(!b.is_active())
        }),
    );
    act(
        "save",
        &["<Primary>s"],
        Box::new({
            let v = v.clone();
            move || {
                v.confirm_discard();
            }
        }),
    );
    act(
        "rename",
        &["F2"],
        Box::new({
            let v = v.clone();
            move || v.rename()
        }),
    );
    act(
        "trash",
        &["Delete"],
        Box::new({
            let v = v.clone();
            move || v.trash()
        }),
    );
    act(
        "info",
        &["<Primary>i"],
        Box::new({
            let v = v.clone();
            move || v.info()
        }),
    );
    act(
        "gallery",
        &["g"],
        Box::new({
            let g = grid.clone();
            move || g.emit_clicked()
        }),
    );
    act(
        "slideshow",
        &["F5"],
        Box::new({
            let v = v.clone();
            move || v.toggle_slideshow()
        }),
    );
    act(
        "fullscreen",
        &["f", "F11"],
        Box::new({
            let w = window.clone();
            move || w.set_fullscreened(!w.is_fullscreen())
        }),
    );
    act(
        "copy",
        &["<Primary>c"],
        Box::new({
            let v = v.clone();
            move || {
                if let (Some(p), Some(display)) =
                    (v.pixbuf.borrow().clone(), gdk::Display::default())
                {
                    display
                        .clipboard()
                        .set_texture(&gdk::Texture::for_pixbuf(&p));
                    aco_common::toast(&v.stack, "In die Zwischenablage kopiert");
                }
            }
        }),
    );
    act(
        "wallpaper",
        &[],
        Box::new({
            let v = v.clone();
            move || {
                if let Some(path) = v.current() {
                    let script = glib::user_config_dir().join("wallpaper/wallpaper.sh");
                    let ok = std::process::Command::new(script)
                        .arg("add")
                        .arg(&path)
                        .arg("--set")
                        .status()
                        .is_ok_and(|s| s.success());
                    aco_common::toast(
                        &v.stack,
                        if ok {
                            "Als Hintergrundbild gesetzt"
                        } else {
                            "Hintergrundbild nicht gesetzt"
                        },
                    );
                }
            }
        }),
    );
    act(
        "escape",
        &["Escape"],
        Box::new({
            let v = v.clone();
            let b = crop_button.clone();
            move || {
                if v.slideshow.borrow().is_some() {
                    v.toggle_slideshow();
                } else if b.is_active() {
                    b.set_active(false);
                } else if v.window.is_fullscreen() {
                    v.window.set_fullscreened(false);
                } else if v.stack.visible_child_name().as_deref() == Some("compare") {
                    v.show_gallery();
                }
            }
        }),
    );
    viewer
}

fn main() -> glib::ExitCode {
    aco_common::run("org.aco.Images", false, |app, files| {
        aco_common::style(CSS);
        let viewer = build(app);
        if let Some(path) = files.first().and_then(|f| f.path()) {
            viewer.open(&path);
        }
        viewer.window.present();
    })
}
