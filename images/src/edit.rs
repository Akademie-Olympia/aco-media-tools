//! Cropping and saving.
//!
//! The crop frame lies over the picture while it is fitted to the window: drag
//! to draw it, Enter or the button applies it. Saving keeps the file's format
//! (JPEG with quality 92, PNG, TIFF, BMP, WebP when the WebP loader is there).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;

#[derive(Default)]
struct Inner {
    image: Cell<(i32, i32)>,
    /// Selection in widget coordinates: start and end corner.
    from: Cell<Option<(f64, f64)>>,
    to: Cell<Option<(f64, f64)>>,
    apply: RefCell<Option<Box<dyn Fn()>>>,
}

pub struct Crop {
    root: gtk::Overlay,
    area: gtk::DrawingArea,
    button: gtk::Button,
    inner: Rc<Inner>,
}

impl Crop {
    pub fn new() -> Self {
        let inner = Rc::new(Inner::default());
        let area = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .focusable(true)
            .build();
        let button = gtk::Button::builder()
            .label("Zuschneiden")
            .css_classes(["pill", "suggested-action"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .margin_bottom(24)
            .visible(false)
            .build();
        let root = gtk::Overlay::builder().child(&area).visible(false).build();
        root.add_overlay(&button);

        area.set_draw_func({
            let inner = inner.clone();
            move |_, cr, w, h| {
                let (Some(a), Some(b)) = (inner.from.get(), inner.to.get()) else {
                    cr.set_source_rgba(0.0, 0.0, 0.0, 0.25);
                    let _ = cr.paint();
                    return;
                };
                let (x, y, sw, sh) = (
                    a.0.min(b.0),
                    a.1.min(b.1),
                    (a.0 - b.0).abs(),
                    (a.1 - b.1).abs(),
                );
                // Dim everything outside the frame.
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.5);
                cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
                cr.rectangle(x, y, sw, sh);
                cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
                let _ = cr.fill();
                // Frame and rule-of-thirds lines.
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
                cr.set_line_width(2.0);
                cr.rectangle(x, y, sw, sh);
                let _ = cr.stroke();
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.4);
                cr.set_line_width(1.0);
                for i in 1..3 {
                    let f = f64::from(i) / 3.0;
                    cr.move_to(x + sw * f, y);
                    cr.line_to(x + sw * f, y + sh);
                    cr.move_to(x, y + sh * f);
                    cr.line_to(x + sw, y + sh * f);
                }
                let _ = cr.stroke();
            }
        });

        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin({
            let (inner, area, button) = (inner.clone(), area.clone(), button.clone());
            move |_, x, y| {
                inner.from.set(Some((x, y)));
                inner.to.set(Some((x, y)));
                button.set_visible(false);
                area.grab_focus();
                area.queue_draw();
            }
        });
        drag.connect_drag_update({
            let (inner, area) = (inner.clone(), area.clone());
            move |_, dx, dy| {
                if let Some((x, y)) = inner.from.get() {
                    inner.to.set(Some((x + dx, y + dy)));
                    area.queue_draw();
                }
            }
        });
        drag.connect_drag_end({
            let button = button.clone();
            move |_, dx, dy| button.set_visible(dx.abs() > 8.0 && dy.abs() > 8.0)
        });
        area.add_controller(drag);

        let run_apply = {
            let inner = inner.clone();
            move || {
                if let Some(f) = inner.apply.borrow().as_ref() {
                    f();
                }
            }
        };
        let run_apply = Rc::new(run_apply);
        button.connect_clicked({
            let run_apply = run_apply.clone();
            move |_| run_apply()
        });
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Return || key == gtk::gdk::Key::KP_Enter {
                run_apply();
                return gtk::glib::Propagation::Stop;
            }
            gtk::glib::Propagation::Proceed
        });
        area.add_controller(keys);
        Self {
            root,
            area,
            button,
            inner,
        }
    }

    pub fn widget(&self) -> &gtk::Overlay {
        &self.root
    }

    pub fn set_active(&self, on: bool) {
        self.inner.from.set(None);
        self.inner.to.set(None);
        self.button.set_visible(false);
        self.root.set_visible(on);
        if on {
            self.area.grab_focus();
        }
        self.area.queue_draw();
    }

    pub fn set_image_size(&self, width: i32, height: i32) {
        self.inner.image.set((width, height));
    }

    pub fn connect_apply(&self, f: impl Fn() + 'static) {
        *self.inner.apply.borrow_mut() = Some(Box::new(f));
    }

    /// The selection in image pixels, clamped to the picture.
    pub fn selection(&self) -> Option<(i32, i32, i32, i32)> {
        let (a, b) = (self.inner.from.get()?, self.inner.to.get()?);
        let (iw, ih) = self.inner.image.get();
        let (w, h) = (f64::from(self.area.width()), f64::from(self.area.height()));
        // The picture is fitted ("contain") and centred in the area.
        let scale = (w / f64::from(iw)).min(h / f64::from(ih));
        let (ox, oy) = (
            (w - f64::from(iw) * scale) / 2.0,
            (h - f64::from(ih) * scale) / 2.0,
        );
        let to_image = |(x, y): (f64, f64)| {
            (
                ((x - ox) / scale).clamp(0.0, f64::from(iw)),
                ((y - oy) / scale).clamp(0.0, f64::from(ih)),
            )
        };
        let (p, q) = (to_image(a), to_image(b));
        let (x, y) = (p.0.min(q.0) as i32, p.1.min(q.1) as i32);
        let (sw, sh) = ((p.0 - q.0).abs() as i32, (p.1 - q.1).abs() as i32);
        (sw >= 2 && sh >= 2).then_some((x, y, sw.min(iw - x), sh.min(ih - y)))
    }
}

/// "Urlaub.jpg" -> "Urlaub (bearbeitet).jpg", numbered if that exists.
pub fn copy_name(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut n = 1;
    loop {
        let name = if n == 1 {
            format!("{stem} (bearbeitet){ext}")
        } else {
            format!("{stem} (bearbeitet {n}){ext}")
        };
        let candidate = path.with_file_name(name);
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

pub fn save(pixbuf: &Pixbuf, path: &Path) -> Result<(), String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let (format, options): (&str, &[(&str, &str)]) = match ext.as_str() {
        "jpg" | "jpeg" => ("jpeg", &[("quality", "92")]),
        "png" => ("png", &[]),
        "tif" | "tiff" => ("tiff", &[]),
        "bmp" => ("bmp", &[]),
        "webp" => ("webp", &[("quality", "92")]),
        other => return Err(format!("Format „{other}“ kann nicht gespeichert werden")),
    };
    // Write next to the target first, so a failed save never damages the original.
    let tmp = path.with_extension(format!("{ext}.part"));
    pixbuf
        .savev(&tmp, format, options)
        .map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}
