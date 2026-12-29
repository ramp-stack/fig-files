use pelican_chk::chk::{*, profile::{Block, Profile, PublicProfile}};
use std::{cell::{OnceCell, RefCell}, collections::HashMap, rc::Rc};

mod air;
mod preview;

use crate::air::{
    EditDraft, Entry, EntryId, EntryKind, FileSource, Inbox, Invitation, Library, LinkJob, Location,
    MemberStatus, Purpose, ReplaceOutcome, SharedSpace, Status, Vault, VaultAction, LINK_ACCESS,
    MAX_EDIT_TEXT, format_size,
};

type WatchSource = (Box<dyn DynInstances>, Option<InstanceSnapshotFn>);

pelican_chk::run!(FigFiles);

#[derive(Default)]
pub struct FigFiles {
    roots: OnceCell<Vec<Root>>,
}

impl App for FigFiles {
    fn name() -> String {"Fig Files".into()}

    fn appearance() -> Appearance {Appearance::Dark(Color::from_hex("#c5ed4b", 255))}

    fn roots(&self, ctx: &Context) -> Vec<Root> {
        self.roots.get_or_init(|| {
            let air = ctx.air();
            let files = Library::Private(Vault::open(&air));
            air.instances::<SharedSpace>();
            air.instances::<EditDraft>();
            air.start::<Inbox>(());
            vec![
                Root::general("Files", "home", false, FigFiles::files(ctx, files.clone(), Location::Folder(None))),
                Root::general("Shared", "send", false, FigFiles::sharing(ctx)),
                Root::general("Contacts", "group", false, FigFiles::contacts(ctx)),
                Root::general("Trash", "delete", false, FigFiles::files(ctx, files, Location::Trash)),
                Root::identity("Profile", air.me(), false, FigFiles::edit_profile(ctx, air.me())),
            ]
        }).clone()
    }

    fn open_link(&self, url: &str) -> Option<Action> {
        let invitation = Invitation::parse(url)?;
        Some(Action::run("Open invitation", move |ctx| {
            Ok(Outcome::Open(FigFiles::open_invitation(ctx, invitation)))
        }))
    }
}

impl FigFiles {
    // CHK also renders lists for badges. Keep a separate watch cursor for that cached content.
    fn live_list(
        primary: Option<Action>, secondary: Option<Action>,
        sources: Vec<WatchSource>, render: impl Fn(&Context) -> (String, Option<Utility>, Vec<Display>) + 'static,
    ) -> Activity {
        let cursors = RefCell::new(sources.iter().cloned()
            .map(|(catalog, snapshot)| (catalog, snapshot, HashMap::new())).collect::<Vec<_>>());
        let last = RefCell::new(None);
        Activity::view(primary, secondary, Some(sources), move |ctx| {
            let mut last = last.borrow_mut();
            if Context::refresh_instances(&mut cursors.borrow_mut()) {*last = None;}
            last.get_or_insert_with(|| render(ctx)).clone()
        })
    }

    fn prompt(title: &str, body: Vec<Display>, primary: Action, secondary: Option<Action>) -> Activity {
        let title = title.to_owned();
        Activity::view(Some(primary), secondary, None, move |_| (title.clone(), None, body.clone()))
    }

    fn message(title: &str, body: &str) -> Activity {
        Self::prompt(title, vec![Display::text(body)], Action::Done, None)
    }

    fn files(ctx: &Context, library: Library, location: Location) -> Activity {
        let air = ctx.air();
        let private = matches!(library, Library::Private(_));
        let trash = matches!(location, Location::Trash);
        let (parent, upload, new_folder) = match location {
            Location::Folder(id) => {
                let folder = Action::open("New folder", "add", Self::new_folder(library.clone(), id));
                (id, Some(library.upload(id)), Some(folder))
            }
            _ => (None, None, None),
        };
        let mut sources = vec![library.watch(&air)];
        if private && !trash {sources.push(SharedSpace::watch(&air, None));}
        let search = library.clone();
        let utility = (!trash).then(|| ("search".into(), Action::run("Search", move |_| {
            Ok(Outcome::Open(FigFiles::search_files(search.clone(), parent)))
        }), false));
        let root = private && matches!(location, Location::Folder(None));
        let render = move |ctx: &Context| {
            let rows = match library.rows(&ctx.air(), &location, None) {
                Ok(rows) => rows,
                Err(message) => return Library::unavailable(message),
            };
            let Some(id) = parent else {
                let (title, empty) = match (trash, private) {
                    (true, true) => ("Trash", "Trash is empty."),
                    (true, false) => ("Shared Trash", "Trash is empty."),
                    _ => ("Files", "No files yet."),
                };
                return (title.into(), utility.clone(), vec![Display::list(rows, Some(empty.into()))]);
            };
            library.with_tree(|tree, shared| {
                let Ok(folder) = tree.active(id) else {return Library::unavailable("This folder was removed.");};
                let title = folder.name.clone();
                if let EntryKind::Shared {space, ..} = folder.kind {
                    return (title, utility.clone(), vec![Display::data(
                        "Shared folder", "Open the latest contents with everyone.",
                        vec![("forward", Action::run("Open shared folder", move |ctx| {
                            Ok(Outcome::Open(FigFiles::open_shared(ctx, space, None)))
                        }))],
                    )]);
                }
                let details = library.clone();
                let mut body = vec![
                    Display::text(tree.folder_path(parent, private)),
                    Display::list(rows, Some("This folder is empty.".into())),
                    Display::data("Folder details", "Share and manage this folder", vec![
                        ("info", Action::run("Folder details", move |ctx| {
                            Ok(Outcome::Open(FigFiles::file_info(ctx, details.clone(), id, None)))
                        })),
                    ]),
                ];
                if let Some(space) = shared {
                    if id == space.root {
                        let trash = FigFiles::files(ctx, library.clone(), Location::Trash);
                        body.push(Display::data("Shared Trash", "Restore items removed by collaborators", vec![
                            ("delete", Action::open("Shared Trash", "delete", trash)),
                        ]));
                    }
                    let (count, bytes) = tree.folder_totals(id);
                    body.push(Display::text(format!("{count} items · {} in this shared folder", format_size(bytes))));
                }
                (title, utility.clone(), body)
            })
        };
        if root {FigFiles::live_list(upload, new_folder, sources, render)}
        else {Activity::view(upload, new_folder, Some(sources), render)}
    }

