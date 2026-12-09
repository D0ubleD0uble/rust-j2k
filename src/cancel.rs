//! Cooperative cancellation of a running decode: [`CancelToken`].

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Error, Result};

/// A flag that stops a decode from another thread.
///
/// Give a clone to [`DecodeOptions::with_cancel`](crate::DecodeOptions::with_cancel)
/// and keep one. [`cancel`](Self::cancel) sets the flag; every clone shares
/// it. A decode under those options checks it as it goes and returns
/// [`Error::Canceled`] once it is set: before it reads the input, before
/// each tile, as it reads each packet, before each code-block it decodes,
/// and before the inverse wavelet of each component. Between two checks it
/// runs at most one code-block's decode, the inverse wavelet of one
/// component of one tile, or the steps that end a tile or the image (the
/// color transform, placing the samples, and for a JP2 file the palette and
/// color conversion). The wavelet and those steps take longer the larger the
/// tile or the image. Measured in a release build, a decode of a 1440 x 721
/// tile stopped within 0.4 ms of the call, and one of 2048 x 2048 in 128 x
/// 128 tiles within 4 ms.
///
/// The flag stays set: a decode started later under the same token is
/// canceled before it reads the input. Make a new token for each decode you
/// may want to cancel on its own. The check is a relaxed atomic load, and a
/// decode with no token does not make it.
///
/// A timeout is a token that a timer thread cancels:
///
/// ```
/// use std::time::Duration;
/// use rust_j2k::{CancelToken, DecodeOptions, Error, decode_with};
///
/// # let bytes = include_bytes!(concat!(
/// #     env!("CARGO_MANIFEST_DIR"),
/// #     "/tests/fixtures/jpeg2000_regular_latlon.j2k"
/// # )).to_vec();
/// # /*
/// let bytes = std::fs::read("image.j2k")?;
/// # */
/// let token = CancelToken::new();
/// let timer = token.clone();
/// std::thread::spawn(move || {
///     std::thread::sleep(Duration::from_secs(10));
///     timer.cancel();
/// });
/// let options = DecodeOptions::default().with_cancel(token);
/// match decode_with(&bytes, &options) {
///     Ok(image) => println!("{} x {}", image.width, image.height),
///     Err(Error::Canceled(_)) => println!("gave up after 10 s"),
///     Err(error) => return Err(error.into()),
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Two tokens are equal when they share one flag, that is, when one is a
/// clone of the other. So two [`DecodeOptions`](crate::DecodeOptions) are
/// equal only if they hold the same token or neither holds one.
#[derive(Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    /// A token that is not canceled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancel every decode that holds this token or a clone of it. The
    /// call returns at once; each decode stops at its next check.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    /// Whether [`cancel`](Self::cancel) has been called on this token or a
    /// clone of it.
    #[must_use]
    pub fn is_canceled(&self) -> bool {
        // The flag guards no other data, so a relaxed load is enough: it
        // sees the store soon after it is made, and costs a plain load.
        self.flag.load(Ordering::Relaxed)
    }
}

impl PartialEq for CancelToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.flag, &other.flag)
    }
}

impl Eq for CancelToken {}

impl fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancelToken")
            .field("canceled", &self.is_canceled())
            .finish()
    }
}

/// Where a decode checks its token. The tests trip one place at a time
/// (see `trip::trip_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Site {
    /// The start of the decode, before the input is read.
    Start,
    /// Before each tile.
    Tile,
    /// Each charge to the packet work meter: each packet and the steps of
    /// the walk between them.
    Packet,
    /// Before each code-block the block decoder runs.
    CodeBlock,
    /// Before the inverse wavelet of each component.
    Wavelet,
}

/// [`Error::Canceled`] when `token` is set, checked at `site`, with the
/// message `at` gives, built only then.
#[inline]
pub(crate) fn check<D: fmt::Display>(
    token: Option<&CancelToken>,
    site: Site,
    at: impl FnOnce() -> D,
) -> Result<()> {
    match token {
        Some(token) if token.is_canceled() || trip::trips(site) => Err(Error::canceled(at())),
        _ => Ok(()),
    }
}

#[cfg(not(test))]
mod trip {
    use super::Site;

    #[inline(always)]
    pub(super) fn trips(_site: Site) -> bool {
        false
    }
}

