use super::locale::Language;
use crate::{extension, seal, temporary_video};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{
    fs,
    io::{self, BufRead, BufReader, IsTerminal, Write},
    path::Path,
    process::{Command, Stdio},
};
use tempfile::NamedTempFile;

#[derive(Default, Deserialize)]
struct Disposition {
    #[serde(default)]
    attached_pic: u8,
}

#[derive(Deserialize)]
struct Stream {
    codec_type: String,
    #[serde(default)]
    codec_name: String,
    #[serde(default)]
    disposition: Disposition,
}

#[derive(Deserialize)]
struct Format {
    format_name: String,
    duration: Option<String>,
}

#[derive(Deserialize)]
struct Probe {
    streams: Vec<Stream>,
    format: Format,
}

impl Probe {
    fn read(path: &Path, lang: Language) -> Result<Self> {
        let result = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=format_name,duration:stream=codec_type,codec_name:stream_disposition=attached_pic",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .context(lang.text("Не удалось запустить ffprobe", "Не вдалося запустити ffprobe", "Could not launch ffprobe"))?;
        ensure!(
            result.status.success(),
            "{} {}: {}",
            lang.text(
                "ffprobe не смог открыть",
                "ffprobe не зміг відкрити",
                "ffprobe could not open"
            ),
            path.display(),
            String::from_utf8_lossy(&result.stderr).trim()
        );
        serde_json::from_slice(&result.stdout).context(lang.text(
            "Не удалось прочитать сведения о видео",
            "Не вдалося прочитати відомості про відео",
            "Could not read video metadata",
        ))
    }

    fn video_streams(&self) -> impl Iterator<Item = &Stream> {
        self.streams
            .iter()
            .filter(|stream| stream.codec_type == "video" && stream.disposition.attached_pic == 0)
    }

    fn compatible_mp4(&self) -> bool {
        self.format.format_name.split(',').any(|name| name == "mp4")
            && self
                .video_streams()
                .all(|stream| stream.codec_name == "h264")
            && self
                .streams
                .iter()
                .filter(|stream| stream.codec_type == "audio")
                .all(|stream| stream.codec_name == "aac")
    }

    fn duration_us(&self) -> Option<f64> {
        self.format
            .duration
            .as_deref()?
            .parse::<f64>()
            .ok()
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
            .map(|seconds| seconds * 1_000_000.0)
    }
}

struct Progress {
    terminal: bool,
    stage: u8,
    label: &'static str,
    percent: Option<u8>,
    active: bool,
}

impl Progress {
    fn new() -> Self {
        Self {
            terminal: io::stderr().is_terminal(),
            stage: 1,
            label: "",
            percent: None,
            active: false,
        }
    }

    fn update(&mut self, percent: u8) {
        if self.percent != Some(percent) {
            self.percent = Some(percent);
            if self.terminal {
                self.draw(None);
            }
        }
    }

    fn start(&mut self, stage: u8, label: &'static str) {
        self.stage = stage;
        self.label = label;
        self.percent = None;
        self.active = true;
        self.draw(None);
    }

    fn finish(&mut self, note: &'static str) {
        self.percent = Some(100);
        self.draw(Some(note));
        self.active = false;
    }

    fn draw(&self, completed: Option<&str>) {
        let mut stderr = io::stderr().lock();
        if self.terminal {
            let _ = write!(stderr, "\r\x1b[2K");
        }
        let filled = usize::from(self.percent.unwrap_or(0)) / 5;
        let value = self
            .percent
            .map_or_else(|| "  … ".to_owned(), |percent| format!("{percent:3}%"));
        let _ = write!(
            stderr,
            "[{}/2] {} [{}{}] {}",
            self.stage,
            self.label,
            "=".repeat(filled),
            "-".repeat(20 - filled),
            value
        );
        if let Some(note) = completed {
            let _ = writeln!(stderr, "  {note}");
        } else if !self.terminal {
            let _ = writeln!(stderr);
        }
        let _ = stderr.flush();
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.active && self.terminal {
            eprintln!();
        }
    }
}

