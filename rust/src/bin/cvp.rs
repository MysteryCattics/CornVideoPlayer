use anyhow::{bail, ensure, Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser};
use corn_video::processor::{locale::Language, video};
use corn_video::*;
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};
use zip::{write::SimpleFileOptions, ZipWriter};

#[derive(Parser)]
#[command(version, disable_version_flag = true, disable_help_flag = true)]
struct Args {
    #[arg(long, value_enum)]
    lang: Option<Language>,
    #[arg(short, long, action = clap::ArgAction::Help)]
    help: Option<bool>,
    #[arg(short = 'v', long)]
    version: bool,
    #[arg(short, long)]
    input: Option<PathBuf>,
    #[arg(short, long)]
    output: Option<PathBuf>,
    #[arg(short, long, default_value_t = String::new())]
    password: String,
    #[arg(short = 'n', long)]
    no_convert: bool,
    #[arg(short, long)]
    list: Option<PathBuf>,
    #[arg(short = 'c', long)]
    create_playlist: Option<PathBuf>,
    #[arg(short, long, num_args = 1..)]
    files: Vec<PathBuf>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    embed_password: bool,
    #[arg(long)]
    legacy_player: bool,
}

fn command(lang: Language) -> clap::Command {
    let heading = lang.text("Параметры", "Параметри", "Options");
    let usage = lang.text("Использование", "Використання", "Usage");
    let synopsis = lang.text("cvp [ПАРАМЕТРЫ]", "cvp [ПАРАМЕТРИ]", "cvp [OPTIONS]");
    let mut command = Args::command()
        .about(lang.text(
            "Видео и плейлисты CORN",
            "Відео та списки відтворення CORN",
            "CORN video and playlists",
        ))
        .override_usage(synopsis)
        .help_template(format!(
            "{{about-with-newline}}\n{usage}: {{usage}}\n\n{{all-args}}"
        ));
    for (id, help) in [
        (
            "lang",
            lang.text(
                "Язык интерфейса (ru, uk, en)",
                "Мова інтерфейсу (ru, uk, en)",
                "Interface language (ru, uk, en)",
            ),
        ),
        (
            "help",
            lang.text("Показать справку", "Показати довідку", "Show help"),
        ),
        (
            "version",
            lang.text("Показать версию", "Показати версію", "Show version"),
        ),
        (
            "input",
            lang.text(
                "Входное видео или файл CRN",
                "Вхідне відео або файл CRN",
                "Input video or CRN file",
            ),
        ),
        (
            "output",
            lang.text(
                "Выходной файл или папка при распаковке ZIP",
                "Вихідний файл або тека для розпакування ZIP",
                "Output file or directory when extracting a ZIP",
            ),
        ),
        (
            "password",
            lang.text(
                "Пароль шифрования или расшифровки",
                "Пароль шифрування або розшифрування",
                "Encryption or decryption password",
            ),
        ),
        (
            "no_convert",
            lang.text(
                "Шифровать MP4 как есть. Другие видеоформаты всегда перекодируются",
                "Шифрувати MP4 як є. Інші формати відео завжди перекодовуються",
                "Encrypt MP4 as-is. Other video formats are always transcoded",
            ),
        ),
        (
            "list",
            lang.text(
                "Показать или расшифровать ZIP-плейлист",
                "Показати або розшифрувати список відтворення ZIP",
                "List or decrypt a ZIP playlist",
            ),
        ),
        (
            "create_playlist",
            lang.text(
                "Создать ZIP-плейлист",
                "Створити список відтворення ZIP",
                "Create a ZIP playlist",
            ),
        ),
        (
            "files",
            lang.text(
                "Файлы для нового плейлиста",
                "Файли для нового списку відтворення",
                "Files for the new playlist",
            ),
        ),
        (
            "name",
            lang.text(
                "Название плейлиста",
                "Назва списку відтворення",
                "Playlist name",
            ),
        ),
        (
            "embed_password",
            lang.text(
                "Сохранить пароль в playlist.json открытым текстом",
                "Зберегти пароль у playlist.json відкритим текстом",
                "Store the password in playlist.json as plain text",
            ),
        ),
        (
            "legacy_player",
            lang.text(
                "Читать CRN v1 старого плеера (200 000 итераций PBKDF2)",
                "Читати CRN v1 старого програвача (200 000 ітерацій PBKDF2)",
                "Read legacy player CRN v1 files (200,000 PBKDF2 iterations)",
            ),
        ),
    ] {
        command = command.mut_arg(id, |arg| {
            arg.help(help)
                .help_heading(heading)
                .hide_possible_values(true)
                .hide_default_value(true)
        });
    }
    command
}

fn decrypted(data: &[u8], password: &str, args: &Args, lang: Language) -> Result<Vec<u8>> {
    if is_legacy(data) {
        eprintln!(
            "{}",
            lang.text(
                "CRN v1 не проверяет пароль и целостность данных.",
                "CRN v1 не перевіряє пароль і цілісність даних.",
                "CRN v1 does not verify the password or data integrity.",
            )
        );
    }
    let rounds = if args.legacy_player { 200_000 } else { 600_000 };
    open_crn(data, password, rounds)
}

