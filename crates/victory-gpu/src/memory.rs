//! Title memory by address, for translated shaders that read and write
//! through raw 40-bit addresses (`victory_shader::emit::SLOT_MEMORY`: the
//! console's ray-tracing structure builder and the programs that walk its
//! structures; the structures themselves lie in plain title memory, in no
//! buffer object).
//!
//! A 64 KiB page in a title buffer that holds all of it is in that buffer's
//! copy ([`crate::shadow`]), which every other access uses. A page outside
//! buffers has a page of its own in an **arena**: memory of ours with a copy
//! on the card ([`crate::shadow::by_address`]). The streamed structures lie
//! anywhere between other data (6.6 GB of title memory in 4 MiB windows, run
//! light-1; 8 GB in windows of 256 KiB, light-2), so a page is what is kept.
//!
//! This module keeps what a shader needs to find the pages:
//!
//! - the **directory**: per 64 KiB page of title address space the number
//!   of the copy that holds the page (0: none) and the page's byte offset
//!   in it; one for all lists, entries only ever go from empty to filled.
//!   The CPU writes it in memory of its own and shaders read a copy of that
//!   on the card, brought up to date as title memory is (over the bus, every
//!   step of every ray waited for it);
//! - per view heap a run of slots with a raw unordered access view of each
//!   numbered copy (slot 0 of the run: a null view, for pages without a
//!   copy);
//! - the **faults**: the page numbers shaders found empty, read back here
//!   once a frame, so the pages are there from the next frame on. A pointer a
//!   shader takes out of memory cannot be known before it runs.
//!
//! **A page that is not there when a shader touches it is a lost access**:
//! the read gives 0, the store is dropped, and the fault note only helps
//! the next frame. For the structure builder that is the same as a dropped
//! stage, so before one of its dispatches the host makes ready what it can
//! see the dispatch name:
//!
//! - 256 KiB from each root view outside buffers, and where title memory has a
//!   packed ("dehydrated") structure there, all of it: the title ships its
//!   structures packed, and the builder's rehydration stages unpack each in
//!   place once it is streamed in;
//! - 4 MiB from each unordered access view outside buffers (structures built);
//! - the page of each pair of root constants that is a title address and of
//!   each root constant that is one in 256-byte units;
//! - the first page of every structure a list's upload memory names
//!   (a top-level build's instances).
//!
//! **What comes back to title memory**: what the builder stores in title
//! buffers of at most [`BACK`] bytes it names (the sizes the title reads to
//! make a structure smaller). Structures and scratch memory stay on the card
//! (the first whole run of the builder wrote garbage over the title's
//! objects). So an arena's page is the only place a structure is whole, and
//! title memory must not go over it: of a page the title wrote only the
//! dwords that changed since they were last taken go up. A packed structure
//! goes up whole when the builder comes to it, whatever is known of it: the
//! same bytes streamed in again do not differ from those last taken, and the
//! card holds them unpacked (run light-3: a quarter of the structures
//! unpacked a second time, into garbage all over their neighbours).
//!
//! **Stores are bounded**: a structure the builder misreads makes it store
//! anywhere. Pages of title buffers take its stores only once one of its
//! dispatches was given that buffer as an unordered access view (its scratch
//! memory, its results); what else a store reaches is an arena's.
//!
//! A packed structure is gone when title memory has no header of it any more
//! (looked at over [`SWEEP`] frames); the pages it alone has are given back.
//!
//! shortcut: a page held for anything else is kept for the rest of the run.
//! shortcut: pages a list does not name are looked at again in turn, over
//! [`SWEEP`] frames.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use victory_shader::emit::{MEMORY_FAULTS, MEMORY_PAGES, MEMORY_READ_ONLY};
use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::host::HostHeap;
use crate::host::{HostList, host};
use crate::shadow::Shadow;

/// Copies that can be numbered (the run of heap slots is one longer).
const COPIES: u32 = (1 << 12) - 1;
/// A directory page.
const PAGE: u64 = 1 << 16;
/// An arena's bytes.
const ARENA: u64 = 64 << 20;
/// What is compared at a time.
const PIECE: usize = 4096;
/// Pages held, at most (3 GiB).
const MOST: usize = 3 << 14;
/// Pages of title memory with small title buffers in them, at most.
const WINDOWS: usize = 512;
/// The biggest packed structure taken for one.
const PACKED: u64 = 64 << 20;
/// For so many frames what a page holds may still be on its way.
const YOUNG: u64 = 4;
/// Free pages there are, at least, when a list is recorded.
const SPARE: usize = 1024;
/// A packed structure not named for so many frames is another one.
const AGAIN: u64 = 8;
/// From a root view; from one that is written (a structure being built).
const VIEW: u64 = 256 << 10;
const BUILT: u64 = 4 << 20;
/// The biggest title buffer whose builder results come back.
const BACK: u64 = 256 << 10;
/// Pages taken from the faults in one frame, at most: a ray in a structure
/// that is not right goes anywhere, and 2,048 a frame took all the pages there
/// are in the first seconds (run light-4).
const FAULTS: usize = 128;

/// Pages taken from the faults held at once, at most (`VICTORY_MEMORY_FAULT_MB`,
/// 512 by default): a pool, the oldest given back for new ones
/// ([`Memory::room_for_fault`]). It was 2,048 pages (128 MB) for the whole
/// run: every run on an RX 9070 XT reached that in its first seconds, and from
/// then on 140-780 pages a frame of real ray-tracing data in title memory
/// (rooms entered later, rays out through windows) read zeros for the rest of
/// the run: speckled, over-bright indirect light indoors. Only the title's own
/// committed GPU memory is taken ([`Memory::possible`]), so wild pointers do
/// not use this up. Such pages are read-only to shaders until something names
/// them itself, so the card never holds the only copy of what is in them and
/// giving one back loses nothing.
fn faults_all() -> usize {
    static ALL: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *ALL.get_or_init(|| {
        let mb = std::env::var("VICTORY_MEMORY_FAULT_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(512);
        (mb.saturating_mul(1 << 20) / PAGE) as usize
    })
}
/// Frames over which every page is looked at once.
const SWEEP: usize = 128;

/// What a draw or dispatch does with title memory by address.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Use {
    Reads,
    /// Stores by address, as the structure builder; `back`: its results in
    /// small title buffers come back.
    Builds { back: bool },
}

/// A page of title memory in an arena.
struct Held {
    /// Where in the arena's memory, and the arena's place in `copies`.
    at: usize,
    copy: usize,
    /// The write-watch asking after which it was last taken (0: never).
    taken: u64,
    /// The frame it was last looked at in, and the one it came in.
    looked: u64,
    born: u64,
    /// Packed structures that have bytes in it, and whether it is held for
    /// them alone.
    owners: u32,
    theirs: bool,
    /// Taken only because a shader found it missing: read-only to shaders
    /// (so the card never holds the only copy of what is in it) and given
    /// back when the pool of such pages is full ([`Memory::room_for_fault`]).
    /// Anything that names the page itself makes it an ordinary page.
    fault: bool,
}

/// A page taken from a fault is given back no sooner than this many frames
/// after it came (pages a room's rays need are not thrown out at once).
const FAULT_AGE: u64 = 90;
/// A place a page was given back from is used again after so many frames:
/// work in flight may still read it through the directory it had.
const COOL: u64 = 2 * YOUNG;

/// A packed structure the builder came to.
struct Packed {
    /// The frame it last did.
    frame: u64,
    len: u64,
    /// Its first two dwords in title memory.
    header: u64,
}

struct Memory {
    /// The CPU's entries (number, offset), and the copy shaders read.
    directory: (*mut u32, Arc<Shadow>),
    faults: (ID3D12Resource, *mut u32, u64),
    /// Copy `n` is `copies[n - 1]`.
    copies: Vec<Arc<Shadow>>,
    /// Places of title buffers' copies among `copies`.
    numbers: HashMap<usize, usize>,
    /// Arenas: place in `copies`, address.
    arenas: Vec<(usize, usize)>,
    /// By title page.
    pages: HashMap<u64, Held>,
    /// Their numbers in the order they came, and where the sweep is.
    order: Vec<u64>,
    sweep: usize,
    /// Windows of title memory itself ([`Memory::map`]).
    windows: usize,
    /// Packed structures the builder came to: the frame it last did.
    packed: HashMap<u64, Packed>,
    /// Their addresses in the order they came, and where the sweep is.
    packed_order: Vec<u64>,
    packed_sweep: usize,
    /// Places of pages that are free: the copy, the address in the arena.
    free: Vec<(usize, usize)>,
    /// Copies of title buffers the builder may store in.
    open: std::collections::HashSet<usize>,
    /// Pages taken from faults, since the start.
    faulted: usize,
    /// Pages taken from faults that may be given back, oldest first: the
    /// page and the frame it came (an entry whose page is no longer such a
    /// page, or came again since, is passed over).
    fault_pool: std::collections::VecDeque<(u64, u64)>,
    /// Places given back: the frame, the copy, the address in the arena.
    cooling: std::collections::VecDeque<(u64, usize, usize)>,
    /// The pages in `order` (a page given back and taken again is listed once).
    ordered: std::collections::HashSet<u64>,
    /// Per host view heap (by address): the first slot of its run, and how
    /// many copies have their view there.
    heaps: HashMap<usize, (u32, u32)>,
    /// The frame the faults were last read in.
    frame: u64,
    /// Pages asked for this frame that are not the title's memory.
    refused: std::collections::HashSet<u64>,
    stats: Stats,
    #[cfg(feature = "diagnostics")]
    dump: dump::Dump,
    #[cfg(feature = "diagnostics")]
    trace: trace::Trace,
}

