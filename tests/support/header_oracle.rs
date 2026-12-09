//! The oracle for `IncrementalDecoder::header`, shared by the
//! `header_split` fuzz target and the tests: [`check`] holds what one call
//! gives to `read_header_with` on the bytes fed, from both sides, and
//! [`run`] is the target's body, which feeds a file in pieces and checks
//! every call.
//!
//! - **A held error is one more bytes can change.** Where `header` gives
//!   the header and `read_header_with` refuses, some longer input must give
//!   another answer: one whose tile-parts or boxes after the codestream
//!   are still to come ([`held::closes`], [`replaceable`]), or one long
//!   enough to raise the sample limit, read here as the prefix under the
//!   largest limit such bytes bring ([`grown`]).
//! - **A given error is one no byte changes.** Where `header` gives an
//!   error, it is what `read_header_with` gives on the prefix. Unless it is
//!   a size-limit refusal more bytes lift ([`liftable`]), it is also what
//!   that read gives on the prefix under [`grown`], so a longer input that
//!   raises the limit does not take it away, and, in a JP2 file, no suffix
//!   [`replaceable`] trusts for that changes it
//!   ([`replaces_a_given_error`]). A size-limit refusal more bytes lift may
//!   be given before bytes lift it (`docs/stability.md`), but only where
//!   `header` gives it ([`liftable_given_in_time`]): one of the image's
//!   samples once the main header is in, and one of a tile, or of the sRGB
//!   step, only once the input closes or the walk after the codestream is
//!   final.
//!
//! The second side is what makes every hold the decoder gets wrong through
//! the sample limit fail here, in whatever file shape: a raw codestream,
//! one closed by its `EOC`, or a JP2 file whatever follows its codestream.
//!
//! This file depends on `rust_j2k` and on `held.rs`, `inconsistent.rs`,
//! `pieces.rs` and `replaceable.rs`, which the including crate declares as
//! sibling modules, so the fuzz target includes them all with `#[path]`.

#![allow(dead_code)]

use super::held::{self, grown, lifted_by_bytes, same_error};
use super::inconsistent::checked;
use super::pieces::{Change, Feed, Pieces};
use super::replaceable::{replaceable, replaces_a_given_error};
use core::fmt::Debug;
use rust_j2k::{
    ColorOutput, DecodeOptions, Error, Header, IncrementalDecoder, LimitKind, MetadataList, Raise,
    Region, SampleLimit, Window, read_header_with,
};

/// A region from two input bytes, and `salt` (the bytes fed or the file's
/// length) for the small window. The windows are laid out for tiles 1040
/// wide and 512 high, which the synthetic seeds use.
pub fn region(code: u8, arg: u8, salt: usize) -> Region {
    match code % 4 {
        0 => Region::Whole,
        1 => Region::Tile(u32::from(arg % 80)),
        2 => {
            let x = u32::from(arg) * 1040 / 8;
            Region::Window(Window::new(x, 0, x + 1040 * 3, 512))
        }
        _ => {
            let x = (salt as u32 % 7) * 3;
            let size = 1 + u32::from(arg);
            Region::Window(Window::new(x, x, x + size, x + size))
        }
    }
}

/// What `header()` must give on `prefix` under `options`, as text (`Header`
/// and `Error` have no `PartialEq`, and their `Debug` text holds every
/// field): `read_header_with` with `strict` off, an incomplete main header
/// as `None`, and without a reported box that is not final
/// ([`without_open_box`]).
pub fn oracle(prefix: &[u8], options: &DecodeOptions) -> String {
    let lenient = options.clone().with_strict(false);
    match checked(read_header_with(prefix, &lenient)) {
        Ok(header) => format!("Ok(Some({}))", without_open_box(&header, prefix, &lenient)),
        Err(Error::Incomplete(_)) => "Ok(None)".to_string(),
        Err(error) => format!("{:?}", Err::<(), _>(error)),
    }
}

