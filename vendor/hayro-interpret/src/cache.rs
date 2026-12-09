use crate::util::hash128;
use crate::{InterpreterWarning, WarningSinkFn};
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, Null, ObjRef, Object, Stream};
use kurbo::Affine;
use std::any::Any;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

type CacheMap = HashMap<u128, Option<Box<dyn Any + Send + Sync>>>;
/// The objects read from a document, by key. PdfCraft patch (48): the second field counts the
/// ICC profiles read through it ([`Cache::icc_profile_reads`]). PdfCraft patch (80): the third
/// counts the `/Indexed` lookup tables read ([`Cache::indexed_lookup_reads`]).
#[derive(Clone)]
pub(crate) struct Cache(Arc<Mutex<CacheMap>>, Arc<AtomicUsize>, Arc<AtomicUsize>);
impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

impl Cache {
    pub(crate) fn new() -> Self {
        Self(
            Arc::new(Mutex::new(HashMap::new())),
            Arc::default(),
            Arc::default(),
        )
    }

    /// PdfCraft patch (48): count one ICC profile read, the colour space of an `/ICCBased`
    /// profile no entry held yet being built from it.
    pub(crate) fn count_icc_profile_read(&self) {
        self.1.fetch_add(1, Ordering::Relaxed);
    }

    /// PdfCraft patch (48): how many ICC profiles were read through this cache.
    pub(crate) fn icc_profile_reads(&self) -> usize {
        self.1.load(Ordering::Relaxed)
    }

    /// PdfCraft patch (80): count one `/Indexed` lookup table read (a stream decoded or a
    /// string copied).
    pub(crate) fn count_indexed_lookup_read(&self) {
        self.2.fetch_add(1, Ordering::Relaxed);
    }

    /// PdfCraft patch (80): how many `/Indexed` lookup tables were read through this cache.
    pub(crate) fn indexed_lookup_reads(&self) -> usize {
        self.2.load(Ordering::Relaxed)
    }

    pub(crate) fn get_or_insert_with<T: Clone + Send + Sync + 'static>(
        &self,
        id: u128,
        f: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        let mut locked = self.0.lock().unwrap();

        // We can't use `get_or_insert_with` here, because if the closure makes another access to the
        // cache, we end up with a deadlock.
        match locked.entry(id) {
            Entry::Occupied(o) => o
                .get()
                .as_ref()
                .and_then(|val| val.downcast_ref::<T>().cloned()),
            Entry::Vacant(_) => {
                drop(locked);
                let val = f();
                self.0.lock().unwrap().insert(
                    id,
                    val.clone()
                        .map(|val| Box::new(val) as Box<dyn Any + Send + Sync>),
                );

                val
            }
        }
    }
}

/// PdfCraft patch: a byte-budgeted cache of decoded images, keyed by everything a decode reads
/// ([`DecodedImageKey`]). Image-heavy pages decode thousands of images; without this every tile
/// and every scale decodes them all again. Entries hold owned pixels, so a hit never changes
/// them; when an insert would pass the budget the whole map is dropped (a fresh epoch), which
/// only costs re-decoding, and an image larger than the whole budget is never kept. The budget
/// caps memory per interpreter cache. A poisoned lock decodes without the cache.
///
/// PdfCraft patch (91): a decode that fails is kept too, as the warnings it reported, so an
/// image drawn again and again that doesn't decode (damaged data, a JPX or JBIG2 stream its
/// decoder refuses) isn't decoded again at every draw: a later draw reports the same warnings
/// and gets nothing, as the decode did. A failure counts [`FAILED_DECODE_BYTES`] towards the
/// budget, so failures can't grow the map without bound either. A failure that may come from
/// what the page had left (its JBIG2 allowance, `ContentTruncated`) isn't kept: another page,
/// or the same page drawn again, starts with a fresh allowance. One that left out a JBIG2 mask
/// for a limit its stream reaches by itself is kept, with the image it takes along (patch 73,
/// [`note_stream_limited`]): decoding them again would only refuse them again, and an image of
/// any size under such a mask was decoded again at every draw.
#[derive(Clone)]
pub(crate) struct DecodedImageCache {
    inner: Arc<Mutex<DecodedImageCacheInner>>,
    /// Whether the render this handle serves is a preview (`InterpreterSettings::preview`).
    /// Part of every key, so a preview's entries are never handed to a final render.
    pub(crate) preview: bool,
    /// Dokuman patch (1): the decoded images this cache shares with the caches of other
    /// threads and of other versions of its document ([`SharedImages`]), if it shares any.
    shared: Option<SharedPart>,
}