/// The tests' way to cancel a decode at one site.
#[cfg(test)]
pub(crate) mod trip {
    use std::cell::Cell;

    use super::Site;

    thread_local! {
        /// The site whose check acts as canceled on this thread.
        static TRIP: Cell<Option<Site>> = const { Cell::new(None) };
        /// How many checks at that site have been made.
        static PASSED: Cell<u64> = const { Cell::new(0) };
        /// How many checks at that site pass before it trips.
        static AFTER: Cell<u64> = const { Cell::new(0) };
    }

    /// Make the check at `site` act as canceled on this thread, once
    /// `after` checks there have passed, for the decodes that hold a
    /// token, until [`clear`].
    pub(crate) fn trip_at(site: Site, after: u64) {
        TRIP.with(|t| t.set(Some(site)));
        AFTER.with(|a| a.set(after));
        PASSED.with(|p| p.set(0));
    }

    /// Stop tripping a site, and give how many checks were made there,
    /// the ones that tripped included.
    pub(crate) fn clear() -> u64 {
        TRIP.with(|t| t.set(None));
        PASSED.with(Cell::get)
    }

    pub(super) fn trips(site: Site) -> bool {
        if TRIP.with(Cell::get) != Some(site) {
            return false;
        }
        let passed = PASSED.with(Cell::get);
        PASSED.with(|p| p.set(passed.saturating_add(1)));
        passed >= AFTER.with(Cell::get)
    }
}

#[cfg(test)]
mod tests {
    use super::trip::{clear, trip_at};
    use super::*;
    use crate::pipeline::decode::tests::BLOCKS;
    use crate::{DecodeOptions, IncrementalDecoder, Refined, decode_with};

    const SITES: [Site; 4] = [Site::Tile, Site::Packet, Site::CodeBlock, Site::Wavelet];

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    /// A tiled file of several components, whose decode reaches every
    /// site many times.
    fn tiled() -> Vec<u8> {
        fixture("offset_tiled_lossless.j2k")
    }

    /// Options with a token that is never canceled, so that only a site
    /// [`trip_at`] names stops the decode.
    fn watched(options: DecodeOptions) -> DecodeOptions {
        options.with_cancel(CancelToken::new())
    }

    #[test]
    fn a_token_is_shared_by_its_clones_and_equal_only_to_them() {
        let token = CancelToken::new();
        let clone = token.clone();
        assert_eq!(token, clone);
        assert_ne!(token, CancelToken::new());
        assert!(!clone.is_canceled());
        token.cancel();
        assert!(clone.is_canceled());
        assert_eq!(format!("{clone:?}"), "CancelToken { canceled: true }");
        // Options compare their tokens by identity.
        let with = DecodeOptions::default().with_cancel(token.clone());
        assert_eq!(with, DecodeOptions::default().with_cancel(clone));
        assert_ne!(
            with,
            DecodeOptions::default().with_cancel(CancelToken::new())
        );
        assert_ne!(with, DecodeOptions::default());
    }

    #[test]
    fn the_canceled_error_is_not_strict_only_and_names_itself() {
        let error = Error::canceled("before tile 3");
        assert!(!error.is_strict_only());
        assert_eq!(
            error.to_string(),
            "canceled: the decode was canceled through its `CancelToken` before tile 3"
        );
        assert_eq!(
            error.message(),
            "the decode was canceled through its `CancelToken` before tile 3"
        );
    }

    /// A token canceled before the decode stops it before it reads the
    /// input: even input that is not JPEG 2000 gives `Canceled`, and no
    /// code-block is decoded.
    #[test]
    fn a_canceled_token_stops_the_decode_before_it_reads_the_input() {
        let token = CancelToken::new();
        token.cancel();
        let options = DecodeOptions::default().with_cancel(token);
        let Err(Error::Canceled(detail)) = decode_with(b"hello", &options) else {
            panic!("not canceled");
        };
        assert!(
            detail
                .message()
                .ends_with(" before the decode read the input"),
            "{detail:?}"
        );
        let blocks = BLOCKS.with(std::cell::Cell::get);
        assert!(matches!(
            decode_with(&tiled(), &options),
            Err(Error::Canceled(_))
        ));
        assert!(matches!(
            decode_with(&tiled(), &options.clone().with_strict(false)),
            Err(Error::Canceled(_))
        ));
        assert_eq!(BLOCKS.with(std::cell::Cell::get), blocks);
    }

