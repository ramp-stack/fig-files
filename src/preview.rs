use futures::{FutureExt, channel::oneshot, future::{BoxFuture, Shared}};
use pelican_chk::chk::{self, Action, Air, App, Context, Data, Display, Id, Image, Outcome, WatchInstances};
use prism::hardware::Pixel;
use resvg::{tiny_skia::{self, Transform}, usvg};
use std::{
    cell::Cell, collections::HashMap, fs, io::{self, Read, Write}, path::{Path, PathBuf}, rc::Rc,
    sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, Ordering}},
};

use crate::{FigFiles, WatchSource, air::{
    EditDraft, Entry, EntryId, EntryKind, FileBlob, FileSource, Library, MAX_FILE_SIZE,
    SharedSpace, StorageError, Vault, validate_name,
}};

const MAX_SIDE: u32 = 1600;
type Completion = Shared<BoxFuture<'static, Result<Rendered, String>>>;

impl FileSource {
    fn load(self, air: &Air) -> Result<(Entry, Vec<u8>), String> {
        let (library, id) = self.resolve(air)?;
        library.with_entry(air.me(), id, false, |_, shared, entry| {
            let bytes = match shared {
                Some(space) => space.file_bytes(id).map_err(|e| e.to_string())?.to_vec(),
                None => Vault::read_file(air, entry).map_err(|e| e.to_string())?,
            };
            Ok((entry.clone(), bytes))
        })?
    }

    pub(crate) fn export(self) -> Action {
        Action::run("Export file", move |ctx| {
            let (entry, bytes) = self.load(&ctx.air())?;
            export(ctx, &entry.name, &bytes)
        })
    }
}

impl Library {
    pub(super) fn preview_file(&self, ctx: &Context, id: EntryId) -> Result<(FileSource, Entry), &'static str> {
        let air = ctx.air();
        self.with_entry(air.me(), id, false, |_, shared, entry| match entry.kind {
            EntryKind::File {..} => Ok((self.source(id), entry.clone())),
            // A private file can become a shortcut while its preview is open.
            EntryKind::Shared {space, folder: false} if shared.is_none() => {
                let space = SharedSpace::get(&air, space).map_err(|_| "This shared file is still syncing.")?;
                let root = space.pending().root;
                Library::Shared(space).preview_file(ctx, root)
            }
            _ => Err("This entry is not a file."),
        })?
    }

    pub(crate) fn upload(&self, parent: Option<EntryId>) -> Action {
        let destination = parent.map(|id| self.source(id));
        Action::run_async("Upload", move |ctx| async move {
            let air = ctx.air();
            let mut library = match destination {
                None => Library::Private(Vault::open(&air)),
                Some(source) => {
                    let (library, id) = source.resolve(&air)?;
                    if !library.with_entry(air.me(), id, false, |_, _, entry| matches!(entry.kind, EntryKind::Folder))? {
                        return Err("Choose a folder.".into());
                    }
                    library
                }
            };
            let Some(paths) = pick_files(&ctx, &air).await else {return Ok(Outcome::None);};
            let mut failures = Vec::new();
            for path in &paths {
                let result = read_import(path).and_then(|(name, bytes)| match &mut library {
                    Library::Private(vault) => Vault::import_file(&air, vault, parent, name, bytes)
                        .map_err(|e| e.to_string()),
                    Library::Shared(space) => SharedSpace::import_file(
                        &air, space, parent.ok_or("Choose a shared folder first.")?, name, bytes,
                    ).map_err(|e| e.to_string()),
                });
                match result {
                    Ok(id) if paths.len() == 1 => return Ok(Outcome::Push(FigFiles::preview(&ctx, library, id))),
                    Ok(_) => {}
                    Err(error) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        failures.push(format!("{name}: {error}"));
                    }
                }
            }
            if failures.is_empty() {return Ok(Outcome::None);}
            let uploaded = paths.len() - failures.len();
            let noun = if uploaded == 1 {"file"} else {"files"};
            Ok(Outcome::Open(FigFiles::message("Upload results", &format!(
                "{uploaded} {noun} uploaded.\n\n{}", failures.join("\n\n"),
            ))))
        })
    }
}

