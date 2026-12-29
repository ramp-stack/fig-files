use futures::FutureExt;
use pelican_chk::chk::{
    Action, Air, Context, Contract, Display, Get, Id, Image, Instance, InstanceWatch, Instances, Item,
    ListItem, Name, Outcome, Utility, ValidateFn, Value, Visual, WatchInstances,
    profile::{Block, Profile, ProfileVisibility, PublicProfile},
};
use prism::{air::{ContractDelivery, Metadata}, service::Service};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, cmp::Reverse, collections::{BTreeMap, BTreeSet}, fmt, rc::Rc};

use crate::FigFiles;

pub const MAX_FILE_SIZE: usize = 8 * 1024 * 1024;
pub const MAX_EDIT_TEXT: usize = 256 * 1024;
const MAX_TREE_ITEMS: usize = 128;
const MAX_TREE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TREE_DEPTH: usize = 32;
const MAX_SPACE_MEMBERS: usize = 128;
const MAX_SPACE_LINKS: usize = 16;

pub type EntryId = Id;

// Private files and shared shortcuts use the same tree operations.
#[derive(Clone)]
pub(crate) enum Library {
    Private(Instance<Vault>),
    Shared(Instance<SharedSpace>),
}

impl Library {
    pub(crate) fn source(&self, id: EntryId) -> FileSource {
        match self {
            Self::Private(_) => FileSource::Private(id),
            Self::Shared(space) => FileSource::Shared(space.id(), id),
        }
    }

    pub(crate) fn unavailable(body: &str) -> (String, Option<Utility>, Vec<Display>) {
        ("Item unavailable".into(), None, vec![Display::text(body)])
    }

    pub(crate) fn with_tree<R>(&self, f: impl FnOnce(&Vault, Option<&SharedSpace>) -> R) -> R {
        match self {
            Self::Private(vault) => f(&vault.pending(), None),
            Self::Shared(space) => {
                let state = space.pending();
                f(&state.tree, Some(&state))
            }
        }
    }

    pub(crate) fn watch(&self, air: &Air) -> InstanceWatch {
        match self {
            Self::Private(vault) => air.instances::<Vault>().watch_instances(vec![vault.id()]),
            Self::Shared(space) => SharedSpace::watch(air, Some(space.id())),
        }
    }

    pub(crate) fn rows(
        &self, air: &Air, location: &Location, scope: Option<EntryId>,
    ) -> Result<Vec<ListItem>, &'static str> {
        self.with_tree(|tree, shared| {
            if let Some(space) = shared {space.check_access(air.me())?;}
            let spaces = if shared.is_none() && !matches!(location, Location::Trash) {
                SharedSpace::list(air)
            } else {Vec::new()};

            if let Some(folder) = scope {
                let entry = tree.active(folder).ok().filter(|entry| entry.is_folder())
                    .ok_or("This folder is no longer available.")?;
                if let EntryKind::Shared {space, ..} = entry.kind
                    && !spaces.iter().any(|s| s.id() == space && s.pending().check_access(tree.owner).is_ok())
                {
                    return Err("This shared folder is syncing or unavailable.");
                }
            }
            Ok(tree.file_entries(&spaces, location, scope).into_iter()
                .map(|(entry, mount)| entry.file_row(self, location, mount)).collect())
        })
    }

    pub(crate) fn destinations(&self, id: EntryId) -> Vec<(Option<EntryId>, String)> {
        self.with_tree(|tree, shared| {
            let current = tree.get(id).and_then(|entry| entry.parent);
            let mut destinations = Vec::new();
            if shared.is_none() && current.is_some() {destinations.push((None, "Files".into()));}
            let mut folders: Vec<_> = tree.entries.values().filter(|entry| {
                matches!(entry.kind, EntryKind::Folder) && Some(entry.id) != current && entry.id != id
                    && !tree.is_trashed(entry.id) && !tree.is_descendant(entry.id, id)
            }).collect();
            folders.sort_by_cached_key(|entry| name_key(entry));
            for folder in folders {
                let parent = Some(folder.id);
                destinations.push((parent, tree.folder_path(parent, shared.is_none())));
            }
            destinations
        })
    }

    pub(crate) fn with_entry<R>(
        &self, me: Name, id: EntryId, trashed: bool, f: impl FnOnce(&Vault, Option<&SharedSpace>, &Entry) -> R,
    ) -> Result<R, &'static str> {
        self.with_tree(|tree, shared| {
            let entry = match shared {
                Some(space) => space.details_entry(me, id, trashed)?,
                None if tree.owner != me => return Err("This item belongs to another AirName."),
                None => tree.get(id).filter(|_| tree.is_trashed(id) == trashed).ok_or(
                    if trashed {"This item is no longer in Trash."} else {"This item was removed or moved to Trash."}
                )?,
            };
            Ok(f(tree, shared, entry))
        })
    }

    pub(crate) fn edit(&self, air: &Air, action: VaultAction) -> Result<(), String> {
        match self {
            Self::Private(vault) => Vault::send(&mut vault.clone(), action).map_err(|e| e.to_string()),
            Self::Shared(space) => SharedSpace::edit(air, &mut space.clone(), action).map_err(|e| e.to_string()),
        }.map(|_| ())
    }
}

#[derive(Clone, Debug)]
pub enum Location {Folder(Option<EntryId>), Trash, Search(String)}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryKind {
    Folder,
    File {blob: Id, size: u64, mime: String},
    Shared {space: Id, folder: bool},
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: EntryId,
    pub parent: Option<EntryId>,
    pub name: String,
    pub kind: EntryKind,
    pub created_at: u64,
    pub modified_at: u64,
    // Descendants inherit Trash status without losing their folder relationships.
    pub trashed_at: Option<u64>,
}

thread_local! {
    static FILE_ART: RefCell<BTreeMap<&'static str, Image>> = const { RefCell::new(BTreeMap::new()) };
}

impl Entry {
    pub(crate) fn new(id: EntryId, parent: Option<EntryId>, name: String, kind: EntryKind, now: u64) -> Self {
        Self {id, parent, name, kind, created_at: now, modified_at: now, trashed_at: None}
    }

    pub(crate) fn name_field(&self) -> Item {
        let label = if self.is_folder() {"Folder name"} else {"File name"};
        Item::Edit(Get::string(label, true, vec![], Some(Self::name_validator())), self.name.clone().into())
    }

    pub(crate) fn overview(&self, tree: &Vault, shared: bool, actions: Vec<(&str, Action)>) -> Display {
        let shortcut = matches!(self.kind, EntryKind::Shared {..});
        let kind = if shortcut {"Shared shortcut".into()} else {self.kind_label()};
        let path = tree.path(self.parent, Some(if shared {"Shared"} else {"Files"}));
        let access = if shared || shortcut {"Shared · Read and write"} else {"Only you"};
        let mut rows = vec![("Kind".into(), kind)];
        if !shortcut && self.is_folder() {
            let trashed = tree.is_trashed(self.id);
            let count = tree.entries.values().filter(|child| {
                child.parent == Some(self.id) && (trashed || !tree.is_trashed(child.id))
            }).count();
            rows.push(("Items".into(), count.to_string()));
        } else if !shortcut {
            rows.push(("Size".into(), format_size(self.size())));
        }
        rows.push(("Location".into(), path));
        rows.push(("Access".into(), access.into()));
        Display::table("Overview", rows, actions)
    }

    fn with_mount<R>(
        &self, spaces: &[Instance<SharedSpace>], me: Name, read: impl FnOnce(Id, &SharedSpace, &Entry) -> R,
    ) -> Option<R> {
        let EntryKind::Shared {space, ..} = self.kind else {return None;};
        let state = spaces.iter().find(|instance| instance.id() == space)?.pending();
        state.check_access(me).ok()?;
        Some(read(space, &state, state.tree.get(state.root)?))
    }

    // Show the live name and kind but keep the shortcut's private ID.
    pub(crate) fn display_entry(&self, spaces: &[Instance<SharedSpace>], me: Name) -> Entry {
        self.with_mount(spaces, me, |_, _, root| Entry {
            id: self.id, parent: self.parent, ..root.clone()
        }).unwrap_or_else(|| self.clone())
    }

    fn file_row(&self, library: &Library, location: &Location, mount: Option<Id>) -> ListItem {
        let subtitle = match library {
            Library::Shared(_) => match location {
                Location::Trash => "Removed for everyone".into(),
                Location::Search(_) => "Shared item".into(),
                Location::Folder(_) if self.is_folder() => "Shared folder".into(),
                Location::Folder(_) => format_size(self.size()),
            },
            Library::Private(_) if mount.is_some() || matches!(self.kind, EntryKind::Shared {..}) => {
                if self.is_folder() {"Shared folder · Can edit".into()} else {"Shared file · Can edit".into()}
            }
            Library::Private(_) if self.is_folder() => "Folder".into(),
            Library::Private(_) => format!("{} · {}", self.kind_label(), format_size(self.size())),
        };
        let (library, id) = (library.clone(), self.id);
        self.row(subtitle, Action::run("Open", move |ctx| Ok(Outcome::Open(match mount {
            Some(space) => FigFiles::open_shared(ctx, space, Some(id)),
            None => FigFiles::open_entry(ctx, library.clone(), id),
        }))))
    }

    pub(crate) fn row(&self, subtitle: String, action: Action) -> ListItem {
        let visual = self.image().map(Visual::Image).unwrap_or_else(|| Visual::Icon(self.icon().into()));
        ListItem {
            id: self.id, title: self.name.clone(), subtitle: Some(subtitle), secondary: None,
            visual: Some(visual), badge: false, flair: None, action: Some(action),
        }
    }

    pub fn name_validator() -> ValidateFn {
        Rc::new(|value| match value {
            Value::Text(name) => validate_name(name).map_err(|e| e.to_string()),
            _ => Err("Enter a name.".into()),
        })
    }