/// Dokuman patch (1): decoded images shared by every interpreter cache made with it
/// ([`crate::InterpreterCache::with_shared_images`]): by the threads that draw one document,
/// and by the versions of a document that all start with the same bytes (a file and the
/// same file with a revision appended, as an editor writes it for each edit).
///
/// Without it every thread decodes a page's images for itself, and decodes them again each
/// time the document is replaced by its next version: on a page with a large picture that
/// was most of the time of every draw that followed an edit.
///
/// An image is shared only by what its decode reads, wherever that is known cheaply: its
/// stream, its dictionary and every object they lead to, each by where it lies in the bytes
/// the versions have in common, or by its own bytes when it lies elsewhere (in an appended
/// revision or an object stream). An image that can't be told so (an encrypted stream, a
/// default colour space, too many objects) is cached by each thread for itself, as before.
#[derive(Clone, Default)]
pub struct SharedImages(Arc<Mutex<DecodedImageCacheInner>>);

impl SharedImages {
    /// An empty set of shared decoded images.
    pub fn new() -> Self {
        Self::default()
    }

    /// How many decodes the caches sharing these images ran for them (their misses), for
    /// diagnostics and tests. 0 when the lock is poisoned.
    pub fn decodes(&self) -> usize {
        self.0.lock().map(|locked| locked.decodes).unwrap_or(0)
    }
}

/// Dokuman patch (1): what a [`DecodedImageCache`] needs to share images: the shared map,
/// where the bytes its document has in common with the other versions lie in memory, and
/// the identities it worked out for its document's images so far.
#[derive(Clone)]
struct SharedPart {
    inner: Arc<Mutex<DecodedImageCacheInner>>,
    base: usize,
    len: usize,
    known: Arc<Mutex<HashMap<(usize, usize), Option<u128>>>>,
}

/// Dokuman patch (1): no identity is worked out for an image whose objects nest deeper.
const MAX_IDENTITY_DEPTH: usize = 16;
/// Dokuman patch (1): no identity is worked out for an image that leads to more objects.
const MAX_IDENTITY_OBJECTS: usize = 2048;

impl SharedPart {
    /// Where `bytes` lie in the bytes the versions have in common, if they lie there.
    fn place(&self, bytes: &[u8]) -> Option<usize> {
        let at = (bytes.as_ptr() as usize).checked_sub(self.base)?;
        (at.checked_add(bytes.len())? <= self.len).then_some(at)
    }

    /// What tells the image `stream` and everything its decode can read from the document
    /// apart from every other, in every version of the document; `None` when that is not
    /// known cheaply.
    fn identity(&self, stream: &Stream<'_>) -> Option<u128> {
        let dict = stream.dict().data();
        let memo = (dict.as_ptr() as usize, dict.len());
        if let Ok(known) = self.known.lock()
            && let Some(identity) = known.get(&memo)
        {
            return *identity;
        }
        let mut walk = IdentityWalk {
            part: self,
            state: siphasher::sip128::SipHasher13::new(),
            seen: std::collections::HashSet::new(),
            left: MAX_IDENTITY_OBJECTS,
        };
        let identity = walk.stream(stream, 0).map(|()| {
            use siphasher::sip128::Hasher128;
            walk.state.finish128().as_u128()
        });
        if let Ok(mut known) = self.known.lock() {
            known.insert(memo, identity);
        }
        identity
    }
}

/// Dokuman patch (1): goes through an image's stream and every object it leads to, hashing
/// each one's place in the common bytes, or its own bytes when it lies elsewhere.
struct IdentityWalk<'p> {
    part: &'p SharedPart,
    state: siphasher::sip128::SipHasher13,
    /// The dictionaries and arrays gone through already (objects can refer to each other).
    seen: std::collections::HashSet<(usize, usize)>,
    left: usize,
}

