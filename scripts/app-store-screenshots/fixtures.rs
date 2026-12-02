//! Disposable App Store capture fixtures. Uses the production Fig Files pages
//! with fictional, in-memory AIR records and no background/network services.
use crate::{
    browser,
    collaboration::{self, SharedAction, SharedSpace},
    contacts::{self, AddressBook},
    drafts::EditDraft,
    invitation_delivery::LinkJob,
    sharing::Transfer,
    sharing_ui,
    storage::{self, EntryId, FileBlob, Vault},
};
use chk::blocking::Block;
use chk::messages::{ChatRoom, ContactNotificationState, RoomNotificationState};
use chk::profiles::{Profile, ProfileAction, PublicProfile, PublicProfileAction};
use chk::{Context, Theme};
use futures::FutureExt;
use prism::{
    air::{Air, Contract, ContractType, Id, Metadata, Name, Request, Value},
    drawable::{Drawable, Instruction, Item},
    service::{Key, ServiceInit},
    traits,
};
use std::{
    any::Any,
    collections::HashMap,
    marker::PhantomData,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

type Records = Arc<Mutex<HashMap<(Id, Id), Box<dyn Any + Send + Sync>>>>;
type Changes = watch::Sender<Option<(Id, Id)>>;
#[derive(Clone, Debug)]
struct MemoryAir {
    records: Records,
    changes: Changes,
    owner: Name,
}
impl MemoryAir {
    fn metadata(signer: Name) -> Metadata {
        Metadata {
            signer,
            timestamp: {
                static TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                1_795_219_200_000_000_000
                    + TICK.fetch_add(60_000_000_000, std::sync::atomic::Ordering::Relaxed)
            },
            confirmed: true,
        }
    }
    fn insert<C: Contract>(&self, id: Id, state: C) -> Stored<C> {
        let (changes, updates) = watch::channel(None);
        let stored = Stored {
            id,
            state: Arc::new(Mutex::new(state)),
            signer: self.owner,
            changes,
            updates,
            catalog: self.changes.clone(),
        };
        self.records
            .lock()
            .unwrap()
            .insert((C::id(), id), Box::new(stored.clone()));
        self.changes.send_replace(Some((C::id(), id)));
        stored
    }
    fn instances<C: Contract>(&self) -> Box<dyn traits::DynInstances> {
        Box::new(Instances::<C> {
            air: self.clone(),
            updates: self.changes.subscribe(),
            contract: PhantomData,
        })
    }
}
impl traits::Air for MemoryAir {
    fn me(&self) -> Name {
        self.owner
    }
    fn instances(&self, contract: ContractType) -> Box<dyn traits::DynInstances> {
        if contract.id == Vault::id() {
            self.instances::<Vault>()
        } else if contract.id == FileBlob::id() {
            self.instances::<FileBlob>()
        } else if contract.id == Transfer::id() {
            self.instances::<Transfer>()
        } else if contract.id == SharedSpace::id() {
            self.instances::<SharedSpace>()
        } else if contract.id == EditDraft::id() {
            self.instances::<EditDraft>()
        } else if contract.id == LinkJob::id() {
            self.instances::<LinkJob>()
        } else if contract.id == AddressBook::id() {
            self.instances::<AddressBook>()
        } else if contract.id == Profile::id() {
            self.instances::<Profile>()
        } else if contract.id == PublicProfile::id() {
            self.instances::<PublicProfile>()
        } else if contract.id == Block::id() {
            self.instances::<Block>()
        } else if contract.id == ContactNotificationState::id() {
            self.instances::<ContactNotificationState>()
        } else if contract.id == RoomNotificationState::id() {
            self.instances::<RoomNotificationState>()
        } else if contract.id == ChatRoom::id() {
            self.instances::<ChatRoom>()
        } else {
            panic!("Unexpected screenshot contract: {}", contract.id)
        }
    }
    // Fixtures never run services, make network requests, or share real channels.
    fn start(&self, _: ServiceInit) {}
    fn shutdown(&self, _: Key) {}
}

#[derive(Debug)]
struct Instances<C: Contract> {
    air: MemoryAir,
    updates: watch::Receiver<Option<(Id, Id)>>,
    contract: PhantomData<C>,
}
impl<C: Contract> Clone for Instances<C> {
    fn clone(&self) -> Self {
        Instances {
            air: self.air.clone(),
            updates: self.air.changes.subscribe(),
            contract: PhantomData,
        }
    }
}
impl<C: Contract> Instances<C> {
    fn updated(&mut self) -> Option<Box<dyn traits::DynInstance>> {
        let (kind, id) = (*self.updates.borrow_and_update())?;
        if kind != C::id() {
            return None;
        }
        self.air
            .records
            .lock()
            .unwrap()
            .get(&(kind, id))
            .map(|value| {
                Box::new(value.downcast_ref::<Stored<C>>().unwrap().clone())
                    as Box<dyn traits::DynInstance>
            })
    }
}
impl<C: Contract> traits::DynInstances for Instances<C> {
    fn create(&self, init: Request) -> Box<dyn traits::DynInstance> {
        let init = *init.downcast::<C::Init>().unwrap();
        let id = Id::hash(&(self.air.owner, &init));
        if let Some(stored) = self.air.records.lock().unwrap().get(&(C::id(), id)) {
            return Box::new(stored.downcast_ref::<Stored<C>>().unwrap().clone());
        }
        Box::new(
            self.air
                .insert(id, C::init(init, MemoryAir::metadata(self.air.owner))),
        )
    }
    fn list(&self) -> HashMap<Id, Box<dyn traits::DynInstance>> {
        self.air
            .records
            .lock()
            .unwrap()
            .iter()
            .filter_map(|((kind, id), stored)| {
                (*kind == C::id()).then(|| {
                    (
                        *id,
                        Box::new(stored.downcast_ref::<Stored<C>>().unwrap().clone())
                            as Box<dyn traits::DynInstance>,
                    )
                })
            })
            .collect()
    }
    fn try_next(&mut self) -> Option<Box<dyn traits::DynInstance>> {
        self.updates
            .has_changed()
            .unwrap()
            .then(|| self.updated())
            .flatten()
    }
    fn next(&mut self) -> traits::BoxFuture<'_, Box<dyn traits::DynInstance>> {
        Box::pin(async move {
            loop {
                self.updates.changed().await.unwrap();
                if let Some(stored) = self.updated() {
                    return stored;
                }
            }
        })
    }
}