/// Since the last report.
#[derive(Default)]
struct Stats {
    from: Option<(std::time::Instant, u64)>,
    uses: [u64; 2],
    faults: u64,
    unknown: u64,
    back: u64,
    /// Pages looked at, bytes that changed, packed structures sent.
    looked: u64,
    changed: u64,
    packed: u64,
    packed_bytes: u64,
    gone: u64,
    /// Pages that came for an address in constants, a written view, another
    /// view, a structure named in upload memory.
    came: [u64; 4],
    micros: u64,
    /// Pages taken from faults given back; frames in which a fault found no
    /// room (every such page younger than [`FAULT_AGE`]).
    given_back: u64,
    no_room: u64,
    /// Pages found missing, by what was done: taken now; already in an arena
    /// (taken since the shader ran, or the card did not see it yet); already
    /// in a title buffer's copy or a window; not the title's memory or no
    /// place; left for a later frame (the cap of a frame, or no room).
    why: [u64; 5],
    /// Frames since pages already in an arena came, summed over `why[1]`.
    placed_age: u64,
    /// Pages turned down by [`Memory::possible`]: nothing committed, part of
    /// the page committed, committed but not write-watched, below 4 GiB or
    /// past the directory; a few of each.
    turned: [u64; 4],
    turned_some: [Vec<u64>; 4],
}

// SAFETY: the mappings are of memory the struct owns; all access is under
// the mutex.
unsafe impl Send for Memory {}

static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);

/// What a draw binds.
pub(crate) struct Ready {
    pub(crate) directory: u64,
    pub(crate) faults: u64,
    /// The view heap slot of the null view; copy `n`'s view is `n` further.
    pub(crate) base: u32,
}

impl Memory {
    fn new() -> Option<Memory> {
        let host = host()?;
        let bytes = u64::from(MEMORY_PAGES) * 8;
        // Zeroed, and watched for writes as the title's memory is.
        let entries = crate::upload::reserve(bytes as usize)?;
        let directory = crate::shadow::by_address(entries as u64, bytes)?;
        crate::host::name(&directory.buffer, || "title memory by address: directory".into());
        let (faults, data) = host.shared_buffer(u64::from(MEMORY_FAULTS) * 4)?;
        crate::host::name(&faults, || "title memory by address: faults".into());
        // SAFETY: a fresh mapping of at least that many bytes.
        unsafe { std::ptr::write_bytes(data, 0, MEMORY_FAULTS as usize * 4) };
        // SAFETY: a live buffer.
        let gpu = unsafe { faults.GetGPUVirtualAddress() };
        tracing::info!("title memory by address: a shader reads or writes through raw addresses");
        Some(Memory {
            directory: (entries as *mut u32, directory),
            faults: (faults, data.cast::<u32>(), gpu),
            copies: Vec::new(),
            numbers: HashMap::new(),
            arenas: Vec::new(),
            pages: HashMap::new(),
            order: Vec::new(),
            sweep: 0,
            windows: 0,
            packed: HashMap::new(),
            packed_order: Vec::new(),
            packed_sweep: 0,
            free: Vec::new(),
            open: Default::default(),
            faulted: 0,
            fault_pool: Default::default(),
            cooling: Default::default(),
            ordered: Default::default(),
            heaps: HashMap::new(),
            frame: u64::MAX,
            refused: Default::default(),
            stats: Stats::default(),
            #[cfg(feature = "diagnostics")]
            dump: Default::default(),
            #[cfg(feature = "diagnostics")]
            trace: Default::default(),
        })
    }

    /// The directory's entry of `page`.
    fn entry(&self, page: u64) -> *mut u32 {
        debug_assert!(page < u64::from(MEMORY_PAGES));
        // SAFETY: inside the directory.
        unsafe { self.directory.0.add(page as usize * 2) }
    }

    /// The place in `copies` of the copy that holds `page`, if one does.
    fn copy_of(&self, page: u64) -> Option<usize> {
        if page >= u64::from(MEMORY_PAGES) {
            return None;
        }
        // SAFETY: an entry of the directory.
        ((unsafe { self.entry(page).read() } & !MEMORY_READ_ONLY) as usize).checked_sub(1)
    }

    /// Whether `page` can be given a place: in the directory, not turned down
    /// this frame, and the title's GPU memory. (A shader's pointer, or a
    /// constant taken for an address, may be anything.)
    fn possible(&mut self, page: u64) -> bool {
        // Not the last entry: addresses past the directory read it, and it
        // stays empty.
        if self.refused.contains(&page) {
            return false;
        }
        if page < 0x1_0000 || page >= u64::from(MEMORY_PAGES) - 1 {
            self.refused.insert(page);
            self.stats.turned[3] += 1;
            if self.stats.turned_some[3].len() < 6 {
                self.stats.turned_some[3].push(page * PAGE);
            }
            return false;
        }
        let at = (page * PAGE) as usize;
        let whole = crate::texture::committed(at as *const u8, PAGE as usize);
        let ours = whole && crate::watch::writes(at, at + PAGE as usize, true).is_some();
        if !ours {
            self.refused.insert(page);
            self.stats.unknown += 1;
            // Why (counted, with a few addresses, for the report): nothing of
            // it committed, part of it (in 4 KiB pages), or all of it but not
            // memory the write watch knows.
            let kind = if whole {
                2
            } else if (0..PAGE as usize / 4096).any(|i| crate::texture::committed((at + i * 4096) as *const u8, 4096)) {
                1
            } else {
                0
            };
            self.stats.turned[kind] += 1;
            if self.stats.turned_some[kind].len() < 6 {
                self.stats.turned_some[kind].push(page * PAGE);
            }
        }
        ours
    }

