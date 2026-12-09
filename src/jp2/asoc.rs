//! The association box (`asoc`, ISO/IEC 15444-2 M.11.3): a superbox whose
//! first child says what the others are about. GMLJP2 labels its GML this
//! way: an `asoc` opened by a label box (`lbl `, M.11.13) `gml.data` holds an
//! `asoc` opened by `gml.root-instance`, which holds the GML in an `xml `
//! box.
//!
//! OpenJPEG skips `asoc`, so nothing here can fail a decode. Every `xml ` box
//! inside a top-level `asoc` is reported with the labels of the `asoc` boxes
//! around it ([`LabeledXml`]), within two bounds, and what is past them is
//! left out and counted ([`AsocXml::left_out`](super::AsocXml::left_out)):
//!
//! - an `asoc` more than [`MAX_DEPTH`] deep is not entered, so the walk's
//!   recursion and its label path are at most that deep;
//! - only the first [`MAX_ENTRIES`] `xml ` boxes of the file are kept, so
//!   the entries and their label lists are bounded whatever the input.
//!
//! The children of an `asoc` are read as inside any superbox ([`Boxes`]): a
//! child that does not fit ends the walk of that `asoc`, and the boxes read
//! before it are kept. An `asoc` of length 0, the last box of the file,
//! runs to the end of the input, so what it holds changes as bytes are
//! appended: it is not read, and is counted as one box left out, so that
//! every read of a stream, [`IncrementalDecoder::header`] included, reports
//! it alike.
//!
//! Every payload is a slice of the input, copied with the read's
//! [`Copier`], and each label is copied once however many `xml ` boxes it
//! labels, so the bytes copied are bounded by the input.
//!
//! [`IncrementalDecoder::header`]: crate::IncrementalDecoder::header

use super::boxes::Boxes;
use super::list::{Extender, MetadataList};
use super::payloads::Copier;
use super::{LabeledXml, Payload};

/// The deepest `asoc` read: the top-level one is 1.
pub(crate) const MAX_DEPTH: usize = 8;

/// The most `xml ` boxes kept from the `asoc` boxes of one file.
pub(crate) const MAX_ENTRIES: usize = 4096;

/// What the `asoc` boxes read so far gave, after those of the lists the read
/// starts from.
#[derive(Default)]
pub(crate) struct Collected {
    /// The entries, while the copier keeps them.
    pub(crate) entries: Extender<LabeledXml>,
    /// How many `xml ` boxes were taken, the lists' included. Counted in
    /// both passes of the copier, so both make the same copies.
    pub(crate) taken: usize,
    /// How many boxes the bounds left out, the lists' included.
    pub(crate) left_out: usize,
}

/// One step of the label path: the `lbl ` box that opens an `asoc`, if one
/// does, and its payload once copied.
struct Label<'a> {
    bytes: &'a [u8],
    copied: Option<Payload>,
}

/// Read the contents of a top-level `asoc` box into `out`.
pub(crate) fn read<'a>(payload: &'a [u8], copier: &mut Copier<'a>, out: &mut Collected) {
    let mut path = Vec::new();
    walk(payload, 1, &mut path, copier, out);
}

/// Read the contents of an `asoc` box `depth` deep, with `path` the label
/// steps of the `asoc` boxes around it.
fn walk<'a>(
    payload: &'a [u8],
    depth: usize,
    path: &mut Vec<Option<Label<'a>>>,
    copier: &mut Copier<'a>,
    out: &mut Collected,
) {
    path.push(None);
    for (at, child) in Boxes::children(payload, "an `asoc` box").enumerate() {
        let Ok(child) = child else {
            out.left_out = out.left_out.saturating_add(1);
            break;
        };
        match &child.kind {
            b"lbl " if at == 0 => {
                if let Some(step) = path.last_mut() {
                    *step = Some(Label {
                        bytes: child.payload,
                        copied: None,
                    });
                }
            }
            b"xml " if out.taken >= MAX_ENTRIES => {
                out.left_out = out.left_out.saturating_add(1);
            }
            b"xml " => {
                out.taken += 1;
                let labels = labels(path, copier);
                let payload = copier.copy(child.payload);
                if copier.keeps() {
                    out.entries.push(LabeledXml { labels, payload });
                }
            }
            b"asoc" if depth >= MAX_DEPTH => {
                out.left_out = out.left_out.saturating_add(1);
            }
            b"asoc" => walk(child.payload, depth + 1, path, copier, out),
            _ => {}
        }
    }
    path.pop();
}

/// The labels of `path`, outermost first, each copied the first time it is
/// asked for and shared after.
fn labels<'a>(path: &mut [Option<Label<'a>>], copier: &mut Copier<'a>) -> MetadataList<Payload> {
    let mut list = Extender::default();
    for label in path.iter_mut().flatten() {
        let payload = match &label.copied {
            Some(payload) => payload.clone(),
            None => {
                let payload = copier.copy(label.bytes);
                label.copied = Some(payload.clone());
                payload
            }
        };
        if copier.keeps() {
            list.push(payload);
        }
    }
    list.finish()
}