impl SharedSpace {
    pub(crate) fn replace(space: Id, id: EntryId) -> Action {
        Action::run_async("Choose updated file", move |ctx| async move {
            let air = ctx.air();
            let space = SharedSpace::get(&air, space).map_err(|e| e.to_string())?;
            // Capture the revision before the picker so concurrent edits stay recoverable.
            let expected = {
                let state = space.pending();
                state.check_access(air.me())?;
                state.content_hash(id).map_err(|e| e.to_string())?
            };
            let Some(paths) = pick_files(&ctx, &air).await else {return Ok(Outcome::None);};
            Self::submit_edit(&ctx, space, id, expected, read_replacement(&paths)?)
        })
    }

    pub(crate) fn export_edit(space: Id, id: EntryId, conflict: Id) -> Action {
        Action::run("Export this edit", move |ctx| {
            let air = ctx.air();
            let space = SharedSpace::get(&air, space).map_err(|e| e.to_string())?;
            let state = space.pending();
            let entry = state.details_entry(air.me(), id, false)?;
            let version = state.conflicts(id).iter().find(|version| version.id == conflict)
                .ok_or("This conflicting version is no longer available.")?;
            export(ctx, &entry.name, &version.bytes)
        })
    }
}

impl EditDraft {
    pub(crate) fn export(id: Id) -> Action {
        Action::run("Export saved edit", move |ctx| {
            let draft = EditDraft::get(&ctx.air(), id).map_err(|e| e.to_string())?;
            let state = draft.pending();
            export(ctx, &state.name, &state.bytes)
        })
    }
}

async fn pick_files(ctx: &Context, air: &Air) -> Option<Vec<PathBuf>> {
    let paths = ctx.hardware.pick::<Vec<PathBuf>>().get().await.ok()?;
    (ctx.air().me() == air.me() && !paths.is_empty()).then_some(paths)
}

fn read_import(path: &Path) -> Result<(&str, Vec<u8>), String> {
    let name = path.file_name().and_then(|name| name.to_str()).ok_or("The filename is not valid Unicode.")?;
    validate_name(name).map_err(|e| e.to_string())?;
    Ok((name, read_contents(path)?))
}

fn read_replacement(paths: &[PathBuf]) -> Result<Vec<u8>, String> {
    let [path] = paths else {return Err("Choose exactly one replacement file.".into());};
    read_contents(path)
}

fn read_contents(path: &Path) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|e| format!("Could not read the file: {e}"))?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() {return Err("Select individual files.".into());}
    if metadata.len() > MAX_FILE_SIZE as u64 {return Err(StorageError::FileTooLarge.to_string());}

    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_FILE_SIZE as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_FILE_SIZE {return Err(StorageError::FileTooLarge.to_string());}
    Ok(bytes)
}

fn export(ctx: &Context, name: &str, bytes: &[u8]) -> Result<Outcome, String> {
    let path = write_export(name, bytes).map_err(|e| e.to_string())?;
    ctx.hardware.share(&Data::File(path));
    Ok(Outcome::None)
}

fn write_export(name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    validate_name(name).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let directory = std::env::temp_dir().join(format!("fig-files-export-{}", Id::random()));
    let (mut builder, mut options) = (fs::DirBuilder::new(), fs::OpenOptions::new());
    #[cfg(unix)] {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        builder.mode(0o700);
        options.mode(0o600);
    }
    builder.create(&directory)?;
    let path = directory.join(name);
    options.write(true).create_new(true).open(&path)?.write_all(bytes)?;
    Ok(path)
}

// CHK listens for AIR changes. Wake it for a completed render or a local PDF page change too.
#[derive(Clone, Debug, Default)]
struct Pulse(Arc<Mutex<Vec<oneshot::Sender<()>>>>);