    /// Gives a copy a number, if one is left.
    fn number(&mut self, shadow: Arc<Shadow>) -> Option<usize> {
        let key = Arc::as_ptr(&shadow) as usize;
        if let Some(&n) = self.numbers.get(&key) {
            return Some(n);
        }
        if self.copies.len() >= COPIES as usize {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(COPIES, "title memory by address: no number left for another copy; its pages read zeros"));
            return None;
        }
        // SAFETY: a live buffer.
        let flags = unsafe { shadow.buffer.GetDesc() }.Flags;
        if flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
            return None;
        }
        self.copies.push(shadow);
        let n = self.copies.len() - 1;
        self.numbers.insert(key, n);
        Some(n)
    }

    /// Gives `page` a place, if it has none and the memory is the title's;
    /// whether it has one then.
    fn map(&mut self, page: u64) -> bool {
        if self.copy_of(page).is_some() {
            // Named by something other than a fault: an ordinary page again.
            self.promote(page);
            return true;
        }
        if !self.possible(page) {
            return false;
        }
        let start = page * PAGE;
        if crate::shadow::in_buffer(start, PAGE).is_some() {
            let Some(shadow) = crate::shadow::find(start, PAGE) else {
                return false;
            };
            let fresh = !self.numbers.contains_key(&(Arc::as_ptr(&shadow) as usize));
            let Some(n) = self.number(shadow.clone()) else {
                return false;
            };
            // Every page the copy holds whole, not only the one asked for.
            // shortcut: a page of a title buffer inside this one that has a
            // copy of its own is given this copy too.
            if fresh {
                let (first, len) = shadow.span();
                let mut at = first.next_multiple_of(PAGE);
                while at + PAGE <= first + len && at / PAGE < u64::from(MEMORY_PAGES) - 1 {
                    let entry = self.entry(at / PAGE);
                    // SAFETY: an entry of the directory.
                    if unsafe { entry.read() } == 0 {
                        close(entry, n, at - first);
                    }
                    at += PAGE;
                }
            }
            // SAFETY: as above.
            if unsafe { self.entry(page).read() } == 0 {
                close(self.entry(page), n, start - shadow.span().0);
            }
            return true;
        }
        // Small title buffers in it: what the builder stores in them comes
        // back, so title memory itself.
        if self.windows < WINDOWS && crate::shadow::small_buffer_in(start, PAGE, BACK) {
            if let Some(shadow) = crate::shadow::by_address(start, PAGE)
                && let Some(n) = self.number(shadow)
            {
                self.windows += 1;
                fill(self.entry(page), n, 0);
                return true;
            }
            return false;
        }
        if self.pages.len() >= MOST {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(MOST, "title memory by address: no more pages are taken; others read zeros"));
            return false;
        }
        if let Some((copy, at)) = self.free.pop() {
            self.hold(page, at, copy);
            return true;
        }
        if !self.another() {
            return false;
        }
        let Some((copy, at)) = self.free.pop() else {
            return false;
        };
        self.hold(page, at, copy);
        true
    }

    /// Another arena's pages.
    fn another(&mut self) -> bool {
        let Some(at) = crate::upload::reserve(ARENA as usize) else {
            return false;
        };
        let Some(n) = crate::shadow::by_address(at as u64, ARENA).and_then(|s| self.number(s)) else {
            return false;
        };
        self.arenas.push((n, at));
        // The lowest first.
        self.free.extend((0..(ARENA / PAGE) as usize).rev().map(|i| (n, at + i * PAGE as usize)));
        true
    }

    /// `page` is held at `at` in the arena that is `copy`.
    fn hold(&mut self, page: u64, at: usize, copy: usize) {
        self.pages.insert(page, Held { at, copy, taken: 0, looked: u64::MAX, born: self.frame, owners: 0, theirs: false, fault: false });
        if self.ordered.insert(page) {
            self.order.push(page);
        }
        fill(self.entry(page), copy, at as u64 - self.copies[copy].span().0);
    }

    /// A page taken from a fault that something names itself: shaders may
    /// store in it, and it is not given back.
    fn promote(&mut self, page: u64) {
        let Some(held) = self.pages.get_mut(&page) else { return };
        if !held.fault {
            return;
        }
        held.fault = false;
        let entry = self.entry(page);
        // SAFETY: an entry of the directory, under the mutex.
        unsafe { entry.write_volatile(entry.read_volatile() & !MEMORY_READ_ONLY) };
    }

    /// Whether another page may be taken from a fault: the pool of such pages
    /// has room, or its oldest page is old enough to be given back (it is).
    fn room_for_fault(&mut self) -> bool {
        let most = faults_all();
        while self.fault_pool.len() >= most.max(1) {
            let Some(&(page, born)) = self.fault_pool.front() else { break };
            // Passed over: made ordinary since, or given back and taken again.
            let still = self.pages.get(&page).is_some_and(|h| h.fault && h.born == born);
            if !still {
                self.fault_pool.pop_front();
                continue;
            }
            if born + FAULT_AGE > self.frame {
                return false;
            }
            self.fault_pool.pop_front();
            if let Some(held) = self.pages.remove(&page) {
                // SAFETY: an entry of the directory, under the mutex.
                unsafe { self.entry(page).write_volatile(0) };
                self.cooling.push_back((self.frame, held.copy, held.at));
                self.stats.given_back += 1;
            }
        }
        true
    }

    /// Places given back long enough ago are free again.
    fn cool(&mut self) {
        while let Some(&(frame, copy, at)) = self.cooling.front() {
            if frame + COOL > self.frame {
                break;
            }
            self.cooling.pop_front();
            self.free.push((copy, at));
        }
    }

    /// The packed structure at `address` is gone: the pages it alone had are
    /// given back.
    fn gone(&mut self, address: u64) {
        let Some(packed) = self.packed.remove(&address) else { return };
        for page in address / PAGE..=(address + packed.len - 1) / PAGE {
            let Some(held) = self.pages.get_mut(&page) else { continue };
            held.owners = held.owners.saturating_sub(1);
            if held.owners == 0 && held.theirs {
                self.free.push((held.copy, held.at));
                self.pages.remove(&page);
                // SAFETY: an entry of the directory, under the mutex.
                unsafe { self.entry(page).write_volatile(0) };
            }
        }
        self.stats.gone += 1;
    }

    /// Whether the packed structure at `address` is still in title memory.
    fn there(&self, address: u64) -> bool {
        let mut header = [0u8; 8];
        crate::texture::committed(address as *const u8, 8) && {
            crate::host::copy_mapped(header.as_mut_ptr(), address as *const u8, 8, false);
            self.packed.get(&address).is_some_and(|p| p.header == u64::from_le_bytes(header))
        }
    }

    /// Looks at some of the pages and packed structures again.
    fn look_again(&mut self) {
        for _ in 0..self.order.len().div_ceil(SWEEP) {
            self.sweep = (self.sweep + 1) % self.order.len();
            let page = self.order[self.sweep];
            if self.pages.contains_key(&page) {
                self.bring(page, page + 1);
            } else {
                self.ordered.remove(&page);
                self.order.swap_remove(self.sweep);
                if self.order.is_empty() {
                    break;
                }
            }
        }
        for _ in 0..self.packed_order.len().div_ceil(SWEEP) {
            self.packed_sweep = (self.packed_sweep + 1) % self.packed_order.len();
            let address = self.packed_order[self.packed_sweep];
            if !self.packed.contains_key(&address) {
                self.packed_order.swap_remove(self.packed_sweep);
                if self.packed_order.is_empty() {
                    break;
                }
            } else if !self.there(address) {
                self.gone(address);
            }
        }
    }

    /// A dispatch of the builder was given `address` to write: if it is in a
    /// title buffer's copy, stores by address reach that from here on.
    fn opens(&mut self, address: u64) {
        let Some(n) = self.map(address / PAGE).then(|| self.copy_of(address / PAGE)).flatten() else {
            return;
        };
        if self.pages.contains_key(&(address / PAGE)) || !self.open.insert(n) {
            return;
        }
        // (Its pages hold what the CPU writes beside the builder's scratch.)
        self.copies[n].keep_stores();
        let (first, len) = self.copies[n].span();
        tracing::info!(
            start = format_args!("{first:#x}"),
            len,
            "title memory by address: the structure builder may store in a title buffer"
        );
        for page in first.div_ceil(PAGE)..(first + len) / PAGE {
            if self.copy_of(page) == Some(n) {
                fill(self.entry(page), n, page * PAGE - first);
            }
        }
    }

    /// [`Memory::map`] of the pages of `[address, address + len)`, up to the
    /// first that is not the title's, and what the title wrote there since
    /// they were taken goes into the arenas.
    fn ready(&mut self, address: u64, len: u64) {
        let first = address / PAGE;
        let mut end = first;
        while end * PAGE < address + len && self.map(end) {
            end += 1;
        }
        self.bring(first, end);
    }

    /// Takes the pages `[first, end)` that are in arenas from title memory
    /// where it wrote them.
    fn bring(&mut self, first: u64, end: u64) {
        // Once a frame: the builder names the same pages list after list.
        let frame = self.frame;
        if !(first..end).any(|page| self.pages.get(&page).is_some_and(|h| h.looked != frame)) {
            return;
        }
        let started = std::time::Instant::now();
        let answer = crate::watch::writes((first * PAGE) as usize, (end * PAGE) as usize, true);
        for page in first..end {
            let Some(held) = self.pages.get_mut(&page) else {
                continue;
            };
            if held.looked == frame {
                continue;
            }
            held.looked = frame;
            self.stats.looked += 1;
            let wrote = answer
                .as_ref()
                .map(|(_, w)| w.binary_search_by_key(&(page as usize), |w| w.0).map_or(0, |i| w[i].1));
            let now = answer.as_ref().map_or(1, |a| a.0);
            let stale = held.taken == 0 || wrote.is_none_or(|w| w > held.taken);
            if !stale {
                continue;
            }
            let never = std::mem::replace(&mut held.taken, now.max(1)) == 0;
            let shadow = &self.copies[held.copy];
            let base = held.at - shadow.span().0 as usize;
            let mut title = [0u8; PIECE];
            for piece in (0..PAGE as usize).step_by(PIECE) {
                let from = (page * PAGE) as usize + piece;
                // (Pages that are not there read as zeros.)
                crate::host::copy_mapped(title.as_mut_ptr(), from as *const u8, PIECE, false);
                // SAFETY: a page of an arena of ours, under the mutex.
                let ours = unsafe { std::slice::from_raw_parts_mut((held.at + piece) as *mut u8, PIECE) };
                self.stats.changed += merge(&title, ours, never) as u64 * 4;
            }
            if never {
                shadow.resend(base, base + PAGE as usize);
            }
        }
        self.stats.micros += started.elapsed().as_micros() as u64;
    }

    /// The bytes of a packed structure title memory has at `address` by now,
    /// and its first two dwords.
    fn packed_at(&self, address: u64) -> Option<(u64, u64)> {
        if address & 0xFF != 0 {
            return None;
        }
        let mut header = [0u8; 8];
        crate::host::copy_mapped(header.as_mut_ptr(), address as *const u8, 8, false);
        let header = u64::from_le_bytes(header);
        Some((packed_len(header)?, header))
    }

    /// At the submission of a list whose builder dispatch was given `address`
    /// outside buffers, in the order of its copies: what title memory has
    /// there now goes up. When the dispatch is recorded it may not be there
    /// yet: the title's queue waits for its streaming. (Nothing is asked of
    /// the write watch here: the submission's asking stands.)
    fn land(&mut self, address: u64) {
        let page = address / PAGE;
        if !crate::texture::committed((page * PAGE) as *const u8, PAGE as usize) {
            return;
        }
        let Some((len, header)) = self.packed_at(address) else {
            // Anything else: what came since its page was first taken.
            for page in page..=(address + VIEW - 1) / PAGE {
                if self.pages.get(&page).is_some_and(|h| h.born + YOUNG >= self.frame) {
                    self.take(page, 0, PAGE as usize, false);
                }
            }
            return;
        };
        if let Some(known) = self.packed.get_mut(&address) {
            let soon = known.frame + AGAIN >= self.frame;
            known.frame = self.frame;
            if known.header == header && soon {
                return;
            }
            if known.header != header {
                self.gone(address);
            }
        }
        let last = (address + len - 1) / PAGE;
        if !self.packed.contains_key(&address) {
            self.packed.insert(address, Packed { frame: self.frame, len, header });
            self.packed_order.push(address);
            for page in page..=last {
                let new = self.copy_of(page).is_none();
                if new && !self.place(page) {
                    continue;
                }
                if let Some(held) = self.pages.get_mut(&page) {
                    held.owners += 1;
                    held.theirs |= new;
                }
            }
            self.stats.packed_bytes += len;
        }
        for page in page..=last {
            let from = address.max(page * PAGE) - page * PAGE;
            let to = (address + len).min((page + 1) * PAGE) - page * PAGE;
            self.take(page, from as usize, to as usize, true);
        }
        self.stats.packed += 1;
    }

    /// A place in an arena for a page of committed title memory, at a
    /// submission: only one there is already (the list brings up the arenas
    /// it knew when it was recorded).
    fn place(&mut self, page: u64) -> bool {
        if page < 0x1_0000
            || page >= u64::from(MEMORY_PAGES) - 1
            || !crate::texture::committed((page * PAGE) as *const u8, PAGE as usize)
            || crate::shadow::in_buffer(page * PAGE, PAGE).is_some()
        {
            return false;
        }
        let Some((copy, at)) = self.free.pop() else {
            return false;
        };
        self.hold(page, at, copy);
        crate::watch::wrote(self.entry(page) as usize, 8);
        self.take(page, 0, PAGE as usize, true);
        true
    }

    /// Bytes `from..to` of `page` from title memory into its arena's page, at
    /// a submission; `whole`: sent whether they differ from those last taken
    /// or not.
    fn take(&mut self, page: u64, from: usize, to: usize, whole: bool) {
        let Some(held) = self.pages.get(&page) else { return };
        let shadow = &self.copies[held.copy];
        let base = held.at - shadow.span().0 as usize;
        let mut title = [0u8; PIECE];
        let mut at = from;
        while at < to {
            let n = (PIECE - at % PIECE).min(to - at);
            crate::host::copy_mapped(title.as_mut_ptr(), (page as usize * PAGE as usize + at) as *const u8, n, false);
            // SAFETY: a page of an arena of ours, under the mutex.
            let ours = unsafe { std::slice::from_raw_parts_mut((held.at + at) as *mut u8, n) };
            if *ours != title[..n] {
                ours.copy_from_slice(&title[..n]);
                crate::watch::wrote(held.at + at, n);
            }
            at += n;
        }
        if whole {
            shadow.resend(base + from, base + to);
        }
    }

    /// The pages shaders found empty since the last frame.
    fn take_faults(&mut self) {
        let mut pages = Vec::new();
        for i in 1..MEMORY_FAULTS as usize {
            // SAFETY: inside the faults' mapping; the GPU may be writing,
            // a number missed now is written again next frame.
            let at = unsafe { self.faults.1.add(i) };
            // SAFETY: as above.
            let page = unsafe { at.read_volatile() };
            if page != 0 {
                pages.push(u64::from(page));
                // SAFETY: as above.
                unsafe { at.write_volatile(0) };
            }
        }
        if pages.is_empty() {
            return;
        }
        pages.sort_unstable();
        let mut made = 0;
        let mut room = true;
        for &page in &pages {
            // Why a page found missing is not taken now (counted, see the report).
            if self.copy_of(page).is_some() {
                match self.pages.get(&page) {
                    Some(held) => {
                        self.stats.why[1] += 1;
                        self.stats.placed_age += self.frame.saturating_sub(held.born);
                    }
                    None => self.stats.why[2] += 1,
                }
                continue;
            }
            if made >= FAULTS || !room {
                self.stats.why[4] += 1;
                continue;
            }
            if !self.room_for_fault() {
                self.stats.no_room += 1;
                self.stats.why[4] += 1;
                room = false;
                continue;
            }
            if !self.map(page) {
                self.stats.why[3] += 1;
                continue;
            }
            self.stats.why[0] += 1;
            {
                made += 1;
                self.faulted += 1;
                // Only pages in arenas are pooled: pages of title buffers'
                // copies and windows take no arena memory.
                let frame = self.frame;
                if let Some(held) = self.pages.get_mut(&page) {
                    held.fault = true;
                    let born = held.born;
                    let entry = self.entry(page);
                    // SAFETY: an entry of the directory, under the mutex.
                    unsafe { entry.write_volatile(entry.read_volatile() | MEMORY_READ_ONLY) };
                    debug_assert_eq!(born, frame);
                    self.fault_pool.push_back((page, born));
                }
                self.bring(page, page + 1);
            }
        }
        self.stats.faults += pages.len() as u64;
        // Each is an access that read 0 or was dropped.
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let said = SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if said < 40 || said.is_multiple_of(100) {
            let some: Vec<String> = pages
                .iter()
                .step_by(pages.len().div_ceil(12))
                .map(|&p| format!("{:#x}", p * PAGE))
                .collect();
            tracing::warn!(
                frame = self.frame,
                pages = pages.len(),
                made,
                held = self.pages.len(),
                ?some,
                "title memory by address: shaders touched pages that had no copy (those accesses read 0 or were dropped); those that are the title's are there now"
            );
        }
    }

    /// The structures named in a list's upload memory around `address`
    /// (instances of a top-level build: a structure's address is their last
    /// 8 bytes): the first page of each.
    fn named_in_upload(&mut self, address: u64) {
        let Some((from, len)) = crate::upload::block(address as usize) else {
            return;
        };
        // SAFETY: the block is handed out and stays mapped; the title wrote
        // it before it recorded the dispatch.
        let words = unsafe { std::slice::from_raw_parts(from as *const u64, len / 8) };
        let mut seen = std::collections::HashSet::new();
        for &word in words {
            if word & 0xFF == 0 && (1 << 32..1 << 37).contains(&word) && seen.insert(word / PAGE) && self.map(word / PAGE) {
                let page = word / PAGE;
                self.bring(page, page + 1);
            }
        }
    }

    /// A small title buffer whose results come back, if its pages are
    /// windows of title memory itself (or a copy of the buffer's own).
    fn small(&mut self, list: &HostList, start: u64, len: u64, asks: bool) {
        let mut at = start;
        while at < start + len {
            let page = at / PAGE;
            let n = ((page + 1) * PAGE).min(start + len) - at;
            self.map(page);
            if let Some(k) = self.copy_of(page)
                && !self.pages.contains_key(&page)
            {
                // Not for the builder's program of a structure's size
                // ([`sizes_kept`]): its slots on the card hold answers not
                // landed yet, which the title's memory would put back old.
                if !(asks && sizes_kept()) {
                    self.copies[k].refresh(list, at, n);
                }
                self.copies[k].gpu_writes(list, at, n);
                self.stats.back += 1;
            }
            at += n;
        }
    }

    /// Every copy is brought up to date when `list` is submitted, after what
    /// it deferred so far (once until a copy of the title's intervenes).
    fn bring_up(&self, list: &HostList) {
        let (start, len) = self.directory.1.span();
        self.directory.1.refresh(list, start, len);
        for shadow in &self.copies {
            let (start, len) = shadow.span();
            shadow.refresh(list, start, len);
        }
    }

    /// Every ten seconds or so, what was used.
    fn report(&mut self) {
        let now = std::time::Instant::now();
        let (since, frame) = *self.stats.from.get_or_insert((now, self.frame));
        if now.duration_since(since).as_secs_f64() < 10.0 {
            return;
        }
        let frames = self.frame.wrapping_sub(frame).max(1) as f64;
        let s = std::mem::take(&mut self.stats);
        tracing::info!(
            "title memory by address: {} pages ({} MB) in {} arenas, {} copies in all; per frame {:.0} dispatches that read, {:.0} that build, \
             {:.1} pages that had no copy, {:.1} pages turned down, {:.1} results brought back; {:.0} pages looked at, {:.1} KB changed, \
             {:.1} packed structures ({} there), {:.2} ms; {} windows; since the last line {} KB of packed structures came and {} of them went, \
             and pages for constants {}, views written {}, others {}, upload memory {}, faults in all {}; fault pool {} pages ({} MB), {:.1} given back, {} frames without room; found missing per frame: {:.1} taken, {:.1} in an arena already (came {:.1} frames before), {:.1} in a buffer copy, {:.1} refused, {:.1} left for later; turned down per frame: {:.1} nothing committed {:x?}, {:.1} partly committed {:x?}, {:.1} committed but not watched {:x?}, {:.1} below 4 GiB {:x?}",
            self.pages.len(),
            (self.pages.len() as u64 * PAGE) >> 20,
            self.arenas.len(),
            self.copies.len(),
            s.uses[0] as f64 / frames,
            s.uses[1] as f64 / frames,
            s.faults as f64 / frames,
            s.unknown as f64 / frames,
            s.back as f64 / frames,
            s.looked as f64 / frames,
            s.changed as f64 / 1024.0 / frames,
            s.packed as f64 / frames,
            self.packed.len(),
            s.micros as f64 / 1000.0 / frames,
            self.windows,
            s.packed_bytes >> 10,
            s.gone,
            s.came[0],
            s.came[1],
            s.came[2],
            s.came[3],
            self.faulted,
            self.pages.values().filter(|h| h.fault).count(),
            (self.pages.values().filter(|h| h.fault).count() as u64 * PAGE) >> 20,
            s.given_back as f64 / frames,
            s.no_room,
            s.why[0] as f64 / frames,
            s.why[1] as f64 / frames,
            s.placed_age as f64 / s.why[1].max(1) as f64,
            s.why[2] as f64 / frames,
            s.why[3] as f64 / frames,
            s.why[4] as f64 / frames,
            s.turned[0] as f64 / frames,
            s.turned_some[0],
            s.turned[1] as f64 / frames,
            s.turned_some[1],
            s.turned[2] as f64 / frames,
            s.turned_some[2],
            s.turned[3] as f64 / frames,
            s.turned_some[3]
        );
        self.stats.from = Some((now, self.frame));
    }
}