    fn new_folder(library: Library, parent: Option<EntryId>) -> Activity {
        let field = Get::string("Folder name", true, vec![], Some(Entry::name_validator()));
        Activity::form(Get::steps("New folder".into(), vec![field], None), "Create", move |ctx, values| {
            let [Value::String(name)] = values else {return Err("Enter a folder name.".into());};
            let id = Id::random();
            library.edit(&ctx.air(), VaultAction::Create {
                id, parent, name: name.trim().into(), kind: EntryKind::Folder,
            })?;
            Ok(Outcome::Open(Self::files(ctx, library.clone(), Location::Folder(Some(id)))))
        })
    }

    fn open_entry(ctx: &Context, library: Library, id: EntryId) -> Activity {
        let item = library.with_tree(|tree, shared| {
            // The shared manifest can arrive before the file bytes.
            if shared.is_some_and(|space| space.members.get(&ctx.air().me()) != Some(&MemberStatus::Active)) {
                return None;
            }
            Some((tree.get(id)?.kind.clone(), tree.is_trashed(id)))
        });
        match item {
            Some((_, true)) => Self::trash_info(ctx, library, id),
            Some((EntryKind::Folder, _)) => Self::files(ctx, library, Location::Folder(Some(id))),
            Some((EntryKind::File {..}, _)) => Self::preview(ctx, library, id),
            Some((EntryKind::Shared {space, ..}, _)) if matches!(library, Library::Private(_)) => {
                Self::open_shared(ctx, space, None)
            }
            _ => Self::message("Item unavailable", "This item is no longer available."),
        }
    }

    fn file_info(
        ctx: &Context, library: Library, id: EntryId, pages: Option<(preview::PageControl, usize)>,
    ) -> Activity {
        let Some((folder, trashed)) = library.with_tree(|tree, _| {
            Some((tree.get(id)?.is_folder(), tree.is_trashed(id)))
        }) else {return Self::message("Item removed", "This item is no longer available.");};
        if trashed {return Self::trash_info(ctx, library, id);}

        let source = library.source(id);
        let (moving, deleting, editing) = (library.clone(), library.clone(), library.clone());
        let mut actions = vec![
            ("send", Action::run("Share", move |ctx| Ok(Outcome::Open(Self::recipients(ctx, source))))),
            ("forward", Action::run("Move", move |ctx| Ok(Outcome::Open(Self::move_file(ctx, moving.clone(), id))))),
            ("delete", Action::run("Delete", move |ctx| Ok(Outcome::Open(Self::delete_file(ctx, deleting.clone(), id, false))))),
        ];
        if !folder {
            actions.push(("down", Action::open("Export file", "down", Self::export_file(source))));
        }
        Activity::view_and_edit(
            if folder {"Folder details"} else {"File details"}, Some(vec![library.watch(&ctx.air())]),
            move |ctx| {
                let items = library.with_entry(ctx.air().me(), id, false, |tree, shared, entry| {
                    if let EntryKind::Shared {space, ..} = entry.kind {
                        return vec![Item::Display(Display::data("Shared item", "Open the latest contents with everyone.", vec![
                            ("forward", Action::run("Open shared item", move |ctx| {
                                Ok(Outcome::Open(Self::open_shared(ctx, space, None)))
                            })),
                        ]))];
                    }
                    let mut items = vec![
                        entry.name_field(),
                        Item::Display(entry.overview(tree, shared.is_some(), actions.clone())),
                    ];
                    if let Some((control, count)) = &pages {
                        let picker = Self::page_selector(control.clone(), *count);
                        items.push(Item::Display(Display::data(
                            "PDF pages", format!("Page {} of {count}", control.page() + 1),
                            vec![("forward", Action::open("PDF pages", "forward", picker))],
                        )));
                    }
                    if let (Library::Shared(space), Some(state)) = (&library, shared) {
                        items.extend(state.detail_items(space, entry));
                    }
                    items
                });
                (None, items.unwrap_or_else(|message| vec![Item::Display(Display::text(message))]))
            },
            move |ctx, values| {
                let [Value::String(name)] = values else {return Err("Enter a name.".into());};
                if let Library::Private(vault) = &editing
                    && vault.pending().get(id).is_some_and(|e| matches!(e.kind, EntryKind::Shared {..}))
                {
                    return Err("Open the shared item to rename it.".into());
                }
                editing.edit(&ctx.air(), VaultAction::Rename {id, name: name.trim().into()})
            },
        )
    }