impl Pulse {
    fn listen(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        let mut listeners = self.0.lock().unwrap();
        listeners.retain(|tx| !tx.is_canceled());
        listeners.push(sender);
        receiver
    }

    fn notify(&self) {
        let listeners = std::mem::take(&mut *self.0.lock().unwrap());
        for listener in listeners {let _ = listener.send(());}
    }
}

#[derive(Debug)]
struct PreviewUpdates {
    catalog: Box<dyn chk::DynInstances>,
    pulse: Pulse,
    signal: oneshot::Receiver<()>,
}

impl Clone for PreviewUpdates {
    fn clone(&self) -> Self {
        // A newly drawn view only needs future completions.
        Self {catalog: self.catalog.clone(), pulse: self.pulse.clone(), signal: self.pulse.listen()}
    }
}

impl chk::DynInstances for PreviewUpdates {
    fn create(&self, _: prism::air::Request) -> Box<dyn chk::DynInstance> {
        panic!("Preview updates are read-only")
    }

    fn list(&self) -> HashMap<Id, Box<dyn chk::DynInstance>> {self.catalog.list()}

    fn try_next(&mut self) -> Option<Box<dyn chk::DynInstance>> {self.next().now_or_never()}

    fn next(&mut self) -> BoxFuture<'_, Box<dyn chk::DynInstance>> {
        Box::pin(async move {
            loop {
                let _ = (&mut self.signal).await;
                self.signal = self.pulse.listen();
                if let Some(instance) = self.list().into_values().next() {return instance;}
            }
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PageControl {
    selected: Rc<Cell<usize>>,
    pulse: Pulse,
}

impl PageControl {
    pub(crate) fn page(&self) -> usize {self.selected.get()}

    pub(crate) fn select(&self, page: usize) {
        if self.selected.replace(page) != page {self.pulse.notify();}
    }
}

#[derive(Clone, Debug)]
pub(super) enum Rendered {Photo(Image, Option<PdfPosition>), Text(String)}

#[derive(Clone, Copy, Debug)]
pub(super) struct PdfPosition {
    pub(super) page: usize,
    pub(super) count: usize,
}

struct RenderJob {
    file: FileSource,
    kind: EntryKind,
    extension: String,
    page: usize,
    result: Completion,
}

impl RenderJob {
    fn matches(&self, file: FileSource, entry: &Entry) -> bool {
        self.file == file && self.kind == entry.kind && self.extension == entry.extension()
    }
}

#[derive(Default)]
pub(super) struct Preview {
    control: PageControl,
    job: Option<RenderJob>,
}

impl Preview {
    pub(super) fn sources(&self, ctx: &Context) -> Vec<WatchSource> {
        let air = ctx.air();
        let pulse = self.control.pulse.clone();
        let updates = PreviewUpdates {catalog: air.instances::<Vault>().boxed(), signal: pulse.listen(), pulse};
        vec![
            air.instances::<Vault>().watch_all(),
            air.instances::<FileBlob>().watch_all(),
            air.instances::<SharedSpace>().watch_all(),
            (Box::new(updates), None),
        ]
    }

    pub(super) fn pages(&self, file: FileSource, entry: &Entry) -> Option<(PageControl, usize)> {
        let job = self.job.as_ref().filter(|job| job.matches(file, entry))?;
        let Ok(Rendered::Photo(_, Some(pdf))) = job.result.clone().now_or_never()? else {return None;};
        (pdf.count > 1).then(|| (self.control.clone(), pdf.count))
    }

    pub(super) fn poll(&mut self, ctx: &Context, file: FileSource, entry: &Entry) -> Option<Result<Rendered, String>> {
        if self.job.as_ref().is_some_and(|job| !job.matches(file, entry)) {
            self.control.select(0);
            self.job = None;
        }
        let page = self.control.page();
        if self.job.as_ref().is_none_or(|job| job.page != page) {
            self.job = None;
            let (current, bytes) = match file.load(&ctx.air()) {
                Ok(data) => data,
                Err(error) => return Some(Err(error)),
            };
            // The revision may have changed between drawing the row and reading its contents.
            let extension = entry.extension();
            if current.kind != entry.kind || current.extension() != extension {return None;}
            self.job = Some(RenderJob {
                file, kind: entry.kind.clone(), extension, page,
                result: start(current, bytes, page, self.control.pulse.clone()),
            });
        }
        let job = self.job.as_mut()?;
        let result = job.result.clone().now_or_never()?;
        if let Ok(Rendered::Photo(_, Some(pdf))) = &result {
            self.control.select(pdf.page);
            job.page = pdf.page;
        }
        Some(result)
    }
}

fn start(entry: Entry, bytes: Vec<u8>, page: usize, pulse: Pulse) -> Completion {
    let (sender, receiver) = oneshot::channel();
    let _ = std::thread::Builder::new().name("fig-preview".into()).spawn(move || {
        // A failed decoder still has to wake the view.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _ = sender.send(render(&entry, &bytes, page));
        }));
        pulse.notify();
    });
    receiver.map(|result| result.unwrap_or_else(|_| Err("This preview could not be loaded.".into())))
        .boxed().shared()
}

