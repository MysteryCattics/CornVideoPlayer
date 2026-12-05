#[cfg(windows)]
#[path = "windows_media.rs"]
mod windows_media;

use anyhow::{ensure, Context, Result};
use corn_video::{
    extension, is_legacy, open_crn, output_file, write_output, Entry, Playlist, MANIFEST,
    VIDEO_SUFFIXES,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SavedFile {
    Path(PathBuf),
    WithPassword {
        path: PathBuf,
        #[serde(default)]
        password: String,
    },
}

impl SavedFile {
    pub fn new(path: PathBuf, password: String) -> Self {
        Self::WithPassword { path, password }
    }

    pub fn fields(&self) -> (&Path, &str) {
        match self {
            Self::Path(path) => (path, ""),
            Self::WithPassword { path, password } => (path, password),
        }
    }
}

pub type Library = BTreeMap<String, Vec<SavedFile>>;

static LIBRARY_WRITE: Mutex<()> = Mutex::new(());

pub fn data_dir() -> PathBuf {
    gtk4::glib::home_dir().join(".cornvideoplayer")
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
pub struct PlaybackSettings {
    pub hide_on_pause: bool,
}

impl Default for PlaybackSettings {
    fn default() -> Self {
        Self {
            hide_on_pause: true,
        }
    }
}

impl PlaybackSettings {
    fn path() -> PathBuf {
        data_dir().join("settings/playback.json")
    }

    pub fn load() -> Self {
        fs::read(Self::path())
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        write_output(&Self::path(), &serde_json::to_vec_pretty(self)?)
    }
}

pub fn database() -> PathBuf {
    data_dir().join("settings/playlists_data.json")
}

pub fn read_library() -> Result<Library> {
    match fs::read(database()) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Library::new()),
        Err(error) => Err(error.into()),
    }
}

pub fn update_library(edit: impl FnOnce(&mut Library)) -> Result<()> {
    let _guard = LIBRARY_WRITE
        .lock()
        .map_err(|_| anyhow::anyhow!("Ошибка блокировки плейлистов"))?;
    let mut library = read_library()?;
    edit(&mut library);
    write_output(&database(), &serde_json::to_vec_pretty(&library)?)
}

pub fn media(path: &Path) -> bool {
    let suffix = extension(path);
    VIDEO_SUFFIXES.contains(&suffix.as_str()) || matches!(suffix.as_str(), "mp3" | "wav" | "crn")
}

pub fn label(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

#[derive(Clone)]
pub struct Track {
    pub file: SavedFile,
    pub archive: Option<(PathBuf, usize)>,
}

impl From<SavedFile> for Track {
    fn from(file: SavedFile) -> Self {
        Self {
            file,
            archive: None,
        }
    }
}

impl Track {
    pub fn encrypted(&self) -> bool {
        extension(self.file.fields().0) == "crn"
    }

    pub fn prepare(&self, password: &str) -> Result<Playable> {
        let path = self.file.fields().0;
        let bytes = match &self.archive {
            Some((zip, index)) => {
                let mut archive = ZipArchive::new(File::open(zip)?)?;
                let mut data = Vec::new();
                archive.by_index(*index)?.read_to_end(&mut data)?;
                data
            }
            None if self.encrypted() => fs::read(path)?,
            None => return Ok(Playable::Local(path.to_owned())),
        };
        let data = if self.encrypted() {
            let mut data = open_crn(&bytes, password, 200_000)?;
            // Both legacy encoders used the same header. The processor used 600,000 rounds.
            if is_legacy(&bytes) && !looks_like_mp4(&data) {
                let alternate = open_crn(&bytes, password, 600_000)?;
                if looks_like_mp4(&alternate) {
                    data = alternate;
                }
            }
            data
        } else {
            bytes
        };
        Playable::in_memory(data)
    }
}

fn looks_like_mp4(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(4..8),
        Some(b"ftyp" | b"moov" | b"mdat" | b"free" | b"wide")
    )
}

pub enum Playable {
    #[cfg(windows)]
    WindowsMemory(windows_media::MemoryMedia),
    Local(PathBuf),
    #[cfg(target_os = "linux")]
    InMemory {
        _file: File,
        path: PathBuf,
    },
}