    pub fn art(&self) -> &'static str {
        if self.is_folder() {return "file-icons/folder";}
        match self.mime().split_once('/').map(|(kind, _)| kind) {
            Some("image") => "file-icons/image",
            Some("video") => "file-icons/video",
            Some("audio") => "file-icons/audio",
            _ if matches!(self.extension().as_str(), "zip" | "tar" | "gz" | "7z" | "rar") => "file-icons/archive",
            _ => "file-icons/document",
        }
    }

    pub fn image(&self) -> Option<Image> {
        let art = self.art();
        FILE_ART.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some(image) = cache.get(art) {return Some(image.clone());}
            let bytes: &[u8] = match art {
                "file-icons/folder" => include_bytes!("../resources/file-icons/folder.png"),
                "file-icons/image" => include_bytes!("../resources/file-icons/image.png"),
                "file-icons/video" => include_bytes!("../resources/file-icons/video.png"),
                "file-icons/audio" => include_bytes!("../resources/file-icons/audio.png"),
                "file-icons/archive" => include_bytes!("../resources/file-icons/archive.png"),
                _ => include_bytes!("../resources/file-icons/document.png"),
            };
            let image = Image::read(bytes).ok()?;
            cache.insert(art, image.clone());
            Some(image)
        })
    }

    pub fn icon(&self) -> &'static str {
        match self.art() {
            "file-icons/folder" => "home",
            "file-icons/image" => "photos",
            "file-icons/video" => "play",
            "file-icons/audio" => "microphone",
            _ => "credential",
        }
    }

    pub fn kind_label(&self) -> String {
        if self.is_folder() {"Folder".into()} else {self.mime().to_owned()}
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.kind, EntryKind::Folder | EntryKind::Shared {folder: true, ..})
    }

    pub fn size(&self) -> u64 {
        match self.kind {EntryKind::File {size, ..} => size, _ => 0}
    }

    pub fn mime(&self) -> &str {
        match &self.kind {
            EntryKind::Folder | EntryKind::Shared {folder: true, ..} => "inode/directory",
            EntryKind::File {mime, ..} => mime,
            EntryKind::Shared {folder: false, ..} => "application/octet-stream",
        }
    }

    pub fn extension(&self) -> String {
        self.name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default()
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vault {
    pub owner: Name,
    pub entries: BTreeMap<EntryId, Entry>,
}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub enum VaultAction {
    Create {id: EntryId, parent: Option<EntryId>, name: String, kind: EntryKind},
    Rename {id: EntryId, name: String},
    Move {id: EntryId, parent: Option<EntryId>},
    Trash(EntryId),
    Restore(EntryId),
    DeletePermanently(EntryId),
    PromoteShared {id: EntryId, space: Id, expected: Id},
    MountShared {space: Id, name: String, folder: bool},
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StorageError {
    Unauthorized, InvalidName, NameExists, MissingEntry, InvalidFolder, FolderCycle, InTrash, NotInTrash,
    NotAFile, FileTooLarge, ContentUnavailable, IdExists, Changed, SharedMount,
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unauthorized => "This library belongs to another identity.",
            Self::InvalidName => {
                "Use a name of 1–255 bytes without control characters or / \\ : * ? \" < > |."
            }
            Self::NameExists => "An item with this name already exists in that folder.",
            Self::MissingEntry => "This item no longer exists.",
            Self::InvalidFolder => "Choose an existing folder outside Trash.",
            Self::FolderCycle => "A folder cannot be moved into itself or one of its subfolders.",
            Self::InTrash => "Restore this item from Trash first.",
            Self::NotInTrash => "Move this item to Trash before removing it permanently.",
            Self::NotAFile => "Choose a file to export.",
            Self::FileTooLarge => "Files can be up to 8 MiB each.",
            Self::ContentUnavailable => {
                "This file's content is not available yet. Let AIR finish syncing and try again."
            }
            Self::IdExists => "This item already exists.",
            Self::Changed => "This item changed while sharing. Try sharing it again.",
            Self::SharedMount => "Open the shared item to change its contents. Nested shared items cannot be shared as a new folder.",
        })
    }
}

impl std::error::Error for StorageError {}

impl Contract for Vault {
    type Init = ();
    type Message = VaultAction;
    type Result = Result<EntryId, StorageError>;

    fn id() -> Id {Id::hash("org.ramp.fig-files.Vault.v2")}

    fn init(_: (), metadata: Metadata) -> Self {
        Self {owner: metadata.signer, entries: BTreeMap::new()}
    }

    fn apply(&mut self, message: VaultAction, metadata: Metadata) -> Self::Result {
        if metadata.signer != self.owner {return Err(StorageError::Unauthorized);}
        let now = metadata.timestamp / 1_000_000_000;
        match message {
            VaultAction::Create {id, parent, name, kind} => self.create(id, parent, name, kind, now),
            VaultAction::Rename {id, name} => {
                let entry = self.active(id)?;
                self.validate_destination(entry.parent, &name, Some(id))?;
                self.modified(id, now).name = name;
                Ok(id)
            }
            VaultAction::Move {id, parent} => {
                let entry = self.active(id)?;
                if parent.is_some_and(|p| p == id || self.is_descendant(p, id)) {
                    return Err(StorageError::FolderCycle);
                }
                self.validate_destination(parent, &entry.name, Some(id))?;
                self.modified(id, now).parent = parent;
                Ok(id)
            }
            VaultAction::Trash(id) => {
                self.active(id)?;
                self.modified(id, now).trashed_at = Some(now);
                Ok(id)
            }
            VaultAction::Restore(id) => self.restore_to(id, None, now),
            VaultAction::DeletePermanently(id) => {
                if self.get(id).is_none() {return Err(StorageError::MissingEntry);}
                if !self.is_trashed(id) {return Err(StorageError::NotInTrash);}
                let removed: BTreeSet<_> = self.subtree(id).map(|entry| entry.id).collect();
                self.entries.retain(|key, _| !removed.contains(key));
                Ok(id)
            }
            VaultAction::PromoteShared {id, space, expected} => self.promote(id, space, expected, now),
            VaultAction::MountShared {space, name, folder} => {
                if let Some(id) = self.shortcut(space) {
                    if self.is_trashed(id) {
                        let name = self.available_root_name(&self.entries[&id].name, folder)?;
                        let entry = self.modified(id, now);
                        entry.name = name;
                        entry.parent = None;
                        entry.trashed_at = None;
                    }
                    return Ok(id);
                }
                let id = shared_mount_id(space);
                if self.entries.contains_key(&id) {return Err(StorageError::IdExists);}
                let name = self.available_root_name(&name, folder)?;
                self.entries.insert(id, Entry::new(id, None, name, EntryKind::Shared {space, folder}, now));
                Ok(id)
            }
        }
    }
}

impl Vault {
    pub fn open(air: &Air) -> Instance<Self> {
        // Restore blobs alongside the index so contents can sync before preview.
        air.instances::<FileBlob>();
        air.instances::<Self>().create(())
    }

    pub(crate) fn send(vault: &mut Instance<Self>, action: VaultAction) -> Result<EntryId, StorageError> {
        let mut preview = vault.pending().clone();
        preview.apply(action.clone(), Metadata {signer: preview.owner, timestamp: 0, confirmed: false})?;
        vault.send(action).pending().clone()
    }

    pub fn import_file(
        air: &Air, vault: &mut Instance<Self>, parent: Option<EntryId>, name: &str, bytes: Vec<u8>,
    ) -> Result<EntryId, StorageError> {
        if bytes.len() > MAX_FILE_SIZE {return Err(StorageError::FileTooLarge);}
        let name = name.trim();
        vault.pending().validate_destination(parent, name, None)?;
        let size = bytes.len() as u64;
        let blob = air.instances::<FileBlob>().create(bytes).id();
        Self::send(vault, VaultAction::Create {
            id: Id::random(), parent, name: name.to_owned(),
            kind: EntryKind::File {blob, size, mime: mime_for_name(name).into()},
        })
    }

    pub fn read_file(air: &Air, entry: &Entry) -> Result<Vec<u8>, StorageError> {
        let EntryKind::File {blob, size, ..} = entry.kind else {return Err(StorageError::NotAFile);};
        let instance = air.instances::<FileBlob>().list().remove(&blob).ok_or(StorageError::ContentUnavailable)?;
        let content = instance.pending();
        if content.owner != air.me() || content.bytes.len() as u64 != size {
            return Err(StorageError::ContentUnavailable);
        }
        Ok(content.bytes.clone())
    }

    pub fn mount_shared(vault: &mut Instance<Self>, space: Id, name: &str, folder: bool) -> Result<EntryId, StorageError> {
        Self::send(vault, VaultAction::MountShared {space, name: name.into(), folder})
    }

    fn create(
        &mut self, id: EntryId, parent: Option<EntryId>, name: String, kind: EntryKind, now: u64,
    ) -> Result<EntryId, StorageError> {
        if self.entries.contains_key(&id) {return Err(StorageError::IdExists);}
        if matches!(kind, EntryKind::Shared {..}) {return Err(StorageError::SharedMount);}
        self.validate_destination(parent, &name, None)?;
        if let EntryKind::File {size, ..} = kind && size > MAX_FILE_SIZE as u64 {
            return Err(StorageError::FileTooLarge);
        }
        self.entries.insert(id, Entry::new(id, parent, name, kind, now));
        Ok(id)
    }

    fn modified(&mut self, id: EntryId, now: u64) -> &mut Entry {
        let entry = self.entries.get_mut(&id).unwrap();
        entry.modified_at = now;
        entry
    }

    fn promote(&mut self, id: EntryId, space: Id, expected: Id, now: u64) -> Result<EntryId, StorageError> {
        let folder = self.active(id)?.is_folder();
        let entries: Vec<_> = self.subtree(id).collect();
        if Self::fingerprint(&entries) != expected {
            return Err(StorageError::Changed);
        }

        // Replace live descendants with one shortcut. Keep private Trash detached from the share.
        let (mut removed, mut trash) = (BTreeSet::new(), BTreeSet::new());
        for entry in entries {
            if self.is_trashed(entry.id) {trash.insert(entry.id);}
            else if matches!(entry.kind, EntryKind::Shared {..}) {return Err(StorageError::SharedMount);}
            else if entry.id != id {removed.insert(entry.id);}
        }
        self.entries.retain(|key, entry| {
            if trash.contains(key) && entry.parent.is_some_and(|p| !trash.contains(&p)) {
                entry.parent = None;
            }
            !removed.contains(key)
        });
        self.modified(id, now).kind = EntryKind::Shared {space, folder};
        Ok(id)
    }