fn render(entry: &Entry, bytes: &[u8], page: usize) -> Result<Rendered, String> {
    let (mime, extension) = (entry.mime(), entry.extension());
    if mime == "image/svg+xml" || extension == "svg" {
        return Ok(Rendered::Photo(render_svg(bytes)?, None));
    }
    if mime == "application/pdf" || extension == "pdf" {
        let (image, position) = render_pdf(bytes, page)?;
        return Ok(Rendered::Photo(image, Some(position)));
    }
    if mime.starts_with("image/") {
        if !safe_image_dimensions(bytes) {return Err("This image is too large or its format is unsupported.".into());}
        let image = Image::read(bytes).map_err(|_| "This image could not be read.")?;
        return Ok(Rendered::Photo(bounded_image(image), None));
    }
    let text = excerpt(bytes, "\n\n[Preview shortened. Export for the complete file.]")
        .ok_or("This file format does not have a preview.")?;
    Ok(Rendered::Text(if text.is_empty() {"This file is empty.".into()} else {text}))
}

fn excerpt(bytes: &[u8], suffix: &str) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    if text.contains('\0') {return None;}
    Some(match text.char_indices().nth(16_000) {
        Some((end, _)) => format!("{}{suffix}", &text[..end]),
        None => text.to_owned(),
    })
}

pub(super) fn text_excerpt(bytes: &[u8]) -> Option<Display> {excerpt(bytes, "…").map(Display::text)}

fn bounded_image(image: Image) -> Image {
    let (width, height) = image.dimensions;
    let longest = width.max(height);
    if longest <= MAX_SIDE {return image;}
    let scale = |side: u32| (side * MAX_SIDE / longest).max(1);
    let size = (scale(width), scale(height));
    let pixels = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width, height, image.as_ref())
        .expect("Decoded preview dimensions match its pixels");
    let resized = image::imageops::resize(&pixels, size.0, size.1, image::imageops::FilterType::Lanczos3);
    rgba_image(size, resized.as_raw())
}

fn rgba_image(size: (u32, u32), rgba: &[u8]) -> Image {
    Image::new(size, rgba.chunks_exact(4).map(|p| Pixel {
        red: p[0], green: p[1], blue: p[2], alpha: p[3],
    }).collect())
}

fn safe_image_dimensions(bytes: &[u8]) -> bool {
    image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .is_some_and(|(w, h)| w > 0 && h > 0 && w <= 8192 && h <= 8192 && w * h <= 16_000_000)
}

pub(super) fn parse_page(text: &str, count: usize) -> Option<usize> {
    text.trim().parse::<usize>().ok()?.checked_sub(1).filter(|page| *page < count)
}

