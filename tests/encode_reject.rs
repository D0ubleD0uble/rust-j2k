//! The encoder's reject matrix: one row per refused option set or input,
//! with the error variant it must give and the rule it comes from.
//!
//! A row in `REFUSED` must be refused with its variant, and its message must
//! contain the row's `message`, which the step that adds the refusal sets.
//! Any other row must report *not yet encoded*. No row may encode. Each step
//! adds the rows for its refusals; P5.25 checks the matrix is complete
//! against every refusal in `src/encode/`.

#![cfg(feature = "encode")]

mod support;

use std::collections::BTreeSet;

use rust_j2k::{Component, Image};
use support::encode::{Outcome, encode};
use support::encode_sweep::Settings;
use support::synth_image::{Pattern, Spec};

/// The rows the encoder refuses today.
const REFUSED: &[&str] = &[];

/// One refused input or option set.
struct Row {
    id: &'static str,
    image: fn() -> Image,
    settings: Settings,
    /// The `Error` variant, by name.
    variant: &'static str,
    /// Where the rule comes from.
    rule: &'static str,
    /// Text the message must contain; set by the step that adds the refusal.
    message: Option<&'static str>,
}

fn noise(width: u32, height: u32, components: u16, depth: u8, signed: bool) -> Image {
    Spec::new(Pattern::Noise, width, height)
        .components(components)
        .depth(depth, signed)
        .generate()
}

fn gray8() -> Image {
    noise(64, 64, 1, 8, false)
}

fn with(settings: impl FnOnce(&mut Settings)) -> Settings {
    let mut s = Settings::default();
    settings(&mut s);
    s
}

fn rows() -> Vec<Row> {
    vec![
        Row {
            id: "depth-u28",
            image: || noise(32, 32, 1, 28, false),
            settings: Settings::default(),
            variant: "InvalidOptions",
            rule: "decision 10: Mb + s over 30 (27 bits lossless 5/3)",
            message: None,
        },
        Row {
            id: "depth-u31",
            image: || noise(32, 32, 1, 31, false),
            settings: Settings::default(),
            variant: "InvalidOptions",
            rule: "decision 10: Mb + s over 30",
            message: None,
        },
        Row {
            id: "depth-s32",
            image: || noise(32, 32, 1, 32, true),
            settings: Settings::default(),
            variant: "InvalidOptions",
            rule: "decision 10: Mb + s over 30",
            message: None,
        },
        Row {
            id: "depth-u27-rct",
            image: || noise(32, 32, 3, 27, false),
            settings: Settings::default(),
            variant: "InvalidOptions",
            rule: "decision 10: the RCT widens components 0 to 2 by a bit (26 bits)",
            message: None,
        },
        Row {
            id: "levels-too-many-for-16x16",
            image: || noise(16, 16, 1, 8, false),
            settings: with(|s| s.levels = Some(5)),
            variant: "InvalidOptions",
            rule: "an explicit level count that does not fit (Which defaults to mirror)",
            message: None,
        },
        Row {
            id: "levels-33",
            image: gray8,
            settings: with(|s| s.levels = Some(33)),
            variant: "InvalidOptions",
            rule: "T.800 Table A.15: at most 32 levels",
            message: None,
        },
        Row {
            id: "block-128x64",
            image: gray8,
            settings: with(|s| s.block = Some((128, 64))),
            variant: "InvalidOptions",
            rule: "T.800 A.6.1: code-block area at most 4096",
            message: None,
        },
        Row {
            id: "block-2x64",
            image: gray8,
            settings: with(|s| s.block = Some((2, 64))),
            variant: "InvalidOptions",
            rule: "T.800 A.6.1: code-block sides 4 to 1024",
            message: None,
        },
        Row {
            id: "block-2048x2",
            image: gray8,
            settings: with(|s| s.block = Some((2048, 2))),
            variant: "InvalidOptions",
            rule: "T.800 A.6.1: code-block sides 4 to 1024",
            message: None,
        },
        Row {
            id: "block-48x64",
            image: gray8,
            settings: with(|s| s.block = Some((48, 64))),
            variant: "InvalidOptions",
            rule: "T.800 A.6.1: code-block sides are powers of two",
            message: None,
        },
        Row {
            id: "tile-0x64",
            image: gray8,
            settings: with(|s| s.tile = Some((0, 64))),
            variant: "InvalidOptions",
            rule: "T.800 A.5.1: XTsiz and YTsiz at least 1",
            message: None,
        },
        Row {
            id: "rate-bpp-zero",
            image: gray8,
            settings: with(|s| s.rate = support::encode_sweep::Rate::Bpp(vec![0.0])),
            variant: "InvalidOptions",
            rule: "decision 2: a layer target is positive",
            message: None,
        },
        Row {
            id: "rate-bpp-decreasing",
            image: gray8,
            settings: with(|s| s.rate = support::encode_sweep::Rate::Bpp(vec![1.0, 0.5])),
            variant: "InvalidOptions",
            rule: "decision 2: cumulative, increasing bpp per layer",
            message: None,
        },
        Row {
            id: "sample-over-depth",
            image: || {
                let mut image = gray8();
                image.components[0].samples[5] = 256;
                image
            },
            settings: Settings::default(),
            variant: "InvalidImage",
            rule: "decision 1: a sample outside its declared depth",
            message: None,
        },
        Row {
            id: "sample-under-signed-depth",
            image: || {
                let mut image = noise(32, 32, 1, 8, true);
                image.components[0].samples[0] = -129;
                image
            },
            settings: Settings::default(),
            variant: "InvalidImage",
            rule: "decision 1: a sample outside its declared depth",
            message: None,
        },
        Row {
            id: "no-components",
            image: || Image::new(8, 8, Vec::new()),
            settings: Settings::default(),
            variant: "InvalidImage",
            rule: "T.800 A.5.1: Csiz at least 1",
            message: None,
        },
        Row {
            id: "zero-width",
            image: || Image::new(0, 8, vec![Component::new(0, 8, 8, false, 1, 1, Vec::new())]),
            settings: Settings::default(),
            variant: "InvalidImage",
            rule: "T.800 A.5.1: an empty image area",
            message: None,
        },
        Row {
            id: "samples-short",
            image: || {
                Image::new(
                    8,
                    8,
                    vec![Component::new(8, 8, 8, false, 1, 1, vec![0; 63])],
                )
            },
            settings: Settings::default(),
            variant: "InvalidImage",
            rule: "decision 1: samples are width · height",
            message: None,
        },
        Row {
            id: "component-size-off-grid",
            image: || {
                Image::new(
                    8,
                    8,
                    vec![Component::new(7, 8, 8, false, 1, 1, vec![0; 56])],
                )
            },
            settings: Settings::default(),
            variant: "InvalidImage",
            rule: "T.800 B.2: a component is ceil(width / XRsiz) wide",
            message: None,
        },
        Row {
            id: "sampling-zero",
            image: || {
                Image::new(
                    8,
                    8,
                    vec![Component::new(8, 8, 8, false, 0, 1, vec![0; 64])],
                )
            },
            settings: Settings::default(),
            variant: "InvalidImage",
            rule: "T.800 A.5.1: XRsiz and YRsiz at least 1",
            message: None,
        },
        Row {
            id: "depth-zero",
            image: || {
                Image::new(
                    8,
                    8,
                    vec![Component::new(8, 8, 0, false, 1, 1, vec![0; 64])],
                )
            },
            settings: Settings::default(),
            variant: "InvalidImage",
            rule: "T.800 A.5.1: Ssiz depth at least 1",
            message: None,
        },
    ]
}