    pub(crate) fn shortcut(&self, space: Id) -> Option<EntryId> {
        self.entries.values().find_map(|entry| {
            matches!(entry.kind, EntryKind::Shared {space: existing, ..} if existing == space).then_some(entry.id)
        })
    }

    pub(crate) fn restore_to(
        &mut self, id: EntryId, root: Option<EntryId>, now: u64,
    ) -> Result<EntryId, StorageError> {
        let entry = self.get(id).ok_or(StorageError::MissingEntry)?;
        if !self.is_trashed(id) {return Err(StorageError::NotInTrash);}
        let parent = entry.parent.filter(|p| self.get(*p).is_some_and(Entry::is_folder) && !self.is_trashed(*p)).or(root);
        self.validate_destination(parent, &entry.name, Some(id))?;
        let entry = self.modified(id, now);
        entry.parent = parent;
        entry.trashed_at = None;
        Ok(id)
    }

    pub(crate) fn file_entries(
        &self, spaces: &[Instance<SharedSpace>], location: &Location, scope: Option<EntryId>,
    ) -> Vec<(Entry, Option<EntryId>)> {
        let mut rows = Vec::new();
        for entry in self.entries.values() {
            // A search scope can become shared while search is open. Include its children only.
            let is_scope = matches!(location, Location::Search(_)) && Some(entry.id) == scope;
            match location {
                Location::Trash => {
                    if self.is_trash_root(entry) {rows.push((entry.clone(), None));}
                    continue;
                }
                Location::Folder(parent) if entry.parent != *parent => continue,
                Location::Search(_) if !is_scope && scope.is_some_and(|id| !self.is_descendant(entry.id, id)) => continue,
                _ => {}
            }
            if self.is_trashed(entry.id) {continue;}
            let mounted = entry.with_mount(spaces, self.owner, |space, state, root| {
                if !is_scope {rows.push((root.clone(), Some(space)));}
                if matches!(location, Location::Search(_)) {
                    rows.extend(state.tree.entries.values()
                        .filter(|child| child.id != state.root && !state.tree.is_trashed(child.id))
                        .map(|child| (child.clone(), Some(space))));
                }
            });
            if mounted.is_none() && !is_scope {rows.push((entry.clone(), None));}
        }
        if let Location::Search(query) = location {
            let query = query.to_lowercase();
            let terms: Vec<_> = query.split_whitespace().collect();
            rows.retain(|(entry, _)| {
                let name = entry.name.to_lowercase();
                terms.iter().all(|term| name.contains(term))
            });
        }
        rows.sort_by_cached_key(|(entry, _)| name_key(entry));
        rows
    }

    fn subtree(&self, id: EntryId) -> impl Iterator<Item = &Entry> {
        self.entries.values().filter(move |entry| entry.id == id || self.is_descendant(entry.id, id))
    }

    // AIR replaces speculative timestamps during confirmation and replay.
    fn fingerprint(entries: &[&Entry]) -> Id {
        let items: Vec<_> = entries.iter().map(|e| {
            (e.id, e.parent, &e.name, &e.kind, e.trashed_at.is_some())
        }).collect();
        Id::hash(&("org.ramp.fig-files.subtree.v3", items))
    }

    pub fn subtree_fingerprint(&self, id: EntryId) -> Result<Id, StorageError> {
        self.active(id)?;
        Ok(Self::fingerprint(&self.subtree(id).collect::<Vec<_>>()))
    }

    fn available_root_name(&self, name: &str, folder: bool) -> Result<String, StorageError> {
        let split = name.rfind('.').filter(|&i| i != 0 && !folder).unwrap_or(name.len());
        let (stem, extension) = name.split_at(split);
        let extension = truncate_name(extension, 100);
        let mut candidate = name.to_owned();
        for index in 2..=self.entries.len().saturating_add(3) {
            match self.validate_destination(None, &candidate, None) {
                Ok(()) => return Ok(candidate),
                Err(StorageError::NameExists) => {}
                Err(error) => return Err(error),
            }
            let suffix = format!(" ({index})");
            let stem = truncate_name(stem, 255 - suffix.len() - extension.len());
            let stem = if stem.is_empty() {"Received"} else {stem};
            candidate = format!("{stem}{suffix}{extension}");
        }
        Err(StorageError::NameExists)
    }

    pub fn get(&self, id: EntryId) -> Option<&Entry> {self.entries.get(&id)}

    pub(crate) fn active(&self, id: EntryId) -> Result<&Entry, StorageError> {
        let entry = self.get(id).ok_or(StorageError::MissingEntry)?;
        if self.is_trashed(id) {return Err(StorageError::InTrash);}
        Ok(entry)
    }

    pub fn validate_destination(
        &self, parent: Option<EntryId>, name: &str, except: Option<EntryId>,
    ) -> Result<(), StorageError> {
        validate_name(name)?;
        if let Some(parent) = parent
            && !matches!(self.active(parent).map(|e| &e.kind), Ok(EntryKind::Folder))
        {
            return Err(StorageError::InvalidFolder);
        }
        let normalized = name.to_lowercase();
        if self.entries.values().any(|e| {
            Some(e.id) != except && e.parent == parent && e.name.to_lowercase() == normalized && !self.is_trashed(e.id)
        }) {
            return Err(StorageError::NameExists);
        }
        Ok(())
    }

    // An incomplete or cyclic path ends with a missing entry and stays hidden.
    fn ancestors(&self, mut cursor: Option<EntryId>) -> impl Iterator<Item = (EntryId, Option<&Entry>)> {
        let mut seen = BTreeSet::new();
        std::iter::from_fn(move || {
            let id = cursor?;
            let entry = self.get(id).filter(|_| seen.insert(id));
            cursor = entry.and_then(|e| e.parent);
            Some((id, entry))
        })
    }

    pub fn is_trashed(&self, id: EntryId) -> bool {
        self.ancestors(Some(id)).any(|(_, entry)| entry.is_none_or(|e| e.trashed_at.is_some()))
    }

    pub fn is_descendant(&self, child: EntryId, ancestor: EntryId) -> bool {
        self.ancestors(self.get(child).and_then(|e| e.parent)).any(|(id, _)| id == ancestor)
    }

    pub(crate) fn shareable(&self, spaces: &[Instance<SharedSpace>]) -> Vec<(String, Entry)> {
        let mut entries: Vec<_> = self.entries.values().filter(|e| !self.is_trashed(e.id))
            .map(|e| (self.folder_path(e.parent, true), e.display_entry(spaces, self.owner))).collect();
        entries.sort_by_cached_key(|(path, entry)| (format!("{path} / {}", entry.name).to_lowercase(), entry.id));
        entries
    }

    fn is_trash_root(&self, entry: &Entry) -> bool {
        entry.trashed_at.is_some() && entry.parent.is_none_or(|parent| !self.is_trashed(parent))
    }

    pub(crate) fn folder_path(&self, parent: Option<EntryId>, private: bool) -> String {
        self.path(parent, private.then_some("Files"))
    }

    pub(crate) fn folder_totals(&self, id: EntryId) -> (usize, u64) {
        self.subtree(id).filter(|entry| !self.is_trashed(entry.id))
            .fold((0, 0), |(count, bytes), entry| (count + 1, bytes + entry.size()))
    }

    fn path<'a>(&'a self, parent: Option<EntryId>, root: Option<&'a str>) -> String {
        let mut result: Vec<_> = self.ancestors(parent)
            .filter_map(|(_, entry)| Some(entry?.name.as_str())).collect();
        result.extend(root);
        result.reverse();
        result.join(" / ")
    }
}

fn truncate_name(value: &str, max: usize) -> &str {
    let mut end = value.len().min(max);
    while !value.is_char_boundary(end) {end -= 1;}
    value[..end].trim_end_matches(|c: char| c == '.' || c.is_whitespace())
}

pub fn shared_mount_id(space: Id) -> EntryId {
    Id::hash(&("org.ramp.fig-files.SharedMount.v2", space))
}

pub(crate) fn valid_file(size: u64, mime: &str) -> bool {
    size <= MAX_FILE_SIZE as u64 && mime.len() <= 255 && !mime.chars().any(char::is_control)
}

fn name_key(entry: &Entry) -> (bool, String, EntryId) {
    (!entry.is_folder(), entry.name.to_lowercase(), entry.id)
}

pub fn validate_name(name: &str) -> Result<(), StorageError> {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if name.is_empty() || name.len() > 255 || name != name.trim() || name.ends_with('.') || reserved
        || name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return Err(StorageError::InvalidName);
    }
    Ok(())
}

// Keep immutable file bytes outside the index watched by Files.
#[derive(Clone, Hash, Serialize, Deserialize)]
pub struct FileBlob {
    pub owner: Name,
    pub bytes: Vec<u8>,
}
impl fmt::Debug for FileBlob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileBlob").field("owner", &self.owner).field("size", &self.bytes.len()).finish()
    }
}

impl Contract for FileBlob {
    type Init = Vec<u8>;
    type Message = ();
    type Result = ();

    fn id() -> Id {Id::hash("org.ramp.fig-files.FileBlob.v2")}

    fn init(bytes: Vec<u8>, metadata: Metadata) -> Self {Self {owner: metadata.signer, bytes}}

    fn apply(&mut self, _: (), _: Metadata) {}
}