fn convert(
    input: &Path,
    duration_us: Option<f64>,
    report: &mut impl FnMut(EncryptionEvent),
    lang: Language,
) -> Result<NamedTempFile> {
    let temp = temporary_video().context(lang.text(
        "Не удалось создать временный видеофайл",
        "Не вдалося створити тимчасовий відеофайл",
        "Could not create a temporary video file",
    ))?;
    let errors = tempfile::tempfile()?;
    let mut ffmpeg = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-nostats",
            "-progress",
            "pipe:1",
            "-y",
            "-i",
        ])
        .arg(input)
        .args([
            "-map", "0:V:0", "-map", "0:a:0?", "-c:v", "libx264", "-c:a", "aac",
        ])
        .arg(temp.path())
        .stdout(Stdio::piped())
        .stderr(errors.try_clone()?)
        .spawn()
        .context(lang.text(
            "Не удалось запустить FFmpeg",
            "Не вдалося запустити FFmpeg",
            "Could not launch FFmpeg",
        ))?;
    let mut stdout = BufReader::new(ffmpeg.stdout.take().context(lang.text(
        "Нет потока прогресса FFmpeg",
        "Немає потоку перебігу FFmpeg",
        "FFmpeg progress stream is unavailable",
    ))?);
    let mut line = String::new();
    let result = (|| -> io::Result<()> {
        while stdout.read_line(&mut line)? != 0 {
            if let Some(duration) = duration_us {
                if let Some(time) = line
                    .trim_end()
                    .strip_prefix("out_time_us=")
                    .and_then(|value| value.parse::<i64>().ok())
                {
                    report(EncryptionEvent::Conversion(
                        (time as f64 * 100.0 / duration).clamp(0.0, 99.0) as u8,
                    ));
                }
            }
            line.clear();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = ffmpeg.kill();
    }
    let status = ffmpeg.wait()?;
    result.context(lang.text(
        "Не удалось прочитать прогресс FFmpeg",
        "Не вдалося прочитати перебіг FFmpeg",
        "Could not read FFmpeg progress",
    ))?;
    if !status.success() {
        use std::io::{Read, Seek};
        let mut errors = errors;
        let len = errors.metadata()?.len();
        errors.seek(io::SeekFrom::Start(len.saturating_sub(8192)))?;
        let mut bytes = Vec::new();
        errors.read_to_end(&mut bytes)?;
        anyhow::bail!(
            "{} ({status}): {}",
            lang.text(
                "FFmpeg завершился с ошибкой",
                "FFmpeg завершився з помилкою",
                "FFmpeg failed"
            ),
            String::from_utf8_lossy(&bytes).trim()
        );
    }
    Ok(temp)
}

pub enum EncryptionEvent {
    Preparation,
    Conversion(u8),
    SkipRequested,
    AlreadyCompatible,
    Converted,
    Encrypting,
    Encrypted,
}

pub fn encrypted(path: &Path, password: &str, no_convert: bool, lang: Language) -> Result<Vec<u8>> {
    let mut progress = Progress::new();
    encrypt_with_progress(path, password, no_convert, lang, |event| match event {
        EncryptionEvent::Preparation => progress.start(
            1,
            lang.text("Подготовка видео", "Підготовка відео", "Video preparation"),
        ),
        EncryptionEvent::Conversion(percent) => progress.update(percent),
        EncryptionEvent::SkipRequested => {
            progress.finish(lang.text("Пропущена по -n", "Пропущено через -n", "Skipped by -n"))
        }
        EncryptionEvent::AlreadyCompatible => progress.finish(lang.text(
            "MP4 уже совместим",
            "MP4 уже сумісний",
            "MP4 is already compatible",
        )),
        EncryptionEvent::Converted => progress.finish(lang.text(
            "Видео перекодировано",
            "Відео перекодовано",
            "Video transcoded",
        )),
        EncryptionEvent::Encrypting => {
            progress.start(2, lang.text("Шифрование", "Шифрування", "Encryption"))
        }
        EncryptionEvent::Encrypted => progress.finish(lang.text("Готово", "Готово", "Done")),
    })
}

pub fn encrypt_with_progress(
    path: &Path,
    password: &str,
    no_convert: bool,
    lang: Language,
    mut report: impl FnMut(EncryptionEvent),
) -> Result<Vec<u8>> {
    report(EncryptionEvent::Preparation);
    let is_mp4 = extension(path) == "mp4";
    let mut converted = None;
    if is_mp4 && no_convert {
        report(EncryptionEvent::SkipRequested);
    } else {
        let input = fs::canonicalize(path)?;
        let probe = Probe::read(&input, lang)?;
        ensure!(
            probe.video_streams().next().is_some(),
            "{}",
            lang.text(
                "В файле нет видеодорожки",
                "У файлі немає відеодоріжки",
                "The file has no video stream"
            )
        );
        if is_mp4 && probe.compatible_mp4() {
            report(EncryptionEvent::AlreadyCompatible);
        } else {
            converted = Some(convert(&input, probe.duration_us(), &mut report, lang)?);
            report(EncryptionEvent::Converted);
        }
    }
    report(EncryptionEvent::Encrypting);
    let input = converted.as_ref().map_or(path, NamedTempFile::path);
    let data = seal(&fs::read(input)?, password)?;
    report(EncryptionEvent::Encrypted);
    Ok(data)
}