#[derive(Debug)]
struct Stored<C: Contract> {
    id: Id,
    state: Arc<Mutex<C>>,
    signer: Name,
    changes: watch::Sender<Option<C::Result>>,
    updates: watch::Receiver<Option<C::Result>>,
    catalog: Changes,
}
impl<C: Contract> Clone for Stored<C> {
    fn clone(&self) -> Self {
        Stored {
            id: self.id,
            state: self.state.clone(),
            signer: self.signer,
            changes: self.changes.clone(),
            updates: self.changes.subscribe(),
            catalog: self.catalog.clone(),
        }
    }
}
impl<C: Contract> traits::DynInstance for Stored<C> {
    fn id(&self) -> Id {
        self.id
    }
    fn notify(&self, _: bool) {}
    fn send(&mut self, message: Request) -> Box<dyn traits::DynPending> {
        let result = self.state.lock().unwrap().apply(
            *message.downcast::<C::Message>().unwrap(),
            MemoryAir::metadata(self.signer),
        );
        self.changes.send_replace(Some(result.clone()));
        self.catalog.send_replace(Some((C::id(), self.id)));
        Box::new(Pending(result))
    }
    fn share(&self, _: Name) {}
    fn pending(&self) -> Box<dyn traits::DynRef + '_> {
        Box::new(Snapshot(self.state.lock().unwrap().clone()))
    }
    fn confirmed(&self) -> Option<Box<dyn traits::DynRef + '_>> {
        Some(self.pending())
    }
    fn try_next(&mut self) -> Option<traits::ContractUpdate> {
        if !self.updates.has_changed().unwrap() {
            return None;
        }
        self.updates
            .borrow_and_update()
            .clone()
            .map(|value| traits::Update::Confirmed(Arc::new(value) as Value))
    }
    fn next(&mut self) -> traits::BoxFuture<'_, traits::ContractUpdate> {
        Box::pin(async move {
            self.updates.changed().await.unwrap();
            let value = self.updates.borrow_and_update().clone().unwrap();
            traits::Update::Confirmed(Arc::new(value) as Value)
        })
    }
}

#[derive(Debug)]
struct Snapshot<T>(T);
impl<T: std::fmt::Debug + Send + Sync + 'static> traits::DynRef for Snapshot<T> {
    fn value(&self) -> &(dyn Any + Send + Sync) {
        &self.0
    }
}