pub fn mime_for_name(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "txt" | "md" | "rs" | "py" | "js" | "ts" | "toml" | "yaml" | "yml" | "log" => "text/plain",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "csv" => "text/csv",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "heic" => "image/heic",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

// A share owns a single live tree. Its file bytes and conflicts stay on the shared channel.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemberStatus {Invited, Active}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub struct SharedInit {
    pub nonce: Id,
    pub root: EntryId,
    pub items: Vec<Entry>,
}
#[derive(Clone, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictVersion {
    pub id: Id,
    pub bytes: Vec<u8>,
    pub author: Name,
    pub timestamp: u64,
}
impl fmt::Debug for ConflictVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConflictVersion").field("id", &self.id)
            .field("size", &self.bytes.len()).field("author", &self.author).finish()
    }
}

#[derive(Clone, Hash, Serialize, Deserialize)]
struct SharedFile {
    bytes: Vec<u8>,
    author: Name,
    conflicts: Vec<ConflictVersion>,
}

#[derive(Clone, Hash, Serialize, Deserialize)]
pub struct SharedSpace {
    pub owner: Name,
    pub created_at: u64,
    pub root: EntryId,
    pub tree: Vault,
    pub members: BTreeMap<Name, MemberStatus>,
    ready: bool,
    contents: BTreeMap<EntryId, SharedFile>,
    link_tokens: BTreeSet<Id>,
}

impl fmt::Debug for SharedSpace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedSpace").field("owner", &self.owner).field("root", &self.root)
            .field("tree", &self.tree).field("members", &self.members).field("ready", &self.ready).finish()
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplaceOutcome {Updated, SavedConflict(Id)}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionResult {Unit, Entry(EntryId), Replace(ReplaceOutcome)}

#[derive(Clone, Hash, Serialize, Deserialize)]
pub enum SharedAction {
    Upload {id: EntryId, bytes: Vec<u8>},
    Activate,
    Grant(Name),
    Join,
    Edit(VaultAction),
    Import {id: EntryId, parent: EntryId, name: String, mime: String, bytes: Vec<u8>},
    Replace {id: EntryId, expected: Id, version: Id, bytes: Vec<u8>},
    Resolve {id: EntryId, conflict: Id, expected: Id},
    DiscardConflict {id: EntryId, conflict: Id},
    EnableLink(Id),
    JoinLink(Id),
}

// Keep file bytes and bearer tokens out of logs.
impl fmt::Debug for SharedAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Upload {..} => "Upload", Self::Activate => "Activate", Self::Grant(_) => "Grant",
            Self::Join => "Join", Self::Edit(_) => "Edit", Self::Import {..} => "Import",
            Self::Replace {..} => "Replace", Self::Resolve {..} => "Resolve",
            Self::DiscardConflict {..} => "DiscardConflict", Self::EnableLink(_) => "EnableLink",
            Self::JoinLink(_) => "JoinLink",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CollaborationError {
    Storage(StorageError), Unauthorized, OwnName, NotReady, InvalidSpace, TooLarge,
    RootOperation, MissingConflict, ContentMismatch, Draft(DraftError),
    TooManyMembers, InvalidLink, TooManyLinks,
}

impl From<StorageError> for CollaborationError {
    fn from(error: StorageError) -> Self {Self::Storage(error)}
}

impl fmt::Display for CollaborationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(error) => error.fmt(f),
            Self::Draft(error) => error.fmt(f),
            Self::Unauthorized => f.write_str("Join this shared item before making changes. Only invited members can join."),
            Self::OwnName => f.write_str("Enter someone else's AirName."),
            Self::NotReady => f.write_str("This shared item is still syncing. Try again shortly."),
            Self::InvalidSpace => f.write_str("This shared item has an invalid file tree."),
            Self::TooLarge => f.write_str("Shared items support 128 entries and saved conflicts, 32 MiB total, files up to 8 MiB, and 32 folder levels. Discard saved edits or remove unused files first."),
            Self::RootOperation => f.write_str("The shared root cannot be moved or deleted here. Remove its shortcut from your own Files instead."),
            Self::MissingConflict => f.write_str("This saved conflict has already been resolved or removed."),
            Self::ContentMismatch => f.write_str("The file contents do not match this shared item."),
            Self::TooManyMembers => f.write_str("A shared item can include up to 128 people, including you. Select fewer new contacts."),
            Self::InvalidLink => f.write_str("This sharing link is invalid. Ask for a new link."),
            Self::TooManyLinks => f.write_str("This item already has sharing links. Use an existing link."),
        }
    }
}

impl Contract for SharedSpace {
    type Init = SharedInit;
    type Message = SharedAction;
    type Result = Result<ActionResult, CollaborationError>;

    fn id() -> Id {Id::hash("org.ramp.fig-files.SharedSpace.v2")}

    fn init(init: SharedInit, metadata: Metadata) -> Self {
        let owner = metadata.signer;
        let mut entries = BTreeMap::new();
        // Duplicate IDs invalidate the whole manifest.
        if init.items.into_iter().any(|entry| entries.insert(entry.id, entry).is_some()) {
            entries.clear();
        }
        Self {
            owner, created_at: metadata.timestamp / 1_000_000_000, root: init.root, tree: Vault {owner, entries},
            members: BTreeMap::from([(owner, MemberStatus::Active)]), ready: false,
            contents: BTreeMap::new(), link_tokens: BTreeSet::new(),
        }
    }

    fn apply(&mut self, action: SharedAction, metadata: Metadata) -> Self::Result {
        let (next, result) = self.preview_action(action, metadata)?;
        *self = next;
        Ok(result)
    }
}

impl SharedSpace {
    pub(crate) fn list_items(air: &Air) -> Vec<ListItem> {
        let mut spaces = Self::list(air);
        spaces.sort_by_cached_key(|space| Reverse(space.pending().created_at));
        spaces.into_iter().filter_map(|instance| {
            let space = instance.pending();
            if space.members.get(&air.me()) != Some(&MemberStatus::Active) {return None;}
            let id = instance.id();
            let status = if space.validated_readiness().ok()? {"Read & write"} else {"Syncing"};
            let mut row = space.tree.get(space.root)?.row(status.into(), Action::run("Open", move |ctx| {
                Ok(Outcome::Open(FigFiles::open_shared(ctx, id, None)))
            }));
            row.id = id;
            Some(row)
        }).collect()
    }

    fn preview_action(
        &self, action: SharedAction, metadata: Metadata,
    ) -> Result<(Self, ActionResult), CollaborationError> {
        self.validate()?;
        let mut next = self.clone();
        let result = next.apply_inner(action, metadata)?;
        next.validate()?;
        Ok((next, result))
    }

    pub fn title(&self) -> &str {
        self.tree.get(self.root).map(|entry| entry.name.as_str()).unwrap_or("Invalid shared item")
    }

    pub fn is_folder(&self) -> bool {self.tree.get(self.root).is_some_and(Entry::is_folder)}

    pub fn is_ready(&self) -> bool {self.ready && self.validate().is_ok()}

    pub(crate) fn watch(air: &Air, space: Option<Id>) -> InstanceWatch {
        (air.instances::<Self>().boxed(), Some(Rc::new(move |instance| {
            if space.is_some_and(|id| instance.id() != id) {return None;}
            let pending = instance.pending();
            let state = pending.value().downcast_ref::<Self>()?;
            Some(if space.is_some() {state.detail_revision()} else {state.list_revision()})
        })))
    }

    // List changes don't require hashing the shared file bodies.
    pub(crate) fn list_revision(&self) -> Id {
        Id::hash(&(self.owner, self.created_at, self.root, self.tree.get(self.root), &self.members, self.ready))
    }

    pub(crate) fn detail_revision(&self) -> Id {
        let conflicts: Vec<_> = self.contents.iter()
            .flat_map(|(file, data)| data.conflicts.iter().map(move |version| (file, version.id))).collect();
        Id::hash(&(self.root, &self.tree, &self.members, self.ready, conflicts))
    }

