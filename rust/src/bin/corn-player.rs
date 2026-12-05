#[path = "../player/library.rs"]
mod library;
#[path = "../player/playback.rs"]
mod playback;

use anyhow::{ensure, Context, Result};
use corn_video::{
    extension,
    processor::{
        locale::Language,
        video::{encrypt_with_progress, EncryptionEvent},
    },
    write_output, VIDEO_SUFFIXES,
};
use gtk4::{self as gtk, gdk, gio, glib, prelude::*};
use library::{
    archive_tracks, data_dir, export_zip, import_archive, label, media, read_library,
    update_library, PlaybackSettings, SavedFile, Track,
};
use playback::{button, margins, row_label};
use serde_json::json;
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    time::Duration,
};

const APP_ID: &str = "io.github.MysteryCattics.CornVideoPlayer";

const THEMES: [(&str, &str, &str); 8] = [
    ("orange", "🌕 Оранжевая", "#ff9800"),
    ("red", "🔴 Красная", "#f44336"),
    ("green", "🟢 Зелёная", "#4caf50"),
    ("blue", "🔵 Синяя", "#2196f3"),
    ("purple", "🟣 Фиолетовая", "#9c27b0"),
    ("teal", "💎 Бирюзовая", "#009688"),
    ("pink", "🌸 Розовая", "#e91e63"),
    ("amber", "⭐ Янтарная", "#ffc107"),
];

fn theme_path() -> PathBuf {
    data_dir().join("settings/theme.json")
}

fn theme() -> usize {
    fs::read(theme_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| {
            THEMES
                .iter()
                .position(|entry| value["theme"].as_str() == Some(entry.0))
        })
        .unwrap_or(0)
}