impl IdentityWalk<'_> {
    /// Notes the bytes of a dictionary or an array; `false` when they were gone through
    /// already. `None` once the image led to too many objects.
    fn container(&mut self, kind: u8, bytes: &[u8]) -> Option<bool> {
        use std::hash::Hash;
        self.left = self.left.checked_sub(1)?;
        match self.part.place(bytes) {
            Some(at) => (kind, 0_u8, at, bytes.len()).hash(&mut self.state),
            None => (kind, 1_u8, bytes).hash(&mut self.state),
        }
        Some(self.seen.insert((bytes.as_ptr() as usize, bytes.len())))
    }

    fn object(&mut self, object: &Object<'_>, depth: usize) -> Option<()> {
        use std::hash::Hash;
        match object {
            Object::Dict(dict) => self.dict(dict, depth),
            Object::Array(array) => self.array(array, depth),
            Object::Stream(stream) => self.stream(stream, depth),
            scalar => {
                self.left = self.left.checked_sub(1)?;
                (b's', scalar.cache_key()).hash(&mut self.state);
                Some(())
            }
        }
    }

    fn dict(&mut self, dict: &Dict<'_>, depth: usize) -> Option<()> {
        use std::hash::Hash;
        if depth > MAX_IDENTITY_DEPTH {
            return None;
        }
        if !self.container(b'd', dict.data())? {
            return Some(());
        }
        // In the order of the names: a dictionary hands out its keys in no fixed order.
        let mut keys = dict.keys().collect::<Vec<_>>();
        keys.sort_by(|a, b| a.as_ref().cmp(b.as_ref()));
        for key in keys {
            match dict.get_raw::<Object<'_>>(key.as_ref())? {
                MaybeRef::NotRef(object) => self.object(&object, depth + 1)?,
                // What the reference leads to in this version of the document; one that leads
                // nowhere may lead somewhere in another version.
                MaybeRef::Ref(reference) => match dict.get::<Object<'_>>(key.as_ref()) {
                    Some(object) => self.object(&object, depth + 1)?,
                    None => (b'm', reference.obj_number, reference.gen_number).hash(&mut self.state),
                },
            }
        }
        Some(())
    }

    fn array(&mut self, array: &Array<'_>, depth: usize) -> Option<()> {
        if depth > MAX_IDENTITY_DEPTH {
            return None;
        }
        if !self.container(b'a', array.data())? {
            return Some(());
        }
        let items = array.raw_iter().count();
        let mut resolved = 0;
        for object in array.iter::<Object<'_>>() {
            resolved += 1;
            self.object(&object, depth + 1)?;
        }
        // An item that could not be read here may be readable in another version.
        (resolved == items).then_some(())
    }

    fn stream(&mut self, stream: &Stream<'_>, depth: usize) -> Option<()> {
        use std::hash::Hash;
        // Decrypted data is a copy: nothing says cheaply that two copies are the same.
        let std::borrow::Cow::Borrowed(data) = stream.raw_data() else {
            return None;
        };
        self.left = self.left.checked_sub(1)?;
        match self.part.place(data) {
            Some(at) => (b'r', 0_u8, at, data.len()).hash(&mut self.state),
            None => (b'r', 1_u8, data).hash(&mut self.state),
        }
        self.dict(stream.dict(), depth)
    }
}

