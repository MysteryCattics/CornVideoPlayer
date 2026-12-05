use super::library::{label, Playable, PlaybackSettings, Track};
use gtk4::{self as gtk, gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub fn button(text: &str, class: &str) -> gtk::Button {
    let button = gtk::Button::with_label(text);
    if !class.is_empty() {
        button.add_css_class(class);
    }
    button
}

pub fn margins(widget: &impl IsA<gtk::Widget>, size: i32) {
    widget.set_margin_top(size);
    widget.set_margin_bottom(size);
    widget.set_margin_start(size);
    widget.set_margin_end(size);
}

pub fn row_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label
}

fn clock(micros: i64) -> String {
    let seconds = micros.max(0) / 1_000_000;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

struct Timeline {
    position: gtk::Scale,
    elapsed: gtk::Label,
    duration: gtk::Label,
}

impl Timeline {
    fn reset(&self) {
        self.position.set_sensitive(false);
        self.position.set_range(0.0, 1.0);
        self.position.set_value(0.0);
        self.elapsed.set_text("00:00");
        self.duration.set_text("00:00");
    }

    fn update(&self, stream: &gtk::MediaFile) {
        let duration = stream.duration().max(0);
        let upper = (duration as f64 / 1_000_000.0).max(0.001);
        if self.position.adjustment().upper() != upper {
            self.position.set_range(0.0, upper);
        }
        self.position
            .set_sensitive(duration > 0 && stream.is_seekable());
        self.duration.set_text(&clock(duration));
        if !stream.is_seeking() {
            let timestamp = stream.timestamp().max(0);
            self.position.set_value(timestamp as f64 / 1_000_000.0);
            self.elapsed.set_text(&clock(timestamp));
        }
    }
}

struct Player {
    parent: glib::WeakRef<gtk::ApplicationWindow>,
    tracks: Vec<Track>,
    settings: PlaybackSettings,
    index: Cell<usize>,
    request: Cell<u64>,
    active: Cell<bool>,
    volume: Cell<f64>,
    files: gtk::ListBox,
    screen: gtk::Stack,
    picture: gtk::Picture,
    stream: RefCell<Option<gtk::MediaFile>>,
    timeline: Timeline,
    play_button: gtk::Button,
    prepared: RefCell<Option<(usize, Playable)>>,
    passwords: RefCell<Vec<Option<String>>>,
    status: gtk::Label,
}

impl Player {
    fn load(self: &Rc<Self>, index: usize) {
        self.index.set(index);
        if let Some(row) = self.files.row_at_index(index as i32) {
            self.files.select_row(Some(&row));
            let _ = row.grab_focus();
        }
        let request = self.request.get() + 1;
        self.request.set(request);
        self.clear_stream();
        self.status.set_text("");
        if self.is_prepared(index) {
            self.start();
            return;
        }
        self.prepared.borrow_mut().take();
        let track = &self.tracks[index];
        let (path, saved_password) = track.file.fields();
        let password = self.passwords.borrow()[index]
            .as_deref()
            .unwrap_or(saved_password)
            .to_owned();
        if track.encrypted() && password.is_empty() && self.passwords.borrow()[index].is_none() {
            let Some(parent) = self.parent.upgrade() else {
                return;
            };
            let dialog = gtk::Dialog::builder()
                .transient_for(&parent)
                .modal(true)
                .title("Пароль")
                .build();
            let caption = gtk::Label::new(Some(&format!("Введите пароль для {}:", label(path))));
            let input = gtk::PasswordEntry::new();
            input.set_show_peek_icon(true);
            dialog.content_area().append(&caption);
            dialog.content_area().append(&input);
            margins(&dialog.content_area(), 12);
            dialog.add_button("Отмена", gtk::ResponseType::Cancel);
            dialog.add_button("OK", gtk::ResponseType::Accept);
            dialog.set_default_response(gtk::ResponseType::Accept);
            input.connect_activate({
                let dialog = dialog.downgrade();
                move |_| {
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.response(gtk::ResponseType::Accept);
                    }
                }
            });
            dialog.connect_response({
                let player = Rc::downgrade(self);
                move |dialog, response| {
                    if response == gtk::ResponseType::Accept {
                        if let Some(player) = player.upgrade() {
                            player.prepare(index, request, input.text().to_string());
                        }
                    }
                    dialog.close();
                }
            });
            dialog.present();
        } else {
            self.prepare(index, request, password);
        }
    }

    fn prepare(self: &Rc<Self>, index: usize, request: u64, password: String) {
        let track = self.tracks[index].clone();
        let remember_password = track.encrypted() && track.file.fields().1.is_empty();
        let player = Rc::downgrade(self);
        self.status.set_text("Открываю видео…");
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || {
                let media = track.prepare(&password)?;
                Ok::<_, anyhow::Error>((media, remember_password.then_some(password)))
            })
            .await;
            let Some(player) = player.upgrade() else {
                return;
            };
            if !player.active.get() || request != player.request.get() {
                return;
            }
            match result {
                Ok(Ok((media, password))) => {
                    player.passwords.borrow_mut()[index] = password;
                    player.prepared.replace(Some((index, media)));
                    player.start();
                }
                Ok(Err(error)) => player.status.set_text(&format!("{error:#}")),
                Err(_) => player.status.set_text("Ошибка при открытии видео"),
            }
        });
    }

    fn is_prepared(&self, index: usize) -> bool {
        self.prepared
            .borrow()
            .as_ref()
            .is_some_and(|(current, _)| *current == index)
    }

    fn stream(&self) -> Option<gtk::MediaFile> {
        self.stream.borrow().clone()
    }

    fn clear_stream(&self) {
        if let Some(stream) = self.stream.take() {
            stream.pause();
            stream.clear();
        }
        self.picture.set_paintable(None::<&gtk::gdk::Paintable>);
        self.timeline.reset();
        self.play_button.set_label("▶");
        if self.screen.child_by_name("logo").is_some() {
            self.screen.set_visible_child_name("logo");
        }
    }

    fn start(self: &Rc<Self>) {
        let prepared = self.prepared.borrow();
        let Some((_, media)) = prepared.as_ref() else {
            return;
        };
        // Some backends keep the old duration when a MediaFile is reused.
        let stream = gtk::MediaFile::new();
        self.stream.replace(Some(stream.clone()));

        let timeline = {
            let player = Rc::downgrade(self);
            move |stream: &gtk::MediaFile| {
                if let Some(player) = player.upgrade() {
                    if player.stream().as_ref() == Some(stream) {
                        player.timeline.update(stream);
                    }
                }
            }
        };
        stream.connect_prepared_notify(timeline.clone());
        stream.connect_duration_notify(timeline.clone());
        stream.connect_seekable_notify(timeline.clone());
        stream.connect_seeking_notify(timeline.clone());
        stream.connect_timestamp_notify(timeline);
        stream.connect_playing_notify({
            let player = Rc::downgrade(self);
            move |stream| {
                if let Some(player) = player.upgrade() {
                    if player.stream().as_ref() != Some(stream) {
                        return;
                    }
                    player
                        .play_button
                        .set_label(if stream.is_playing() { "⏸" } else { "▶" });
                    let child = if stream.is_playing() || !player.settings.hide_on_pause {
                        "video"
                    } else {
                        "logo"
                    };
                    if player.screen.child_by_name(child).is_some() {
                        player.screen.set_visible_child_name(child);
                    }
                }
            }
        });
        stream.connect_error_notify({
            let player = Rc::downgrade(self);
            move |stream| {
                if let (Some(player), Some(error)) = (player.upgrade(), stream.error()) {
                    if player.stream().as_ref() == Some(stream) {
                        player.status.set_text(&error.to_string());
                    }
                }
            }
        });

        media.set_source(&stream);
        stream.set_volume(self.volume.get());
        self.picture.set_paintable(Some(&stream));
        self.status.set_text("");
        stream.play();
    }

    fn stop(&self) {
        self.active.set(false);
        self.clear_stream();
        self.prepared.borrow_mut().take();
        self.passwords.borrow_mut().clear();
    }
}