/// The `Debug` text of `header`, what `read_header_with` gives on `prefix`
/// under `lenient`, less the reported box a byte more changes: `header()`
/// leaves out a box whose contents are not final. A box after the
/// codestream of length 0 runs to the end of the input, so one byte
/// appended joins its contents (an `asoc` of length 0 is never read, so it
/// reads the same): the last `xml `, `uuid` or `jp2i` entry
/// gains it, a `uinf` gains it or turns malformed, and an `rreq` turns
/// malformed. A box read whole by its length reads the same. So an entry is
/// left out where it is the last of its list and the read of `prefix` and a
/// zero byte gives another entry there, or none. The lists have no public
/// constructor but `Default` (an empty list), so the entry is left out of the
/// text, which lists them as a slice's `Debug` does.
pub fn without_open_box(header: &Header, prefix: &[u8], lenient: &DecodeOptions) -> String {
    let mut text = format!("{header:?}");
    let Some(jp2) = header.jp2.as_ref() else {
        return text;
    };
    let longer = [prefix, &[0]].concat();
    let Ok(Header {
        jp2: Some(grown), ..
    }) = read_header_with(&longer, lenient)
    else {
        return text;
    };
    /// The text of `list`, and of it less its last entry where `grown`
    /// has another there.
    fn changed<T: PartialEq + Debug>(
        list: &MetadataList<T>,
        grown: &MetadataList<T>,
    ) -> Option<(String, String)> {
        let last = list.last()?;
        let kept = list.len() - 1;
        (grown.get(kept) != Some(last)).then(|| {
            let shorter: Vec<&T> = list.iter().take(kept).collect();
            (format!("{list:?}"), format!("{shorter:?}"))
        })
    }
    let lists = [
        ("xml", "uuid", changed(&jp2.xml, &grown.xml)),
        ("uuid", "ipr", changed(&jp2.uuid, &grown.uuid)),
        ("ipr", "uuid_info", changed(&jp2.ipr, &grown.ipr)),
        (
            "uuid_info",
            "asoc_xml",
            changed(&jp2.uuid_info, &grown.uuid_info),
        ),
    ];
    for (name, next, change) in lists {
        if let Some((whole, shorter)) = change {
            let from = format!(", {name}: {whole}, {next}: ");
            assert!(text.contains(&from), "the `{name}` list in {text}");
            text = text.replacen(&from, &format!(", {name}: {shorter}, {next}: "), 1);
        }
    }
    if jp2.reader_requirements != grown.reader_requirements {
        let from = format!("reader_requirements: {:?}", jp2.reader_requirements);
        assert!(text.contains(&from), "the `rreq` in {text}");
        text = text.replacen(&from, "reader_requirements: None", 1);
    }
    text
}

/// Whether `limit` is a size-limit refusal more bytes lift: the sample
/// limit or a tile cap under a limit that grows with the input. `header`
/// may give it before more bytes lift it (`docs/stability.md`), and
/// `refine` waits on it as `Waiting::SampleLimit`.
///
/// A copy of the crate's `pipeline::meter::lifts_with_bytes`, which is
/// private and decides which refusals `header` treats so: a fault the two
/// share is not seen here.
pub fn liftable(error: &Error) -> bool {
    matches!(
        error,
        Error::Limit(limit)
            if matches!(
                limit.kind(),
                LimitKind::Samples | LimitKind::TileCodeBlocks | LimitKind::TilePrecincts
            ) && matches!(limit.retry_with(), Some(Raise::Raised(_) | Raise::Unlimited))
    )
}

/// Whether `header` may give `error`, a size-limit refusal more bytes lift
/// ([`liftable`]), on `prefix` under `lenient`, by `docs/stability.md`:
///
/// - a `Samples` refusal of the image, of no tile and also given with the
///   color as coded, as soon as the main header is in;
/// - a refusal of a tile once the tile-parts close at the `EOC` and no box
///   after the codestream can still be read ([`held::closes`]), or the
///   walk there is final ([`held::after_final`]): not after a `colr` of
///   length 0, which can still be read on;
/// - a refusal of the sRGB step the same way, where the JP2 codestream
///   closes at its `EOC` ([`held::jp2_codestream_closes`]). Where it does
///   not, the decoder also takes the walk as final where the tile-part
///   chain is broken on bytes in or ends at a `Psot` of 0
///   (`jp2::AfterBoxes::Final`), which this file does not model, so that
///   case is not checked. A raw codestream has no sRGB step, so there such
///   a refusal must be of the image, or the input must close.
///
/// This is the rule `Hold::gives` (`src/pipeline/hold.rs`) follows for
/// such a refusal, found from the bytes here rather than from the
/// decoder's facts of the file.
pub fn liftable_given_in_time(error: &Error, prefix: &[u8], lenient: &DecodeOptions) -> bool {
    let Error::Limit(limit) = error else {
        return false;
    };
    let settled = || held::closes(prefix) || held::after_final(prefix);
    if limit.refused_at().is_some() {
        return settled();
    }
    let of_the_image = limit.kind() == LimitKind::Samples
        && matches!(
            checked(read_header_with(
                prefix,
                &lenient.clone().with_color(ColorOutput::AsCoded)
            )),
            Err(as_coded) if same_error(error, &as_coded)
        );
    let unmodeled = held::is_jp2(prefix) && !held::jp2_codestream_closes(prefix);
    of_the_image || unmodeled || settled()
}

