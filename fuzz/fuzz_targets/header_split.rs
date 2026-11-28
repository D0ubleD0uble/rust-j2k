#![no_main]
//! Fuzz target over [`rust_j2k::IncrementalDecoder::header`] fed in pieces.
//!
//! The decoder keeps what its header read found between calls (the walk of
//! the tile-parts, the main header's tile counts, what each whole first
//! tile-part gave) and goes on from there when more bytes come in. Each call
//! must still give what `read_header_with` gives with `strict` off on the
//! bytes fed so far, under the decoder's options: the same header, the same
//! error, and `None` where that read finds the main header incomplete. The
//! other targets never call `header()`, and the committed differential test
//! (`tests/incremental_header.rs`) uses the default limits only.
//!
//! The exception is an error more bytes can change, which `header()` holds
//! back: it gives the header where that read gives the error, or, in a JP2
//! file whose box of length 0 before the codestream is at fault, `None`.
//! The oracle, which `tests/header_split_seeds.rs` also replays every seed
//! through, is in `tests/support/header_oracle.rs`. It checks both sides:
//! a hold needs bytes that can change the error, and an error given must be
//! one no bytes change, under the largest sample limit they can bring too.
//!
//! Layout: 12 control bytes, then the file.
//!
//! - Byte 0, mod 34: the resolution reduction, past the 32 levels a
//!   component can have too.
//! - Byte 1: bit 0 is `strict` (the oracle reads with it off, as `header()`
//!   documents), bits 1 and 2 the sample limit (`Default`, `Raised`,
//!   `Unlimited` or `AtMost`, sized by byte 4).
//! - Bytes 2 and 3: the region (the whole image, a tile, or one of two kinds
//!   of window).
//! - Byte 5: bit 0 sRGB output, bit 1 raw channels, bit 2 a component subset,
//!   bit 3 a layer cap.
//! - Bytes 6 to 11: the seed of the stream that picks the sizes of the pieces
//!   and the changes of options between them.
//!
//! The file is fed in pieces of random sizes, about 24 on average, so a
//! tile-part is often cut in the middle. Now and then the region, the
//! reduction or the layer cap changes. After each feed `header()` is checked
//! against the oracle on the prefix fed so far, and on one feed in five a
//! second call is checked too, which must give the same again.
//!
//! A change of options that `read_header_with` refuses outright on the
//! bytes so far (a reduction past the image's resolutions, a tile it does
//! not have) stays in force until a later change lifts it, and the checks
//! meanwhile meet that refusal. So the first time the oracle gives
//! `InvalidOptions` where the options the input starts with are not
//! refused, a shadow decoder under those options is fed the bytes so far,
//! then each later piece, and checked after each feed as the decoder is.
//! The refusal is not taken as final: more bytes can bring an error that
//! comes first. After the last feed, a fresh decoder fed the whole input
//! at once under the starting options is checked too, with a second call.
//!
//! Random bytes seldom reach a tile over a cap under the main header, which
//! is what the cache exists for, so seed it from
//! `scripts/gen-header-split-seeds.py` (see `fuzz/README.md`).

use libfuzzer_sys::fuzz_target;

#[path = "../../tests/support/header_oracle.rs"]
mod header_oracle;
#[path = "../../tests/support/held.rs"]
mod held;
#[path = "../../tests/support/inconsistent.rs"]
mod inconsistent;
#[path = "../../tests/support/pieces.rs"]
mod pieces;
#[path = "../../tests/support/replaceable.rs"]
mod replaceable;

fuzz_target!(|input: &[u8]| header_oracle::run(input));