    fn trash_info(ctx: &Context, library: Library, id: EntryId) -> Activity {
        let shared = matches!(library, Library::Shared(_));
        let (restore, delete, title, text, icon) = if shared {
            ("Restore for everyone", "Delete for everyone", "Restored for everyone",
                "The item is back in the shared folder.", "folder")
        } else {
            ("Restore", "Delete", "Restored", "The item is back in your library.", "home")
        };
        let (restoring, deleting) = (library.clone(), library.clone());
        let remove = Action::run(delete, move |ctx| Ok(Outcome::Open(Self::delete_file(ctx, deleting.clone(), id, true))));
        Activity::view(
            Some(Action::run(restore, move |ctx| {
                restoring.edit(&ctx.air(), VaultAction::Restore(id))?;
                Ok(Outcome::confirmation(title, text, Visual::Icon(icon.into()), "check", Tone::Success))
            })),
            None, Some(vec![library.watch(&ctx.air())]),
            move |ctx| library.with_entry(ctx.air().me(), id, true, |tree, _, entry| {
                let mut body = vec![entry.overview(tree, shared, vec![])];
                if shared {body.push(Display::text("This item is in Shared Trash for everyone."));}
                (entry.name.clone(), Some(("delete".into(), remove.clone(), false)), body)
            }).unwrap_or_else(Library::unavailable),
        )
    }

    fn export_file(source: FileSource) -> Activity {
        let text = match source {
            FileSource::Private(_) => "Save a copy or open this file in another app.",
            FileSource::Shared(..) => "Export the current file to another app. To share changes back, use Replace file here.",
        };
        Self::prompt("Export file", vec![Display::text(text)], source.export(), None)
    }

    fn move_file(ctx: &Context, library: Library, id: EntryId) -> Activity {
        if let Library::Shared(space) = &library && space.pending().root == id {
            let space = space.id();
            if let Some((vault, shortcut)) = SharedSpace::root_shortcut(&ctx.air(), space) {
                return Self::move_file(ctx, Library::Private(vault), shortcut);
            }
            return Self::prompt("Move shortcut", vec![
                Display::text("Add this shared item back to Files to choose a folder for its shortcut."),
            ], Action::run("Add to Files", move |ctx| {
                let air = ctx.air();
                let instance = SharedSpace::get(&air, space).map_err(|e| e.to_string())?;
                let state = instance.pending();
                state.check_access(air.me())?;
                let mut vault = Vault::open(&air);
                let id = Vault::mount_shared(&mut vault, space, state.title(), state.is_folder())
                    .map_err(|e| e.to_string())?;
                Ok(Outcome::Open(Self::move_file(ctx, Library::Private(vault), id)))
            }), Some(Action::Cancel));
        }
        let (prompt, subtitle, empty) = match &library {
            Library::Private(_) => ("Move to folder", "Folder", "Create another folder first."),
            Library::Shared(_) => ("Move within shared folder", "Shared folder", "Create another folder inside this shared folder first."),
        };
        let destinations = library.destinations(id);
        if destinations.is_empty() {return Self::message("Nowhere to move yet", empty);}
        let options = destinations.iter().map(|(_, label)| (label.as_str(), subtitle)).collect();
        Activity::collect("Move", vec![Get::choice(prompt, options)], None, move |ctx, values| {
            let parent = destinations[values[0].choice()].0;
            library.edit(&ctx.air(), VaultAction::Move {id, parent})?;
            Ok(match &library {
                Library::Private(_) => Outcome::Back(1),
                Library::Shared(_) => Outcome::Open(Self::files(ctx, library.clone(), Location::Folder(parent))),
            })
        })
    }

    fn search_files(library: Library, scope: Option<EntryId>) -> Activity {
        let title = match &library {
            Library::Shared(_) => "Shared folder",
            Library::Private(_) if scope.is_some() => "Folder",
            Library::Private(_) => "Files",
        };
        Activity::search_with(title, "Search", move |ctx, query| {
            let empty = if query.trim().is_empty() {"No files yet."} else {"No matching files or folders."};
            match library.rows(&ctx.air(), &Location::Search(query.into()), scope) {
                Ok(rows) => vec![Display::list(rows, Some(empty.into()))],
                Err(message) => vec![Display::text(message)],
            }
        })
    }