/// A list with this key ([`HostList::used`]) asks the builder for sizes.
const SIZES: usize = usize::MAX - (9 << 33);

/// Whether a submission that asks for the sizes of structures is waited for,
/// and landed, before the title goes on (`VICTORY_BVH_SIZES_WAIT=1`; off).
///
/// Off: it does not help. In run light-15, with it, 33 of 154 copies had the
/// slot's old size still (all of them recorded one frame after the size was
/// asked for) against 53 of 230 in light-11, 48 of 275 dynamic structures
/// were good, and the title asks in every frame, so every frame waits (109 ms
/// against 90). The title reads the slot before our submission of the asking
/// list is through, or reads it for another purpose; not known.
///
/// The title asks for a new structure's compacted size (a program of one
/// thread stores it into a small buffer), reads it a frame or two later
/// without looking whether it is there, takes memory of that size and copies
/// the structure into it. With submissions that land up to two frames late it
/// read what the slot held before, some other structure's size, and the copy
/// wrote over its neighbours: of 230 such copies of run light-11, 99 were
/// asked for two frames earlier and landed in that frame, none of those with
/// the right size.
fn sizes_wait() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_SIZES_WAIT").is_some_and(|v| v == "1"))
}

/// Whether the slots the builder's program of a structure's size stores into
/// are left as the card holds them when the next such program is submitted
/// (`VICTORY_BVH_SIZES_KEEP`, on unless `0`), instead of being brought up to
/// date from the title's memory first.
///
/// The title asks for a structure's compacted size into one of a few slots of
/// a small buffer, and uses it on the card: in two runs (RX 9070 XT, hardware
/// watchpoints on four slots for the whole run) its own code never read or
/// wrote a slot on the processor. The slots' bytes in the title's memory are
/// only what has come back, a frame behind the card. The refresh of the whole
/// buffer before the next asking put those old bytes over answers the card
/// held and had not sent back yet; the title then copied structures into
/// places of another structure's size, over their neighbours (in a dump: 312
/// of 419 per-frame structures the top levels named had no header left).
/// docs/rt-9070xt.md.
fn sizes_kept() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_SIZES_KEEP").is_none_or(|v| v != "0"))
}