    pub(crate) fn check_access(&self, user: Name) -> Result<(), &'static str> {
        if !self.is_ready() {return Err("This shared item is still syncing or could not be read.");}
        if !self.can_write(user) {return Err("This shared item is unavailable for this AirName.");}
        Ok(())
    }

    pub(crate) fn details_entry(&self, user: Name, id: EntryId, trashed: bool) -> Result<&Entry, &'static str> {
        self.check_access(user)?;
        let entry = self.tree.get(id).ok_or("This item was removed.")?;
        if self.tree.is_trashed(id) != trashed {
            return Err(if trashed {"This item has been restored."} else {"This item was moved to Shared Trash."});
        }
        Ok(entry)
    }

    pub(crate) fn root_shortcut(air: &Air, space: Id) -> Option<(Instance<Vault>, EntryId)> {
        let me = air.me();
        air.instances::<Vault>().list().into_values().find_map(|vault| {
            let state = vault.pending();
            if state.owner != me {return None;}
            let id = state.shortcut(space).filter(|id| !state.is_trashed(*id))?;
            drop(state);
            Some((vault, id))
        })
    }

    pub(crate) fn editable_text(&self, id: EntryId) -> Option<&str> {
        let bytes = self.file_bytes(id).ok()?;
        if bytes.len() > MAX_EDIT_TEXT || bytes.contains(&0) {return None;}
        std::str::from_utf8(bytes).ok()
    }

    pub(crate) fn submit_edit(
        ctx: &Context, mut space: Instance<Self>, id: EntryId, expected: Id, bytes: Vec<u8>,
    ) -> Result<Outcome, String> {
        let result = Self::replace_file(&ctx.air(), &mut space, id, expected, bytes).map_err(|e| e.to_string())?;
        Ok(Outcome::Open(match result {
            ReplaceOutcome::Updated => FigFiles::open_entry(ctx, Library::Shared(space), id),
            ReplaceOutcome::SavedConflict(_) => FigFiles::conflicts_page(ctx, space, id),
        }))
    }

    pub(crate) fn detail_items(&self, space: &Instance<Self>, entry: &Entry) -> Vec<Item> {
        let id = entry.id;
        let mut items = Vec::new();
        if self.is_folder() {
            items.push(Item::Display(Display::text(format!(
                "Share gives read and write access to the entire folder “{}”.", self.title(),
            ))));
        }
        items.push(Item::Display(Display::text(if id == self.root {
            "Move and Delete affect only your Files shortcut. Renaming affects everyone."
        } else {
            "Renaming, moving, or deleting this item affects everyone with access."
        })));
        if entry.is_folder() {return items;}

        let conflicts = self.conflicts(id).len();
        if conflicts > 0 {
            let reviewing = space.clone();
            items.push(Item::Display(Display::data(
                "Edits to review", format!("{conflicts} simultaneous edits kept safely"),
                vec![("info", Action::run("Edits to review", move |ctx| {
                    Ok(Outcome::Open(FigFiles::conflicts_page(ctx, reviewing.clone(), id)))
                }))],
            )));
        }
        let mut actions = Vec::new();
        if self.editable_text(id).is_some() {
            let editing = space.clone();
            actions.push(("edit", Action::run("Edit text", move |_| {
                Ok(Outcome::Open(FigFiles::edit_text(editing.clone(), id)))
            })));
        }
        actions.push(("up", Action::open("Replace file", "up", FigFiles::replace_shared_file(space.id(), id))));
        items.push(Item::Display(Display::data("File contents", "Changes apply to everyone with access.", actions)));
        items
    }

    pub(crate) fn validated_readiness(&self) -> Result<bool, CollaborationError> {
        self.validate().map(|_| self.ready)
    }

    pub fn can_write(&self, name: Name) -> bool {
        self.ready && self.members.get(&name) == Some(&MemberStatus::Active)
    }

    pub(crate) fn validated_link(&self, token: Id) -> Result<bool, CollaborationError> {
        Ok(self.validated_readiness()? && self.link_tokens.contains(&token))
    }

    pub fn conflicts(&self, id: EntryId) -> &[ConflictVersion] {
        self.contents.get(&id).map_or(&[], |file| file.conflicts.as_slice())
    }

    pub fn content_hash(&self, id: EntryId) -> Result<Id, CollaborationError> {
        match self.tree.active(id)?.kind {
            EntryKind::File {blob, ..} => Ok(blob),
            _ => Err(StorageError::NotAFile.into()),
        }
    }

    // Read after validating the current entry, without hashing the whole share twice.
    pub(crate) fn file_bytes(&self, id: EntryId) -> Result<&[u8], CollaborationError> {
        self.contents.get(&id).map(|file| file.bytes.as_slice()).ok_or(CollaborationError::NotReady)
    }

    pub fn list(air: &Air) -> Vec<Instance<Self>> {
        air.instances::<Self>().list().into_values().collect()
    }

    pub fn validate(&self) -> Result<(), CollaborationError> {
        use CollaborationError::{ContentMismatch, InvalidSpace, TooLarge};

        let root = self.tree.get(self.root).ok_or(InvalidSpace)?;
        if self.tree.owner != self.owner || root.parent.is_some() || root.trashed_at.is_some()
            || self.members.get(&self.owner) != Some(&MemberStatus::Active)
            || self.members.len() > MAX_SPACE_MEMBERS || self.link_tokens.len() > MAX_SPACE_LINKS
        {
            return Err(InvalidSpace);
        }
        let conflicts: usize = self.contents.values().map(|file| file.conflicts.len()).sum();
        if self.tree.entries.len() + conflicts > MAX_TREE_ITEMS {return Err(TooLarge);}

        let mut total = 0u64;
        let mut names = BTreeSet::new();
        for (id, entry) in &self.tree.entries {
            validate_name(&entry.name)?;
            if *id != entry.id {return Err(InvalidSpace);}
            let mut parent = entry;
            let mut trashed = entry.trashed_at.is_some();
            let mut seen = BTreeSet::new();
            while parent.id != self.root {
                if !seen.insert(parent.id) {return Err(InvalidSpace);}
                parent = parent.parent.and_then(|id| self.tree.get(id)).ok_or(InvalidSpace)?;
                if !matches!(parent.kind, EntryKind::Folder) {return Err(InvalidSpace);}
                if seen.len() >= MAX_TREE_DEPTH {return Err(TooLarge);}
                trashed |= parent.trashed_at.is_some();
            }
            if !trashed && !names.insert((entry.parent, entry.name.to_lowercase())) {
                return Err(StorageError::NameExists.into());
            }
            match &entry.kind {
                EntryKind::Folder if self.contents.contains_key(id) => return Err(InvalidSpace),
                EntryKind::Folder => {}
                EntryKind::Shared {..} => return Err(StorageError::SharedMount.into()),
                EntryKind::File {blob, size, mime} => {
                    if !valid_file(*size, mime) {return Err(TooLarge);}
                    total += *size;
                    match self.contents.get(id) {
                        Some(file) if file.bytes.len() as u64 == *size && Id::hash(&file.bytes) == *blob => {}
                        None if !self.ready => {}
                        _ => return Err(ContentMismatch),
                    }
                }
            }
        }

        if self.contents.keys().any(|id| self.tree.get(*id).is_none()) {return Err(InvalidSpace);}
        let mut version_ids = BTreeSet::new();
        for file in self.contents.values() {
            for version in &file.conflicts {
                if !version_ids.insert(version.id) || version.bytes.len() > MAX_FILE_SIZE {
                    return Err(InvalidSpace);
                }
                total += version.bytes.len() as u64;
            }
        }
        if total > MAX_TREE_BYTES {return Err(TooLarge);}
        Ok(())
    }

    fn apply_inner(&mut self, action: SharedAction, metadata: Metadata) -> Result<ActionResult, CollaborationError> {
        use CollaborationError::{ContentMismatch, NotReady, Unauthorized};

        let (signer, timestamp) = (metadata.signer, metadata.timestamp / 1_000_000_000);
        match action {
            SharedAction::Upload {id, bytes} => {
                if signer != self.owner || self.ready {return Err(Unauthorized);}
                let Some(EntryKind::File {blob, size, ..}) = self.tree.get(id).map(|e| &e.kind) else {
                    return Err(StorageError::NotAFile.into());
                };
                if bytes.len() as u64 != *size || Id::hash(&bytes) != *blob {return Err(ContentMismatch);}
                self.contents.insert(id, SharedFile {bytes, author: signer, conflicts: vec![]});
            }
            SharedAction::Activate => {
                if signer != self.owner {return Err(Unauthorized);}
                self.ready = true;
            }
            SharedAction::Grant(recipient) => {
                self.authorize(signer)?;
                if recipient == signer {return Err(CollaborationError::OwnName);}
                if !self.can_write(recipient) {self.members.insert(recipient, MemberStatus::Invited);}
            }
            SharedAction::Join => {
                if !self.ready {return Err(NotReady);}
                if !self.members.contains_key(&signer) {return Err(Unauthorized);}
                self.members.insert(signer, MemberStatus::Active);
            }
            SharedAction::EnableLink(token) => {
                self.authorize(signer)?;
                if !self.link_tokens.contains(&token) && self.link_tokens.len() >= MAX_SPACE_LINKS {
                    return Err(CollaborationError::TooManyLinks);
                }
                self.link_tokens.insert(token);
            }
            SharedAction::JoinLink(token) => {
                if !self.ready {return Err(NotReady);}
                if !self.link_tokens.contains(&token) {return Err(CollaborationError::InvalidLink);}
                if !self.members.contains_key(&signer) && self.members.len() >= MAX_SPACE_MEMBERS {
                    return Err(CollaborationError::TooManyMembers);
                }
                self.members.insert(signer, MemberStatus::Active);
            }
            SharedAction::Edit(action) => {
                self.authorize(signer)?;
                let id = self.edit_tree(action, Metadata {signer: self.owner, ..metadata})?;
                return Ok(ActionResult::Entry(id));
            }
            SharedAction::Import {id, parent, name, mime, bytes} => {
                self.authorize(signer)?;
                if bytes.len() > MAX_FILE_SIZE {return Err(StorageError::FileTooLarge.into());}
                let kind = EntryKind::File {blob: Id::hash(&bytes), size: bytes.len() as u64, mime};
                self.tree.apply(
                    VaultAction::Create {id, parent: Some(parent), name, kind},
                    Metadata {signer: self.owner, ..metadata},
                )?;
                self.contents.insert(id, SharedFile {bytes, author: signer, conflicts: vec![]});
                return Ok(ActionResult::Entry(id));
            }
            SharedAction::Replace {id, expected, version, bytes} => {
                self.authorize(signer)?;
                if bytes.len() > MAX_FILE_SIZE {return Err(StorageError::FileTooLarge.into());}
                let current = self.content_hash(id)?;
                if current == expected || current == Id::hash(&bytes) {
                    self.update_file(id, bytes, timestamp, signer);
                    return Ok(ActionResult::Replace(ReplaceOutcome::Updated));
                }

                let versions = &mut self.contents.get_mut(&id).ok_or(NotReady)?.conflicts;
                if let Some(existing) = versions.iter().find(|value| value.id == version) {
                    if existing.bytes != bytes || existing.author != signer {return Err(ContentMismatch);}
                } else {
                    versions.push(ConflictVersion {id: version, bytes, author: signer, timestamp});
                }
                return Ok(ActionResult::Replace(ReplaceOutcome::SavedConflict(version)));
            }
            SharedAction::Resolve {id, conflict, expected} => {
                self.authorize(signer)?;
                let index = self.conflict_index(id, conflict)?;
                if self.content_hash(id)? != expected {
                    return Ok(ActionResult::Replace(ReplaceOutcome::SavedConflict(conflict)));
                }
                let file = self.contents.get_mut(&id).ok_or(NotReady)?;
                let version = file.conflicts.remove(index);
                if file.bytes != version.bytes {
                    file.conflicts.push(ConflictVersion {
                        id: Id::hash(&("displaced shared edit", id, conflict, expected, signer, metadata.timestamp)),
                        bytes: std::mem::take(&mut file.bytes), author: file.author,
                        timestamp: self.tree.entries[&id].modified_at,
                    });
                }
                self.update_file(id, version.bytes, timestamp, signer);
                return Ok(ActionResult::Replace(ReplaceOutcome::Updated));
            }
            SharedAction::DiscardConflict {id, conflict} => {
                self.authorize(signer)?;
                let index = self.conflict_index(id, conflict)?;
                self.contents.get_mut(&id).ok_or(NotReady)?.conflicts.remove(index);
            }
        }
        Ok(ActionResult::Unit)
    }

    fn edit_tree(&mut self, action: VaultAction, metadata: Metadata) -> Result<EntryId, CollaborationError> {
        use VaultAction::{Create, DeletePermanently, Move, Rename, Restore, Trash};

        match &action {
            Create {kind: EntryKind::Folder, parent: Some(_), ..} | Rename {..} => {}
            Move {id, parent: Some(_)} | Trash(id) | Restore(id) | DeletePermanently(id) if *id != self.root => {}
            Move {..} | Trash(_) | Restore(_) | DeletePermanently(_) => return Err(CollaborationError::RootOperation),
            _ => return Err(CollaborationError::InvalidSpace),
        }
        if let Restore(id) = action {
            return Ok(self.tree.restore_to(id, Some(self.root), metadata.timestamp / 1_000_000_000)?);
        }
        let delete = matches!(action, DeletePermanently(_));
        let id = self.tree.apply(action, metadata)?;
        if delete {
            self.contents.retain(|id, _| self.tree.entries.contains_key(id));
        }
        Ok(id)
    }

    fn conflict_index(&self, file: EntryId, conflict: Id) -> Result<usize, CollaborationError> {
        self.conflicts(file).iter().position(|version| version.id == conflict).ok_or(CollaborationError::MissingConflict)
    }

    fn authorize(&self, signer: Name) -> Result<(), CollaborationError> {
        if !self.ready {return Err(CollaborationError::NotReady);}
        if !self.can_write(signer) {return Err(CollaborationError::Unauthorized);}
        Ok(())
    }

    fn update_file(&mut self, id: EntryId, bytes: Vec<u8>, timestamp: u64, author: Name) {
        let entry = self.tree.entries.get_mut(&id).unwrap();
        let EntryKind::File {blob, size, ..} = &mut entry.kind else {unreachable!()};
        *blob = Id::hash(&bytes);
        *size = bytes.len() as u64;
        entry.modified_at = timestamp;
        let file = self.contents.get_mut(&id).unwrap();
        file.bytes = bytes;
        file.author = author;
    }

    pub fn get(air: &Air, id: Id) -> Result<Instance<Self>, CollaborationError> {
        air.instances::<Self>().list().remove(&id).ok_or(CollaborationError::NotReady)
    }

    pub fn enable_link(air: &Air, space: &mut Instance<Self>) -> Result<Id, CollaborationError> {
        let snapshot = space.pending();
        snapshot.validate()?;
        snapshot.authorize(air.me())?;
        if let Some(token) = snapshot.link_tokens.first() {return Ok(*token);}
        drop(snapshot);
        let token = Id::random();
        dispatch(air, space, SharedAction::EnableLink(token))?;
        Ok(token)
    }

    pub(crate) fn edit(
        air: &Air, space: &mut Instance<Self>, action: VaultAction,
    ) -> Result<EntryId, CollaborationError> {
        match dispatch(air, space, SharedAction::Edit(action))? {
            ActionResult::Entry(id) => Ok(id),
            _ => Err(CollaborationError::InvalidSpace),
        }
    }

    pub fn import_file(
        air: &Air, space: &mut Instance<Self>, parent: EntryId, name: &str, bytes: Vec<u8>,
    ) -> Result<EntryId, CollaborationError> {
        let action = SharedAction::Import {
            id: Id::random(), parent, name: name.trim().into(), mime: mime_for_name(name).into(), bytes,
        };
        match dispatch(air, space, action)? {
            ActionResult::Entry(id) => Ok(id),
            _ => Err(CollaborationError::InvalidSpace),
        }
    }

    pub fn replace_file(
        air: &Air, space: &mut Instance<Self>, id: EntryId, expected: Id, bytes: Vec<u8>,
    ) -> Result<ReplaceOutcome, CollaborationError> {
        // Check capacity before saving a private draft. Keep it if AIR later rejects the write.
        let snapshot = space.pending();
        snapshot.preview_action(SharedAction::Replace {
            id, expected, version: Id::random(), bytes: bytes.clone(),
        }, pending_metadata(air))?;
        let name = snapshot.tree.get(id).ok_or(StorageError::MissingEntry)?.name.clone();
        drop(snapshot);
        let draft = EditDraft::save(air, space.id(), id, &name, expected, bytes.clone())
            .map_err(CollaborationError::Draft)?;
        let action = SharedAction::Replace {id, expected, version: draft.id(), bytes};
        match space.send(action).pending().clone()? {
            ActionResult::Replace(result) => Ok(result),
            _ => Err(CollaborationError::InvalidSpace),
        }
    }

    pub fn resolve_conflict(
        air: &Air, space: &mut Instance<Self>, id: EntryId, conflict: Id, expected: Id,
    ) -> Result<ReplaceOutcome, CollaborationError> {
        match dispatch(air, space, SharedAction::Resolve {id, conflict, expected})? {
            ActionResult::Replace(result) => Ok(result),
            _ => Err(CollaborationError::InvalidSpace),
        }
    }

    pub fn discard_conflict(
        air: &Air, space: &mut Instance<Self>, id: EntryId, conflict: Id,
    ) -> Result<(), CollaborationError> {
        dispatch(air, space, SharedAction::DiscardConflict {id, conflict})?;
        Ok(())
    }
}