pub fn show(
    window: &gtk::ApplicationWindow,
    title: &str,
    tracks: Vec<Track>,
    settings: PlaybackSettings,
    back: impl Fn() + 'static,
) {
    let splitter = gtk::Paned::new(gtk::Orientation::Horizontal);
    splitter.set_position(630);
    splitter.set_resize_start_child(true);
    splitter.set_resize_end_child(false);
    splitter.set_shrink_end_child(false);

    let left = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    margins(&top, 5);
    let home = button("🏠", "filled");
    home.set_tooltip_text(Some("Вернуться на главную"));
    top.append(&home);
    let caption = gtk::Label::new(Some(&format!("🎬 {title}")));
    caption.add_css_class("player-title");
    caption.set_hexpand(true);
    top.append(&caption);
    left.append(&top);

    let screen = gtk::Stack::new();
    screen.set_vexpand(true);
    screen.add_css_class("screen");
    let picture = gtk::Picture::new();
    screen.add_named(&picture, Some("video"));
    let logo_bytes = glib::Bytes::from_static(include_bytes!("Logo.png"));
    if let Ok(texture) = gtk::gdk::Texture::from_bytes(&logo_bytes) {
        let logo = gtk::Image::from_paintable(Some(&texture));
        logo.set_pixel_size(200);
        logo.set_halign(gtk::Align::Center);
        logo.set_valign(gtk::Align::Center);
        screen.add_named(&logo, Some("logo"));
        screen.set_visible_child_name("logo");
    }
    left.append(&screen);

    let controls = gtk::Box::new(gtk::Orientation::Vertical, 5);
    margins(&controls, 10);
    let timeline = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    let elapsed = gtk::Label::new(Some("00:00"));
    elapsed.set_width_chars(6);
    timeline.append(&elapsed);
    let position = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
    position.set_draw_value(false);
    position.set_round_digits(-1);
    position.set_increments(1.0, 10.0);
    position.set_sensitive(false);
    position.set_hexpand(true);
    timeline.append(&position);
    let duration = gtk::Label::new(Some("00:00"));
    duration.set_width_chars(6);
    timeline.append(&duration);
    controls.append(&timeline);
    let bottom = gtk::CenterBox::new();
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let prev = button("⏮", "");
    let rewind = button("⏪", "");
    let play = button("▶", "filled");
    let forward = button("⏩", "");
    let next = button("⏭", "");
    for control in [&prev, &rewind, &play, &forward, &next] {
        control.set_size_request(45, 35);
        buttons.append(control);
    }
    bottom.set_center_widget(Some(&buttons));
    let volume_box = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    volume_box.append(&gtk::Label::new(Some("🔊")));
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    volume.set_draw_value(false);
    volume.set_size_request(100, -1);
    volume.set_value(50.0);
    volume_box.append(&volume);
    let percent = gtk::Label::new(Some("50%"));
    percent.set_width_chars(4);
    volume_box.append(&percent);
    bottom.set_end_widget(Some(&volume_box));
    controls.append(&bottom);
    let status = gtk::Label::new(None);
    status.set_wrap(true);
    status.add_css_class("status");
    status.set_visible(false);
    status.connect_label_notify(|status| status.set_visible(!status.text().is_empty()));
    controls.append(&status);
    left.append(&controls);
    splitter.set_start_child(Some(&left));

    let side = gtk::Box::new(gtk::Orientation::Vertical, 5);
    side.set_width_request(200);
    margins(&side, 5);
    let header = row_label("📁 Список файлов");
    header.add_css_class("list-title");
    header.add_css_class("queue-title");
    side.append(&header);
    let files = gtk::ListBox::new();
    for (index, track) in tracks.iter().enumerate() {
        let icon = if track.encrypted() { "🔒" } else { "🎬" };
        let row = row_label(&format!(
            "{}. {} {}",
            index + 1,
            icon,
            label(track.file.fields().0)
        ));
        files.append(&row);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&files)
        .build();
    side.append(&scroll);
    side.append(&row_label(&format!("Всего файлов: {}", tracks.len())));
    splitter.set_end_child(Some(&side));

    let passwords = vec![None; tracks.len()];
    let player = Rc::new(Player {
        parent: window.downgrade(),
        tracks,
        settings,
        index: Cell::new(0),
        request: Cell::new(0),
        active: Cell::new(true),
        volume: Cell::new(0.5),
        files,
        screen,
        picture,
        stream: RefCell::new(None),
        timeline: Timeline {
            position: position.clone(),
            elapsed,
            duration,
        },
        play_button: play.clone(),
        prepared: RefCell::new(None),
        passwords: RefCell::new(passwords),
        status,
    });
    player.files.connect_row_activated({
        let player = Rc::downgrade(&player);
        move |_, row| {
            if let Some(player) = player.upgrade() {
                player.load(row.index() as usize);
            }
        }
    });
    for (button, offset) in [(prev, -1), (next, 1)] {
        let player = Rc::downgrade(&player);
        button.connect_clicked(move |_| {
            if let Some(player) = player.upgrade() {
                player.load(
                    (player.index.get() as isize + offset).rem_euclid(player.tracks.len() as isize)
                        as usize,
                );
            }
        });
    }
    for (button, offset) in [(rewind, -10_000_000), (forward, 10_000_000)] {
        let player = Rc::downgrade(&player);
        button.connect_clicked(move |_| {
            if let Some(stream) = player.upgrade().and_then(|player| player.stream()) {
                if stream.is_seekable() {
                    stream.seek((stream.timestamp() + offset).clamp(0, stream.duration().max(0)));
                }
            }
        });
    }
    play.connect_clicked({
        let player = Rc::downgrade(&player);
        move |_| {
            if let Some(player) = player.upgrade() {
                match player.stream() {
                    Some(stream) if stream.is_playing() => stream.pause(),
                    Some(stream) => stream.play(),
                    None => player.load(player.index.get()),
                }
            }
        }
    });
    volume.connect_value_changed({
        let player = Rc::downgrade(&player);
        move |scale| {
            if let Some(player) = player.upgrade() {
                let volume = scale.value() / 100.0;
                player.volume.set(volume);
                if let Some(stream) = player.stream() {
                    stream.set_volume(volume);
                }
            }
            percent.set_text(&format!("{}%", scale.value().round() as u32));
        }
    });
    position.connect_change_value({
        let player = Rc::downgrade(&player);
        move |_, _, value| {
            if let Some(player) = player.upgrade() {
                if let Some(stream) = player.stream() {
                    if stream.is_seekable() {
                        let target =
                            ((value * 1_000_000.0) as i64).clamp(0, stream.duration().max(0));
                        stream.seek(target);
                        player.timeline.elapsed.set_text(&clock(target));
                    }
                }
            }
            glib::Propagation::Proceed
        }
    });
    home.connect_clicked({
        let player = player.clone();
        move |_| {
            player.stop();
            back();
        }
    });
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let home = home.downgrade();
        move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                if let Some(home) = home.upgrade() {
                    home.emit_clicked();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    splitter.add_controller(keys);
    window.set_child(Some(&splitter));
    player.load(0);
}
