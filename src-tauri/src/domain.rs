use std::path::{Path, PathBuf};
use url::Url;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemId(u64);

impl ItemId {
    pub fn value(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ItemKind {
    File,
    Folder,
    Image,
    Link,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct WebLink(Url);

impl WebLink {
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.chars().any(char::is_control)
            || !value.split_once("://").is_some_and(|(scheme, _)| {
                scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
            })
        {
            return None;
        }
        let url = Url::parse(value).ok()?;
        url.host_str()?;
        Some(Self(url))
    }

    pub fn address(&self) -> &str {
        self.0.as_str()
    }

    pub fn host(&self) -> &str {
        self.0.host_str().expect("WebLink requires a host")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileItem {
    path: PathBuf,
    kind: ItemKind,
}

impl FileItem {
    pub fn new(path: PathBuf, directory: bool) -> Self {
        let kind = if directory {
            ItemKind::Folder
        } else if is_image_path(&path) {
            ItemKind::Image
        } else {
            ItemKind::File
        };
        Self { path, kind }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn is_image_path(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "avif"
            | "bmp"
            | "gif"
            | "heic"
            | "heif"
            | "ico"
            | "jpeg"
            | "jpg"
            | "jxl"
            | "png"
            | "svg"
            | "tif"
            | "tiff"
            | "webp"
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ItemContent {
    File(FileItem),
    Link(WebLink),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShelfItem {
    id: ItemId,
    content: ItemContent,
}

impl ShelfItem {
    pub fn id(&self) -> ItemId {
        self.id
    }

    pub fn content(&self) -> &ItemContent {
        &self.content
    }

    pub fn kind(&self) -> ItemKind {
        match &self.content {
            ItemContent::File(file) => file.kind,
            ItemContent::Link(_) => ItemKind::Link,
        }
    }

    pub fn title(&self) -> String {
        match &self.content {
            ItemContent::File(file) => file
                .path
                .file_name()
                .unwrap_or(file.path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            ItemContent::Link(link) => link.host().to_owned(),
        }
    }
}

/// The session's collection. Ordering and identity are independent of the Windows UI.
#[derive(Default)]
pub struct Shelf {
    next_id: u64,
    items: Vec<ShelfItem>,
}

impl Shelf {
    pub fn items(&self) -> &[ShelfItem] {
        &self.items
    }

    pub fn add(&mut self, content: ItemContent) -> bool {
        if self
            .items
            .iter()
            .any(|item| same_source(&item.content, &content))
        {
            return false;
        }
        let id = ItemId(self.next_id);
        self.next_id += 1;
        self.items.push(ShelfItem { id, content });
        true
    }

    pub fn remove(&mut self, ids: &[ItemId]) {
        self.items.retain(|item| !ids.contains(&item.id));
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

fn same_source(left: &ItemContent, right: &ItemContent) -> bool {
    match (left, right) {
        (ItemContent::File(left), ItemContent::File(right)) => left.path == right.path,
        (ItemContent::Link(left), ItemContent::Link(right)) => left == right,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_deduplicates_links_and_keeps_the_order_of_arrival() {
        let mut shelf = Shelf::default();
        assert!(shelf.add(ItemContent::Link(
            WebLink::parse("HTTPS://ExAmple.org").unwrap()
        )));
        assert!(!shelf.add(ItemContent::Link(
            WebLink::parse("https://example.org/").unwrap()
        )));
        assert!(shelf.add(ItemContent::File(FileItem::new("foto.PNG".into(), false))));
        assert_eq!(shelf.items()[0].kind(), ItemKind::Link);
        assert_eq!(shelf.items()[1].kind(), ItemKind::Image);
        let previous = shelf.items()[0].id();
        shelf.clear();
        shelf.add(ItemContent::File(FileItem::new("Pasta".into(), true)));
        shelf.remove(&[previous]);
        assert_eq!(shelf.items()[0].kind(), ItemKind::Folder);
    }

    #[test]
    fn accepts_only_web_addresses_that_fit_on_one_line() {
        for input in [
            "javascript://example.org",
            "C:\\foto.png",
            "https://example.org/\r\nURL=https://other.test/",
            "mailto:example@example.org",
            "https:",
        ] {
            assert!(WebLink::parse(input).is_none(), "{input}");
        }
        assert_eq!(
            WebLink::parse("https://exemplo.org/ação")
                .unwrap()
                .address(),
            "https://exemplo.org/a%C3%A7%C3%A3o"
        );
    }
}