fn pending_metadata(air: &Air) -> Metadata {
    Metadata {signer: air.me(), timestamp: 0, confirmed: false}
}

fn dispatch(
    air: &Air, space: &mut Instance<SharedSpace>, action: SharedAction,
) -> Result<ActionResult, CollaborationError> {
    space.pending().preview_action(action.clone(), pending_metadata(air))?;
    space.send(action).pending().clone()
}

fn promote(air: &Air, vault: &mut Instance<Vault>, id: EntryId) -> Result<Instance<SharedSpace>, CollaborationError> {
    let snapshot = vault.pending();
    if snapshot.owner != air.me() {return Err(CollaborationError::Unauthorized);}
    if let EntryKind::Shared {space, ..} = snapshot.active(id)?.kind {return SharedSpace::get(air, space);}
    let expected = snapshot.subtree_fingerprint(id)?;
    let (mut items, mut payloads) = (Vec::new(), Vec::new());
    let mut total_bytes = 0u64;
    for source in snapshot.subtree(id).filter(|entry| !snapshot.is_trashed(entry.id)) {
        if items.len() >= MAX_TREE_ITEMS {return Err(CollaborationError::TooLarge);}
        let mut entry = source.clone();
        if entry.id == id {entry.parent = None;}
        match &mut entry.kind {
            EntryKind::Folder => {}
            EntryKind::File {blob, size, ..} => {
                total_bytes = total_bytes.saturating_add(*size);
                if total_bytes > MAX_TREE_BYTES {return Err(CollaborationError::TooLarge);}
                let bytes = Vault::read_file(air, source)?;
                *blob = Id::hash(&bytes);
                payloads.push((entry.id, bytes));
            }
            EntryKind::Shared {..} => return Err(StorageError::SharedMount.into()),
        }
        items.push(entry);
    }
    drop(snapshot);

    let init = SharedInit {nonce: Id::random(), root: id, items};
    SharedSpace::init(init.clone(), pending_metadata(air)).validate()?;
    let mut space = air.instances::<SharedSpace>().create(init);
    for (id, bytes) in payloads {
        dispatch(air, &mut space, SharedAction::Upload {id, bytes})?;
    }
    dispatch(air, &mut space, SharedAction::Activate)?;
    Vault::send(vault, VaultAction::PromoteShared {id, space: space.id(), expected})?;
    Ok(space)
}

// Private drafts must survive a rejected shared write.
#[derive(Clone, Hash, Serialize, Deserialize)]
pub struct DraftInit {
    pub nonce: Id,
    pub space: Id,
    pub file: EntryId,
    pub name: String,
    pub expected: Id,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for DraftInit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DraftInit").field("space", &self.space).field("file", &self.file)
            .field("size", &self.bytes.len()).finish_non_exhaustive()
    }
}

#[derive(Clone, Hash, Serialize, Deserialize)]
pub struct EditDraft {
    pub owner: Name,
    pub space: Id,
    pub file: EntryId,
    pub name: String,
    pub expected: Id,
    pub bytes: Vec<u8>,
    pub created_at: u64,
    pub resolved: bool,
}

impl fmt::Debug for EditDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditDraft").field("owner", &self.owner).field("space", &self.space)
            .field("file", &self.file).field("size", &self.bytes.len())
            .field("created_at", &self.created_at).field("resolved", &self.resolved).finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Hash, Serialize, Deserialize)]
pub enum DraftAction {Resolve}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftError {Unauthorized, Invalid(StorageError), Missing}

impl fmt::Display for DraftError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthorized => f.write_str("This saved edit belongs to another identity."),
            Self::Invalid(error) => error.fmt(f),
            Self::Missing => f.write_str("This saved edit is not available yet."),
        }
    }
}

impl Contract for EditDraft {
    type Init = DraftInit;
    type Message = DraftAction;
    type Result = Result<(), DraftError>;

    fn id() -> Id {Id::hash("org.ramp.fig-files.Drafts.v2")}

    fn init(init: DraftInit, metadata: Metadata) -> Self {
        let DraftInit {space, file, name, expected, bytes, ..} = init;
        Self {
            owner: metadata.signer, space, file, name, expected, bytes,
            created_at: metadata.timestamp / 1_000_000_000, resolved: false,
        }
    }

    fn apply(&mut self, DraftAction::Resolve: DraftAction, metadata: Metadata) -> Self::Result {
        self.check_owner(metadata.signer)?;
        self.resolved = true;
        Ok(())
    }
}