/// PdfCraft patch: what a decoded image depends on. Two images share an entry only when all of
/// it is equal:
/// - where the stream's dictionary lies in the document's data (`dict_at`, `dict_len`): a
///   stream's data follows its dictionary, so this tells apart streams whose dictionaries are
///   byte for byte the same (two uncompressed images of one size), which `dict_hash` alone
///   would not; the data stays put for as long as the document (and so this cache) lives;
/// - the dictionary's bytes (`dict_hash`: `/Decode`, `/ColorSpace`, `/SMask`, `/Mask`,
///   `/BitsPerComponent`, filters, …) and its object (`obj`: the decryption key depends on it);
/// - whether it is decoded as a mask, a stencil mask, raster or mask output, interpolation,
///   the decode target size (only for an image a JPX stream decodes, which is the only
///   decode that reads it: PdfCraft patch 32), and preview or final quality;
/// - the default colour space drawn in place of the image's device space, if any (the cache
///   key of its object, PdfCraft patch 38): the same image can be drawn by resources with a
///   `/DefaultRGB` and by resources without one.
///
/// A transfer function (graphics state `/TR`) also changes the pixels and has no cheap key, so
/// an image drawn under one is not cached; neither is an inline image, whose dictionary lives in
/// a content stream and whose colour space can be a name resolved through the resources.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DecodedImageKey {
    pub(crate) mask_output: bool,
    pub(crate) dict_at: usize,
    pub(crate) dict_len: usize,
    pub(crate) dict_hash: u128,
    pub(crate) obj: Option<(i32, i32)>,
    pub(crate) is_mask: bool,
    pub(crate) is_stencil_mask: bool,
    pub(crate) interpolate: bool,
    pub(crate) default_space: Option<u128>,
    pub(crate) target: Option<(u32, u32)>,
    pub(crate) preview: bool,
    /// PdfCraft patch (82): the size a soft mask far larger than where it is drawn was averaged
    /// down to (`ImageXObject::decoded_soft_mask`), `None` for a mask kept at its own size.
    pub(crate) shrunk_to: Option<(u32, u32)>,
    /// Dokuman patch (1): for an image kept among the shared images ([`SharedImages`]), what
    /// tells it and everything its decode reads apart in every version of the document;
    /// `dict_at` and `dict_len`, which only hold for one version in memory, are then 0.
    pub(crate) shared: Option<u128>,
    /// Dokuman patch (2): for a copy of the image a device shrank for drawing ([`ShrunkImages`]),
    /// the size it was shrunk to and which of the device's shrinks made it; `None` for the
    /// decoded image itself.
    pub(crate) shrunk_for_device: Option<(u32, u32, u8)>,
}

/// Dokuman patch (2): where a device keeps the copies of one decoded image that it shrank for
/// drawing, beside the decoded image in its cache (among the shared images when the image is
/// kept there, see [`SharedImages`]).
///
/// A picture larger than where it is drawn is averaged down to that size at every draw, and a
/// page drawn in tiles or strips averages the whole picture down once for each of them: with
/// the decode shared, that was most of what was left of drawing a page with a large picture.
/// What a shrink gives depends only on the decoded image and the size, so it is kept by the
/// decoded image's key and that size.
pub struct ShrunkImages {
    cache: DecodedImageCache,
    key: DecodedImageKey,
    /// How many bytes the cache's entries may take together (as for the decoded images).
    budget: usize,
}

impl ShrunkImages {
    pub(crate) fn new(cache: &DecodedImageCache, key: DecodedImageKey, budget: usize) -> Self {
        Self {
            cache: cache.clone(),
            key,
            budget,
        }
    }

    fn key(&self, to: (u32, u32), kind: u8) -> DecodedImageKey {
        DecodedImageKey {
            shrunk_for_device: Some((to.0, to.1, kind)),
            ..self.key
        }
    }

    /// The copy shrunk to `to` by the shrink number `kind` (the device's own numbering of its
    /// ways to shrink), if one is kept.
    pub fn get(&self, to: (u32, u32), kind: u8) -> Option<Vec<u8>> {
        let kept = self.cache.kept_in(&self.key).lock().ok()?.map.get(&self.key(to, kind)).and_then(|entry| match entry {
            DecodedEntry::Decoded(pixels) => Some(pixels.clone()),
            DecodedEntry::Failed(_) => None,
        })?;
        kept.downcast_ref::<Vec<u8>>().cloned()
    }

    /// Keeps `pixels` as the copy shrunk to `to` by the shrink number `kind`.
    pub fn keep(&self, to: (u32, u32), kind: u8, pixels: &[u8]) {
        if pixels.len() > self.budget {
            return;
        }
        let entry = DecodedEntry::Decoded(Arc::new(pixels.to_vec()));
        let Ok(mut locked) = self.cache.kept_in(&self.key).lock() else {
            return;
        };
        if locked.bytes.saturating_add(pixels.len()) > self.budget {
            locked.map.clear();
            locked.bytes = 0;
        }
        if locked.map.insert(self.key(to, kind), entry).is_none() {
            locked.bytes = locked.bytes.saturating_add(pixels.len());
        }
    }