    /// Each site stops the decode, the first time it is checked or
    /// partway through, and a decode with a token that is never canceled
    /// gives the image a decode without one gives.
    #[test]
    fn each_site_stops_the_decode() {
        let bytes = tiled();
        for strict in [true, false] {
            let plain = DecodeOptions::default().with_strict(strict);
            let image = decode_with(&bytes, &plain).unwrap();
            let options = watched(plain);
            assert_eq!(decode_with(&bytes, &options).unwrap(), image);
            for site in SITES {
                trip_at(site, u64::MAX);
                assert_eq!(decode_with(&bytes, &options).unwrap(), image);
                let checks = clear();
                assert!(checks > 1, "{site:?} is checked {checks} times");
                for after in [0, checks / 2, checks - 1] {
                    trip_at(site, after);
                    let decoded = decode_with(&bytes, &options);
                    clear();
                    let Err(Error::Canceled(detail)) = &decoded else {
                        panic!("{site:?} after {after} of {checks}, strict {strict}: {decoded:?}");
                    };
                    // Where it stopped.
                    let at = match site {
                        Site::Tile => " before tile ",
                        Site::Packet => " while reading the packets of tile ",
                        Site::CodeBlock => " before a code-block of the ",
                        Site::Wavelet => " before the inverse wavelet of component ",
                        Site::Start => unreachable!(),
                    };
                    assert!(detail.message().contains(at), "{site:?}: {detail:?}");
                }
            }
        }
    }

    /// A JP2 file is checked through its codestream.
    #[test]
    fn each_site_stops_a_jp2_decode() {
        let bytes = fixture("jp2_cdef_rgba.jp2");
        let options = watched(DecodeOptions::default());
        for site in SITES {
            trip_at(site, 0);
            let decoded = decode_with(&bytes, &options);
            clear();
            assert!(matches!(decoded, Err(Error::Canceled(_))), "{site:?}");
        }
    }

    /// A refine canceled at any site returns `Canceled` and keeps nothing
    /// of it: the next refine decodes at once, and gives the image a decode
    /// with `strict` off gives, and `finish` gives what `decode_with` does.
    /// The kept packet walks go on from where the canceled one stopped.
    #[test]
    fn a_canceled_refine_leaves_the_decoder_as_it_was() {
        let bytes = tiled();
        let lenient = DecodeOptions::default().with_strict(false);
        for cut in [bytes.len() / 2, bytes.len()] {
            for site in SITES {
                for after in [0, 3] {
                    let mut decoder =
                        IncrementalDecoder::new(watched(DecodeOptions::default())).unwrap();
                    decoder.feed(&bytes[..cut / 2]);
                    let first = decoder.refine().unwrap().image();
                    assert_eq!(first, decode_with(&bytes[..cut / 2], &lenient).ok());
                    decoder.feed(&bytes[cut / 2..cut]);
                    trip_at(site, after);
                    let refined = decoder.refine();
                    clear();
                    assert!(
                        matches!(refined, Err(Error::Canceled(_))),
                        "{site:?} after {after} at {cut}: {refined:?}"
                    );
                    let Refined::Image(image) = decoder.refine().unwrap() else {
                        panic!("{site:?} after {after} at {cut}: no image");
                    };
                    assert_eq!(image, decode_with(&bytes[..cut], &lenient).unwrap());
                    assert_eq!(decoder.bytes_decoded(), cut);
                    decoder.feed(&bytes[cut..]);
                    assert_eq!(
                        decoder.finish().unwrap(),
                        decode_with(&bytes, &DecodeOptions::default()).unwrap()
                    );
                }
            }
        }
    }