/// Whether a dispatch of the builder is its program of a structure's size:
/// one thread, the structure's address and what to store (1: the compacted
/// size) as constants, a small title buffer to store into.
fn asks_size(written: &[u64], constants: &[u32], threads: Option<[u32; 3]>) -> bool {
    threads == Some([1, 1, 1])
        && matches!(*constants, [_, hi, 1..=3, ..] if (1..0x20).contains(&hi))
        && written.first().is_some_and(|&at| crate::shadow::in_buffer(at, 1).is_some_and(|b| b.1 <= BACK))
}

/// Whether one of `lists` asks for sizes.
pub(crate) fn asked_sizes<'a>(lists: impl Iterator<Item = &'a HostList>) -> bool {
    let mut lists = lists;
    let asked = sizes_wait() && lists.any(|l| l.used(SIZES));
    if asked {
        static TIMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = TIMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_power_of_two() || n.is_multiple_of(100) {
            tracing::info!(n, frame = crate::frame::current(), "submissions that ask for structures' sizes, waited for");
        }
    }
    asked
}

/// [`fill`] of a page stores by address do not reach.
fn close(entry: *mut u32, n: usize, offset: u64) {
    fill(entry, n | MEMORY_READ_ONLY as usize, offset);
}

/// The offset first: a shader that sees the number sees it too.
fn fill(entry: *mut u32, n: usize, offset: u64) {
    // SAFETY: an entry of the directory, under the mutex.
    unsafe {
        entry.add(1).write_volatile(offset as u32);
        entry.write_volatile(n as u32 + 1);
    }
}

/// The bytes of a packed structure whose first two dwords these are: the
/// version (6) with the marks of a bottom level and of one that is packed,
/// and its size unpacked in 64-byte nodes.
fn packed_len(header: u64) -> Option<u64> {
    let (version, nodes) = (header as u32, header >> 32);
    let marks = version >> 16;
    // The header counts its nodes of 64 bytes without the last one: the
    // builder's own program of a structure's size stores one more.
    let len = (nodes + 1) * 64;
    (version & 0xFFFF == 6 && marks & 0x8100 == 0x8100 && nodes > 0 && len <= PACKED).then_some(len)
}

/// Puts what `title` holds into `ours` (what was last taken): the dwords that
/// differ. How many.
fn merge(title: &[u8; PIECE], ours: &mut [u8], never: bool) -> usize {
    if never {
        ours.copy_from_slice(title);
        return PIECE / 4;
    }
    if ours == title {
        return 0;
    }
    let mut changed = 0;
    for (t, o) in title.chunks_exact(4).zip(ours.chunks_exact_mut(4)) {
        if t != o {
            o.copy_from_slice(t);
            changed += 1;
        }
    }
    changed
}