/// The `Error` variant's name: the start of its `Debug` text.
fn variant_name(error: &rust_j2k::Error) -> String {
    format!("{error:?}")
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect()
}

#[test]
fn reject_matrix() {
    let rows = rows();
    let ids: BTreeSet<&str> = rows.iter().map(|r| r.id).collect();
    assert_eq!(ids.len(), rows.len(), "row ids repeat");
    let listed: BTreeSet<&str> = REFUSED.iter().copied().collect();
    assert_eq!(listed.len(), REFUSED.len(), "REFUSED repeats an id");
    let stale: Vec<&&str> = listed.difference(&ids).collect();
    assert!(stale.is_empty(), "REFUSED names no row: {stale:?}");

    let mut failures = Vec::new();
    let mut refused = 0;
    for row in &rows {
        assert!(!row.rule.is_empty(), "{}: no rule", row.id);
        let want = listed.contains(row.id);
        let failure = match encode(&(row.image)(), &row.settings) {
            Outcome::Encoded(_) => Some("encoded; it must be refused".to_string()),
            Outcome::NotYetEncoded if want => {
                Some("in REFUSED, but reported not yet encoded".to_string())
            }
            Outcome::NotYetEncoded => None,
            Outcome::Refused(e) if !want => Some(format!("refused, but not in REFUSED: {e}")),
            Outcome::Refused(e) => {
                let name = variant_name(&e);
                let text = e.to_string();
                match row.message {
                    _ if name != row.variant => {
                        Some(format!("{name}, not {}: {text}", row.variant))
                    }
                    None => Some(format!("no message set for `{text}`")),
                    Some(m) if !text.contains(m) => Some(format!("`{text}` lacks `{m}`")),
                    Some(_) => {
                        refused += 1;
                        None
                    }
                }
            }
        };
        if let Some(why) = failure {
            failures.push(format!("  {}: {why}", row.id));
        }
    }
    eprintln!(
        "encoder reject matrix: {} rows, {refused} refused as expected, {} not yet encoded, {} failed",
        rows.len(),
        rows.len() - refused - failures.len(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{} rows failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