fn apply_theme(provider: &gtk::CssProvider, index: usize) {
    let accent = THEMES[index].2;
    provider.load_from_data(&format!(r#"
        window, dialog {{ background: #121212; color: #f0f0f0; font-size: 13px; }}
        button {{ background: #2a2a2a; color: #f0f0f0; border: 1px solid #444;
            border-radius: 6px; font-weight: bold; padding: 4px 10px; }}
        button:hover {{ background: #353535; border-color: #555; }}
        button:active {{ background: #1e1e1e; }}
        button.accent {{ color: {accent}; }}
        button.filled, row:selected, scale highlight {{ background: {accent}; color: #000; }}
        list, entry {{ background: #1e1e1e; color: #f0f0f0; }}
        list {{ border: 1px solid #333; border-radius: 5px; }}
        row {{ padding: 8px; border-bottom: 1px solid #2a2a2a; border-radius: 4px; margin: 1px; }}
        row:selected {{ font-weight: bold; border-radius: 6px; }}
        row:hover:not(:selected) {{ background: #2a2a2a; }}
        scale trough {{ background: #444; min-height: 6px; border-radius: 3px; }}
        scale slider {{ background: white; min-width: 16px; min-height: 16px; border-radius: 9px; }}
        .home-progress trough {{ background: #333; border: 0; border-radius: 3px; min-height: 5px; }}
        .home-progress progress {{ background: {accent}; border: 0; border-radius: 3px; min-height: 5px; min-width: 4px; }}
        .main-title {{ font-size: 24px; font-weight: bold; color: {accent};
            padding: 10px; background: #1e1e1e; border-radius: 8px; border: 1px solid #333; }}
        .subtitle {{ color: #bbb; font-size: 14px; }}
        .status {{ color: #888; font-size: 11px; }}
        .home-status {{ background: #1e1e1e; border: 1px solid #333; border-radius: 4px; padding: 4px; }}
        .list-title, .player-title {{ color: {accent}; font-weight: bold; font-size: 14px; padding: 5px; }}
        .playlist-title {{ font-size: 16px; padding: 8px; background: #1e1e1e; border: 1px solid #333; border-radius: 6px; }}
        .queue-title {{ border-bottom: 1px solid #444; }}
        .screen {{ background: #000; }}
    "#));
}

fn chooser(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    action: gtk::FileChooserAction,
    suffixes: &[&str],
    suggested_name: Option<&str>,
    selected: impl Fn(PathBuf) + 'static,
) {
    let dialog =
        gtk::FileChooserNative::new(Some(title), Some(parent), action, None, Some("Отмена"));
    if !suffixes.is_empty() {
        let filter = gtk::FileFilter::new();
        let filter_name = if suffixes.len() > 1 {
            "Все видеофайлы"
        } else {
            title
        };
        filter.set_name(Some(filter_name));
        for suffix in suffixes {
            filter.add_suffix(suffix);
        }
        dialog.add_filter(&filter);
        if suffixes.len() > 1 {
            for suffix in suffixes.iter().copied() {
                let format_filter = gtk::FileFilter::new();
                format_filter.set_name(Some(&format!(
                    "{} (*.{suffix})",
                    suffix.to_ascii_uppercase()
                )));
                format_filter.add_suffix(suffix);
                dialog.add_filter(&format_filter);
            }
        }
        dialog.set_filter(&filter);
    }
    if let Some(name) = suggested_name {
        let path = Path::new(name);
        if let Some(folder) = path.parent().filter(|folder| folder.is_absolute()) {
            let _ = dialog.set_current_folder(Some(&gio::File::for_path(folder)));
        }
        dialog.set_current_name(&label(path));
    }
    let keep = Rc::new(RefCell::new(Some(dialog.clone())));
    dialog.connect_response(move |dialog, response| {
        if response == gtk::ResponseType::Accept {
            if let Some(path) = dialog.file().and_then(|file| file.path()) {
                selected(path);
            }
        }
        dialog.destroy();
        keep.borrow_mut().take();
    });
    dialog.show();
}

fn message(parent: &impl IsA<gtk::Window>, title: &str, text: &str) {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .modal(true)
        .text(title)
        .secondary_text(text)
        .buttons(gtk::ButtonsType::Ok)
        .build();
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}

fn confirm(parent: &impl IsA<gtk::Window>, text: &str, action: impl Fn() + 'static) {
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .modal(true)
        .text("Подтверждение")
        .secondary_text(text)
        .buttons(gtk::ButtonsType::YesNo)
        .build();
    dialog.set_default_response(gtk::ResponseType::No);
    dialog.connect_response(move |dialog, response| {
        if response == gtk::ResponseType::Yes {
            action();
        }
        dialog.close();
    });
    dialog.present();
}

fn local_tracks(paths: impl IntoIterator<Item = PathBuf>) -> Vec<Track> {
    paths
        .into_iter()
        .filter(|path| path.is_file() && media(path))
        .map(|path| SavedFile::Path(path).into())
        .collect()
}

fn open_path(path: &Path) -> Result<(String, Vec<Track>)> {
    if path.is_dir() {
        let mut paths = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.sort();
        let files = local_tracks(paths);
        return Ok((format!("{} файлов", files.len()), files));
    }
    if extension(path) == "zip" {
        let (title, tracks) = archive_tracks(path)?;
        return Ok((format!("Плейлист: {title}"), tracks));
    }
    Ok((label(path), local_tracks([path.to_owned()])))
}

#[derive(Default, Clone)]
struct Progress(Arc<AtomicU8>);

impl Progress {
    fn update(&self, copied: u64, total: u64) {
        if total > 0 {
            // Reserve 100% for a successful finish, including writing the ZIP directory.
            let percent = ((u128::from(copied) * 100 / u128::from(total)).min(99)) as u8;
            self.0.fetch_max(percent, Ordering::Relaxed);
        }
    }

    fn show(&self, bar: &gtk::ProgressBar) {
        bar.set_fraction(f64::from(self.0.load(Ordering::Relaxed)) / 100.0);
    }
}

#[derive(Clone)]
struct Home {
    parent: glib::WeakRef<gtk::ApplicationWindow>,
    css: gtk::CssProvider,
    list: glib::WeakRef<gtk::ListBox>,
    status: glib::WeakRef<gtk::Label>,
    progress: glib::WeakRef<gtk::ProgressBar>,
}

impl Home {
    fn report(&self, text: &str) {
        if let Some(status) = self.status.upgrade() {
            status.set_text(text);
        }
    }

    fn busy(&self) -> bool {
        self.progress.upgrade().is_some_and(|bar| bar.is_visible())
    }

    fn task<T: Send + 'static>(
        &self,
        message: &str,
        work: impl FnOnce(Progress) -> Result<T> + Send + 'static,
        finish: impl FnOnce(Home, Result<T>) + 'static,
    ) {
        let Some(bar) = self.progress.upgrade() else {
            return;
        };
        if bar.is_visible() {
            return;
        }
        self.report(message);
        bar.set_fraction(0.0);
        bar.set_visible(true);
        let progress = Progress::default();
        let timer = glib::timeout_add_local(Duration::from_millis(40), {
            let bar = bar.downgrade();
            let progress = progress.clone();
            move || {
                if let Some(bar) = bar.upgrade() {
                    progress.show(&bar);
                }
                glib::ControlFlow::Continue
            }
        });

        let home = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || work(progress))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Не удалось завершить операцию")));
            timer.remove();
            if result.is_ok() {
                let was_visible = bar.fraction() > 0.0;
                bar.set_fraction(1.0);
                if was_visible {
                    glib::timeout_future(Duration::from_millis(120)).await;
                }
            }
            bar.set_visible(false);
            home.report("Готов к работе");
            finish(home, result);
        });
    }

    fn open(&self, path: PathBuf) {
        self.task(
            "Открываю видео…",
            move |_| open_path(&path),
            |home, result| home.play(result),
        );
    }

    fn error(&self, error: anyhow::Error) {
        if let Some(parent) = self.parent.upgrade() {
            message(&parent, "Ошибка", &format!("{error:#}"));
        }
    }

    fn refresh(&self) -> Result<()> {
        if let Some(list) = self.list.upgrade() {
            let names = read_library()?;
            while let Some(child) = list.first_child() {
                list.remove(&child);
            }
            for name in names.keys() {
                list.append(&row_label(name));
            }
        }
        Ok(())
    }

    fn selected(&self) -> Option<String> {
        let row = self.list.upgrade()?.selected_row()?;
        row.child()?
            .downcast::<gtk::Label>()
            .ok()
            .map(|label| label.text().to_string())
    }

    fn play(&self, result: Result<(String, Vec<Track>)>) {
        let Some(parent) = self.parent.upgrade() else {
            return;
        };
        match result {
            Ok((title, tracks)) if !tracks.is_empty() => {
                let parent_ref = parent.downgrade();
                let css = self.css.clone();
                playback::show(
                    &parent,
                    &title,
                    tracks,
                    PlaybackSettings::load(),
                    move || {
                        if let Some(parent) = parent_ref.upgrade() {
                            show_home(&parent, &css);
                        }
                    },
                );
            }
            Ok(_) => message(&parent, "Внимание", "Нет файлов для воспроизведения!"),
            Err(error) => self.error(error),
        }
    }
}

struct EditorRow {
    path: PathBuf,
    password: gtk::PasswordEntry,
    sort_key: glib::FilenameCollationKey,
}

fn create_playlist(parent: &gtk::ApplicationWindow, home: Home) {
    let dialog = gtk::Dialog::builder()
        .title("Создание плейлиста")
        .transient_for(parent)
        .modal(true)
        .default_width(650)
        .default_height(420)
        .build();
    let body = dialog.content_area();
    margins(&body, 12);
    body.set_spacing(8);
    let name = gtk::Entry::builder()
        .placeholder_text("Мой плейлист")
        .hexpand(true)
        .build();
    let input = gtk::Entry::builder()
        .placeholder_text("Впишите полный путь к файлу...")
        .hexpand(true)
        .build();
    let add = button("➕ Добавить путь", "accent");
    let browse = button("📁 Обзор...", "accent");
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    line.append(&input);
    line.append(&add);
    line.append(&browse);
    let name_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    name_line.append(&row_label("Название плейлиста:"));
    name_line.append(&name);
    body.append(&name_line);
    body.append(&line);
    let rows = Rc::new(RefCell::new(Vec::<EditorRow>::new()));
    let list = gtk::ListBox::new();
    let scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .child(&list)
        .build();
    let columns = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let path_column = row_label("Путь к файлу");
    path_column.set_hexpand(true);
    columns.append(&path_column);
    let password_column = row_label("Пароль (опционально)");
    password_column.set_width_request(180);
    columns.append(&password_column);
    body.append(&columns);
    body.append(&scroll);
    let remove = button("🗑 Удалить выбранный файл", "accent");
    body.append(&remove);
    let include_passwords = gtk::CheckButton::with_label("Сохранять пароли в ZIP при экспорте");
    include_passwords.set_active(true);
    let zip_options = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    include_passwords.set_hexpand(true);
    zip_options.append(&include_passwords);
    let export = button("📦 Экспортировать в ZIP", "accent");
    export.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.response(gtk::ResponseType::Apply);
            }
        }
    });
    zip_options.append(&export);
    body.append(&zip_options);
    let status = row_label("");
    body.append(&status);
    dialog.add_button("Отмена", gtk::ResponseType::Cancel);
    dialog
        .add_button("💾 Сохранить в память", gtk::ResponseType::Accept)
        .add_css_class("filled");

    let add_file = Rc::new({
        let (list, rows, status) = (list.clone(), rows.clone(), status.clone());
        move |path: PathBuf| {
            let suffix = extension(&path);
            if !path.is_file() || (suffix != "crn" && !VIDEO_SUFFIXES.contains(&suffix.as_str())) {
                status.set_text("Выберите существующий видеофайл или контейнер .crn");
                return;
            }
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let display = row_label(&path.to_string_lossy());
            display.set_hexpand(true);
            let password = gtk::PasswordEntry::builder()
                .placeholder_text("Пароль")
                .show_peek_icon(true)
                .build();
            password.set_width_request(180);
            line.append(&display);
            line.append(&password);
            let row = gtk::ListBoxRow::new();
            row.set_child(Some(&line));
            let sort_key = glib::FilenameCollationKey::from(label(&path));
            let mut rows = rows.borrow_mut();
            let index = rows.partition_point(|entry| entry.sort_key <= sort_key);
            list.insert(&row, index as i32);
            rows.insert(
                index,
                EditorRow {
                    path,
                    password,
                    sort_key,
                },
            );
            status.set_text("");
        }
    });
    let add_input = Rc::new({
        let (input, add_file) = (input.downgrade(), add_file.clone());
        move || {
            if let Some(input) = input.upgrade() {
                let text = input.text();
                if !text.trim().is_empty() {
                    add_file(PathBuf::from(text.trim()));
                    input.set_text("");
                }
            }
        }
    });
    add.connect_clicked({
        let add_input = add_input.clone();
        move |_| add_input()
    });
    input.connect_activate({
        let add_input = add_input.clone();
        move |_| add_input()
    });
    browse.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                let add_file = add_file.clone();
                chooser(
                    &dialog,
                    "Выберите видеофайл",
                    gtk::FileChooserAction::Open,
                    &[VIDEO_SUFFIXES, &["crn"]].concat(),
                    None,
                    move |path| add_file(path),
                );
            }
        }
    });
    remove.connect_clicked({
        let (list, rows) = (list.clone(), rows.clone());
        move |_| {
            if let Some(row) = list.selected_row() {
                rows.borrow_mut().remove(row.index() as usize);
                list.remove(&row);
            }
        }
    });
    dialog.connect_response(move |dialog, response| {
        if !matches!(
            response,
            gtk::ResponseType::Accept | gtk::ResponseType::Apply
        ) {
            dialog.close();
            return;
        }
        add_input();
        let name = name.text().trim().to_owned();
        let files: Vec<_> = rows
            .borrow()
            .iter()
            .map(|row| SavedFile::new(row.path.clone(), row.password.text().to_string()))
            .collect();
        if files.is_empty() || (name.is_empty() && response == gtk::ResponseType::Accept) {
            status.set_text("Укажите название и добавьте хотя бы один файл");
            return;
        }
        if response == gtk::ResponseType::Accept {
            match update_library(|db| {
                db.insert(name.clone(), files);
            })
            .and_then(|_| home.refresh())
            {
                Ok(()) => {
                    home.report(&format!("Сохранен плейлист: {name}"));
                    dialog.close();
                }
                Err(error) => status.set_text(&format!("{error:#}")),
            }
        } else {
            let name = if name.is_empty() {
                "playlist".to_owned()
            } else {
                name
            };
            let with_passwords = include_passwords.is_active();
            let status = status.clone();
            chooser(
                dialog,
                "Сохранить ZIP архив",
                gtk::FileChooserAction::Save,
                &["zip"],
                Some(&format!("{name}.zip")),
                {
                    let home = home.clone();
                    let editor = dialog.downgrade();
                    move |path| {
                        let name = name.clone();
                        let files = files.clone();
                        let result_path = path.clone();
                        let status = status.clone();
                        let editor = editor.clone();
                        status.set_text("Экспортирую ZIP-плейлист…");
                        if let Some(editor) = editor.upgrade() {
                            editor.set_sensitive(false);
                        }
                        home.task(
                            "Экспортирую ZIP-плейлист…",
                            move |progress| {
                                export_zip(&path, name, &files, with_passwords, |copied, total| {
                                    progress.update(copied, total);
                                })
                            },
                            move |home, result| {
                                if let Some(editor) = editor.upgrade() {
                                    editor.set_sensitive(true);
                                }
                                let text = match result {
                                    Ok(()) => format!(
                                        "Плейлист экспортирован в {}",
                                        result_path.display()
                                    ),
                                    Err(error) => format!("Ошибка экспорта: {error:#}"),
                                };
                                home.report(&text);
                                status.set_text(&text);
                            },
                        );
                    }
                },
            );
        }
    });
    dialog.present();
}

fn change_theme(parent: &gtk::ApplicationWindow, home: Home) {
    let dialog = gtk::Dialog::builder()
        .title("Выбор темы")
        .transient_for(parent)
        .modal(true)
        .default_width(500)
        .build();
    let grid = gtk::Grid::builder()
        .column_homogeneous(true)
        .column_spacing(10)
        .row_spacing(10)
        .build();
    margins(&grid, 15);
    for (index, (id, title, _)) in THEMES.iter().enumerate() {
        let text = if index == theme() {
            format!("{title}  ✓")
        } else {
            title.to_string()
        };
        let choice = button(&text, "accent");
        choice.set_height_request(55);
        grid.attach(&choice, (index % 2) as i32, (index / 2) as i32, 1, 1);
        let (dialog, home) = (dialog.downgrade(), home.clone());
        choice.connect_clicked(move |_| {
            let result = serde_json::to_vec_pretty(&json!({ "theme": id }))
                .map_err(Into::into)
                .and_then(|bytes| write_output(&theme_path(), &bytes));
            match result {
                Ok(()) => {
                    apply_theme(&home.css, index);
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.close();
                    }
                }
                Err(error) => home.error(error),
            }
        });
    }
    dialog.content_area().append(&grid);
    dialog.add_button("Отмена", gtk::ResponseType::Cancel);
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}

fn show_settings(parent: &gtk::ApplicationWindow, home: Home) {
    let dialog = gtk::Dialog::builder()
        .title("Настройки")
        .transient_for(parent)
        .modal(true)
        .build();
    let hide_on_pause = gtk::CheckButton::with_label("Скрывать картинку при паузе");
    hide_on_pause.set_active(PlaybackSettings::load().hide_on_pause);
    let content = dialog.content_area();
    margins(&content, 15);
    content.append(&hide_on_pause);
    dialog.add_button("Отмена", gtk::ResponseType::Cancel);
    dialog.add_button("Сохранить", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    dialog.connect_response(move |dialog, response| {
        if response == gtk::ResponseType::Accept {
            let settings = PlaybackSettings {
                hide_on_pause: hide_on_pause.is_active(),
            };
            if let Err(error) = settings.save() {
                home.error(error);
                return;
            }
        }
        dialog.close();
    });
    dialog.present();
}

fn encrypt_video(parent: &gtk::ApplicationWindow, home: Home) {
    chooser(
        parent,
        "Выберите видео для шифрования",
        gtk::FileChooserAction::Open,
        VIDEO_SUFFIXES,
        None,
        move |input| {
            let Some(parent) = home.parent.upgrade() else {
                return;
            };
            if !VIDEO_SUFFIXES.contains(&extension(&input).as_str()) {
                message(&parent, "Ошибка", "Выберите поддерживаемый видеофайл.");
                return;
            }

            let dialog = gtk::Dialog::builder()
                .title("Зашифровать видео")
                .transient_for(&parent)
                .modal(true)
                .build();
            let content = dialog.content_area();
            margins(&content, 15);
            content.set_spacing(8);
            content.append(&row_label(&label(&input)));
            let password = gtk::PasswordEntry::builder()
                .placeholder_text("Пароль для видео")
                .show_peek_icon(true)
                .build();
            content.append(&password);
            dialog.add_button("Отмена", gtk::ResponseType::Cancel);
            let submit =
                dialog.add_button("Выбрать файл для сохранения", gtk::ResponseType::Accept);
            submit.set_sensitive(false);
            dialog.set_default_response(gtk::ResponseType::Accept);
            password.connect_activate({
                let dialog = dialog.downgrade();
                move |password| {
                    if !password.text().is_empty() {
                        if let Some(dialog) = dialog.upgrade() {
                            dialog.response(gtk::ResponseType::Accept);
                        }
                    }
                }
            });
            password.connect_changed({
                let submit = submit.downgrade();
                move |password| {
                    if let Some(submit) = submit.upgrade() {
                        submit.set_sensitive(!password.text().is_empty());
                    }
                }
            });

            let home = home.clone();
            dialog.connect_response(move |dialog, response| {
                let secret = password.text().to_string();
                if response == gtk::ResponseType::Accept && !secret.is_empty() {
                    let Some(parent) = home.parent.upgrade() else {
                        dialog.close();
                        return;
                    };
                    let input = input.clone();
                    let suggested = input.with_extension("crn");
                    let home = home.clone();
                    dialog.close();
                    chooser(
                        &parent,
                        "Сохранить зашифрованное видео",
                        gtk::FileChooserAction::Save,
                        &["crn"],
                        Some(&suggested.to_string_lossy()),
                        move |output| {
                            if extension(&output) != "crn" {
                                home.error(anyhow::anyhow!(
                                    "Укажите расширение .crn для выходного файла."
                                ));
                                return;
                            }
                            let input = input.clone();
                            let secret = secret.clone();
                            let saved_path = output.clone();
                            home.task(
                                "Шифрую видео…",
                                move |progress| {
                                    let encrypted = encrypt_with_progress(
                                        &input,
                                        &secret,
                                        false,
                                        Language::Ru,
                                        |event| match event {
                                            EncryptionEvent::Conversion(percent) => {
                                                progress.update(u64::from(percent), 200)
                                            }
                                            EncryptionEvent::Encrypting => progress.update(50, 100),
                                            EncryptionEvent::Encrypted => progress.update(95, 100),
                                            _ => {}
                                        },
                                    )?;
                                    write_output(&output, &encrypted)
                                },
                                move |home, result| match result {
                                    Ok(()) => home.report(&format!(
                                        "Видео зашифровано: {}",
                                        saved_path.display()
                                    )),
                                    Err(error) => {
                                        home.report("Ошибка шифрования");
                                        home.error(error);
                                    }
                                },
                            );
                        },
                    );
                } else {
                    dialog.close();
                }
            });
            dialog.present();
        },
    );
}

fn show_home(parent: &gtk::ApplicationWindow, css: &gtk::CssProvider) -> Home {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
    margins(&root, 15);
    let title = gtk::Label::new(Some("🌽 CORN SECURE PLAYER"));
    title.add_css_class("main-title");
    root.append(&title);
    let subtitle = gtk::Label::new(Some("Защищенный видеоплеер с шифрованием"));
    subtitle.add_css_class("subtitle");
    root.append(&subtitle);
    let grid = gtk::Grid::builder()
        .column_homogeneous(true)
        .column_spacing(10)
        .row_spacing(10)
        .build();
    root.append(&grid);
    let labels = [
        "📁 Выбрать видеофайл",
        "📂 Воспроизвести папку",
        "🎵 Создать новый плейлист",
        "📋 Импортировать плейлист",
        "🎨 Сменить тему",
        "ℹ️ О программе",
        "⚙️ Настройки",
        "💥 Сброс всех данных",
        "🔒 Зашифровать",
    ];
    let buttons: Vec<_> = labels
        .into_iter()
        .enumerate()
        .map(|(index, text)| {
            let button = button(text, "accent");
            button.set_height_request(35);
            grid.attach(
                &button,
                (index % 2) as i32,
                (index / 2) as i32,
                if index == 8 { 2 } else { 1 },
                1,
            );
            button
        })
        .collect();
    root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let header = row_label("🎵 Ваши плейлисты (во внутренней памяти):");
    header.add_css_class("list-title");
    header.add_css_class("playlist-title");
    root.append(&header);
    let list = gtk::ListBox::new();
    list.set_activate_on_single_click(false);
    let scroll = gtk::ScrolledWindow::builder()
        .min_content_height(175)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&list)
        .build();
    root.append(&scroll);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let delete = button("🗑️ Удалить плейлист", "accent");
    let export = button("📤 Экспортировать в JSON", "accent");
    for button in [&delete, &export] {
        button.set_hexpand(true);
        bar.append(button);
    }
    root.append(&bar);
    let status = gtk::Label::new(Some("Готов к работе"));
    status.add_css_class("status");
    status.add_css_class("home-status");
    let footer = gtk::Box::new(gtk::Orientation::Vertical, 4);
    footer.append(&status);
    let progress = gtk::ProgressBar::new();
    progress.add_css_class("home-progress");
    progress.set_show_text(true);
    progress.set_visible(false);
    footer.append(&progress);
    root.append(&footer);
    parent.set_child(Some(&root));

    let home = Home {
        parent: parent.downgrade(),
        css: css.clone(),
        list: list.downgrade(),
        status: status.downgrade(),
        progress: progress.downgrade(),
    };
    if let Err(error) = home.refresh() {
        home.error(error);
    }

    for (index, button) in buttons.into_iter().enumerate() {
        let home = home.clone();
        button.connect_clicked(move |_| {
            if home.busy() { return; }
            let Some(parent) = home.parent.upgrade() else { return };
            match index {
                0 | 1 => {
                    let home = home.clone();
                    let playable = [VIDEO_SUFFIXES, &["crn"]].concat();
                    let (title, action, suffixes): (_, _, &[_]) = if index == 0 {
                        ("Выберите видеофайл", gtk::FileChooserAction::Open, &playable)
                    } else { ("Выберите папку с видео", gtk::FileChooserAction::SelectFolder, &[]) };
                    chooser(&parent, title, action, suffixes, None, move |path| home.open(path));
                }
                2 => create_playlist(&parent, home.clone()),
                3 => {
                    let home = home.clone();
                    chooser(&parent, "Выберите ZIP-архив плейлиста", gtk::FileChooserAction::Open, &["zip"], None, move |path| {
                        home.task("Импортирую плейлист…", move |progress| import_archive(&path, |copied, total| progress.update(copied, total)), |home, result| {
                            match result.and_then(|name| {
                                home.refresh()?;
                                Ok(name)
                            }) {
                                Ok(name) => home.report(&format!("Импортирован плейлист: {name}")),
                                Err(error) => { home.report("Ошибка импорта"); home.error(error); }
                            }
                        });
                    });
                }
                4 => change_theme(&parent, home.clone()),
                5 => message(&parent, "О программе", "CORN SECURE VIDEO PLAYER\nЗащищенный видеоплеер с шифрованием\nВерсия: 1.1.0"),
                6 => show_settings(&parent, home.clone()),
                7 => {
                    let home = home.clone();
                    confirm(&parent, "Удалить плейлисты, настройки и импортированные файлы? Это действие нельзя отменить.", move || {
                        let root = data_dir();
                        if root.exists() {
                            if let Err(error) = fs::remove_dir_all(&root) {
                                home.error(error.into());
                                return;
                            }
                        }
                        apply_theme(&home.css, 0);
                        match home.refresh() {
                            Ok(()) => home.report("Все данные успешно удалены"),
                            Err(error) => home.error(error),
                        }
                    });
                }
                8 => encrypt_video(&parent, home.clone()),
                _ => {}
            }
        });
    }

    list.connect_row_activated({
        let home = home.clone();
        move |_, row| {
            if home.busy() {
                return;
            }
            if let Some(label) = row.child().and_downcast::<gtk::Label>() {
                let name = label.text();
                home.play((|| {
                    let mut library = read_library()?;
                    let files = library
                        .remove(name.as_str())
                        .context("Плейлист не найден")?;
                    let files = files
                        .into_iter()
                        .filter(|file| file.fields().0.is_file())
                        .map(Track::from)
                        .collect();
                    Ok((format!("Плейлист: {name}"), files))
                })());
            }
        }
    });
    delete.connect_clicked({
        let home = home.clone();
        move |_| {
            if home.busy() {
                return;
            }
            let (Some(parent), Some(name)) = (home.parent.upgrade(), home.selected()) else {
                return;
            };
            let home = home.clone();
            confirm(
                &parent,
                &format!("Удалить плейлист «{name}» из памяти?"),
                move || match update_library(|db| {
                    db.remove(&name);
                })
                .and_then(|_| home.refresh())
                {
                    Ok(()) => home.report(&format!("Удален плейлист: {name}")),
                    Err(error) => home.error(error),
                },
            );
        }
    });
    export.connect_clicked({
        let home = home.clone();
        move |_| {
            if home.busy() {
                return;
            }
            let (Some(parent), Some(name)) = (home.parent.upgrade(), home.selected()) else {
                return;
            };
            let home = home.clone();
            chooser(
                &parent,
                "Экспортировать плейлист",
                gtk::FileChooserAction::Save,
                &["json"],
                Some(&format!("{name}.json")),
                move |path| {
                    let name = name.clone();
                    let result_path = path.clone();
                    home.task(
                        "Экспортирую плейлист…",
                        move |_| {
                            let mut library = read_library()?;
                            let files = library.remove(&name).context("Плейлист не найден")?;
                            let files: Vec<_> = files
                                .iter()
                                .map(|file| {
                                    let (path, password) = file.fields();
                                    json!({ "path": path, "password": password })
                                })
                                .collect();
                            write_output(
                                &path,
                                &serde_json::to_vec_pretty(
                                    &json!({ "name": name, "files": files }),
                                )?,
                            )
                        },
                        move |home, result| match result {
                            Ok(()) => home.report(&format!(
                                "Плейлист экспортирован в {}",
                                result_path.display()
                            )),
                            Err(error) => {
                                home.report("Ошибка экспорта");
                                home.error(error);
                            }
                        },
                    );
                },
            );
        }
    });
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    drop.connect_drop({
        let home = home.clone();
        move |_, value, _, _| {
            if home.busy() {
                return false;
            }
            let Ok(files) = value.get::<gdk::FileList>() else {
                return false;
            };
            let paths: Vec<_> = files
                .files()
                .into_iter()
                .filter_map(|file| file.path())
                .collect();
            if paths.len() == 1 {
                home.open(paths[0].clone());
            } else {
                let files = local_tracks(paths);
                if files.is_empty() {
                    return false;
                }
                home.play(Ok((format!("{} файлов", files.len()), files)));
            }
            true
        }
    });
    root.add_controller(drop);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed({
        let parent = parent.downgrade();
        move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(parent) = parent.upgrade() {
                    parent.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    root.add_controller(keys);
    home
}

fn window(app: &gtk::Application, paths: Vec<PathBuf>) {
    let parent = gtk::ApplicationWindow::builder()
        .application(app)
        .title("CORN SECURE VIDEO PLAYER")
        .icon_name(APP_ID)
        .default_width(900)
        .default_height(600)
        .build();
    parent.set_size_request(700, 600);
    let css = gtk::CssProvider::new();
    let display = gdk::Display::default().expect("GTK display");
    gtk::style_context_add_provider_for_display(
        &display,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    parent.connect_destroy({
        let (display, css) = (display.clone(), css.clone());
        move |_| gtk::style_context_remove_provider_for_display(&display, &css)
    });
    apply_theme(&css, theme());
    let home = show_home(&parent, &css);
    parent.present();
    if paths.len() == 1 {
        if let Some(path) = paths.into_iter().next() {
            home.open(path);
        }
    } else if !paths.is_empty() {
        home.play(ensure_paths(local_tracks(paths)));
    }
}

fn ensure_paths(files: Vec<Track>) -> Result<(String, Vec<Track>)> {
    ensure!(!files.is_empty(), "Нет файлов для воспроизведения");
    Ok((format!("{} файлов", files.len()), files))
}

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    if let Err(error) = library::restrict_process_access() {
        eprintln!("Не удалось защитить память плеера: {error}");
        return std::process::ExitCode::FAILURE;
    }
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::HANDLES_OPEN);
    app.connect_activate(|app| window(app, Vec::new()));
    app.connect_open(|app, files, _| {
        window(app, files.iter().filter_map(gio::File::path).collect())
    });
    std::process::ExitCode::from(app.run().value() as u8)
}