/// Check `got`, what `header()` gave on `prefix` under `options`, against
/// the [`oracle`], from both sides (see the module's notes).
///
/// A held error, `got` the header where the oracle gives an error, needs
/// more bytes that can change it: the limit alone ([`lifted_by_bytes`]),
/// or, while the input has not closed ([`held::closes`]), in a codestream,
/// any; in a JP2 file, a suffix that changes what `read_header_with` gives
/// ([`replaceable`]), or, for a refusal of the sRGB step, as the header
/// with the channels as coded where a box after the codestream can still
/// bring a fault first (not [`held::after_settles`]), or for a size-limit
/// refusal more bytes lift ([`liftable`]). A JP2 file's `None` for an
/// error needs such a suffix too: a fault in a box of length 0 before the codestream that more bytes
/// do not change, such as one of a whole child of a `jp2h`, is final.
///
/// A given error must be the oracle's. Unless [`liftable`], it must also be
/// the one `read_header_with` gives on `prefix` under [`grown`], and, in a
/// JP2 file, one no suffix changes (not [`replaces_a_given_error`]). Where
/// [`liftable`], it must be given in time ([`liftable_given_in_time`]).
/// Returns what the oracle gives.
#[track_caller]
pub fn check(
    got: &Result<Option<Header>, Error>,
    prefix: &[u8],
    options: &DecodeOptions,
    at: &str,
) -> String {
    let want = oracle(prefix, options);
    let lenient = options.clone().with_strict(false);
    if let Err(error) = got {
        if liftable(error) {
            assert!(
                liftable_given_in_time(error, prefix, &lenient),
                "{at}: header gave {error:?}, a size-limit refusal more bytes lift, \
                 before the input closes"
            );
        } else {
            let longer = checked(read_header_with(prefix, &grown(&lenient)));
            assert!(
                matches!(&longer, Err(longer) if same_error(error, longer)),
                "{at}: header gave {error:?}, which a longer input that raises the sample \
                 limit takes away: under the largest such limit read_header_with gives \
                 {longer:?}"
            );
            assert!(
                prefix.starts_with(&[0xFF, 0x4F]) || !replaces_a_given_error(prefix, options),
                "{at}: header gave {error:?}, which a suffix of the JP2 file changes"
            );
        }
    }
    if format!("{got:?}") == want {
        return want;
    }
    // 1 to 4 bytes that start neither `SOC` nor the signature box: a header
    // read on complete input refuses them as not JPEG 2000, but the
    // incremental decoder waits, as a longer input can be a JP2 file with a
    // damaged signature box.
    let soc = [0xFF, 0x4F];
    let signature = [0, 0, 0, 12, b'j', b'P', b' ', b' '];
    if (1..=4).contains(&prefix.len())
        && !prefix.starts_with(&soc)
        && !soc.starts_with(prefix)
        && !signature.starts_with(prefix)
        && matches!(got, Ok(None))
        && want.contains("not a JPEG 2000")
    {
        return want;
    }
    let refused = matches!(
        read_header_with(prefix, &lenient),
        Err(error) if !matches!(error, Error::Incomplete(_))
    );
    let codestream = prefix.starts_with(&[0xFF, 0x4F]);
    // Where no box after the codestream can bring a fault first, such as
    // after a `colr` of length 0 that passes, a refusal of the sRGB step is
    // held only where a suffix changes it, or more bytes lift it.
    let as_coded = || {
        matches!(options.color(), ColorOutput::Srgb)
            && !held::after_settles(prefix)
            && matches!(got, Ok(Some(_)))
            && format!("{got:?}")
                == format!(
                    "{:?}",
                    checked(read_header_with(
                        prefix,
                        &lenient.clone().with_color(ColorOutput::AsCoded)
                    ))
                    .map(Some)
                )
    };
    // Held as the header, never as `None`, which in a JP2 file is a fault
    // of a box of length 0 before the codestream.
    let liftable_held = || {
        matches!(got, Ok(Some(_)))
            && matches!(read_header_with(prefix, &lenient), Err(error) if liftable(&error))
    };
    let lifted = || matches!(got, Ok(Some(_))) && lifted_by_bytes(prefix, options);
    let held = refused
        && (lifted()
            || (!held::closes(prefix)
                && (codestream || replaceable(prefix, options) || as_coded() || liftable_held())));
    match got {
        Ok(Some(_)) if held => {}
        Ok(None) if held && !codestream => {}
        _ => panic!("{at}: {got:?}, where read_header_with gives {want}"),
    }
    want
}

