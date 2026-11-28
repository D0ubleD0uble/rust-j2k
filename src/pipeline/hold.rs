//! When a read of a stream that may still grow holds an error back: the
//! one rule `refine` and `header` share, in every file shape.
//!
//! The decode parses every tile-part before it counts a tile, and in a JP2
//! file it checks the boxes after the codestream before that. So an error
//! is final only where no byte appended can bring one that comes first, or
//! take it away. That depends on two facts of the file ([`Hold`]): whether
//! the codestream a longer input decodes is this one
//! ([`jp2::CodestreamEnd`]), and whether a box after it can still be read
//! and turn at fault ([`jp2::AfterBoxes`]). A header read counts the tiles
//! under the sample limit too, which grows with the input, so it also asks
//! whether a longer input can raise that limit ([`samples::Cap::grows`]).

use crate::{Error, jp2, samples};

use super::meter;

/// The facts of a file that decide which of its errors a read of a stream
/// that may still grow holds back.
///
/// A fault of a JP2 file's boxes is held by a second input, not by this:
/// [`jp2::BoxFault::open`], set where the input ends inside the box at
/// fault. `read_header_streamed` and `read_jp2_prefix` (`header.rs`) and
/// `decode_jp2` (`decode.rs`) hold such a fault before they come here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hold {
    pub(crate) codestream: jp2::CodestreamEnd,
    pub(crate) after: jp2::AfterBoxes,
}

/// An error a header read's count of the tiles stops on, where it gives one,
/// or a refusal of the sRGB step of a JP2 file ([`Hold::gives`]).
pub(crate) struct Stop {
    /// The error: the decode's fault for the tile-parts, where its parse
    /// finds one, or else the refusal.
    pub(crate) error: Error,
    /// Whether the error is that fault, which more bytes do not change,
    /// rather than a refusal a fault in a later tile-part can come before.
    pub(crate) fault: bool,
    /// Whether the walk of the tile-parts closed at an `EOC`
    /// ([`crate::codestream::Codestream::closed`]), or no tile-part can come
    /// before the error, as for the sRGB step, which the decode plans before
    /// it parses any.
    pub(crate) closed: bool,
}

impl Hold {
    /// A raw codestream: no box follows it, and more bytes can add
    /// tile-parts to it until they close.
    pub(crate) const RAW: Hold = Hold {
        codestream: jp2::CodestreamEnd::Grows,
        after: jp2::AfterBoxes::Final,
    };

    /// The facts of the JP2 file `file`.
    pub(crate) fn of(file: &jp2::Jp2File<'_>) -> Self {
        Hold {
            codestream: file.codestream_end,
            after: file.after,
        }
    }

    /// Whether a fault of the decode's parse of the tile-parts is final: no
    /// box after the codestream can still turn at fault, which would come
    /// first. Where one can, every error of the tile-parts is held, and a
    /// header read does not walk them.
    pub(crate) fn parse_final(self) -> bool {
        self.after != jp2::AfterBoxes::Open
    }

    /// Whether an error past that parse, a refusal of a tile or of the
    /// decode, is final, where the tile-parts `closed` at an `EOC` or not:
    /// no tile-part can follow, as they closed or the codestream is fixed,
    /// so none can hold a fault that comes first. A refusal more bytes lift
    /// can still be lifted (`refine` waits on it).
    pub(crate) fn past_parse_final(self, closed: bool) -> bool {
        self.parse_final() && (self.codestream == jp2::CodestreamEnd::Fixed || closed)
    }

    /// Whether a header read gives `stop`, an error its count of the tiles
    /// stops on or a refusal of the sRGB step, under the sample limit `cap`,
    /// or holds it and gives the header. `largest` is the stop the same
    /// count, or step, meets under the largest cap any number of bytes can
    /// bring, one at the samples the target can address, or `None` where it
    /// passes there.
    ///
    /// It holds a refusal while a later tile-part can bring a fault first.
    /// Past that, a stop is given at once where no byte changes it: the cap
    /// cannot grow (a ceiling the caller set, or a cap at the samples the
    /// target can address), or the count under the largest cap meets the
    /// same stop ([`same_stop`]), as for a tile past the address space.
    /// Otherwise a longer input takes it away or gives another, and it is
    /// held. The one exception is a size-limit refusal more bytes lift,
    /// which is given once the tile-parts close and no box after the
    /// codestream can be read (`docs/stability.md`): `refine` waits on it.
    ///
    /// The test of `largest` against `stop` ([`same_stop`]) is a guard: no
    /// reachable input tells it from `largest().is_some()` today. In the
    /// count of the tiles, a fault is found by a walk that does not depend
    /// on the cap, so where `stop` is one the count under the largest cap,
    /// wherever it stops, gives it too. A refusal that reaches here is not
    /// one more bytes lift, so it is one no cap changes, as past the
    /// address space or of the options, and the tiles before it pass under
    /// a smaller cap, so under the largest too. In the sRGB step
    /// (`read_jp2_prefix`), the one check on the cap comes after every
    /// other check, so its `largest`, the step planned again under the
    /// address-space cap, is a guard too.
    /// Both stay so that a check placed before them that a larger cap
    /// passes holds the stop rather than giving it.
    pub(crate) fn gives(
        self,
        stop: &Stop,
        cap: samples::Cap,
        largest: impl FnOnce() -> Option<Error>,
    ) -> bool {
        if !self.parse_final() || (!stop.fault && !self.past_parse_final(stop.closed)) {
            return false;
        }
        if !cap.grows() {
            return true;
        }
        if matches!(&stop.error, Error::Limit(limit) if meter::lifts_with_bytes(limit)) {
            return self.after == jp2::AfterBoxes::Final && stop.closed;
        }
        largest().is_some_and(|largest| same_stop(&stop.error, &largest))
    }
}

/// Whether `now`, the error of the count of the tiles under the cap of the
/// bytes so far, is the stop the count under the largest cap meets,
/// `largest`: the same error, or a refusal of a limit of the same kind for
/// the same tile, which differs only in what it says of the cap. Then no
/// byte lifts it.
pub(crate) fn same_stop(now: &Error, largest: &Error) -> bool {
    match (now, largest) {
        // Guards no reachable input tells apart: at the largest cap every
        // cap refusal is `AddressSpace`, and a tile over it is over every
        // smaller cap, so a match of kind is a match of tile.
        (Error::Limit(now), Error::Limit(largest)) => {
            now.kind() == largest.kind()
                && now.refused_at().map(|at| at.tile()) == largest.refused_at().map(|at| at.tile())
        }
        _ => format!("{now:?}") == format!("{largest:?}"),
    }
}