#[derive(Clone, Debug)]
struct Pending<T>(T);
impl<T: Clone + std::fmt::Debug + Send + Sync + 'static> traits::DynPending for Pending<T> {
    fn pending(&self) -> Box<dyn traits::DynRef + '_> {
        Box::new(Snapshot(self.0.clone()))
    }
    fn try_confirmed(&self) -> Option<Value> {
        Some(Arc::new(self.0.clone()))
    }
    fn try_next(&mut self) -> Option<bool> {
        None
    }
    fn next(&mut self) -> traits::BoxFuture<'_, bool> {
        Box::pin(std::future::pending())
    }
}

pub fn sample_air() -> Air {
    let names: Vec<Name> = [
        "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
        "0379be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
        "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5",
        "03c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5",
    ]
    .into_iter()
    .map(|name| name.parse().unwrap())
    .collect();
    let (me, maya, alex, jamie) = (names[0], names[1], names[2], names[3]);
    let backend = MemoryAir {
        records: Arc::default(),
        changes: watch::channel(None).0,
        owner: me,
    };
    let air = Air::new(backend.clone());
    for (name, label) in [
        (me, "Sam"),
        (maya, "Maya"),
        (alex, "Alex"),
        (jamie, "Jamie"),
    ] {
        let mut profile = Profile::init(name, MemoryAir::metadata(me));
        profile.apply(
            ProfileAction::SetUsernameInit(label.into()),
            MemoryAir::metadata(me),
        );
        profile.apply(
            ProfileAction::ChangeUsername(label.into()),
            MemoryAir::metadata(me),
        );
        backend.insert(Id::hash(&(me, name)), profile);
        let mut public = PublicProfile::init((), MemoryAir::metadata(name));
        public
            .apply(
                PublicProfileAction::Initialize(label.into()),
                MemoryAir::metadata(name),
            )
            .unwrap();
        backend.insert(Id::hash(&("sample-public-profile", name)), public);
        if name != me {
            contacts::add(&air, name).unwrap();
        }
    }

    let coast = include_bytes!("../samples/coast.svg").to_vec();
    let brief = include_bytes!("../samples/project-brief.pdf").to_vec();
    let mut vault = storage::open(&air);
    let studio = storage::create_folder(&mut vault, None, "Studio").unwrap();
    let trips = storage::create_folder(&mut vault, None, "Trips").unwrap();
    let documents = storage::create_folder(&mut vault, None, "Documents").unwrap();
    storage::import_file(
        &air,
        &mut vault,
        Some(studio),
        "Coast poster.svg",
        coast.clone(),
    )
    .unwrap();
    storage::import_file(
        &air,
        &mut vault,
        Some(studio),
        "Project brief.pdf",
        brief.clone(),
    )
    .unwrap();
    storage::import_file(&air, &mut vault, Some(studio), "Launch checklist.txt",
        b"STUDIO LAUNCH\n\nFinalize the poster\nReview the project brief\nShare the latest files with Maya\nChoose a launch date\nCelebrate the small wins\n".to_vec()).unwrap();
    storage::import_file(&air, &mut vault, Some(studio), "Campaign notes.md",
        b"# A little closer to the coast\n\nFresh air, bright colors, and room to explore.\n\nCreate a small collection that feels like a weekend away.\n".to_vec()).unwrap();
    storage::import_file(&air, &mut vault, Some(studio), "Creative direction.txt",
        b"A bright, playful collection inspired by coastal walks.\n\nPalette: lime, violet, sand, sea blue.\nKeep the details simple and the colors bold.\n".to_vec()).unwrap();
    storage::import_file(
        &air,
        &mut vault,
        Some(trips),
        "Packing list.txt",
        b"Camera\nNotebook\nWalking shoes\nSunscreen\nA good book\n".to_vec(),
    )
    .unwrap();
    storage::import_file(&air, &mut vault, Some(documents), "Studio brief.pdf", brief).unwrap();
    storage::import_file(
        &air,
        &mut vault,
        None,
        "Weekend notes.txt",
        b"Take the scenic route.\nMake something new.\nSpend a little more time outside.\n"
            .to_vec(),
    )
    .unwrap();

    let weekend = storage::create_folder(&mut vault, None, "Weekend plans").unwrap();
    storage::import_file(&air, &mut vault, Some(weekend), "Itinerary.txt",
        b"SATURDAY\nCoffee at 9\nWalk along the coast\nPicnic by the water\n\nSUNDAY\nSlow breakfast\nVisit the market\n".to_vec()).unwrap();
    let brand = storage::create_folder(&mut vault, None, "Brand assets").unwrap();
    storage::import_file(&air, &mut vault, Some(brand), "Coast artwork.svg", coast).unwrap();
    let notes = storage::import_file(&air, &mut vault, None, "Project notes.txt",
        b"PROJECT NOTES\n\nMaya: The new colors look great.\nAlex: Poster is ready for review.\nSam: Let's share the brief and choose our launch date.\n".to_vec()).unwrap();
    for (id, recipient) in [(weekend, jamie), (brand, maya), (notes, alex)] {
        let space = collaboration::share(&air, &mut vault, id, recipient).unwrap();
        let mut snapshot = space.pending().clone();
        snapshot
            .apply(SharedAction::Join, MemoryAir::metadata(recipient))
            .unwrap();
        assert!(snapshot.validate().is_ok() && snapshot.is_ready());
        backend.insert(space.id(), snapshot);
    }
    air
}