/// Before a draw whose shader reads title memory by address: what its
/// root arguments name is made ready (`addresses`: its root views, of them
/// `written` those it writes; `constants`: its root constants, see the
/// module), every numbered copy
/// has its view in `heap`'s run and is brought up to date when `list` is
/// submitted. None if the host cannot hold it; the draw is then dropped.
pub(crate) fn ready(
    list: &HostList,
    heap: &HostHeap,
    addresses: &[u64],
    written: &[u64],
    constants: &[u32],
    use_: Use,
    threads: Option<[u32; 3]>,
) -> Option<Ready> {
    let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Memory::new();
    }
    let m = guard.as_mut()?;
    let frame = crate::frame::current();
    if m.frame != frame {
        m.frame = frame;
        m.refused.clear();
        m.cool();
        m.take_faults();
        m.look_again();
        m.report();
        #[cfg(feature = "diagnostics")]
        m.trace.look(frame);
    }
    #[cfg(feature = "diagnostics")]
    if use_ != Use::Reads {
        m.trace.dispatch(frame, list, addresses, written, constants, threads);
    }
    let builds = use_ != Use::Reads;
    if builds && sizes_wait() && asks_size(written, constants, threads) {
        list.first_use(SIZES);
    }
    while builds && m.free.len() < SPARE && m.pages.len() + m.free.len() < MOST && m.another() {}
    m.stats.uses[usize::from(builds)] += 1;
    // Once per list and page named: the builder dispatches hundreds of times
    // a frame with the same arguments.
    const READ: usize = usize::MAX - 0x6d;
    let named = |kind: usize, at: u64| list.first_use(usize::MAX - (kind << 26) - (at / PAGE) as usize);
    // A title address in two constants (low dword, then bits 32 to 39), or
    // in one in 256-byte units (the builder's alone). A constant that only
    // looks like one names memory nothing reads; one that is not the title's
    // memory is refused.
    let held = |m: &Memory| m.pages.len() as u64;
    let before = held(m);
    for (i, &c) in constants.iter().enumerate() {
        if let Some(&high) = constants.get(i + 1)
            && (1..=0x1F).contains(&high)
            && c >= 0x1_0000
        {
            let at = u64::from(c) | u64::from(high) << 32;
            if named(1, at) {
                m.ready(at, 1);
            }
        }
        if builds && (0x0100_0000..0x2000_0000).contains(&c) {
            let at = u64::from(c) << 8;
            if named(1, at) {
                m.ready(at, 1);
            }
        }
    }
    let mut came = [held(m) - before, 0, 0, 0];
    for &at in addresses.iter().filter(|&&a| a >= 1 << 32) {
        // (Several structures to a page.)
        let mut packed = false;
        if builds
            && list.first_use(usize::MAX - (3 << 33) - (at >> 8) as usize)
            && crate::shadow::in_buffer(at, 1).is_none()
            && m.possible(at / PAGE)
        {
            // What it needs, as far as it is known now; the rest when the
            // list is submitted ([`Memory::land`]).
            if let Some((len, _)) = m.packed_at(at) {
                packed = true;
                for page in at / PAGE..=(at + len - 1) / PAGE {
                    let new = m.copy_of(page).is_none();
                    if m.map(page)
                        && new
                        && let Some(held) = m.pages.get_mut(&page)
                    {
                        held.theirs = true;
                    }
                }
                m.bring(at / PAGE, (at + len - 1) / PAGE + 1);
            }
            list.defer_host(move || {
                if let Some(m) = MEMORY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    m.land(at);
                }
            });
            m.bring_up(list);
        }
        if builds && written.contains(&at) && list.first_use(usize::MAX - (4 << 33) - (at >> 2 & 0x7FFF_FFFF) as usize) {
            if let Some((start, len)) = crate::shadow::in_buffer(at, 1)
                && len <= BACK
                && use_ == (Use::Builds { back: true })
                && list.first_use(usize::MAX - (5 << 33) - (start >> 2 & 0x7FFF_FFFF) as usize)
            {
                m.small(list, start, len, asks_size(written, constants, threads));
            }
            m.opens(at);
            if !packed && crate::shadow::in_buffer(at, 1).is_none() {
                #[cfg(feature = "diagnostics")]
                {
                    let built = m.dump.built.entry(at).or_insert((frame, frame, 0));
                    (built.1, built.2) = (frame, built.2 + 1);
                }
                let before = held(m);
                m.ready(at, BUILT);
                came[1] += held(m).saturating_sub(before);
            }
        }
        if packed || !named(2, at) {
            continue;
        }
        let before = held(m);
        match crate::shadow::in_buffer(at, 1) {
            Some(_) => {
                m.ready(at, 1);
                m.named_in_upload(at);
                came[3] += held(m).saturating_sub(before);
            }
            None => {
                m.ready(at, if builds { VIEW } else { PAGE });
                came[2] += held(m).saturating_sub(before);
            }
        }
    }
    for (sum, n) in m.stats.came.iter_mut().zip(came) {
        *sum += n;
    }
    let key = std::ptr::from_ref(heap) as usize;
    let (base, made) = match m.heaps.get(&key) {
        Some(&run) => run,
        None => {
            // Held for the heap's life: not given back with a list's slots.
            let base = heap.dynamic(COPIES + 1)?;
            // Every slot of the run: a number shows no view of another kind.
            for n in 0..=COPIES {
                heap.null_raw_uav_at(base + n);
            }
            (base, 0)
        }
    };
    for (n, shadow) in m.copies.iter().enumerate().skip(made as usize) {
        let (_, len) = shadow.span();
        heap.raw_uav_at(base + 1 + n as u32, &shadow.buffer, 0, len);
    }
    m.heaps.insert(key, (base, m.copies.len() as u32));
    // Every copy by every list that has come to by-address memory, whoever
    // numbered it: an arena another list made while this one was being
    // recorded was brought up to date by that list's submission alone, which
    // may run after this one's (structures unpacked from zeros, and then
    // written over by the arena's first upload: in frames that stream much in
    // half of them, run light-8).
    let first_read = list.first_use(READ);
    if list.first_use(usize::MAX - (6 << 33) - m.copies.len()) {
        m.bring_up(list);
    }
    if first_read {
        list.keep(&m.faults.0);
        #[cfg(feature = "diagnostics")]
        m.dump(list, addresses);
    }
    #[cfg(feature = "diagnostics")]
    if use_ == Use::Reads {
        m.dump.walked(addresses);
    }
    let directory = &m.directory.1;
    Some(Ready {
        directory: directory.gpu(directory.span().0),
        faults: m.faults.2,
        base,
    })
}

/// `VICTORY_BVH_TRACE=1`: the sizes the builder is asked for (its program of
/// one thread that stores a structure's compacted size) and when title memory
/// has them, and the copies to a place of that size.
#[cfg(feature = "diagnostics")]
mod trace {
    use super::*;

    #[derive(Default)]
    pub(super) struct Trace {
        /// Frame, where the size goes, the structure, what title memory had.
        asked: Vec<(u64, u64, u64, u64)>,
        /// By structure, what its size was when last seen to change.
        sizes: HashMap<u64, (u64, u64)>,
        /// By structure, the slot its size was last asked into.
        slots: HashMap<u64, u64>,
        /// Call paths of the slot watch's hits, numbered as first seen.
        paths: HashMap<[u64; watch::FRAMES], usize>,
        said: u32,
    }