    fn delete_file(ctx: &Context, library: Library, id: EntryId, permanent: bool) -> Activity {
        if let Library::Shared(space) = &library && space.pending().root == id {
            let Some((vault, shortcut)) = SharedSpace::root_shortcut(&ctx.air(), space.id()) else {
                return Self::message("Shared item", "This item has no shortcut in Files. You can still open it from Shared.");
            };
            return Self::prompt("Remove shortcut", vec![
                Display::text("Move this shortcut to your Trash? Everyone keeps access through Shared."),
            ], Action::run("Remove shortcut", move |_| {
                Vault::send(&mut vault.clone(), VaultAction::Trash(shortcut)).map_err(|e| e.to_string())?;
                Ok(Outcome::Back(2))
            }), Some(Action::Cancel));
        }
        let (label, explanation, success, detail) = match (matches!(library, Library::Shared(_)), permanent) {
            (false, false) => (
                "Move to Trash", "Move this item and everything inside it to Trash?",
                "Moved to Trash", "You can restore it from the Trash tab.",
            ),
            (true, false) => (
                "Move to Shared Trash", "Move this item and everything inside it to Shared Trash for everyone?",
                "Moved to Shared Trash", "Any collaborator can restore it from Shared Trash.",
            ),
            (false, true) => (
                "Delete permanently", "Remove this item and its contents permanently? Encrypted AIR history may retain earlier data.",
                "Deleted", "The item has been removed from your library.",
            ),
            (true, true) => (
                "Delete for everyone", "Permanently remove this item and its contents for everyone? Encrypted AIR history may retain earlier data.",
                "Deleted for everyone", "The item has been removed from the shared folder.",
            ),
        };
        let mut body = vec![Display::avatar(None, "delete", Some(("delete", Tone::Danger)))];
        library.with_tree(|tree, _| {
            if let Some(entry) = tree.get(id) {body.push(Display::text(entry.name.clone()));}
        });
        body.push(Display::text(explanation));
        Self::prompt(label, body, Action::run(label, move |ctx| {
            let action = if permanent {VaultAction::DeletePermanently(id)} else {VaultAction::Trash(id)};
            library.edit(&ctx.air(), action)?;
            Ok(Outcome::confirmation(success, detail, Visual::Icon("delete".into()), "check", Tone::Success))
        }), Some(Action::Cancel))
    }

    fn preview(ctx: &Context, source: Library, id: EntryId) -> Activity {
        let state = Rc::new(RefCell::new(preview::Preview::default()));
        let (info_source, info_state) = (source.clone(), state.clone());
        let info = Action::run("Info", move |ctx| {
            let (file, entry) = info_source.preview_file(ctx, id)?;
            let (library, target) = file.resolve(&ctx.air())?;
            let pages = info_state.borrow().pages(file, &entry);
            Ok(Outcome::Open(Self::file_info(ctx, library, target, pages)))
        });
        let sources = state.borrow().sources(ctx);
        Activity::view(None, None, Some(sources), move |ctx| {
            let (file, entry) = match source.preview_file(ctx, id) {
                Ok(file) => file,
                Err(message) => return Library::unavailable(message),
            };
            let body = match state.borrow_mut().poll(ctx, file, &entry) {
                Some(Ok(preview::Rendered::Photo(image, _))) => vec![Display::photo(image)],
                Some(Ok(preview::Rendered::Text(text))) => vec![Display::text(text)],
                status => vec![
                    Display::avatar(entry.image(), entry.icon(), None),
                    Display::text(match status {Some(Err(error)) => error, _ => "Loading preview…".into()}),
                ],
            };
            (entry.name, Some(("info".into(), info.clone(), false)), body)
        })
    }

    fn page_selector(control: preview::PageControl, count: usize) -> Activity {
        let page = move |value: &Value| match value {
            Value::String(text) => preview::parse_page(text, count),
            _ => None,
        }.ok_or_else(|| format!("Enter a page from 1 to {count}."));
        Activity::collect(
            "PDF pages", vec![Get::string(
                format!("Page {} of {count}", control.page() + 1), true, vec![],
                Some(Rc::new(move |value| page(value).map(|_| ()))),
            )], None,
            move |_, values| {
                control.select(page(&values[0])?);
                Ok(Outcome::Back(2))
            },
        )
    }

    fn share_identity(name: Name) -> Activity {
        let url = Invitation::Contact(name).url();
        Activity::view(Some(Action::share_text(url.clone())), None, None, move |_| (
            "Share AirName".into(), Some(("copy".into(), Action::copy_text(url.clone()), false)),
            vec![Display::qr_code(url.clone(), "Scan to share this AirName.")],
        ))
    }

    fn sharing(ctx: &Context) -> Activity {
        FigFiles::live_list(
            Some(Action::run("Send", |ctx| Ok(Outcome::Open(Self::file_picker(ctx, None))))),
            Some(Action::run("Receive", |ctx| Ok(Outcome::Open(Self::receive_flow(ctx))))),
            vec![SharedSpace::watch(&ctx.air(), None)],
            |ctx| {
                let air = ctx.air();
                let info = Action::run("Saved edits", |ctx| Ok(Outcome::Open(Self::saved_edits(ctx))));
                ("Shared".into(), Some(("info".into(), info, false)), vec![
                    Display::list(SharedSpace::list_items(&air), Some("No shared files yet.".into())),
                ])
            },
        )
    }

    fn saved_edits(ctx: &Context) -> Activity {
        Activity::view(None, None, Some(vec![ctx.air().instances::<EditDraft>().watch_all()]), |ctx| (
            "Saved edits".into(), None, vec![
                Display::list(EditDraft::list_items(&ctx.air()), Some("No saved edits.".into())),
            ],
        ))
    }