    /// Once its token is canceled, an incremental decoder's `refine` and
    /// `finish` give `Canceled` on every call, and `into_bytes` gives the
    /// bytes back.
    #[test]
    fn a_decoder_under_a_canceled_token_gives_canceled_on_every_call() {
        let bytes = tiled();
        let token = CancelToken::new();
        let mut decoder =
            IncrementalDecoder::new(DecodeOptions::default().with_cancel(token.clone())).unwrap();
        decoder.feed(&bytes[..bytes.len() / 2]);
        assert!(decoder.refine().unwrap().image().is_some());
        token.cancel();
        decoder.feed(&bytes[bytes.len() / 2..]);
        for _ in 0..2 {
            assert!(matches!(decoder.refine(), Err(Error::Canceled(_))));
            assert!(matches!(decoder.finish(), Err(Error::Canceled(_))));
        }
        assert_eq!(decoder.into_bytes(), bytes);
    }

    /// A refine past what the earlier refines left of the code-block bound
    /// counts the work of the later tiles without decoding them, and ends
    /// the count at the first error, as `BoundSpent`. A cancel there is
    /// still `Canceled`.
    #[test]
    fn a_cancel_while_counting_is_still_canceled() {
        let bytes = tiled();
        let options = watched(DecodeOptions::default());
        let mut decoder = IncrementalDecoder::new(options.clone()).unwrap();
        decoder.feed(&bytes);
        assert!(decoder.refine().unwrap().image().is_some());
        let (_, Some(bound)) = decoder.code_block_work() else {
            panic!("no code-block bound");
        };
        // One sample-pass left, so the count starts at the first tile.
        let counting = || {
            let mut decoder =
                IncrementalDecoder::with_code_block_work_spent(options.clone(), bound - 1).unwrap();
            decoder.feed(&bytes);
            decoder.refine()
        };
        trip_at(Site::Packet, u64::MAX);
        let refined = counting();
        let checks = clear();
        assert!(
            matches!(
                refined,
                Ok(Refined::Waiting(crate::Waiting::BoundSpent { .. }))
            ),
            "{refined:?}"
        );
        // The last packet check is in the last tile, well into the count.
        trip_at(Site::Packet, checks - 1);
        let refined = counting();
        clear();
        assert!(matches!(refined, Err(Error::Canceled(_))), "{refined:?}");
    }

    /// A kept walk over a sparse `POC` sequence charges the packets it
    /// skips as emitted before only once its step over the data ends. A
    /// cancel in its last packet, under packet bounds from 1 visit to the
    /// whole walk's (sampled), is canceled wherever the walk reaches it,
    /// and never refused for work at it.
    #[test]
    fn a_cancel_in_a_kept_sparse_poc_walk_is_canceled_under_every_bound() {
        use crate::tier2::resume::{Repeats, Walks};
        use crate::tier2::{Meter, Refused};

        let bytes = fixture("work_bound/pocdup_4x4_1024_31.j2k");
        let parsed = crate::codestream::parse_header(&bytes).unwrap();
        let cs = crate::codestream::parse_tiles_with(&bytes, parsed, false).unwrap();
        let header = cs.tile_header(0).unwrap();
        let tile = &cs.tiles[0];
        // A bitmap of no visits makes every walk of the sequence sparse.
        let walk = |visits: u64| {
            let meter = Meter::new(visits).watching(Some(CancelToken::new()));
            let walked = Walks::default().walk(
                &header,
                tile,
                &meter,
                0,
                0,
                None,
                u64::MAX / 4,
                u64::MAX / 4,
                &Repeats::default(),
            );
            (walked.map(|_| ()), meter.spent())
        };
        trip_at(Site::Packet, u64::MAX);
        let (walked, spent) = walk(u64::MAX / 2);
        let checks = clear();
        assert!(walked.is_ok() && checks > 1, "{checks}");
        // Cancel at the last packet, under bounds up to the whole walk's
        // visits, about 2000 of them.
        let mut short = 0;
        for visits in (1..=spent).step_by((spent / 2000).max(1) as usize) {
            trip_at(Site::Packet, checks - 1);
            let (walked, _) = walk(visits);
            // Whether the check that trips was made.
            let reached = clear() == checks;
            match walked {
                Err(Refused::Other(Error::Canceled(_))) => {
                    assert!(reached, "{visits}");
                    short += u64::from(visits < spent);
                }
                Err(Refused::Work(_)) => assert!(!reached, "{visits}: refused at the cancel"),
                other => panic!("{visits}: {other:?}"),
            }
        }
        // Some bounds reach the cancel and are short of the whole charge.
        assert!(short > 0, "no bound short of {spent} reaches the cancel");
    }
}