    /// Lines said from other threads (submission), at most.
    static SAID_ELSEWHERE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// Hardware watchpoints on the slots the title asks structures' compacted
    /// sizes into (the first four 8-byte slots it uses): every read or write
    /// of one, by any thread, is noted with the thread, the code address, the
    /// value seen and the frame, and said in [`Trace::look`]. To learn when
    /// the title reads a size against when the answer lands (docs/rt-9070xt.md).
    /// The debug registers are set on every thread of the process by a helper
    /// thread (each thread suspended only while its context is set, nothing
    /// allocated meanwhile), again every 300 frames for threads made since.
    pub(super) mod watch {
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
        use windows_sys::Win32::Foundation::{CloseHandle, EXCEPTION_SINGLE_STEP, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::Debug::{
            AddVectoredExceptionHandler, CONTEXT, CONTEXT_DEBUG_REGISTERS_AMD64, EXCEPTION_POINTERS, GetThreadContext,
            ReadProcessMemory, RtlLookupFunctionEntry, RtlVirtualUnwind, SetThreadContext, UNW_FLAG_NHANDLER,
        };
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        };
        use windows_sys::Win32::System::LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW,
        };
        use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
            THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
        };

        const RING: usize = 16384;
        /// Return addresses kept per hit.
        pub(crate) const FRAMES: usize = 10;
        /// Per hit: thread, code address, watchpoint, value seen, frame, then
        /// [`FRAMES`] return addresses (0: no more).
        static EVENTS: [[AtomicU64; 5 + FRAMES]; RING] = [const { [const { AtomicU64::new(0) }; 5 + FRAMES] }; RING];
        static HEAD: AtomicUsize = AtomicUsize::new(0);
        static TAIL: AtomicUsize = AtomicUsize::new(0);
        /// The watched slots (0: none).
        pub(crate) static SLOTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
        /// The frame hits are noted with.
        pub(crate) static FRAME: AtomicU64 = AtomicU64::new(0);

        thread_local! {
            /// In the handler on this thread: a hit then is not noted again.
            static INSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }

        /// Runs on the thread that touched a slot, at any point of its code:
        /// only atomics and one read of the slot, through the kernel (a read
        /// here would trip the watch again).
        unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
            // SAFETY: the system hands a valid record and context.
            let (code, ctx) = unsafe { ((*(*info).ExceptionRecord).ExceptionCode, &mut *(*info).ContextRecord) };
            if code != EXCEPTION_SINGLE_STEP {
                return 0;
            }
            let hits = ctx.Dr6 & 0xF;
            if hits == 0 {
                return 0;
            }
            if INSIDE.with(|i| i.replace(true)) {
                ctx.Dr6 = 0;
                return -1;
            }
            for i in 0..4 {
                if hits & (1 << i) == 0 {
                    continue;
                }
                let slot = SLOTS[i].load(Relaxed);
                let mut value = 0u64;
                if slot != 0 {
                    // SAFETY: eight bytes into a local; a kernel read of our own
                    // memory does not trip a user-mode watch.
                    unsafe {
                        ReadProcessMemory(GetCurrentProcess(), slot as *const _, std::ptr::from_mut(&mut value).cast(), 8, std::ptr::null_mut());
                    }
                }
                let e = &EVENTS[HEAD.fetch_add(1, Relaxed) % RING];
                // SAFETY: a plain query.
                e[0].store(u64::from(unsafe { GetCurrentThreadId() }), Relaxed);
                e[1].store(ctx.Rip, Relaxed);
                e[2].store(i as u64, Relaxed);
                e[3].store(value, Relaxed);
                e[4].store(FRAME.load(Relaxed), Relaxed);
                // SAFETY: a copy of the context, walked with the unwind tables;
                // the copy routines are leaves (the return address at rsp).
                let frames = unsafe { walk(ctx) };
                for (k, f) in frames.iter().enumerate() {
                    e[5 + k].store(*f, Relaxed);
                }
            }
            ctx.Dr6 = 0;
            INSIDE.with(|i| i.set(false));
            // EXCEPTION_CONTINUE_EXECUTION
            -1
        }

        /// The return addresses above the code that touched a slot.
        unsafe fn walk(ctx: &CONTEXT) -> [u64; FRAMES] {
            #[repr(C, align(16))]
            struct Aligned(CONTEXT);
            // SAFETY: the context is plain data.
            let mut c = Aligned(unsafe { std::ptr::read(ctx) });
            let c = &mut c.0;
            let mut out = [0u64; FRAMES];
            for slot in &mut out {
                let mut base = 0u64;
                // SAFETY: queries of the loaded modules' unwind tables.
                let entry = unsafe { RtlLookupFunctionEntry(c.Rip, &mut base, std::ptr::null_mut()) };
                if entry.is_null() {
                    // A leaf: the return address is at rsp.
                    let mut ret = 0u64;
                    // SAFETY: a read of this thread's stack, through the kernel.
                    let ok = unsafe {
                        ReadProcessMemory(GetCurrentProcess(), c.Rsp as *const _, std::ptr::from_mut(&mut ret).cast(), 8, std::ptr::null_mut())
                    };
                    if ok == 0 {
                        break;
                    }
                    c.Rip = ret;
                    c.Rsp += 8;
                } else {
                    let (mut data, mut frame) = (std::ptr::null_mut(), 0u64);
                    // SAFETY: an entry for this address; the context is ours.
                    unsafe {
                        RtlVirtualUnwind(UNW_FLAG_NHANDLER, base, c.Rip, entry, c, &mut data, &mut frame, std::ptr::null_mut());
                    }
                }
                if c.Rip == 0 {
                    break;
                }
                *slot = c.Rip;
            }
            out
        }

        /// Watches `slot` if one of the four is free and it is not watched yet;
        /// whether it was added.
        pub(crate) fn add(slot: u64) -> bool {
            if slot == 0 || slot & 7 != 0 || SLOTS.iter().any(|s| s.load(Relaxed) == slot) {
                return false;
            }
            SLOTS.iter().any(|s| s.compare_exchange(0, slot, Relaxed, Relaxed).is_ok())
        }

        /// Sets the watched slots on every thread but a helper's own; how many.
        pub(crate) fn arm() -> usize {
            static ONCE: std::sync::Once = std::sync::Once::new();
            // SAFETY: a handler that only touches atomics and the slot.
            ONCE.call_once(|| unsafe {
                AddVectoredExceptionHandler(1, Some(handler));
            });
            let slots: [u64; 4] = std::array::from_fn(|i| SLOTS[i].load(Relaxed));
            let mut dr7 = 0u64;
            for (i, &s) in slots.iter().enumerate() {
                if s != 0 {
                    // Local enable; read or write (11); 8 bytes (10).
                    dr7 |= (1 << (2 * i)) | (0b11 << (16 + 4 * i)) | (0b10 << (18 + 4 * i));
                }
            }
            let helper = std::thread::spawn(move || {
                // SAFETY: thread handles opened, used and closed here; a thread
                // is suspended only while its debug registers are set, and
                // nothing is allocated then (it may hold the heap's lock).
                unsafe {
                    let (me, pid) = (GetCurrentThreadId(), GetCurrentProcessId());
                    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
                    if snap == INVALID_HANDLE_VALUE {
                        return 0;
                    }
                    let mut tids = Vec::with_capacity(1024);
                    let mut e: THREADENTRY32 = std::mem::zeroed();
                    e.dwSize = size_of::<THREADENTRY32>() as u32;
                    let mut more = Thread32First(snap, &mut e) != 0;
                    while more {
                        if e.th32OwnerProcessID == pid && e.th32ThreadID != me {
                            tids.push(e.th32ThreadID);
                        }
                        more = Thread32Next(snap, &mut e) != 0;
                    }
                    CloseHandle(snap);
                    let mut armed = 0;
                    for &tid in &tids {
                        let h = OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_CONTEXT, 0, tid);
                        if h.is_null() {
                            continue;
                        }
                        if SuspendThread(h) != u32::MAX {
                            // The context must lie on 16 bytes (ERROR_NOACCESS otherwise).
                            #[repr(C, align(16))]
                            struct Aligned(CONTEXT);
                            let mut aligned: Aligned = std::mem::zeroed();
                            let ctx = &mut aligned.0;
                            ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS_AMD64;
                            if GetThreadContext(h, ctx) != 0 {
                                (ctx.Dr0, ctx.Dr1, ctx.Dr2, ctx.Dr3) = (slots[0], slots[1], slots[2], slots[3]);
                                ctx.Dr7 = dr7;
                                if SetThreadContext(h, ctx) != 0 {
                                    armed += 1;
                                }
                            }
                            ResumeThread(h);
                        }
                        CloseHandle(h);
                    }
                    armed
                }
            });
            helper.join().unwrap_or(0)
        }

        /// Hits noted since the last call: thread, code address, slot, value,
        /// frame, return addresses.
        pub(crate) fn drain() -> Vec<(u64, u64, u64, u64, u64, [u64; FRAMES])> {
            let head = HEAD.load(Relaxed);
            let tail = TAIL.swap(head, Relaxed).max(head.saturating_sub(RING));
            (tail..head)
                .map(|n| {
                    let e = &EVENTS[n % RING];
                    let slot = SLOTS[(e[2].load(Relaxed) & 3) as usize].load(Relaxed);
                    let frames = std::array::from_fn(|k| e[5 + k].load(Relaxed));
                    (e[0].load(Relaxed), e[1].load(Relaxed), slot, e[3].load(Relaxed), e[4].load(Relaxed), frames)
                })
                .collect()
        }

        /// Whose code is at `rip`: a module loaded the usual way is ours (the
        /// layer, the system); the title's images are mapped by our loader.
        pub(crate) fn whose(rip: u64) -> String {
            // SAFETY: plain queries about an address.
            unsafe {
                let mut module = std::ptr::null_mut();
                let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
                if GetModuleHandleExW(flags, rip as *const u16, &mut module) != 0 {
                    return format!("layer {:#x}+{:#x}", module as usize, rip - module as u64);
                }
                let mut m: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                if VirtualQuery(rip as *const _, &mut m, size_of::<MEMORY_BASIC_INFORMATION>()) != 0 {
                    let base = m.AllocationBase as u64;
                    return format!("title {base:#x}+{:#x}", rip - base);
                }
                format!("{rip:#x}")
            }
        }
    }

    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_TRACE").is_some_and(|v| v == "1"))
    }

    fn value(at: u64) -> u64 {
        let mut b = [0u8; 8];
        crate::host::copy_mapped(b.as_mut_ptr(), at as *const u8, 8, false);
        u64::from_le_bytes(b)
    }

    impl Trace {
        fn say(&mut self, text: String) {
            self.said += 1;
            if self.said < 200_000 {
                tracing::info!("bvh trace: {text}");
            }
        }

        pub(super) fn look(&mut self, frame: u64) {
            if !on() {
                return;
            }
            watch::FRAME.store(frame, std::sync::atomic::Ordering::Relaxed);
            for (thread, rip, slot, value, seen, frames) in watch::drain() {
                let who = watch::whose(rip);
                let next = self.paths.len();
                let path = *self.paths.entry(frames).or_insert(next);
                if path == next {
                    let named: Vec<String> = frames.iter().take_while(|&&f| f != 0).map(|&f| watch::whose(f)).collect();
                    self.say(format!("path {path}: {}", named.join(" <- ")));
                }
                self.say(format!("frame {frame}: slot {slot:#x} touched in frame {seen} by {who} (thread {thread}, path {path}), holds {value:#x}"));
            }
            // Threads the title made since are watched too.
            if frame.is_multiple_of(300) && watch::SLOTS.iter().any(|s| s.load(std::sync::atomic::Ordering::Relaxed) != 0) {
                let armed = watch::arm();
                self.say(format!("frame {frame}: slot watch set again on {armed} threads"));
            }
            let mut gone = Vec::new();
            for i in 0..self.asked.len() {
                let (then, at, structure, was) = self.asked[i];
                let now = value(at);
                if now != was {
                    self.sizes.insert(structure, (now, frame));
                    gone.push(i);
                    self.say(format!("frame {frame}: size of {structure:#x} at {at:#x} asked in {then}: {was:#x} -> {now:#x}"));
                } else if frame > then + 60 {
                    gone.push(i);
                    self.say(format!("frame {frame}: size of {structure:#x} at {at:#x} asked in {then}: still {was:#x}"));
                }
            }
            for i in gone.into_iter().rev() {
                self.asked.swap_remove(i);
            }
        }

        pub(super) fn dispatch(
            &mut self,
            frame: u64,
            list: &HostList,
            addresses: &[u64],
            written: &[u64],
            constants: &[u32],
            threads: Option<[u32; 3]>,
        ) {
            if !on() {
                return;
            }
            let _ = addresses;
            let host_list = list;
            let list = std::ptr::from_ref(list) as usize & 0xFFFF_FFFF;
            if threads == Some([1, 1, 1])
                && let [lo, hi, mode, ..] = *constants
                && (1..=3).contains(&mode)
                && hi < 0x20
                && let Some(&at) = written.first()
                && crate::shadow::in_buffer(at, 1).is_some_and(|b| b.1 <= BACK)
            {
                let structure = u64::from(lo) | u64::from(hi) << 32;
                let was = value(at);
                self.say(format!("frame {frame} list {list:x}: asks mode {mode} of {structure:#x} to {at:#x}, there {was:#x}"));
                if mode == 1 {
                    self.asked.push((frame, at, structure, was));
                    self.slots.insert(structure, at);
                    if watch::add(at) {
                        let armed = watch::arm();
                        self.say(format!("frame {frame}: slot {at:#x} watched on {armed} threads"));
                    }
                    // When the list that asks is submitted (its deferred
                    // steps run then): against the frame the title reads.
                    host_list.defer_host(move || {
                        if SAID_ELSEWHERE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 100_000 {
                            tracing::info!(
                                "bvh trace: frame {}: list {list:x} submitted, it asks the size of {structure:#x} (asked in {frame})",
                                crate::frame::current()
                            );
                        }
                    });
                }
            } else if threads == Some([32, 1, 1])
                && let [from, to] = *written
                && [from, to].iter().all(|&a| a >= 1 << 32 && crate::shadow::in_buffer(a, 1).is_none())
            {
                let known = self.sizes.get(&from).copied();
                // What the slot holds as the title records the copy: what it read.
                let slot = self.slots.get(&from).map(|&at| (at, value(at)));
                self.say(format!(
                    "frame {frame} list {list:x}: copies {from:#x} to {to:#x} constants {:x?}, its size was {known:x?}, slot now {slot:x?}",
                    &constants[..constants.len().min(4)]
                ));
            }
        }
    }
}

