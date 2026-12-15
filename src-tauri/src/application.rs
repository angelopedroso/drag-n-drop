use crate::domain::{FileItem, ItemContent, ItemId, Shelf, ShelfItem, WebLink};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

pub enum ReceivedItem {
    Path(PathBuf),
    Link(WebLink),
    File { name: String, bytes: Vec<u8> },
}

/// The domain keeps item references. This port owns the lifetime of generated files.
pub trait TemporaryFiles {
    fn store(&mut self, name: &str, bytes: &[u8]) -> io::Result<PathBuf>;
    fn shortcut(&mut self, link: &WebLink) -> io::Result<PathBuf>;
}

#[derive(Default)]
pub struct AddReport {
    pub added: usize,
    pub duplicates: usize,
    pub unavailable: usize,
}

pub enum DragSelection<'a> {
    All,
    Items(&'a [ItemId]),
}

pub struct DragPayload {
    pub paths: Vec<PathBuf>,
    pub links: Vec<WebLink>,
}

#[derive(Debug)]
pub enum PrepareError {
    Empty,
    Unavailable(String),
    Shortcut(io::Error),
}

impl fmt::Display for PrepareError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("Nenhum item para arrastar."),
            Self::Unavailable(name) => write!(formatter, "Item indisponível: {name}"),
            Self::Shortcut(_) => formatter.write_str("Não foi possível preparar o link."),
        }
    }
}

pub struct ShelfService<Files> {
    shelf: Shelf,
    files: Files,
}

impl<Files: TemporaryFiles> ShelfService<Files> {
    pub fn new(files: Files) -> Self {
        Self {
            shelf: Shelf::default(),
            files,
        }
    }

    pub fn items(&self) -> &[ShelfItem] {
        self.shelf.items()
    }

    pub fn receive(&mut self, incoming: Vec<ReceivedItem>) -> AddReport {
        let mut report = AddReport::default();
        for item in incoming {
            let content = match item {
                ReceivedItem::Path(path) => local_item(path).map(ItemContent::File),
                ReceivedItem::Link(link) => Some(ItemContent::Link(link)),
                ReceivedItem::File { name, bytes } => self
                    .files
                    .store(&name, &bytes)
                    .ok()
                    .map(|path| ItemContent::File(FileItem::new(path, false))),
            };
            match content {
                Some(content) => {
                    if self.shelf.add(content) {
                        report.added += 1;
                    } else {
                        report.duplicates += 1;
                    }
                }
                None => report.unavailable += 1,
            }
        }
        report
    }

    pub fn remove(&mut self, ids: &[ItemId]) {
        self.shelf.remove(ids);
    }

    pub fn clear(&mut self) {
        self.shelf.clear();
    }

    pub fn prepare(&mut self, selection: DragSelection<'_>) -> Result<DragPayload, PrepareError> {
        let mut payload = DragPayload {
            paths: Vec::new(),
            links: Vec::new(),
        };
        for item in self.shelf.items() {
            if let DragSelection::Items(ids) = selection {
                if !ids.contains(&item.id()) {
                    continue;
                }
            }
            match item.content() {
                ItemContent::File(file) => {
                    if !available(file.path()) {
                        return Err(PrepareError::Unavailable(item.title()));
                    }
                    payload.paths.push(file.path().to_owned());
                }
                ItemContent::Link(link) => {
                    let path = self.files.shortcut(link).map_err(PrepareError::Shortcut)?;
                    payload.paths.push(path);
                    payload.links.push(link.clone());
                }
            }
        }
        if payload.paths.is_empty() {
            return Err(PrepareError::Empty);
        }
        Ok(payload)
    }
}

fn local_item(path: PathBuf) -> Option<FileItem> {
    if !path.is_absolute() {
        return None;
    }
    let metadata = path.metadata().ok()?;
    (metadata.is_file() || metadata.is_dir()).then(|| FileItem::new(path, metadata.is_dir()))
}

fn available(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() || metadata.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SessionFiles;

    #[test]
    fn mixed_selection_exports_in_shelf_order_and_survives_cancellation() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path().join("arquivo á.txt");
        std::fs::write(&local, "original").unwrap();
        let mut shelf = ShelfService::new(SessionFiles::new_in(fixture.path()).unwrap());
        let report = shelf.receive(vec![
            ReceivedItem::Path(local.clone()),
            ReceivedItem::File {
                name: "imagem.png".into(),
                bytes: vec![1, 2, 3],
            },
            ReceivedItem::Link(WebLink::parse("https://exemplo.org/ação").unwrap()),
        ]);
        assert_eq!(report.added, 3);
        let chosen = [shelf.items()[2].id(), shelf.items()[0].id()];
        let prepared = shelf.prepare(DragSelection::Items(&chosen)).unwrap();
        assert_eq!(prepared.paths[0], local);
        assert_eq!(prepared.paths[1].extension().unwrap(), "url");
        assert_eq!(prepared.links.len(), 1);
        assert_eq!(shelf.items().len(), 3);
        shelf.clear();
        assert_eq!(std::fs::read_to_string(local).unwrap(), "original");
        assert!(
            prepared.paths[1].exists(),
            "targets can read staged files after the drop"
        );
    }

    #[test]
    fn blocks_an_incomplete_outgoing_selection_when_a_file_disappears() {
        let fixture = tempfile::tempdir().unwrap();
        let local = fixture.path().join("temporário.txt");
        std::fs::write(&local, "original").unwrap();
        let mut shelf = ShelfService::new(SessionFiles::new_in(fixture.path()).unwrap());
        shelf.receive(vec![ReceivedItem::Path(local.clone())]);
        std::fs::remove_file(local).unwrap();
        assert!(matches!(
            shelf.prepare(DragSelection::All),
            Err(PrepareError::Unavailable(_))
        ));
        assert_eq!(shelf.items().len(), 1);
    }
}