fn create_playlist(path: &Path, args: &Args, lang: Language) -> Result<()> {
    ensure!(
        !args.files.is_empty(),
        "{}",
        lang.text(
            "Укажите файлы через -f",
            "Укажіть файли через -f",
            "Specify files with -f"
        )
    );
    let mut temp = output_file(path)?;
    let mut manifest = Playlist {
        name: args.name.clone().unwrap_or_else(|| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        }),
        files: Vec::new(),
    };
    let mut seen = HashSet::new();
    {
        let mut zip = ZipWriter::new(temp.as_file_mut());
        for input in &args.files {
            eprintln!("{}", input.display());
            let stem = input
                .file_stem()
                .context(lang.text("Нет имени файла", "Немає імені файлу", "Missing file name"))?
                .to_string_lossy();
            let filename = format!("{stem}.crn");
            ensure!(
                seen.insert(filename.to_lowercase()),
                "{} {filename}",
                lang.text(
                    "Повторяющееся имя в плейлисте",
                    "Повторюване ім’я в списку відтворення",
                    "Duplicate playlist entry"
                )
            );
            let data = match extension(input).as_str() {
                "crn" => fs::read(input)?,
                suffix if VIDEO_SUFFIXES.contains(&suffix) => {
                    video::encrypted(input, &args.password, args.no_convert, lang)?
                }
                _ => bail!(
                    "{} {}",
                    lang.text(
                        "Неподдерживаемый файл",
                        "Непідтримуваний файл",
                        "Unsupported file"
                    ),
                    input.display()
                ),
            };
            let entry = Entry {
                filename,
                password: args.embed_password.then(|| args.password.clone()),
            };
            ensure!(
                entry.basename()? == entry.filename,
                "{}",
                lang.text(
                    "Некорректное имя файла",
                    "Некоректне ім’я файлу",
                    "Invalid file name"
                )
            );
            zip.start_file(
                &entry.filename,
                SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored)
                    .large_file(true),
            )?;
            zip.write_all(&data)?;
            manifest.files.push(entry);
        }
        zip.start_file(MANIFEST, SimpleFileOptions::default())?;
        serde_json::to_writer_pretty(&mut zip, &manifest)?;
        zip.finish()?;
    }
    temp.persist(path)?;
    Ok(())
}

fn list_playlist(path: &Path, args: &Args, lang: Language) -> Result<()> {
    let (mut archive, playlist) = load_playlist(path)?;
    println!("{}", playlist.name);
    let mut failures = 0;
    let mut seen = HashSet::new();
    for entry in &playlist.files {
        println!("{}", entry.filename);
        if let Some(dir) = &args.output {
            let result = (|| -> Result<()> {
                let name = Path::new(entry.basename()?).with_extension("mp4");
                ensure!(
                    seen.insert(name.to_string_lossy().to_lowercase()),
                    "{}",
                    lang.text(
                        "Повторяющееся выходное имя",
                        "Повторюване ім’я вихідного файлу",
                        "Duplicate output name"
                    )
                );
                let data = read_entry(&mut archive, entry)?;
                let bytes = decrypted(&data, entry.password(&args.password), args, lang)?;
                write_output(&dir.join(name), &bytes)
            })();
            if let Err(error) = result {
                failures += 1;
                eprintln!("{} — {}", entry.filename, lang.format_error(&error));
            }
        }
    }
    ensure!(
        failures == 0,
        "{}: {failures}",
        lang.text(
            "Ошибок при расшифровке",
            "Помилок під час розшифрування",
            "Decryption errors"
        )
    );
    Ok(())
}

fn run(args: Args, lang: Language) -> Result<()> {
    if args.version {
        println!("cvp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if let Some(path) = &args.list {
        return list_playlist(path, &args, lang);
    }
    if args.password.is_empty() {
        eprintln!(
            "{}",
            lang.text(
                "Используется общий пароль по умолчанию.",
                "Використовується спільний пароль за замовчуванням.",
                "Using the shared default password.",
            )
        );
    }
    if let Some(path) = &args.create_playlist {
        return create_playlist(path, &args, lang);
    }
    if let (Some(input), Some(output)) = (&args.input, &args.output) {
        let data = match (extension(input).as_str(), extension(output).as_str()) {
            (suffix, "crn") if VIDEO_SUFFIXES.contains(&suffix) => {
                video::encrypted(input, &args.password, args.no_convert, lang)?
            }
            ("crn", "mp4") => decrypted(&fs::read(input)?, &args.password, &args, lang)?,
            _ => bail!(
                "{}",
                lang.text(
                    "Ожидается видео → .crn или .crn → .mp4",
                    "Очікується відео → .crn або .crn → .mp4",
                    "Expected video → .crn or .crn → .mp4"
                )
            ),
        };
        return write_output(output, &data);
    }
    command(lang).print_help()?;
    ensure!(
        args.input.is_none() && args.output.is_none(),
        "{}",
        lang.text(
            "Требуются -i и -o",
            "Потрібні -i та -o",
            "Both -i and -o are required"
        )
    );
    Ok(())
}

fn main() -> ExitCode {
    let raw: Vec<_> = std::env::args_os().collect();
    let lang = Language::select(&raw);
    let args = match command(lang)
        .try_get_matches_from(raw)
        .and_then(|matches| Args::from_arg_matches(&matches))
    {
        Ok(args) => args,
        Err(error) => {
            lang.print_argument_error(&error);
            return ExitCode::from(error.exit_code() as u8);
        }
    };
    let lang = args.lang.unwrap_or(lang);
    match run(args, lang) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "{}: {}",
                lang.text("Ошибка", "Помилка", "Error"),
                lang.format_error(&error)
            );
            ExitCode::FAILURE
        }
    }
}