    fn file_picker(ctx: &Context, recipient: Option<Name>) -> Activity {
        let air = ctx.air();
        let vault = Vault::open(&air);
        Activity::view(None, None, Some(vec![
            air.instances::<Vault>().watch_instances(vec![vault.id()]), SharedSpace::watch(&air, None),
        ]), move |ctx| {
            let air = ctx.air();
            let tree = vault.pending();
            if tree.owner != air.me() {return Library::unavailable("This library belongs to another AirName.");}
            let rows = tree.shareable(&SharedSpace::list(&air)).into_iter().map(|(path, entry)| {
                let kind = if entry.is_folder() {"Folder".into()} else {format_size(entry.size())};
                let (vault, id) = (vault.clone(), entry.id);
                entry.row(format!("{path} · {kind}"), Action::run("Share", move |ctx| {
                    Ok(Outcome::Open(match recipient {
                        Some(name) => Self::send_confirmation(ctx, vault.clone(), id, name),
                        None => Self::recipients(ctx, FileSource::Private(id)),
                    }))
                }))
            }).collect();
            let mut content = vec![];
            if let Some(name) = recipient {content.push(air::airname_item(name, "To"));}
            content.push(Display::list(rows, Some("Add a file or folder in Files, then return here to share it.".into())));
            ("Share files".into(), None, content)
        })
    }

    fn recipients(ctx: &Context, link: FileSource) -> Activity {
        SharedSpace::sync_profiles(ctx);
        Activity::collect(
            "Share access",
            vec![Get::select("Contacts", Profile::selectable_contacts(ctx, &[]), 1.., vec![
                Action::open("New contact", "add_user", Self::new_contact(ctx, |ctx, name| {
                    Outcome::Select(air::contact_item(ctx, name))
                })),
                Action::open("Create link", "link", Self::create_invitation(ctx, link)),
            ])],
            Some("Everyone you share with can read and edit this file or folder. Changes are shared.".into()),
            move |ctx, values| {
                let ids = values[0].select();
                let names = Profile::selected(ctx, ids);
                if names.len() != ids.len() {return Err("Choose a valid contact.".into());}
                let space = link.share_with(ctx, names)?;
                Ok(Outcome::Open(Self::open_shared(ctx, space.id(), None)))
            },
        )
    }

    fn send_confirmation(ctx: &Context, vault: Instance<Vault>, id: EntryId, name: Name) -> Activity {
        let air = ctx.air();
        let link = FileSource::Private(id);
        let library = Library::Private(vault);
        Activity::view(
            Some(Action::run("Share access", move |ctx| {
                let space = link.share_with(ctx, vec![name])?;
                Ok(Outcome::Open(Self::open_shared(ctx, space.id(), None)))
            })),
            Some(Action::Cancel),
            Some(vec![library.watch(&air), SharedSpace::watch(&air, None)]),
            move |ctx| library.with_entry(ctx.air().me(), id, false, |_, _, entry| {
                let air = ctx.air();
                let entry = entry.display_entry(&SharedSpace::list(&air), air.me());
                let item = if entry.is_folder() {"folder and its contents"} else {"file"};
                ("Share access".into(), None, vec![
                    Display::avatar(entry.image(), entry.icon(), None),
                    Display::data(entry.name, "Read & write access", vec![]),
                    air::airname_item(name, "To"),
                    Display::text(format!("You will both edit the same {item}. Changes are shared with everyone who has access.")),
                ])
            }).unwrap_or_else(Library::unavailable),
        )
    }

    fn open_invitation(ctx: &Context, invitation: Invitation) -> Activity {
        match invitation {
            Invitation::Contact(name) => match air::save_contact(ctx, name) {
                Ok(()) => Self::contact(ctx, name),
                Err(error) => Self::message("Contact unavailable", &error),
            },
            Invitation::File(file) => Self::prompt("File invitation", vec![
                Display::data("Read & write access", LINK_ACCESS, vec![]),
            ], Action::run("Join shared item", move |ctx| {
                let job = LinkJob::request(&ctx.air(), file, Purpose::Join);
                Ok(Outcome::Open(Self::invitation_job(ctx, job)))
            }), Some(Action::Cancel)),
        }
    }