    /// [`Self::get`], or what `shrink` makes, kept for the next draw when it makes something.
    pub fn get_or_shrink(&self, to: (u32, u32), kind: u8, shrink: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
        if let Some(kept) = self.get(to, kind) {
            return Some(kept);
        }
        let pixels = shrink()?;
        self.keep(to, kind, &pixels);
        Some(pixels)
    }
}

/// PdfCraft patch (91): what the budget charges for a failed decode, about what its key and
/// entry take in the map.
const FAILED_DECODE_BYTES: usize = 128;

/// PdfCraft patch (91): with the warnings of a failure kept, that it left out a JBIG2 mask for a
/// limit its stream reaches by itself ([`note_stream_limited`]); no warning's flag.
const STREAM_LIMITED: u8 = 128;

std::thread_local! {
    static LEFT_OUT_BY_STREAM_LIMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// PdfCraft patch (73): note, wherever a decode reports `ContentTruncated` for an image or a kept
/// failure replays it, whether that left out a JBIG2 mask for a limit its stream reaches by itself
/// (`hayro_syntax::jbig2_limited_by_stream`): its failure, and the failure of the image it takes
/// along, is then the stream's to keep, since decoding it again refuses it again.
pub(crate) fn note_stream_limited(limited: bool) {
    LEFT_OUT_BY_STREAM_LIMIT.with(|left_out| left_out.set(limited));
}

fn stream_limited() -> bool {
    LEFT_OUT_BY_STREAM_LIMIT.with(std::cell::Cell::get)
}

/// PdfCraft patch (91): what a [`DecodedImageCache`] keeps for a key.
enum DecodedEntry {
    /// The decoded image. Dokuman patch (1): counted, so a hit copies its pixels after it
    /// has let go of the lock, which threads sharing images would otherwise queue for.
    Decoded(Arc<dyn Any + Send + Sync>),
    /// The decode failed, reporting these warnings ([`warning_bit`] flags).
    Failed(u8),
}

/// PdfCraft patch (91): `warning` as a flag in a set of warnings.
fn warning_bit(warning: InterpreterWarning) -> u8 {
    match warning {
        InterpreterWarning::UnsupportedFont => 1,
        InterpreterWarning::ImageDecodeFailure => 2,
        InterpreterWarning::ContentTruncated => 4,
        InterpreterWarning::ColorFallback => 8,
        InterpreterWarning::Type3WidthsMissing => 16,
        InterpreterWarning::MalformedIndexedImage => 32,
    }
}

/// PdfCraft patch (91): the warnings in a set of [`warning_bit`] flags.
fn warnings_in(bits: u8) -> impl Iterator<Item = InterpreterWarning> {
    [
        InterpreterWarning::UnsupportedFont,
        InterpreterWarning::ImageDecodeFailure,
        InterpreterWarning::ContentTruncated,
        InterpreterWarning::ColorFallback,
        InterpreterWarning::Type3WidthsMissing,
        InterpreterWarning::MalformedIndexedImage,
    ]
    .into_iter()
    .filter(move |warning| bits & warning_bit(*warning) != 0)
}

#[derive(Default)]
struct DecodedImageCacheInner {
    map: HashMap<DecodedImageKey, DecodedEntry>,
    bytes: usize,
    /// PdfCraft patch (32): how many keyed decodes ran (cache misses).
    decodes: usize,
    /// PdfCraft patch (82): how many of `decodes` were of masks (keys with `mask_output`).
    mask_decodes: usize,
}

impl DecodedImageCache {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(DecodedImageCacheInner::default())),
            preview: false,
            shared: None,
        }
    }

    /// Dokuman patch (1): where the entry for `key` is kept: among the shared images when the
    /// key has a shared identity, in this cache's own map otherwise.
    fn kept_in(&self, key: &DecodedImageKey) -> &Arc<Mutex<DecodedImageCacheInner>> {
        match (&self.shared, key.shared) {
            (Some(shared), Some(_)) => &shared.inner,
            _ => &self.inner,
        }
    }

    /// Dokuman patch (1): a cache that keeps what it can among `images`, for a document whose
    /// first bytes, `stable`, are the same in every version of it that shares `images`.
    pub(crate) fn sharing(images: &SharedImages, stable: &[u8]) -> Self {
        Self {
            shared: Some(SharedPart {
                inner: images.0.clone(),
                base: stable.as_ptr() as usize,
                len: stable.len(),
                known: Arc::default(),
            }),
            ..Self::new()
        }
    }

    /// Dokuman patch (1): the identity of the image `stream` among the shared images, if this
    /// cache shares images and the image can be told apart cheaply (see [`SharedImages`]).
    pub(crate) fn shared_identity(&self, stream: &Stream<'_>) -> Option<u128> {
        self.shared.as_ref()?.identity(stream)
    }

    /// PdfCraft patch (32): how many decodes the cache was asked to keep (its misses), for
    /// diagnostics and tests. 0 when the lock is poisoned.
    pub(crate) fn decodes(&self) -> usize {
        self.inner.lock().map(|locked| locked.decodes).unwrap_or(0)
    }

    /// PdfCraft patch (82): how many of [`Self::decodes`] were of soft masks and `/Mask` images,
    /// for tests. 0 when the lock is poisoned.
    pub(crate) fn mask_decodes(&self) -> usize {
        self.inner
            .lock()
            .map(|locked| locked.mask_decodes)
            .unwrap_or(0)
    }

    /// The same cache, for a preview (`true`) or a final render.
    pub(crate) fn for_render(&self, preview: bool) -> Self {
        Self {
            inner: self.inner.clone(),
            preview,
            shared: self.shared.clone(),
        }
    }

    /// The decoded image for `key`, from the cache or from `f`, which decodes reporting its
    /// warnings to the sink it is handed. `None` as the key decodes without the cache.
    /// PdfCraft patch (91): `sink` gets the warnings of the decode, or those of the failed
    /// decode kept for `key`.
    pub(crate) fn get_or_insert_with<T: Clone + Send + Sync + 'static>(
        &self,
        key: Option<DecodedImageKey>,
        budget: usize,
        size_of: impl FnOnce(&T) -> usize,
        sink: &WarningSinkFn,
        f: impl FnOnce(&WarningSinkFn) -> Option<T>,
    ) -> Option<T> {
        let Some(key) = key else { return f(sink) };
        // Dokuman patch (1): an image with a shared identity is kept among the shared images.
        let inner = self.kept_in(&key);
        // Fast path: a hit clones the pixels without decoding, and a kept failure reports its
        // warnings again without decoding.
        let hit = match inner.lock() {
            Ok(locked) => match locked.map.get(&key) {
                Some(DecodedEntry::Decoded(val)) => Some(Ok(val.clone())),
                Some(DecodedEntry::Failed(bits)) => Some(Err(*bits)),
                None => None,
            },
            // A thread panicked while holding the lock: decode without the cache.
            Err(_) => return f(sink),
        };
        match hit {
            // An entry of another type under the key (there is none) decodes as a miss.
            Some(Ok(hit)) => {
                if let Some(hit) = hit.downcast_ref::<T>() {
                    return Some(hit.clone());
                }
            }
            Some(Err(bits)) => {
                note_stream_limited(bits & STREAM_LIMITED != 0);
                warnings_in(bits).for_each(|warning| sink(warning));
                return None;
            }
            None => {}
        }
        // Miss: decode without holding the lock (decoding must never deadlock the cache),
        // noting the warnings it reports.
        let reported = Arc::new(AtomicU8::new(0));
        let recording: WarningSinkFn = {
            let (reported, sink) = (reported.clone(), sink.clone());
            Arc::new(move |warning| {
                reported.fetch_or(warning_bit(warning), Ordering::Relaxed);
                sink(warning);
            })
        };
        let val = f(&recording);
        let reported = reported.load(Ordering::Relaxed);
        let Ok(mut locked) = inner.lock() else {
            return val;
        };
        locked.decodes = locked.decodes.saturating_add(1);
        if key.mask_output {
            locked.mask_decodes = locked.mask_decodes.saturating_add(1);
        }
        // Another thread may have decoded it meanwhile: keep the first copy.
        match locked.map.get(&key) {
            Some(DecodedEntry::Decoded(existing)) => {
                if let Some(existing) = existing.downcast_ref::<T>() {
                    return Some(existing.clone());
                }
            }
            Some(DecodedEntry::Failed(_)) if val.is_none() => return None,
            _ => {}
        }
        let truncated = reported & warning_bit(InterpreterWarning::ContentTruncated) != 0;
        let size = match &val {
            Some(v) => size_of(v),
            // A failure the page's JBIG2 allowance may have caused isn't the image's to keep, nor
            // one a JBIG2 decode's work did, which may be the page's too.
            None if hayro_syntax::page_jbig2_work_spent() || (truncated && !stream_limited()) => {
                return None;
            }
            None => FAILED_DECODE_BYTES,
        };
        if size > budget {
            return val;
        }
        if locked.bytes.saturating_add(size) > budget {
            locked.map.clear();
            locked.bytes = 0;
        }
        let entry = match &val {
            Some(val) => DecodedEntry::Decoded(Arc::new(val.clone())),
            // Here only when a limit of its stream refused the mask that left it out (above).
            None if truncated => DecodedEntry::Failed(reported | STREAM_LIMITED),
            None => DecodedEntry::Failed(reported),
        };
        // An entry replaced (a failure another thread kept) isn't given back: the budget
        // errs towards a fresh epoch.
        locked.bytes = locked.bytes.saturating_add(size);
        locked.map.insert(key, entry);
        val
    }
}

