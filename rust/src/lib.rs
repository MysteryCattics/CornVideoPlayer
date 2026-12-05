pub mod processor;

use anyhow::{bail, ensure, Result};
use openssl::{
    hash::MessageDigest,
    pkcs5::pbkdf2_hmac,
    rand::rand_bytes,
    symm::{decrypt, decrypt_aead, encrypt_aead, Cipher},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};
use tempfile::{Builder, NamedTempFile};
use zip::ZipArchive;

const V1: &[u8] = b"CORNFORMATv1----";
const V2: &[u8] = b"---CORNFORMAT-v2---";
pub const DEFAULT_PASSWORD: &str = "default_empty_password";
pub const MANIFEST: &str = "playlist.json";

#[derive(Debug)]
pub enum FormatError {
    TruncatedV1,
    TruncatedV2,
    Authentication,
    LegacyVariant,
    UnknownHeader,
    InvalidEntry,
    MissingMember(String),
}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::TruncatedV1 => "Обрезанный файл CRN v1",
            Self::TruncatedV2 => "Обрезанный файл CRN v2",
            Self::Authentication => "Неверный пароль или повреждённый файл CRN v2",
            Self::LegacyVariant => "Неизвестный вариант CRN v1",
            Self::UnknownHeader => "Неизвестный заголовок CRN",
            Self::InvalidEntry => "Некорректное имя в плейлисте",
            Self::MissingMember(name) => return write!(f, "В архиве нет {name}"),
        };
        f.write_str(message)
    }
}

impl std::error::Error for FormatError {}

fn key(password: &str, salt: &[u8], rounds: usize) -> Result<[u8; 32]> {
    let password = if password.is_empty() { DEFAULT_PASSWORD } else { password };
    let mut key = [0; 32];
    pbkdf2_hmac(password.as_bytes(), salt, rounds, MessageDigest::sha256(), &mut key)?;
    Ok(key)
}

pub fn seal(data: &[u8], password: &str) -> Result<Vec<u8>> {
    let mut salt = [0; 32];
    let mut nonce = [0; 12];
    let mut tag = [0; 16];
    rand_bytes(&mut salt)?;
    rand_bytes(&mut nonce)?;
    let ciphertext = encrypt_aead(
        Cipher::aes_256_gcm(), &key(password, &salt, 600_000)?, Some(&nonce), &[], data, &mut tag,
    )?;
    let mut encoded = Vec::with_capacity(V2.len() + salt.len() + nonce.len() + ciphertext.len() + tag.len());
    encoded.extend_from_slice(V2);
    encoded.extend_from_slice(&salt);
    encoded.extend_from_slice(&nonce);
    encoded.extend_from_slice(&ciphertext);
    encoded.extend_from_slice(&tag);
    Ok(encoded)
}

pub fn open_crn(data: &[u8], password: &str, legacy_rounds: usize) -> Result<Vec<u8>> {
    if let Some(body) = data.strip_prefix(V2) {
        ensure!(body.len() >= 60, FormatError::TruncatedV2);
        let tag_offset = body.len() - 16;
        return decrypt_aead(
            Cipher::aes_256_gcm(), &key(password, &body[..32], 600_000)?, Some(&body[32..44]),
            &[], &body[44..tag_offset], &body[tag_offset..],
        ).map_err(|_| FormatError::Authentication.into());
    }
    if let Some(body) = data.strip_prefix(V1) {
        ensure!(body.len() > 32, FormatError::TruncatedV1);
        ensure!(matches!(legacy_rounds, 200_000 | 600_000), FormatError::LegacyVariant);
        return Ok(decrypt(
            Cipher::aes_256_cfb128(), &key(password, &body[..16], legacy_rounds)?,
            Some(&body[16..32]), &body[32..],
        )?);
    }
    bail!(FormatError::UnknownHeader)
}

pub fn is_legacy(data: &[u8]) -> bool {
    data.starts_with(V1)
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl Entry {
    pub fn password<'a>(&'a self, fallback: &'a str) -> &'a str {
        self.password.as_deref().filter(|value| !value.is_empty()).unwrap_or(fallback)
    }

    pub fn basename(&self) -> Result<&str> {
        let name = basename(&self.filename);
        ensure!(matches!(extension(Path::new(name)).as_str(), "crn") && !name.contains([':', '\0']), FormatError::InvalidEntry);
        Ok(name)
    }
}

fn basename(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or_default()
}

#[derive(Serialize, Deserialize)]
pub struct Playlist {
    #[serde(default)]
    pub name: String,
    pub files: Vec<Entry>,
}

pub fn load_playlist(path: &Path) -> Result<(ZipArchive<File>, Playlist)> {
    let mut archive = ZipArchive::new(File::open(path)?)?;
    let mut by_path = HashMap::new();
    let mut by_name = HashMap::new();
    for index in 0..archive.len() {
        let member = archive.by_index(index)?;
        if member.is_file() {
            by_path.insert(member.name().to_lowercase(), index);
            by_name.entry(basename(member.name()).to_lowercase()).or_insert(index);
        }
    }
    let lookup = |name: &str| {
        by_path.get(&name.to_lowercase())
            .or_else(|| by_name.get(&basename(name).to_lowercase()))
            .copied()
    };
    let mut manifest = Vec::new();
    archive.by_index(lookup(MANIFEST).ok_or_else(|| FormatError::MissingMember(MANIFEST.to_owned()))?)?
        .read_to_end(&mut manifest)?;
    let mut playlist: Playlist = serde_json::from_slice(
        manifest.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&manifest),
    )?;
    if playlist.name.is_empty() {
        playlist.name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    }
    for entry in &mut playlist.files {
        entry.basename()?;
        let index = lookup(&entry.filename).ok_or_else(|| FormatError::MissingMember(entry.filename.clone()))?;
        entry.filename = archive.by_index(index)?.name().to_owned();
        entry.basename()?;
    }
    Ok((archive, playlist))
}

pub fn read_entry(archive: &mut ZipArchive<File>, entry: &Entry) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    archive.by_name(&entry.filename)?.read_to_end(&mut data)?;
    Ok(data)
}

pub const VIDEO_SUFFIXES: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "webm", "m4v", "mpeg", "mpg", "ts", "wmv", "flv", "3gp",
];

pub fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase()
}

pub fn output_file(path: &Path) -> Result<NamedTempFile> {
    let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    Ok(NamedTempFile::new_in(parent)?)
}

pub fn write_output(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = output_file(path)?;
    file.write_all(data)?;
    file.persist(path)?;
    Ok(())
}

pub fn temporary_video() -> Result<NamedTempFile> {
    Ok(Builder::new().suffix(".mp4").tempfile()?)
}