fn entry(ctx: &Context, name: &str) -> EntryId {
    storage::open(&ctx.air)
        .pending()
        .entries
        .values()
        .find(|entry| entry.name == name)
        .unwrap_or_else(|| panic!("Missing fixture {name}"))
        .id
}

/// Navigate by the same public CHK flows and normal pointer events as the app.
pub fn open_screen(ctx: &mut Context, theme: &Theme, view: &mut dyn Drawable) {
    let screen = std::env::args().nth(1).unwrap_or_else(|| "files".into());
    match screen.as_str() {
        "files" => {}
        "shared" => tap_icon(view, ctx, theme, chk::Icons::Send),
        "contacts" => tap_icon(view, ctx, theme, chk::Icons::Group),
        "folder" => {
            let id = entry(ctx, "Studio");
            browser::show(
                ctx,
                theme,
                browser::listing(
                    storage::open(&ctx.air),
                    browser::Location::Folder(Some(id)),
                    false,
                ),
            );
        }
        "preview" | "pdf" => {
            let id = entry(
                ctx,
                if screen == "preview" {
                    "Coast poster.svg"
                } else {
                    "Project brief.pdf"
                },
            );
            browser::show(ctx, theme, browser::detail(storage::open(&ctx.air), id));
        }
        "sharing" => {
            let id = entry(ctx, "Studio");
            let mut flow = sharing_ui::send_flow(ctx, storage::open(&ctx.air), id, theme);
            (flow.build(ctx, theme))(ctx, theme);
        }
        other => panic!("Unknown capture screen {other}"),
    }
}

fn settle(view: &mut dyn Drawable, ctx: &mut Context) {
    for _ in 0..100 {
        view.request_width();
        view.request_height(ctx.window.size.0);
        let layout = view.layout(ctx.window.size);
        let events = ctx.events();
        if !events.is_empty() {
            for event in events {
                view.event(ctx, &layout, event);
            }
        } else if let Some(callback) = view.changed().now_or_never() {
            callback(view.as_any_mut(), ctx);
        } else {
            return;
        }
    }
    panic!("The capture UI did not settle");
}
fn draw(view: &mut dyn Drawable, ctx: &mut Context) -> Vec<Instruction> {
    settle(view, ctx);
    view.request_width();
    view.request_height(ctx.window.size.0);
    let layout = view.layout(ctx.window.size);
    view.draw(
        &layout,
        (0.0, 0.0),
        (0.0, 0.0, ctx.window.size.0, ctx.window.size.1),
    )
}
fn tap_icon(view: &mut dyn Drawable, ctx: &mut Context, theme: &Theme, icon: chk::Icons) {
    use prism::events::{MouseButton, MouseEvent, MouseState};
    let native = theme
        .downcast_ref::<chk::PelicanUi>()
        .unwrap()
        .native_theme();
    let icon = native.icons().get(icon);
    let expected_tree = format!("{:?}", icon.as_ref());
    let drawing = draw(view, ctx);
    let at = drawing
        .iter()
        .rev()
        .find_map(|instruction| match &instruction.item {
            Item::Svg(_, svg, _) if format!("{:?}", svg.as_ref()) == expected_tree => {
                Some(instruction.offset)
            }
            _ => None,
        })
        .expect("The actual capture tab icon must be rendered");
    for state in [
        MouseState::Pressed(MouseButton::Left),
        MouseState::Released(MouseButton::Left),
    ] {
        let layout = view.layout(ctx.window.size);
        view.event(
            ctx,
            &layout,
            Box::new(MouseEvent {
                position: Some((at.0 + 8.0, at.1 + 8.0)),
                state,
            }),
        );
        settle(view, ctx);
    }
}