/// `VICTORY_MEMORY_DUMP=<folder>`: when a file `go` appears there, the arenas
/// as the card holds them are copied out and written (`arena-<n>.bin`), with
/// `pages.txt` (title page, arena, offset) and the structures the walking
/// programs were given: to look at the structures offline.
#[cfg(feature = "diagnostics")]
mod dump {
    use super::*;

    #[derive(Default)]
    pub(super) struct Dump {
        walked: std::collections::BTreeSet<u64>,
        /// Views the builder was given to write outside buffers: the first
        /// and the last frame, how often.
        pub(super) built: std::collections::BTreeMap<u64, (u64, u64, u64)>,
        /// The frame it is written at, and the copies.
        due: Option<(u64, Vec<(ID3D12Resource, usize)>)>,
        done: bool,
    }

    impl Dump {
        pub(super) fn walked(&mut self, addresses: &[u64]) {
            if !self.done && self.walked.len() < 64 {
                self.walked.extend(addresses);
            }
        }
    }

    fn folder() -> Option<&'static std::path::PathBuf> {
        static FOLDER: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
        FOLDER.get_or_init(|| std::env::var_os("VICTORY_MEMORY_DUMP").map(Into::into)).as_ref()
    }

    fn turn(buffer: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: the same pointer, not counted; the barrier is
                    // used while the buffer lives.
                    pResource: unsafe { std::mem::transmute_copy(buffer) },
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        }
    }

    impl Memory {
        /// At a list's first use: the copies are recorded into it.
        pub(super) fn dump(&mut self, list: &HostList, _: &[u64]) {
            let Some(folder) = folder() else { return };
            if let Some((due, _)) = &self.dump.due {
                if self.frame < *due {
                    return;
                }
                let copies = self.dump.due.take().map(|d| d.1).unwrap_or_default();
                let mut text = String::new();
                for a in &self.dump.walked {
                    text += &format!("walked {a:#x}\n");
                }
                for (a, (first, last, n)) in &self.dump.built {
                    text += &format!("built {a:#x} {first} {last} {n}\n");
                }
                for (a, p) in &self.packed {
                    text += &format!("packed {a:#x} {} {}\n", p.len, p.frame);
                }
                text += &format!("frame {}\n", self.frame);
                for (page, held) in &self.pages {
                    let arena = self.arenas.iter().position(|a| a.0 == held.copy).unwrap_or(usize::MAX);
                    let at = held.at - self.arenas[arena].1;
                    text += &format!("{:#x} {arena} {at:#x}\n", page * PAGE);
                }
                let _ = std::fs::write(folder.join("pages.txt"), text);
                for (n, (_, data)) in copies.iter().enumerate() {
                    // SAFETY: a mapping of an arena's bytes; the copies ran
                    // frames ago.
                    let bytes = unsafe { std::slice::from_raw_parts(*data as *const u8, ARENA as usize) };
                    let _ = std::fs::write(folder.join(format!("arena-{n}.bin")), bytes);
                }
                tracing::info!(arenas = copies.len(), "title memory by address: the arenas are written out");
                return;
            }
            if self.dump.done || !folder.join("go").exists() {
                return;
            }
            self.dump.done = true;
            let Some(host) = host() else { return };
            let mut copies = Vec::new();
            for &(n, _) in &self.arenas {
                let buffer = &self.copies[n].buffer;
                let Some((to, data)) = host.shared_buffer(ARENA) else { break };
                // SAFETY: an open list; live buffers of those sizes. The list
                // has not used the arena yet.
                unsafe {
                    list.list.ResourceBarrier(&[turn(buffer, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                    list.list.CopyBufferRegion(&to, 0, buffer, 0, ARENA);
                    list.list.ResourceBarrier(&[turn(buffer, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON)]);
                }
                list.keep(&to);
                copies.push((to, data as usize));
            }
            self.dump.due = Some((self.frame + 12, copies));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The slot watch catches a read and a write of a watched slot made by
    /// another thread, with the value it then holds, and names our code.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn the_slot_watch_sees_reads_and_writes() {
        use super::trace::watch;
        let slot = Box::new(std::sync::atomic::AtomicU64::new(0x1234));
        let at = std::ptr::from_ref(&*slot) as u64;
        // The thread exists before the watch is set, as the title's do.
        let go = std::sync::Arc::new(std::sync::Barrier::new(2));
        let reader = {
            let (at, go) = (at as usize, go.clone());
            std::thread::spawn(move || {
                go.wait();
                // SAFETY: the box outlives the thread (joined below).
                let s = unsafe { &*(at as *const std::sync::atomic::AtomicU64) };
                let seen = s.load(std::sync::atomic::Ordering::SeqCst);
                s.store(0x5678, std::sync::atomic::Ordering::SeqCst);
                seen
            })
        };
        assert!(watch::add(at));
        assert!(watch::arm() > 0);
        go.wait();
        assert_eq!(reader.join().unwrap(), 0x1234);
        let hits: Vec<_> = watch::drain().into_iter().filter(|h| h.2 == at).collect();
        assert!(hits.iter().all(|h| h.5[0] != 0 && h.5[1] != 0), "a call path of more than one frame for every hit: {:x?}", hits.iter().map(|h| h.5).collect::<Vec<_>>());
        assert!(hits.len() >= 2, "{hits:x?}");
        assert!(hits.iter().any(|h| h.3 == 0x5678), "{hits:x?}");
        assert!(watch::whose(hits[0].1).starts_with("layer"), "{}", watch::whose(hits[0].1));
        watch::SLOTS.iter().for_each(|s| s.store(0, std::sync::atomic::Ordering::Relaxed));
        watch::arm();
    }

    #[test]
    fn a_piece_takes_what_changed() {
        let mut title = [7u8; PIECE];
        let mut ours = vec![0u8; PIECE];
        assert_eq!(merge(&title, &mut ours, true), PIECE / 4);
        assert_eq!(ours, title);
        assert_eq!(merge(&title, &mut ours, false), 0);
        // A dword of it.
        title[41] = 8;
        assert_eq!(merge(&title, &mut ours, false), 1);
        assert_eq!(ours, title);
    }

    #[test]
    fn a_packed_structure_is_known_by_its_header() {
        let header = |version: u32, nodes: u32| u64::from(version) | u64::from(nodes) << 32;
        assert_eq!(packed_len(header(0x8102_0006, 0x9a1a)), Some(0x9a1b * 64));
        // Unpacked, a top level, another version, no size, too big.
        assert_eq!(packed_len(header(0x8002_0006, 0x9a1a)), None);
        assert_eq!(packed_len(header(0x0000_0006, 5)), None);
        assert_eq!(packed_len(header(0x8102_0007, 5)), None);
        assert_eq!(packed_len(header(0x8102_0006, 0)), None);
        assert_eq!(packed_len(header(0x8102_0006, 1 << 21)), None);
    }
}