/// Check `decoder`'s `header()` once it holds the first `fed` bytes of
/// `data`, under its options ([`check`]), and, where `again`, a second
/// call, which must give the same. Returns what the oracle gives.
pub fn check_call(
    decoder: &IncrementalDecoder,
    data: &[u8],
    fed: usize,
    again: bool,
    at: &str,
) -> String {
    let got = checked(decoder.header());
    let want = check(&got, &data[..fed], decoder.options(), at);
    // An error is final: more bytes do not change it, so it is what
    // `read_header_with` gives on the whole input. A size-limit refusal
    // more bytes lift, given once the input closes, can still be lifted by
    // bytes after the `EOC` (about 128 MiB for the tile of #649), which is
    // past the fuzz input size limit.
    if let Err(error) = &got {
        let whole = checked(read_header_with(
            data,
            &decoder.options().clone().with_strict(false),
        ));
        assert_eq!(
            format!("{:?}", Err::<Header, _>(error)),
            format!("{:?}", whole.as_ref()),
            "{at}: an error the whole input does not give",
        );
    }
    if again {
        assert_eq!(
            format!("{:?}", checked(decoder.header())),
            format!("{got:?}"),
            "{at}: again"
        );
    }
    want
}

/// Whether the oracle's answer is a refusal of the options.
fn refuses_options(want: &str) -> bool {
    want.starts_with("Err(InvalidOptions(")
}

/// The `header_split` fuzz target's body: 12 control bytes, then the file
/// (see `fuzz/fuzz_targets/header_split.rs` for the layout), fed in the
/// pieces [`Pieces`] gives, with `header()` checked after each feed.
pub fn run(input: &[u8]) {
    if input.len() < 12 {
        return;
    }
    let (c, data) = input.split_at(12);
    let mut options = DecodeOptions::default()
        .with_resolution_reduction(c[0] % 34)
        .with_strict(c[1] & 1 == 1)
        .with_region(region(c[2], c[3], data.len()));
    options = options.with_sample_limit(match c[1] >> 1 & 3 {
        0 => SampleLimit::Default,
        1 => SampleLimit::Raised(1 + u32::from(c[4] % 8)),
        2 => SampleLimit::Unlimited,
        _ => SampleLimit::AtMost(1 + (u64::from(c[4]) << 16)),
    });
    if c[5] & 1 == 1 {
        options = options.with_color(ColorOutput::Srgb);
    }
    if c[5] & 2 == 2 {
        options = options.with_raw_channels(true);
    }
    if c[5] & 4 == 4 {
        options = options.with_components(Some(vec![0]));
    }
    if c[5] & 8 == 8 {
        options = options.with_max_quality_layers(Some(1));
    }
    // Options the decoder refuses at the start leave nothing to check.
    let Ok(mut decoder) = checked(IncrementalDecoder::new(options.clone())) else {
        return;
    };
    let mut fed = 0;
    // A decoder under the starting options, started the first time the
    // oracle refuses the decoder's options but not those.
    let mut shadow: Option<IncrementalDecoder> = None;
    // About 24 feeds on average, so the oracle's reads from the start cost
    // about that many passes over the input.
    for Feed { to, change, again } in Pieces::new(c, data.len()) {
        decoder.feed(&data[fed..to]);
        fed = to;
        // A change that is refused leaves the options as they were, and
        // the oracle reads them back from the decoder.
        let _ = match change {
            Some(Change::Region { code, arg }) => {
                checked(decoder.set_region(region(code, arg, fed)))
            }
            Some(Change::Reduction(levels)) => checked(decoder.set_resolution_reduction(levels)),
            Some(Change::Layers(layers)) => checked(decoder.set_max_quality_layers(Some(layers))),
            None => Ok(()),
        };
        let at = format!("at {fed} of {}", data.len());
        let want = check_call(&decoder, data, fed, again, &at);
        match &mut shadow {
            Some(shadow) => {
                shadow.feed(&data[shadow.bytes_fed()..fed]);
                check_call(shadow, data, fed, again, &format!("{at}, shadow"));
            }
            // While the decoder's options stay refused, its checks meet that
            // refusal, so the starting options are checked alongside from
            // here on, where they are not refused too.
            None if refuses_options(&want) && !refuses_options(&oracle(&data[..fed], &options)) => {
                let mut started =
                    checked(IncrementalDecoder::new(options.clone())).expect("accepted above");
                started.feed(&data[..fed]);
                check_call(&started, data, fed, again, &format!("{at}, shadow"));
                shadow = Some(started);
            }
            None => {}
        }
    }
    // A refused change of options can hide what the checks after it test,
    // so the whole input is checked once more under the options it starts
    // with, which the decoder accepted above.
    let mut whole = checked(IncrementalDecoder::new(options)).expect("accepted above");
    whole.feed(data);
    check_call(
        &whole,
        data,
        data.len(),
        true,
        &format!("the whole {} at once", data.len()),
    );
}