impl Playable {
    #[cfg(target_os = "linux")]
    fn in_memory(data: Vec<u8>) -> Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd};

        // GStreamer opens a seekable path in this process. The fd has no disk pathname.
        let fd = unsafe { libc::memfd_create(c"corn-video".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error()).context("Не удалось открыть видео в памяти");
        }
        // memfd_create returned a new, owned descriptor.
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.write_all(&data)
            .context("Не удалось подготовить видео в памяти")?;
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        Ok(Self::InMemory { _file: file, path })
    }

    #[cfg(windows)]
    fn in_memory(data: Vec<u8>) -> Result<Self> {
        Ok(Self::WindowsMemory(windows_media::MemoryMedia::new(data)?))
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn in_memory(_data: Vec<u8>) -> Result<Self> {
        anyhow::bail!("Воспроизведение из памяти доступно в Linux и Windows")
    }

    pub fn set_source(&self, stream: &gtk4::MediaFile) {
        use gtk4::prelude::MediaFileExt;
        match self {
            Self::Local(path) => stream.set_filename(Some(path)),
            #[cfg(target_os = "linux")]
            Self::InMemory { path, .. } => stream.set_filename(Some(path)),
            #[cfg(windows)]
            Self::WindowsMemory(media) => {
                stream.set_file(Some(&gtk4::gio::File::for_uri(media.url())))
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub fn restrict_process_access() -> io::Result<()> {
    // Disable core dumps and normal same-user ptrace and sensitive /proc access.
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn member_basename(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or_default()
}

pub fn archive_tracks(path: &Path) -> Result<(String, Vec<Track>)> {
    let mut archive = ZipArchive::new(File::open(path)?)?;
    let mut members = Vec::new();
    let mut manifest = None;
    for index in 0..archive.len() {
        let mut member = archive.by_index(index)?;
        if !member.is_file() {
            continue;
        }
        let full_name = member.name().to_owned();
        let name = member_basename(&full_name);
        if full_name.eq_ignore_ascii_case(MANIFEST) {
            let mut bytes = Vec::new();
            member.read_to_end(&mut bytes)?;
            manifest = Some(serde_json::from_slice::<Playlist>(
                bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes),
            )?);
        } else if media(Path::new(name)) {
            ensure!(!name.contains([':', '\0']), "Недопустимое имя файла в ZIP");
            members.push((index, full_name));
        }
    }
    let mut tracks = Vec::new();
    let mut used = HashSet::new();
    let mut title = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if let Some(manifest) = manifest {
        if !manifest.name.is_empty() {
            title = manifest.name;
        }
        let mut exact = HashMap::new();
        let mut basenames = HashMap::new();
        for (index, name) in &members {
            exact.insert(name.to_lowercase(), (*index, name));
            basenames
                .entry(member_basename(name).to_lowercase())
                .or_insert((*index, name));
        }
        for entry in manifest.files {
            let &(index, name) = exact
                .get(&entry.filename.to_lowercase())
                .or_else(|| basenames.get(&member_basename(&entry.filename).to_lowercase()))
                .with_context(|| format!("В архиве нет {}", entry.filename))?;
            used.insert(index);
            tracks.push(Track {
                file: SavedFile::new(
                    PathBuf::from(member_basename(name)),
                    entry.password.unwrap_or_default(),
                ),
                archive: Some((path.to_owned(), index)),
            });
        }
    }
    tracks.extend(
        members
            .into_iter()
            .filter(|(index, _)| !used.contains(index))
            .map(|(index, name)| Track {
                file: SavedFile::Path(PathBuf::from(member_basename(&name))),
                archive: Some((path.to_owned(), index)),
            }),
    );
    ensure!(
        !tracks.is_empty(),
        "В архиве не найдено подходящих медиафайлов"
    );
    Ok((title, tracks))
}

fn copy_with_progress(
    mut source: impl Read,
    mut destination: impl Write,
    copied: &mut u64,
    total: u64,
    progress: &mut impl FnMut(u64, u64),
) -> io::Result<()> {
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let len = match source.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if len == 0 {
            return Ok(());
        }
        destination.write_all(&buffer[..len])?;
        *copied = copied.saturating_add(len as u64);
        progress(*copied, total);
    }
}

pub fn import_archive(path: &Path, mut progress: impl FnMut(u64, u64)) -> Result<String> {
    let (name, tracks) = archive_tracks(path)?;
    let root = data_dir().join("playlists");
    fs::create_dir_all(&root)?;
    let dir = tempfile::Builder::new()
        .prefix("import-")
        .tempdir_in(root)?;
    let mut archive = ZipArchive::new(File::open(path)?)?;
    let total = tracks.iter().try_fold(0_u64, |total, track| {
        let (_, index) = track.archive.as_ref().context("Нет записи ZIP")?;
        Ok::<_, anyhow::Error>(total.saturating_add(archive.by_index(*index)?.size()))
    })?;
    let mut copied = 0;
    let mut files = Vec::new();
    for (order, track) in tracks.into_iter().enumerate() {
        let (_, index) = track.archive.context("Нет записи ZIP")?;
        let (name, password) = track.file.fields();
        let folder = dir.path().join(order.to_string());
        fs::create_dir(&folder)?;
        let dest = folder.join(name);
        copy_with_progress(
            archive.by_index(index)?,
            File::create(&dest)?,
            &mut copied,
            total,
            &mut progress,
        )?;
        files.push(SavedFile::new(dest, password.to_owned()));
    }
    update_library(|db| {
        db.insert(name.clone(), files);
    })?;
    let _ = dir.keep();
    Ok(name)
}

pub fn export_zip(
    path: &Path,
    name: String,
    files: &[SavedFile],
    include_passwords: bool,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    let total = files.iter().try_fold(0_u64, |total, file| {
        fs::metadata(file.fields().0).map(|metadata| total.saturating_add(metadata.len()))
    })?;
    let mut copied = 0;
    let mut temp = output_file(path)?;
    let mut manifest = Playlist {
        name,
        files: Vec::new(),
    };
    let mut seen = HashSet::new();
    {
        let mut zip = ZipWriter::new(temp.as_file_mut());
        for file in files {
            let (path, password) = file.fields();
            let filename = label(path);
            ensure!(
                seen.insert(filename.to_lowercase()),
                "Повторяющееся имя файла {filename}"
            );
            zip.start_file(
                &filename,
                SimpleFileOptions::default()
                    .compression_method(CompressionMethod::Stored)
                    .large_file(true),
            )?;
            copy_with_progress(
                File::open(path)?,
                &mut zip,
                &mut copied,
                total,
                &mut progress,
            )?;
            manifest.files.push(Entry {
                filename,
                password: (include_passwords && !password.is_empty()).then(|| password.to_owned()),
            });
        }
        zip.start_file(MANIFEST, SimpleFileOptions::default())?;
        serde_json::to_writer_pretty(&mut zip, &manifest)?;
        zip.finish()?;
    }
    temp.persist(path)?;
    Ok(())
}