/// A trait for objects that can generate a unique cache key.
pub trait CacheKey {
    /// Returns the cache key for this object.
    fn cache_key(&self) -> u128;
}

impl<T: CacheKey, U: CacheKey> CacheKey for (T, U) {
    fn cache_key(&self) -> u128 {
        hash128(&(self.0.cache_key(), self.1.cache_key()))
    }
}

impl CacheKey for Dict<'_> {
    fn cache_key(&self) -> u128 {
        hash128(self.data())
    }
}

impl CacheKey for Stream<'_> {
    fn cache_key(&self) -> u128 {
        self.dict().cache_key()
    }
}

impl CacheKey for Null {
    fn cache_key(&self) -> u128 {
        hash128(self)
    }
}

impl CacheKey for bool {
    fn cache_key(&self) -> u128 {
        hash128(self)
    }
}

impl CacheKey for hayro_syntax::object::Number {
    fn cache_key(&self) -> u128 {
        hash128(&self.as_f64().to_bits())
    }
}

impl CacheKey for hayro_syntax::object::String<'_> {
    fn cache_key(&self) -> u128 {
        hash128(self.as_ref())
    }
}

impl CacheKey for Name<'_> {
    fn cache_key(&self) -> u128 {
        hash128(self)
    }
}

impl CacheKey for Array<'_> {
    fn cache_key(&self) -> u128 {
        hash128(self.data())
    }
}