const MAX_NODES: usize = 10_000;
const MAX_DEPTH: usize = 32;
const MAX_FILTER_PRIMITIVES: usize = 32;
const MAX_INTERMEDIATE_PIXELS: u64 = 32_000_000;
const COMPLEX_SVG: &str = "This SVG is too complex to preview safely.";
const INVALID_SVG: &str = "This SVG could not be read.";

// Count expanded <use> references before usvg builds the render tree.
fn checked_xml(source: &str) -> Result<usvg::roxmltree::Document<'_>, &'static str> {
    use usvg::roxmltree::{Document, ParsingOptions};
    if source.contains("<!ENTITY") {return Err(COMPLEX_SVG);}
    let document = Document::parse_with_options(source, ParsingOptions {
        allow_dtd: true, nodes_limit: MAX_NODES as u32, ..Default::default()
    }).map_err(|_| INVALID_SVG)?;
    let mut ids = HashMap::new();
    for node in document.descendants() {
        if let Some(id) = node.attribute("id") {ids.entry(id).or_insert(node);}
    }

    let (mut nodes, mut filters) = (0, 0);
    let mut pending = vec![(document.root(), 0)];
    while let Some((node, depth)) = pending.pop() {
        nodes += 1;
        if depth > MAX_DEPTH || nodes > MAX_NODES {return Err(COMPLEX_SVG);}
        if node.is_element() && node.tag_name().name().starts_with("fe") {
            filters += 1;
            if filters > MAX_FILTER_PRIMITIVES {return Err(COMPLEX_SVG);}
        }
        if node.has_tag_name("use") {
            let href = node.attribute(("http://www.w3.org/1999/xlink", "href")).or_else(|| node.attribute("href"));
            if let Some(id) = href.and_then(|href| href.trim().strip_prefix('#'))
                && let Some(&target) = ids.get(id)
            {
                pending.push((target, depth + 1));
            }
        }
        pending.extend(node.children().map(|child| (child, depth + 1)));
    }
    Ok(document)
}

#[derive(Default)]
struct RenderBudget {
    nodes: usize,
    pixels: u64,
    segments: usize,
}

impl RenderBudget {
    fn pixels(&mut self, width: f32, height: f32, copies: usize) -> Result<(), &'static str> {
        if !width.is_finite() || !height.is_finite() || width < 0.0 || height < 0.0 {return Err(COMPLEX_SVG);}
        let pixels = f64::from(width.ceil()) * f64::from(height.ceil()) * copies as f64;
        if pixels > (MAX_INTERMEDIATE_PIXELS - self.pixels) as f64 {return Err(COMPLEX_SVG);}
        self.pixels += pixels as u64;
        Ok(())
    }

    fn group(&mut self, group: &usvg::Group, transform: Transform, depth: usize) -> Result<(), &'static str> {
        self.nodes += group.children().len() + 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {return Err(COMPLEX_SVG);}

        // Layers, clip paths and masks allocate separate surfaces, even on a small canvas.
        let transform = transform.pre_concat(group.transform());
        let bounds = group.layer_bounding_box().transform(transform).ok_or(COMPLEX_SVG)?;
        let extent = |side: f32| side.min(MAX_SIDE as f32 * 5.0) + 4.0;
        let (width, height) = (extent(bounds.width()), extent(bounds.height()));
        if group.should_isolate() {
            let primitives: usize = group.filters().iter().map(|f| f.primitives().len()).sum();
            if primitives > MAX_FILTER_PRIMITIVES {return Err(COMPLEX_SVG);}
            self.pixels(width, height, 1 + primitives * 3)?;
        }

        let mut clip = group.clip_path();
        while let Some(current) = clip {
            self.pixels(width, height, 2)?;
            self.group(current.root(), transform.pre_concat(current.transform()), depth + 1)?;
            clip = current.clip_path();
        }
        let mut mask = group.mask();
        while let Some(current) = mask {
            self.pixels(width, height, 3)?;
            self.group(current.root(), transform, depth + 1)?;
            mask = current.mask();
        }
        for primitive in group.filters().iter().flat_map(|filter| filter.primitives()) {
            if let usvg::filter::Kind::Image(image) = primitive.kind() {
                self.group(image.root(), transform, depth + 1)?;
            }
        }
        for node in group.children() {
            match node {
                usvg::Node::Group(child) => self.group(child, transform, depth + 1)?,
                usvg::Node::Text(text) => self.group(text.flattened(), transform, depth + 1)?,
                usvg::Node::Path(path) => {
                    self.segments += path.data().segments().count();
                    if self.segments > 100_000 {return Err(COMPLEX_SVG);}
                    let paints = [path.fill().map(|fill| fill.paint()), path.stroke().map(|stroke| stroke.paint())];
                    for paint in paints.into_iter().flatten() {
                        let usvg::Paint::Pattern(tile) = paint else {continue;};
                        let (sx, sy) = transform.pre_concat(tile.transform()).get_scale();
                        self.pixels(tile.rect().width() * sx, tile.rect().height() * sy, 1)?;
                        self.group(tile.root(), Transform::from_scale(sx, sy), depth + 1)?;
                    }
                }
                usvg::Node::Image(_) => {}
            }
        }
        Ok(())
    }
}

