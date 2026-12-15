use crate::application::TemporaryFiles;
use crate::domain::WebLink;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tempfile::{Builder, TempDir};

pub struct SessionFiles {
    root: TempDir,
    links: HashMap<WebLink, PathBuf>,
    next: u64,
}

impl SessionFiles {
    pub fn new() -> io::Result<Self> {
        Self::new_in(&std::env::temp_dir())
    }

    pub fn new_in(parent: &Path) -> io::Result<Self> {
        Ok(Self {
            root: Builder::new().prefix("prateleira-").tempdir_in(parent)?,
            links: HashMap::new(),
            next: 0,
        })
    }
}

impl TemporaryFiles for SessionFiles {
    fn store(&mut self, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
        let folder = self.root.path().join(self.next.to_string());
        self.next += 1;
        fs::create_dir(&folder)?;
        let path = folder.join(safe_name(name));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        if let Err(error) = file.write_all(bytes) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        Ok(path)
    }

    fn shortcut(&mut self, link: &WebLink) -> io::Result<PathBuf> {
        if let Some(path) = self.links.get(link).filter(|path| path.is_file()) {
            return Ok(path.clone());
        }
        let name = format!("{}.url", link.host());
        let contents = format!("[InternetShortcut]\r\nURL={}\r\n", link.address());
        let path = self.store(&name, contents.as_bytes())?;
        self.links.insert(link.clone(), path.clone());
        Ok(path)
    }
}

fn safe_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = name
        .chars()
        .map(|character| {
            if character.is_control() || "<>:\"|?*".contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['.', ' ']);
    if trimmed.is_empty() {
        return "Item temporário".into();
    }
    let (stem, extension) = trimmed
        .rsplit_once('.')
        .filter(|(_, extension)| extension.chars().count() <= 16)
        .unwrap_or((trimmed, ""));
    let mut stem: String = stem.chars().take(72).collect();
    let device = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].into_iter().any(|prefix| {
        device.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        stem.insert(0, '_');
    }
    if !extension.is_empty() {
        stem.push('.');
        stem.push_str(extension);
    }
    stem.trim_end_matches(['.', ' ']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_external_names_and_separates_matching_filenames() {
        let temporary = tempfile::tempdir().unwrap();
        let mut files = SessionFiles::new_in(temporary.path()).unwrap();
        let first = files.store("../pasta\\CON.png", b"first").unwrap();
        let second = files.store("CON.png", b"second").unwrap();
        assert_eq!(first.file_name().unwrap(), "_CON.png");
        assert_ne!(first, second);
        assert_eq!(fs::read(&first).unwrap(), b"first");
        assert_eq!(fs::read(&second).unwrap(), b"second");
        assert_eq!(safe_name(".."), "Item temporário");
        assert_eq!(safe_name("LPT¹.profile.txt"), "_LPT¹.profile.txt");
        drop(files);
        assert!(!first.exists() && !second.exists());
    }
}