    fn paste_or_scan<T: 'static>(
        title: &str, field: &str, scan_help: &str, parse: impl Fn(&str) -> Result<T, String> + Clone + 'static,
        extra: Option<Action>, finish: impl Fn(&Context, T) -> Result<Outcome, String> + Copy + 'static,
    ) -> Activity {
        let read = move |value: &Value| match value {
            Value::String(input) => parse(input),
            _ => Err("Enter or scan a value.".into()),
        };
        let validator = read.clone();
        let validate: ValidateFn = Rc::new(move |value| validator(value).map(|_| ()));
        let submit = move |ctx: &Context, values: &[Value]| finish(ctx, read(&values[0])?);
        let scan = Activity::collect(
            "Scan QR Code", vec![Get::scan_qr("", Some(validate.clone()))], Some(scan_help.into()), submit.clone(),
        );
        let mut actions = vec![Action::Paste, Action::open("Scan QR Code", "qr_code", scan)];
        actions.extend(extra);
        Activity::collect(title, vec![Get::string(field, true, actions, Some(validate))], None, submit)
    }

    fn receive_flow(ctx: &Context) -> Activity {
        Self::paste_or_scan(
            "Receive", "Invitation link", "Scan a Fig Files invitation link.",
            |input| Invitation::parse(input).ok_or_else(|| "Enter a valid Fig Files invitation link.".into()),
            Some(Action::open("Show my QR code", "profile", Self::share_identity(ctx.air().me()))),
            |ctx, invitation| Ok(Outcome::Open(Self::open_invitation(ctx, invitation))),
        )
    }

    fn create_invitation(ctx: &Context, source: FileSource) -> Activity {
        let Some((title, folder)) = source.details(&ctx.air()) else {return Self::message("Item unavailable", "This item was removed.");};
        Self::prompt("Create invitation link", vec![
            Display::data(title, "Anyone with the link · Can edit", vec![]),
            Display::text(if folder {
                "Anyone with this link can read and edit the entire folder, including its files and subfolders, and share the link with others."
            } else {LINK_ACCESS}),
            Display::text("This link does not expire. Access already given cannot be taken back."),
        ], Action::run("Create link", move |ctx| {
            let air = ctx.air();
            let job = LinkJob::request(&air, source.prepare(&air)?, Purpose::Publish);
            Ok(Outcome::Open(Self::invitation_job(ctx, job)))
        }), Some(Action::Cancel))
    }

    fn invitation_job(ctx: &Context, instance: Instance<LinkJob>) -> Activity {
        Activity::view(None, None, Some(vec![
            ctx.air().instances::<LinkJob>().watch_instances(vec![instance.id()]),
        ]), move |ctx| {
            let job = instance.pending();
            if job.owner != ctx.air().me() {return Library::unavailable("This invitation belongs to another AirName.");}
            let (invitation, purpose) = (job.invitation, job.purpose);
            match &job.status {
                Status::Ready => {
                    let url = Invitation::File(invitation).url();
                    ("Share invitation link".into(), None, vec![
                        Display::qr_code(url.clone(), "Anyone with the link · Can edit"),
                        Display::data("Shared access", LINK_ACCESS, vec![
                            ("copy", Action::copy_text(url.clone())), ("send", Action::share_text(url)),
                        ]),
                    ])
                }
                Status::Joined => ("Shared access".into(), None, vec![
                    Display::data("Invitation accepted", "You can read and edit this shared item.", vec![
                        ("credential", Action::run("Open shared item", move |ctx| {
                            Ok(Outcome::Open(Self::open_shared(ctx, invitation.space, None)))
                        })),
                    ]),
                ]),
                Status::Pending => (
                    if purpose == Purpose::Publish {"Preparing invitation link"} else {"Joining shared item"}.into(),
                    None, vec![Display::text("Keep Fig Files open while this invitation syncs.")],
                ),
                Status::Failed(error) => ("Invitation unavailable".into(), None, vec![
                    Display::data("Could not finish", error.clone(), vec![
                        ("forward", Action::run("Try again", move |ctx| {
                            LinkJob::request(&ctx.air(), invitation, purpose);
                            Ok(Outcome::None)
                        })),
                    ]),
                ]),
            }
        })
    }

    fn open_shared(ctx: &Context, space: Id, target: Option<EntryId>) -> Activity {
        let instance = match SharedSpace::get(&ctx.air(), space) {
            Ok(instance) => instance,
            Err(error) => return Self::message("Shared item", &error.to_string()),
        };
        let id = target.unwrap_or_else(|| instance.pending().root);
        Self::open_entry(ctx, Library::Shared(instance), id)
    }

    fn replace_shared_file(space: Id, id: EntryId) -> Activity {
        Self::prompt("Replace shared file", vec![
            Display::text("Choose one file to replace the contents for everyone. The filename stays the same. Simultaneous edits are kept for review."),
        ], SharedSpace::replace(space, id), None)
    }

    fn edit_text(space: Instance<SharedSpace>, id: EntryId) -> Activity {
        let state = space.pending();
        let (true, Some(text), Ok(expected)) = (state.is_ready(), state.editable_text(id), state.content_hash(id))
            else {return Self::message("Edit text", "This file can no longer be edited as text.");};
        let draft = text.to_owned();
        drop(state);
        let validate: ValidateFn = Rc::new(|value| match value {
            Value::String(text) if text.len() <= MAX_EDIT_TEXT && !text.contains('\0') => Ok(()),
            _ => Err("Use Replace file for files larger than 256 KiB or binary content.".into()),
        });
        Activity::form(vec![("Edit shared text".into(), vec![
            Item::Edit(Get::string("File contents", false, vec![], Some(validate)), draft.into()),
            Item::Display(Display::text("Save updates this file for everyone. If someone edits it while you type, both versions are kept for review.")),
        ])], "Save", move |ctx, values| {
            let [Value::String(text)] = values else {return Err("Enter text.".into());};
            SharedSpace::submit_edit(ctx, space.clone(), id, expected, text.as_bytes().to_vec())
        })
    }

    fn conflicts_page(ctx: &Context, space: Instance<SharedSpace>, id: EntryId) -> Activity {
        Activity::view(None, None, Some(vec![SharedSpace::watch(&ctx.air(), Some(space.id()))]), move |ctx| {
            let state = space.pending();
            if let Err(message) = state.check_access(ctx.air().me()) {return Library::unavailable(message);}
            let rows = state.conflicts(id).iter().enumerate().map(|(index, version)| {
                let (open, version_id) = (space.clone(), version.id);
                let size = format_size(version.bytes.len() as u64);
                ListItem {
                    id: version_id, title: format!("Saved edit {}", index + 1),
                    subtitle: Some(format!("{size} · {}", Profile::short_name(version.author))),
                    secondary: None, visual: Some(Visual::Icon("file".into())), badge: false, flair: None,
                    action: Some(Action::run("Review edit", move |ctx| {
                        Ok(Outcome::Open(Self::conflict_page(ctx, open.clone(), id, version_id)))
                    })),
                }
            }).collect();
            ("Edits to review".into(), None, vec![
                Display::text("Someone changed this file before another edit arrived. Review a saved edit before making it current."),
                Display::list(rows, Some("No simultaneous edits to review.".into())),
            ])
        })
    }

    fn conflict_page(ctx: &Context, space: Instance<SharedSpace>, id: EntryId, version: Id) -> Activity {
        // Only replace the version being reviewed, even if another edit arrives.
        let expected = match space.pending().content_hash(id) {
            Ok(hash) => hash,
            Err(error) => return Self::message("Review edit", &error.to_string()),
        };
        let (applying, discarding) = (space.clone(), space.clone());
        let discard = Self::discard_edit(
            "Discard saved edit", "Remove this saved edit for everyone? Export it first if you want to keep it.",
            move |ctx| SharedSpace::discard_conflict(&ctx.air(), &mut discarding.clone(), id, version)
                .map_err(|e| e.to_string()),
        );
        let delete = Action::open("Discard edit", "delete", discard);
        Activity::view(
            Some(Action::run("Make current", move |ctx| {
                let outcome = SharedSpace::resolve_conflict(&ctx.air(), &mut applying.clone(), id, version, expected)
                    .map_err(|e| e.to_string())?;
                Ok(match outcome {
                    ReplaceOutcome::Updated => Outcome::confirmation(
                        "Edit applied", "The previous contents are kept under Edits to review.",
                        Visual::Icon("file".into()), "check", Tone::Success,
                    ),
                    ReplaceOutcome::SavedConflict(_) => Outcome::confirmation(
                        "File changed again", "Your saved edit is still available. Review the latest file before trying again.",
                        Visual::Icon("file".into()), "info", Tone::Warning,
                    ),
                })
            })),
            Some(SharedSpace::export_edit(space.id(), id, version)),
            Some(vec![SharedSpace::watch(&ctx.air(), Some(space.id()))]),
            move |ctx| {
                let state = space.pending();
                if let Err(message) = state.check_access(ctx.air().me()) {return Library::unavailable(message);}
                let Some(saved) = state.conflicts(id).iter().find(|saved| saved.id == version)
                    else {return Library::unavailable("This edit has already been resolved.");};
                let mut body = vec![Display::text(format!(
                    "{} · by {}", format_size(saved.bytes.len() as u64), Profile::short_name(saved.author),
                ))];
                body.extend(preview::text_excerpt(&saved.bytes));
                body.push(Display::text("Making this edit current updates the file for everyone. The previous contents are kept for review."));
                ("Review edit".into(), Some(("delete".into(), delete.clone(), false)), body)
            },
        )
    }

    fn draft_page(ctx: &Context, draft: Instance<EditDraft>) -> Activity {
        let air = ctx.air();
        let space_id = draft.pending().space;
        let discarding = draft.clone();
        let discard = Self::discard_edit(
            "Discard private saved edit", "Remove this private copy? Export it first if it hasn't synced.",
            move |ctx| {
                if !discarding.pending().available_to(ctx.air().me()) {return Err("This saved edit is no longer available.".into());}
                EditDraft::resolve(&mut discarding.clone()).map_err(|e| e.to_string())
            },
        );
        let delete = Action::open("Discard saved edit", "delete", discard);
        Activity::view(
            Some(EditDraft::export(draft.id())), None,
            Some(vec![air.instances::<EditDraft>().watch_all(), SharedSpace::watch(&air, Some(space_id))]),
            move |ctx| {
                let state = draft.pending();
                let air = ctx.air();
                if !state.available_to(air.me()) {return Library::unavailable("This saved edit is no longer available.");}
                let mut body = vec![Display::text("This edit is private. Export a copy or retry saving it to the shared file.")];
                body.extend(preview::text_excerpt(&state.bytes));
                let (space, file) = (state.space, state.file);
                if SharedSpace::get(&air, space).is_ok_and(|s| s.pending().check_access(air.me()).is_ok()) {
                    let retry = draft.clone();
                    body.push(Display::data("Current shared file", "Check the latest contents before retrying", vec![
                        ("forward", Action::run("Open file", move |ctx| Ok(Outcome::Open(Self::open_shared(ctx, space, Some(file)))))),
                    ]));
                    body.push(Display::data("Retry saved edit", "If the file has changed, your edit is kept under Edits to review.", vec![
                        ("up", Action::run("Retry saved edit", move |ctx| {
                            Ok(match EditDraft::retry(ctx, retry.clone())? {
                                ReplaceOutcome::Updated => Outcome::confirmation(
                                    "Edit submitted", "A new private recovery draft is kept while your edit syncs.",
                                    Visual::Icon("file".into()), "check", Tone::Success,
                                ),
                                ReplaceOutcome::SavedConflict(_) => Outcome::confirmation(
                                    "Edit saved for review", "The file changed. Your edit is available under Edits to review.",
                                    Visual::Icon("file".into()), "info", Tone::Warning,
                                ),
                            })
                        })),
                    ]));
                }
                (state.name.clone(), Some(("delete".into(), delete.clone(), false)), body)
            },
        )
    }

    fn discard_edit(
        title: &str, warning: &str, discard: impl Fn(&Context) -> Result<(), String> + 'static,
    ) -> Activity {
        Self::prompt(title, vec![Display::text(warning)], Action::run("Discard edit", move |ctx| {
            discard(ctx)?;
            Ok(Outcome::confirmation(
                "Edit discarded", "The current shared file is unchanged.", Visual::Icon("delete".into()), "check", Tone::Success,
            ))
        }), Some(Action::Cancel))
    }

    fn contacts(ctx: &Context) -> Activity {
        let air = ctx.air();
        FigFiles::live_list(
            Some(Action::open("New contact", "add_user", Self::new_contact(ctx, |ctx, name| {
                Outcome::Open(Self::contact(ctx, name))
            }))),
            None,
            vec![
                SharedSpace::watch(&air, None),
                air::watch_profiles(air.instances::<Profile>(), |_| true),
                air::watch_profiles(air.instances::<PublicProfile>(), |_| true),
                air.instances::<Block>().watch(|_| true),
            ],
            |ctx| {
                SharedSpace::sync_profiles(ctx);
                let search = Action::run("Search", |ctx| Ok(Outcome::Open(Self::search_contacts(ctx))));
                ("Contacts".into(), Some(("search".into(), search, false)), vec![
                    Display::list(Profile::contact_items(ctx, Self::contact),
                        Some("No contacts yet.\nGet started by adding a friend.".into())),
                ])
            },
        )
    }

    fn edit_profile(ctx: &Context, name: Name) -> Activity {
        let air = ctx.air();
        let own = name == air.me();
        Activity::view_and_edit(
            if own {"My Profile"} else {"Contact"},
            Some(vec![
                air::watch_profiles(air.instances::<Profile>(), move |p| p.name == name),
                air::watch_profiles(air.instances::<PublicProfile>(), move |p| p.name == name),
            ]),
            move |ctx| {
                let profile = if own {Profile::me(ctx)} else {Profile::get(ctx, name)};
                if !own && Profile::is_public(ctx, name) {
                    return (None, vec![Item::Display(Display::data("Username", profile.username, vec![]))]);
                }
                (None, vec![
                    Item::Edit(Get::avatar("Avatar", "profile", Some("avatars")), profile.avatar_image().into()),
                    Item::Edit(Get::string("Username", true, vec![], None), profile.username.into()),
                    Item::Edit(Get::string("About me", false, vec![], None), profile.about.into()),
                    Item::Display(air::contact_identity(name, own)),
                ])
            },
            move |ctx, values| Profile::save(ctx, name, values),
        )
    }

    fn contact(ctx: &Context, name: Name) -> Activity {
        let air = ctx.air();
        if name == air.me() {return Self::edit_profile(ctx, name);}
        Activity::view(None, None, Some(vec![
            air.instances::<Profile>().watch_all(), air.instances::<PublicProfile>().watch_all(),
            air.instances::<Block>().watch_all(), air.instances::<SharedSpace>().watch_all(),
        ]), move |ctx| {
            let profile = Profile::get(ctx, name);
            let blocked = profile.is_blocked(ctx);
            let (label, icon) = if blocked {("Unblock", "unblock")} else {("Block", "block")};
            let edit = (!Profile::is_public(ctx, name)).then(|| (
                "edit".into(), Action::run("Edit", move |ctx| Ok(Outcome::Open(Self::edit_profile(ctx, name)))), false,
            ));
            let avatar = profile.avatar_image();
            let about = if profile.about.trim().is_empty() {"No bio yet.".into()} else {profile.about};
            (profile.username, edit, vec![
                Display::avatar(avatar, "profile", None),
                Display::actions(vec![
                    ("send", Action::run("Share files", move |ctx| {
                        Profile::validate_contact(ctx, name)?;
                        Ok(Outcome::Open(Self::file_picker(ctx, Some(name))))
                    })),
                    (icon, Action::open(label, icon, Self::contact_block(ctx, name, !blocked))),
                ]),
                Display::data("About me", about, vec![]),
                air::contact_identity(name, false),
                SharedSpace::contact_history(ctx, name),
            ])
        })
    }

    fn contact_block(ctx: &Context, name: Name, blocked: bool) -> Activity {
        let (label, icon, tone) = if blocked {("Block", "block", Tone::Danger)} else {("Unblock", "unblock", Tone::Success)};
        let profile = Profile::get(ctx, name);
        let title = format!("{label} {}", profile.username);
        Self::prompt(&title, vec![
            Display::avatar(profile.avatar_image(), "profile", Some((icon, tone))),
            Display::text(format!("Are you sure you want to {} {}?", label.to_lowercase(), profile.username)),
        ], Action::run(label, move |ctx| {
            Block::set(ctx, name, blocked);
            Ok(Outcome::Back(1))
        }), Some(Action::Cancel))
    }

    fn new_contact(ctx: &Context, finish: fn(&Context, Name) -> Outcome) -> Activity {
        let profile = ctx.clone();
        Self::paste_or_scan(
            "New contact", "AirName", "Scan an AirName QR code.",
            move |input| {
                let name = air::contact_name(input).ok_or("Enter a valid AirName or contact link.")?;
                Profile::validate_contact(&profile, name)
            },
            None,
            move |ctx, name| {
                Profile::open(&ctx.air(), name);
                Ok(finish(ctx, name))
            },
        )
    }

    fn search_contacts(ctx: &Context) -> Activity {
        SharedSpace::sync_profiles(ctx);
        Activity::search("Contacts", "Search", Profile::search_items(ctx, Self::contact), None)
    }
}
