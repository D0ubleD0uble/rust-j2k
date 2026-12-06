//! The option, format and reduction checks, and `pick`, that the decodes
//! ([`super::decode`]) and the header reads ([`super::header`]) share. They
//! sit apart so the two depend on this module and not on each other.

use crate::{
    ColorOutput, DecodeOptions, Error, Result, SampleLimit, WorkLimit, codestream, jp2, window,
};

/// The entries of `all` that `order` names, in its order. Each index is in
/// range and named once ([`window::select`] checked).
pub(super) fn pick<T: Clone>(all: Vec<T>, order: &[usize]) -> Vec<T> {
    if order.len() == all.len() && order.iter().enumerate().all(|(i, &c)| i == c) {
        return all;
    }
    order.iter().filter_map(|&c| all.get(c).cloned()).collect()
}

/// Refuse with [`Error::Incomplete`] input that is not read as a JP2 file
/// and already differs from `SOC`, but is too short to say it is not a JP2
/// file. Input that carries the signature box's type in bytes 4 to 8 is read
/// as a JP2 file whatever its first four bytes ([`jp2::looks_like_jp2`]), so
/// input under 8 bytes whose bytes from 4 on start that type may yet be one.
/// Were it taken for a codestream with no `SOC`, more bytes could turn that
/// error into a fault of the signature box. Input that `SOC` still starts
/// (`FF`) is left to the codestream parser, which waits on it too, and
/// empty input is [`Error::Incomplete`] as well. Input that neither `SOC`
/// nor the signature box can start is [`Error::Codestream`]: it is not
/// JPEG 2000.
pub(super) fn check_format_known(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        return Err(Error::incomplete("the input is empty"));
    }
    let kind = &jp2::SIGNATURE[4..8];
    let not_soc = bytes
        .iter()
        .zip([0xFF, 0x4F])
        .any(|(&byte, soc)| byte != soc);
    if !not_soc {
        return Ok(());
    }
    if bytes.len() < 8 && kind.starts_with(bytes.get(4..).unwrap_or_default()) {
        return Err(Error::incomplete(
            "the input ends before its first 8 bytes, which tell a codestream from a JP2 file",
        ));
    }
    Err(Error::codestream(
        "the input is not a JPEG 2000 codestream or JP2 file: it starts with neither the `SOC` \
         marker nor the JP2 signature",
    ))
}

/// Refuse as not JPEG 2000 input of 1 to 4 bytes that is a prefix of neither
/// `SOC` nor the JP2 signature box, with the error a longer such input gives.
/// Only the calls on complete input make this check ([`crate::decode_with`],
/// [`crate::read_header_with`] and so `finish`): they know no more bytes are
/// coming. An [`IncrementalDecoder`](crate::IncrementalDecoder) waits instead,
/// since a longer input can still be a JP2 file with a damaged signature box,
/// which it must refuse with that box's error.
pub(crate) fn check_not_a_short_non_jpeg_2000(bytes: &[u8]) -> Result<()> {
    let prefix_of = |start: &[u8]| start.starts_with(bytes);
    let soc = [0xFF, 0x4F];
    if (1..=4).contains(&bytes.len())
        && !bytes.starts_with(&soc)
        && !prefix_of(&soc)
        && !prefix_of(&jp2::SIGNATURE)
    {
        return Err(Error::codestream(
            "the input is not a JPEG 2000 codestream or JP2 file: it starts with neither the \
             `SOC` marker nor the JP2 signature",
        ));
    }
    Ok(())
}

/// Options that contradict each other, whatever the input.
pub(crate) fn check_options(options: &DecodeOptions) -> Result<()> {
    if options.color == ColorOutput::Srgb && options.raw_channels {
        return Err(Error::invalid_options(
            "`raw_channels` returns the channels as coded, so it cannot be combined with \
             `ColorOutput::Srgb`",
        ));
    }
    for (raised_zero, name, limit) in [
        (
            options.packet_work_limit == WorkLimit::Raised(0),
            "packet_work_limit",
            "WorkLimit",
        ),
        (
            options.code_block_work_limit == WorkLimit::Raised(0),
            "code_block_work_limit",
            "WorkLimit",
        ),
        (
            options.sample_limit == SampleLimit::Raised(0),
            "sample_limit",
            "SampleLimit",
        ),
    ] {
        if raised_zero {
            return Err(Error::invalid_options(format!(
                "`DecodeOptions::{name}` is `{limit}::Raised(0)`, but the factor must be at \
                 least 1"
            )));
        }
    }
    if options.sample_limit == SampleLimit::AtMost(0) {
        return Err(Error::invalid_options(
            "`DecodeOptions::sample_limit` is `SampleLimit::AtMost(0)`, but an image holds at \
             least one sample",
        ));
    }
    if options.max_quality_layers == Some(0) {
        return Err(Error::invalid_options(
            "`DecodeOptions::max_quality_layers` is `Some(0)`, but a decode keeps at least \
             one layer",
        ));
    }
    window::check_options(options)
}

/// A reduction must leave every component a resolution to decode, checked
/// against each component's own decomposition count: a COC can give one
/// component a shallower pyramid than the rest (p0_08 does exactly that).
/// `decode_with` and `read_header_with` make this check against the main header
/// (COD and COC) before any tile is read, with `tile` of `None`. A tile-part COD
/// or COC with fewer levels is only found while decoding, where the same test
/// runs per tile with that tile's index.
pub(crate) fn check_reduction(
    header: &codestream::MainHeader,
    reduction: u8,
    tile: Option<usize>,
) -> Result<()> {
    for (component, params) in header.components.iter().enumerate() {
        let resolutions = u32::from(params.coding.decomposition_levels) + 1;
        if u32::from(reduction) >= resolutions {
            let place = tile.map_or_else(String::new, |index| format!(" in tile {index}"));
            return Err(Error::invalid_options(format!(
                "resolution reduction {reduction} leaves no resolution of component \
                 {component}{place}: it has {}, so the largest reduction is {}",
                crate::error::count_of(resolutions, "resolution level", "resolution levels"),
                resolutions - 1
            )));
        }
    }
    Ok(())
}

/// A raw codestream declares no color space. Like OpenJPEG, one or two
/// components are read as gray (and gray plus opacity) and pass through; three
/// or more have nothing to convert from, so sRGB output refuses them.
pub(super) fn check_raw_color(options: &DecodeOptions, components: usize) -> Result<()> {
    if options.color == ColorOutput::Srgb && components > 2 {
        return Err(Error::unsupported(format!(
            "sRGB output from a raw codestream of {components} components, which declares \
             no color space"
        )));
    }
    Ok(())
}