impl EditDraft {
    pub fn save(
        air: &Air, space: Id, file: EntryId, name: &str, expected: Id, bytes: Vec<u8>,
    ) -> Result<Instance<Self>, DraftError> {
        validate_payload(name, &bytes)?;
        Ok(air.instances::<Self>().create(DraftInit {
            nonce: Id::random(), space, file, name: name.into(), expected, bytes,
        }))
    }

    pub fn get(air: &Air, id: Id) -> Result<Instance<Self>, DraftError> {
        let draft = air.instances::<Self>().list().remove(&id).ok_or(DraftError::Missing)?;
        draft.pending().check_owner(air.me())?;
        Ok(draft)
    }

    pub fn resolve(draft: &mut Instance<Self>) -> Result<(), DraftError> {
        draft.send(DraftAction::Resolve).pending().clone()
    }

    pub(crate) fn list_items(air: &Air) -> Vec<ListItem> {
        let mut drafts: Vec<_> = air.instances::<Self>().list().into_values()
            .filter(|draft| draft.pending().available_to(air.me())).collect();
        drafts.sort_by_cached_key(|draft| (Reverse(draft.pending().created_at), draft.id()));
        drafts.into_iter().map(|draft| {
            let state = draft.pending();
            let open = draft.clone();
            ListItem {
                id: draft.id(), title: state.name.clone(),
                subtitle: Some(format!("{} · Private saved edit", format_size(state.bytes.len() as u64))),
                secondary: None, visual: Some(Visual::Icon("file".into())), badge: false, flair: None,
                action: Some(Action::run("Saved edit", move |ctx| Ok(Outcome::Open(FigFiles::draft_page(ctx, open.clone()))))),
            }
        }).collect()
    }

    pub fn validate(&self) -> Result<(), DraftError> {validate_payload(&self.name, &self.bytes)}

    fn check_owner(&self, me: Name) -> Result<(), DraftError> {
        if self.owner != me {return Err(DraftError::Unauthorized);}
        self.validate()
    }

    pub(crate) fn available_to(&self, me: Name) -> bool {!self.resolved && self.check_owner(me).is_ok()}

    pub(crate) fn retry(ctx: &Context, mut draft: Instance<Self>) -> Result<ReplaceOutcome, String> {
        let air = ctx.air();
        let saved = draft.pending();
        if !saved.available_to(air.me()) {return Err("This saved edit is no longer available.".into());}
        let mut space = SharedSpace::get(&air, saved.space).map_err(|error| error.to_string())?;
        let (file, expected, bytes) = (saved.file, saved.expected, saved.bytes.clone());
        drop(saved);
        let result = SharedSpace::replace_file(&air, &mut space, file, expected, bytes)
            .map_err(|error| format!("Saved edit kept. {error}"))?;
        // The replacement created its own private recovery draft.
        Self::resolve(&mut draft).map_err(|error| error.to_string())?;
        Ok(result)
    }
}

fn validate_payload(name: &str, bytes: &[u8]) -> Result<(), DraftError> {
    validate_name(name).map_err(DraftError::Invalid)?;
    if bytes.len() > MAX_FILE_SIZE {return Err(DraftError::Invalid(StorageError::FileTooLarge));}
    Ok(())
}

const BASE: &str = "https://therampstack.com/fig-files/invite.html";
pub(crate) const LINK_ACCESS: &str =
    "Anyone with this link can read and edit this file or folder, and share the link with others.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invitation {Contact(Name), File(FileInvitation)}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileInvitation {
    pub publisher: Name,
    pub space: Id,
    pub token: Id,
}

impl fmt::Debug for FileInvitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileInvitation").field("publisher", &self.publisher)
            .field("space", &self.space).finish_non_exhaustive()
    }
}

impl Invitation {
    pub(crate) fn url(self) -> String {
        match self {
            Self::Contact(name) => format!("{BASE}#contact={name}"),
            Self::File(FileInvitation {publisher, space, token}) => format!("{BASE}#file={publisher}.{space}.{token}"),
        }
    }

    pub(crate) fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let ((kind, value), separator) = if let Some(path) = input.strip_prefix("fig-files://") {
            (path.split_once('/')?, '/')
        } else {
            let (base, fragment) = input.split_once('#')?;
            if !matches!(base, BASE | "https://www.therampstack.com/fig-files/invite.html") {return None;}
            (fragment.split_once('=')?, '.')
        };
        match kind {
            "contact" => canonical_name(value).map(Self::Contact),
            "file" => {
                let (publisher, ids) = value.split_once(separator)?;
                let (space, token) = ids.split_once(separator)?;
                if !lowercase_hex(space, 64) || !lowercase_hex(token, 64) {return None;}
                Some(Self::File(FileInvitation {
                    publisher: canonical_name(publisher)?, space: space.parse().ok()?, token: token.parse().ok()?,
                }))
            }
            _ => None,
        }
    }
}

fn lowercase_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn canonical_name(value: &str) -> Option<Name> {
    if !lowercase_hex(value, 66) {return None;}
    let name: Name = value.parse().ok()?;
    (name.to_string() == value).then_some(name)
}