fn register_text_font(database: &mut usvg::fontdb::Database, bytes: &[u8]) {
    let faces = database.load_font_source(usvg::fontdb::Source::Binary(Arc::new(bytes.to_vec())));
    if let Some((family, _)) = faces.first().and_then(|id| database.face(*id))
        .and_then(|face| face.families.first()).cloned()
    {
        database.set_serif_family(family.clone());
        database.set_sans_serif_family(family);
    }
}

fn render_svg(bytes: &[u8]) -> Result<Image, String> {
    if bytes.len() > MAX_FILE_SIZE {return Err("This SVG is too large to preview.".into());}
    let document = checked_xml(std::str::from_utf8(bytes).map_err(|_| INVALID_SVG)?)?;

    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let mut database = usvg::fontdb::Database::new();
        database.load_system_fonts();
        let theme = pelican_chk::Application::theme(FigFiles::appearance(), &vec![]);
        if let Some(font) = theme.fonts().get_font("FontStyle::Text") {
            register_text_font(&mut database, font.bytes());
        }
        Arc::new(database)
    });

    // Never let imported SVGs open local files or recursively load nested documents.
    let blocked = AtomicBool::new(false);
    let decode = usvg::ImageHrefResolver::default_data_resolver();
    let options = usvg::Options {
        font_family: fonts.family_name(&usvg::fontdb::Family::Serif).to_string(),
        fontdb: fonts.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| {
                blocked.store(true, Ordering::Relaxed);
                None
            }),
            resolve_data: Box::new(|mime, data, options| {
                if data.len() > MAX_FILE_SIZE || !safe_image_dimensions(&data) {
                    blocked.store(true, Ordering::Relaxed);
                    return None;
                }
                decode(mime, data, options)
            }),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_xmltree(&document, &options).map_err(|_| INVALID_SVG)?;
    if blocked.load(Ordering::Relaxed) {
        return Err("This SVG uses linked or unsupported embedded images.".into());
    }
    let size = tree.size();
    let scale = MAX_SIDE as f32 / size.width().max(size.height());
    if !scale.is_finite() || scale <= 0.0 {return Err("This SVG has invalid dimensions.".into());}
    let side = |points: f32| (points * scale).round().clamp(1.0, MAX_SIDE as f32) as u32;
    let (width, height) = (side(size.width()), side(size.height()));
    let transform = Transform::from_scale(scale, scale);
    RenderBudget::default().group(tree.root(), transform, 0)?;
    let mut pixels = tiny_skia::Pixmap::new(width, height).ok_or("This SVG could not be rendered.")?;
    pixels.fill(tiny_skia::Color::WHITE);
    resvg::render(&tree, transform, &mut pixels.as_mut());
    Ok(rgba_image((width, height), pixels.data()))
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
const INVALID_SIZE: &str = "This PDF page has invalid dimensions.";

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn render_pdf(bytes: &[u8], requested: usize) -> Result<(Image, PdfPosition), String> {
    use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImageAlphaInfo,
        CGImageByteOrderInfo, CGPDFBox, CGPDFDocument, CGPDFPage, CGRectIntersection,
    };

    if bytes.len() > MAX_FILE_SIZE {return Err("PDF previews support files up to 8 MiB.".into());}
    let data = CFData::from_bytes(bytes);
    let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or("This PDF could not be read.")?;
    let document = CGPDFDocument::with_provider(Some(&provider)).ok_or("This file is not a readable PDF.")?;
    if !CGPDFDocument::is_unlocked(Some(&document)) {return Err("This PDF needs a password.".into());}
    let count = CGPDFDocument::number_of_pages(Some(&document));
    if count == 0 {return Err("This PDF has no readable pages.".into());}

    // A replacement can have fewer pages than the PDF in the page selector.
    let index = if requested < count {requested} else {0};
    let page = CGPDFDocument::page(Some(&document), index + 1).ok_or("This PDF page could not be read.")?;
    let crop = CGRectIntersection(
        CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox),
        CGPDFPage::box_rect(Some(&page), CGPDFBox::MediaBox),
    );
    if !crop.origin.x.is_finite() || !crop.origin.y.is_finite() {return Err(INVALID_SIZE.into());}
    let rotation = CGPDFPage::rotation_angle(Some(&page));
    let ((width, height), scale) = raster_size(crop.size.width, crop.size.height, rotation)?;

    let space = CGColorSpace::new_device_rgb().ok_or("The PDF color space could not be created.")?;
    let bitmap = CGImageByteOrderInfo::Order32Big.0 | CGImageAlphaInfo::PremultipliedLast.0;
    let stride = width as usize * 4;
    let mut rgba = vec![255u8; stride * height as usize];
    // SAFETY: The opaque RGBA buffer stays allocated and untouched until the context is dropped.
    let context = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(), width as usize, height as usize, 8, stride, Some(&space), bitmap,
        )
    }.ok_or("The PDF preview could not be created.")?;

    let bounds = CGRect {
        origin: CGPoint {x: 0.0, y: 0.0},
        size: CGSize {width: width as f64 / scale, height: height as f64 / scale},
    };
    // Core Graphics only scales the page down, so apply the pixel scale separately.
    CGContext::scale_ctm(Some(&context), scale, scale);
    let t = CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, bounds, 0, true);
    if ![t.a, t.b, t.c, t.d, t.tx, t.ty].into_iter().all(f64::is_finite) {return Err(INVALID_SIZE.into());}
    CGContext::concat_ctm(Some(&context), t);
    CGContext::draw_pdf_page(Some(&context), Some(&page));
    CGContext::flush(Some(&context));
    drop(context);
    Ok((rgba_image((width, height), &rgba), PdfPosition {page: index, count}))
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn render_pdf(_: &[u8], _: usize) -> Result<(Image, PdfPosition), String> {
    Err("PDF preview is available on macOS and iOS.".into())
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn raster_size(width: f64, height: f64, rotation: i32) -> Result<((u32, u32), f64), &'static str> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {return Err(INVALID_SIZE);}
    let (width, height) = match rotation.rem_euclid(360) {
        90 | 270 => (height, width),
        _ => (width, height),
    };
    let limit = f64::from(MAX_SIDE);
    let scale = (limit / width.max(height)).min(2.0);
    let pixels = |points: f64| (points * scale).round().clamp(1.0, limit) as u32;
    let size = (pixels(width), pixels(height));
    let scale = (f64::from(size.0) / width).min(f64::from(size.1) / height);
    if !scale.is_finite() || scale <= 0.0 {return Err(INVALID_SIZE);}
    Ok((size, scale))
}