impl CacheKey for Object<'_> {
    fn cache_key(&self) -> u128 {
        match self {
            Object::Null(n) => n.cache_key(),
            Object::Boolean(b) => b.cache_key(),
            Object::Number(n) => n.cache_key(),
            Object::String(s) => s.cache_key(),
            Object::Name(n) => n.cache_key(),
            Object::Dict(d) => d.cache_key(),
            Object::Array(a) => a.cache_key(),
            Object::Stream(s) => s.cache_key(),
        }
    }
}

impl CacheKey for ObjRef {
    fn cache_key(&self) -> u128 {
        hash128(self)
    }
}

impl<T: CacheKey> CacheKey for MaybeRef<T> {
    fn cache_key(&self) -> u128 {
        match self {
            Self::Ref(r) => r.cache_key(),
            Self::NotRef(o) => o.cache_key(),
        }
    }
}

impl CacheKey for Affine {
    fn cache_key(&self) -> u128 {
        let c = self.as_coeffs();
        hash128(&[
            c[0].to_bits(),
            c[1].to_bits(),
            c[2].to_bits(),
            c[3].to_bits(),
            c[4].to_bits(),
            c[5].to_bits(),
        ])
    }
}

impl CacheKey for u128 {
    fn cache_key(&self) -> u128 {
        hash128(self)
    }
}