pub(crate) fn contact_name(input: &str) -> Option<Name> {
    match Invitation::parse(input) {
        Some(Invitation::Contact(name)) => Some(name),
        _ => canonical_name(input.trim()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileSource {Private(EntryId), Shared(Id, EntryId)}

impl FileSource {
    pub(crate) fn resolve(self, air: &Air) -> Result<(Library, EntryId), String> {
        match self {
            Self::Private(id) => Ok((Library::Private(Vault::open(air)), id)),
            Self::Shared(space, id) => SharedSpace::get(air, space)
                .map(|space| (Library::Shared(space), id)).map_err(|e| e.to_string()),
        }
    }

    // Sharing a child grants access to its entire shared root.
    pub(crate) fn details(self, air: &Air) -> Option<(String, bool)> {
        let (library, id) = self.resolve(air).ok()?;
        library.with_tree(|tree, shared| {
            let entry = tree.active(shared.map_or(id, |space| space.root)).ok()?;
            Some((entry.name.clone(), entry.is_folder()))
        })
    }

    fn shared_space(self, air: &Air) -> Result<Instance<SharedSpace>, CollaborationError> {
        match self {
            Self::Private(id) => promote(air, &mut Vault::open(air), id),
            Self::Shared(space, _) => SharedSpace::get(air, space),
        }
    }

    pub(crate) fn prepare(self, air: &Air) -> Result<FileInvitation, String> {
        let mut space = self.shared_space(air).map_err(|e| e.to_string())?;
        let token = SharedSpace::enable_link(air, &mut space).map_err(|e| e.to_string())?;
        Ok(FileInvitation {publisher: air.me(), space: space.id(), token})
    }

    pub(crate) fn share_with(self, ctx: &Context, names: Vec<Name>) -> Result<Instance<SharedSpace>, String> {
        let air = ctx.air();
        let names: BTreeSet<_> = names.into_iter().collect();
        if names.is_empty() {return Err("Choose at least one contact.".into());}
        if names.len() >= MAX_SPACE_MEMBERS {return Err(CollaborationError::TooManyMembers.to_string());}
        for &name in &names {
            Profile::validate_contact(ctx, name)?;
            if Block::blocked(&air, air.me(), name) {return Err("Unblock this contact before sharing.".into());}
        }

        // Validate the full selection before granting access to anyone.
        let mut space = self.shared_space(&air).map_err(|e| e.to_string())?;
        {
            let state = space.pending();
            state.check_access(air.me())?;
            let added = names.iter().filter(|&name| !state.members.contains_key(name)).count();
            if state.members.len() + added > MAX_SPACE_MEMBERS {
                return Err(CollaborationError::TooManyMembers.to_string());
            }
        }
        let total = names.len();
        for (sent, name) in names.into_iter().enumerate() {
            if let Err(error) = dispatch(&air, &mut space, SharedAction::Grant(name)) {
                return Err(format!("Queued invitations for {sent} of {total} contacts. {error}"));
            }
            space.share(name);
            if ctx.accounts.visibility() == ProfileVisibility::Public {PublicProfile::share_with(&air, name);}
        }
        Ok(space)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum Purpose {Publish, Join}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum Status {Pending, Ready, Joined, Failed(String)}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub(crate) struct LinkJob {
    pub owner: Name,
    pub invitation: FileInvitation,
    pub purpose: Purpose,
    pub status: Status,
}

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
pub(crate) enum JobAction {Retry, Complete(Result<(), String>)}

impl Contract for LinkJob {
    type Init = (FileInvitation, Purpose);
    type Message = JobAction;
    type Result = Result<(), &'static str>;

    fn id() -> Id {Id::hash("org.ramp.fig-files.InvitationDelivery.v2")}

    fn init((invitation, purpose): Self::Init, metadata: Metadata) -> Self {
        Self {owner: metadata.signer, invitation, purpose, status: Status::Pending}
    }

    fn apply(&mut self, action: JobAction, metadata: Metadata) -> Self::Result {
        if metadata.signer != self.owner {return Err("This invitation request belongs to another AirName.");}
        self.status = match (&self.status, action) {
            (Status::Failed(_), JobAction::Retry) => Status::Pending,
            (Status::Pending, JobAction::Complete(Err(error))) => Status::Failed(error),
            (Status::Pending, JobAction::Complete(Ok(()))) => match self.purpose {
                Purpose::Publish => Status::Ready,
                Purpose::Join => Status::Joined,
            },
            _ => return Ok(()),
        };
        Ok(())
    }
}

impl LinkJob {
    // Reuse the same job on restart. Only an explicit request can retry a failed job.
    pub(crate) fn request(air: &Air, invitation: FileInvitation, purpose: Purpose) -> Instance<LinkJob> {
        let mut job = air.instances::<LinkJob>().create((invitation, purpose));
        if matches!(job.pending().status, Status::Failed(_)) {job.send(JobAction::Retry);}
        air.start::<DeliverLink>(job.clone());
        job
    }
}

impl FileInvitation {
    fn authorized(self, space: &SharedSpace) -> Result<bool, String> {
        let enabled = space.validated_link(self.token).map_err(|error| error.to_string())?;
        Ok(enabled && space.can_write(self.publisher))
    }

    async fn publish(self, air: &Air) -> Result<(), String> {
        if self.publisher != air.me() {return Err("Create this invitation using your own AirName.".into());}
        let mut space = SharedSpace::get(air, self.space).map_err(|error| error.to_string())?;
        // A pending read on the same cursor could consume a new confirmation.
        let local = space.clone();
        loop {
            if publication_ready(space.confirmed().as_deref(), &local.pending(), self)? {break;}
            space.next_snapshot().await;
        }
        ContractDelivery::publish(space, self.publisher, self.token).await;
        Ok(())
    }

    async fn join(self, air: &Air) -> Result<(), String> {
        let mut space = ContractDelivery::receive_contract::<SharedSpace>(
            air.clone(), self.publisher, self.token, self.space,
        ).await;
        // Cached state may predate EnableLink. Wait for the signed join to replay before mounting.
        while space.confirmed().is_none() {space.next_snapshot().await;}
        space.send(SharedAction::JoinLink(self.token)).confirmed().await.map_err(|error| error.to_string())?;
        let state = space.confirmed().ok_or("The shared item is still syncing.")?;
        let (title, folder) = mount_details(&state, self, air.me())?;
        drop(state);
        Vault::mount_shared(&mut Vault::open(air), space.id(), &title, folder)
            .map_err(|error| error.to_string())?;
        Ok(())
    }
}

fn publication_ready(
    confirmed: Option<&SharedSpace>, pending: &SharedSpace, invitation: FileInvitation,
) -> Result<bool, String> {
    let queued = invitation.authorized(pending)?;
    let Some(confirmed) = confirmed else {return Ok(false);};
    if invitation.authorized(confirmed)? {return Ok(true);}
    if queued || !confirmed.is_ready() {return Ok(false);}
    Err("This invitation is no longer available.".into())
}

fn mount_details(confirmed: &SharedSpace, invitation: FileInvitation, me: Name) -> Result<(String, bool), String> {
    if !invitation.authorized(confirmed)? || !confirmed.can_write(me) {
        return Err("Joining this shared item was not confirmed.".into());
    }
    Ok((confirmed.title().to_owned(), confirmed.is_folder()))
}

// Start one worker per channel, including deliveries resumed after a restart.
pub(crate) struct Inbox {
    air: Air,
    spaces: Instances<SharedSpace>,
    jobs: Instances<LinkJob>,
}

pub(crate) enum Incoming {Share(Instance<SharedSpace>), Link(Instance<LinkJob>)}

impl Service for Inbox {
    type Init = ();
    type Predicate = Incoming;

    async fn init(air: Air, _: ()) -> Self {
        let mut inbox = Self {spaces: air.instances(), jobs: air.instances(), air};
        for space in inbox.spaces.list().into_values() {inbox.handle(Incoming::Share(space)).await;}
        for job in inbox.jobs.list().into_values() {inbox.handle(Incoming::Link(job)).await;}
        inbox
    }

    async fn predicate(&mut self) -> Incoming {
        futures::select! {
            space = self.spaces.next().fuse() => Incoming::Share(space),
            job = self.jobs.next().fuse() => Incoming::Link(job),
        }
    }

    async fn handle(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Share(space) => self.air.start::<DirectShare>(space),
            Incoming::Link(job) if job.pending().owner == self.air.me() => self.air.start::<DeliverLink>(job),
            Incoming::Link(_) => {}
        }
    }
}

pub(crate) struct DeliverLink {
    air: Air,
    job: Instance<LinkJob>,
}

impl Service for DeliverLink {
    type Init = Instance<LinkJob>;
    type Predicate = (FileInvitation, Purpose);

    async fn init(air: Air, job: Self::Init) -> Self {Self {air, job}}

    async fn predicate(&mut self) -> Self::Predicate {
        loop {
            {
                let job = self.job.pending();
                if job.owner == self.air.me() && job.status == Status::Pending {
                    return (job.invitation, job.purpose);
                }
            }
            self.job.next_snapshot().await;
        }
    }

    async fn handle(&mut self, (invitation, purpose): Self::Predicate) {
        let result = match purpose {
            Purpose::Publish => invitation.publish(&self.air).await,
            Purpose::Join => invitation.join(&self.air).await,
        };
        self.job.send(JobAction::Complete(result));
    }
}

// The channel can arrive before the grant. Follow each one's confirmations independently.
pub(crate) struct DirectShare {
    air: Air,
    space: Instance<SharedSpace>,
}

impl Service for DirectShare {
    type Init = Instance<SharedSpace>;
    type Predicate = ();

    async fn init(air: Air, mut space: Self::Init) -> Self {
        let _ = receive(&air, &mut space).await;
        Self {air, space}
    }

    async fn predicate(&mut self) {self.space.next_snapshot().await;}

    async fn handle(&mut self, _: ()) {let _ = receive(&self.air, &mut self.space).await;}
}

pub(crate) async fn receive(air: &Air, space: &mut Instance<SharedSpace>) -> Result<(), CollaborationError> {
    let me = air.me();
    {
        let Some(state) = space.confirmed() else {return Ok(());};
        // Observe pending membership on another cursor to preserve new confirmations.
        let invited = Some(&MemberStatus::Invited);
        if state.owner == me || state.members.get(&me) != invited
            || space.clone().pending().members.get(&me) != invited
            || Block::blocked(air, me, state.owner) || Block::blocked(air, state.owner, me)
            || !state.is_ready() {return Ok(());}
    }
    space.send(SharedAction::Join).confirmed().await?;
    let state = space.confirmed().ok_or(CollaborationError::NotReady)?;
    if !state.can_write(me) {return Err(CollaborationError::Unauthorized);}

    // Replaying a grant must never restore a shortcut the user trashed.
    let mut vault = Vault::open(air);
    if vault.pending().shortcut(space.id()).is_none() {
        Vault::mount_shared(&mut vault, space.id(), state.title(), state.is_folder())?;
    }
    Ok(())
}

// CHK profiles are the contact list, including collaborators on shared items.
impl SharedSpace {
    fn peers(&self, me: Name) -> impl Iterator<Item = Name> + '_ {
        let joined = self.members.get(&me) == Some(&MemberStatus::Active);
        self.members.iter().filter_map(move |(&name, &status)| {
            (joined && name != me && (me == self.owner || status == MemberStatus::Active)).then_some(name)
        })
    }

    pub(crate) fn sync_profiles(ctx: &Context) {
        let air = ctx.air();
        let me = air.me();
        let mut known: BTreeSet<_> = air.instances::<Profile>().list().into_values()
            .map(|instance| instance.pending().name).collect();
        for instance in Self::list(&air) {
            let space = instance.pending();
            let missing: Vec<_> = space.peers(me).filter(|name| !known.contains(name)).collect();
            if missing.is_empty() || !space.is_ready() {continue;}
            for name in missing {
                Profile::open(&air, name);
                known.insert(name);
            }
        }
    }

    pub(crate) fn contact_history(ctx: &Context, name: Name) -> Display {
        let air = ctx.air();
        let me = air.me();
        let mut rows: Vec<_> = Self::list(&air).into_iter().filter_map(|instance| {
            let space = instance.pending();
            if !space.peers(me).any(|peer| peer == name) || !space.is_ready() {return None;}
            let label = if name == space.owner {"Shared with you · Joined"}
                else if me != space.owner {"Shared together · Joined"}
                else if space.can_write(name) {"Shared by you · Joined"}
                else {"Shared by you · Invited"};
            let id = instance.id();
            let date = space.tree.entries.values().map(|e| e.modified_at).fold(space.created_at, u64::max);
            let mut item = space.tree.get(space.root)?.row(label.into(), Action::run("Open", move |ctx| {
                Ok(Outcome::Open(FigFiles::open_shared(ctx, id, None)))
            }));
            item.id = id;
            Some((Reverse(date), item))
        }).collect();
        rows.sort_by_key(|(date, _)| *date);
        Display::data_list("Sharing history", "", rows.into_iter().map(|(_, row)| row).collect(), vec![])
    }
}

pub(crate) fn save_contact(ctx: &Context, name: Name) -> Result<(), String> {
    Profile::validate_contact(ctx, name)?;
    Profile::open(&ctx.air(), name);
    Ok(())
}

pub(crate) fn contact_item(ctx: &Context, name: Name) -> ListItem {
    ListItem {
        id: Id::hash(&name), title: Profile::get(ctx, name).username, subtitle: Some(Profile::short_name(name)),
        secondary: None, visual: Some(Visual::Identity(name)), badge: false, flair: None, action: None,
    }
}

pub(crate) fn airname_item(name: Name, role: &str) -> Display {
    let text = name.to_string();
    Display::data(role, text.clone(), vec![("copy", Action::copy_text(text))])
}

pub(crate) fn contact_identity(name: Name, share: bool) -> Display {
    let text = name.to_string();
    let mut actions = vec![
        ("copy", Action::copy_text(text.clone())),
        ("qr_code", Action::open("Display QR code", "qr_code", FigFiles::share_identity(name))),
    ];
    if share {actions.push(("send", Action::share_text(Invitation::Contact(name).url())));}
    Display::data("AirName", text, actions)
}

// Profile equality can compare shared avatars without hashing pixels on every tab switch.
pub(crate) fn watch_profiles<C: Contract + Clone + Eq>(
    profiles: Instances<C>, include: impl Fn(&C) -> bool + 'static,
) -> InstanceWatch {
    let previous = RefCell::new(BTreeMap::<Id, (C, Id)>::new());
    (profiles.boxed(), Some(Rc::new(move |instance| {
        let id = instance.id();
        let pending = instance.pending();
        let profile = pending.value().downcast_ref::<C>()?;
        if !include(profile) {return None;}
        let mut previous = previous.borrow_mut();
        if let Some((old, revision)) = previous.get(&id) && old == profile {return Some(*revision);}
        let revision = Id::random();
        previous.insert(id, (profile.clone(), revision));
        Some(revision)
    })))
}
