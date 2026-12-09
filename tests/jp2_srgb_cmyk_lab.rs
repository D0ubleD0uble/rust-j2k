//! `ColorOutput::Srgb` on CMYK and CIELab files through the public API,
//! against `opj_decompress`'s converted output (`<name>.srgb.json`, from
//! `scripts/gen-jp2-colorspace-fixtures.py`). The refusals (YCCK, signed or
//! mixed samples, a CIELab illuminant other than D50) are rows of the reject
//! matrix in `src/jp2/srgb_tests.rs`.

mod support;
use support::srgb;

use std::path::PathBuf;

use rust_j2k::{
    Association, ChannelDefinition, ChannelType, ColorSpace, decode, decode_with, read_header_with,
};
use support::{Expected, Tolerance, compare};

fn fixture(name: &str) -> (Vec<u8>, Expected) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let bytes = std::fs::read(dir.join(format!("{name}.jp2"))).unwrap();
    let text = std::fs::read_to_string(dir.join(format!("{name}.srgb.json"))).unwrap();
    (bytes, Expected::from_json(&text).unwrap())
}

fn color(n: u16) -> ChannelDefinition {
    ChannelDefinition {
        kind: ChannelType::Color,
        association: Association::Color(n),
    }
}

/// Each fixture converts to exactly `opj_decompress`'s output: CMYK to
/// 8-bit R, G, B (an opacity channel after them as coded), CIELab to 16-bit
/// R, G, B, with default and with explicit ranges and offsets. The metadata
/// then says sRGB, and the header describes the converted channels. The
/// default decode is as coded, with the color space as declared.
#[test]
fn cmyk_and_cielab_fixtures_match_openjpeg_exactly() {
    for (name, declared, coded_channels) in [
        ("jp2_cmyk_8bit", 12, 4),
        ("jp2_cmyk_12bit_alpha", 12, 5),
        ("jp2_lab_8bit", 14, 3),
        ("jp2_lab_12bit_explicit", 14, 3),
    ] {
        let (bytes, want) = fixture(name);
        assert_eq!(want.tolerance, Tolerance::Exact, "{name}");
        let image = decode_with(&bytes, &srgb()).unwrap_or_else(|e| panic!("{name}: {e}"));
        if let Err(mismatch) = compare(&image, &want) {
            panic!("{name}: {mismatch}");
        }
        let jp2 = image.jp2.as_ref().expect("JP2 metadata");
        assert_eq!(jp2.color, ColorSpace::Srgb, "{name}: converted to sRGB");
        assert_eq!(jp2.channels.len(), image.components.len(), "{name}");
        assert_eq!(jp2.channels[..3], [color(1), color(2), color(3)], "{name}");

        let header = read_header_with(&bytes, &srgb()).unwrap();
        let formats = |c: &[_]| -> Vec<_> {
            c.iter()
                .map(|c: &rust_j2k::ComponentInfo| (c.bit_depth, c.signed, c.x_sampling))
                .collect()
        };
        let decoded: Vec<_> = image
            .components
            .iter()
            .map(|c| (c.bit_depth, c.signed, c.x_sampling))
            .collect();
        assert_eq!(formats(&header.components), decoded, "{name}: header");
        assert_eq!(
            header.jp2.as_ref().unwrap().channels,
            jp2.channels,
            "{name}: header"
        );

        let coded = decode(&bytes).unwrap();
        assert_eq!(coded.components.len(), coded_channels, "{name}");
        let declared_jp2 = coded.jp2.as_ref().unwrap();
        assert_eq!(
            declared_jp2.color,
            ColorSpace::Enumerated(declared),
            "{name}: as declared"
        );
        assert_ne!(coded.components[..3], image.components[..3], "{name}");
    }
}

/// The opacity channel after a CMYK image stays as coded and is now
/// associated with the whole image; K is gone.
#[test]
fn cmyk_drops_k_and_keeps_the_opacity_channel() {
    let (bytes, _) = fixture("jp2_cmyk_12bit_alpha");
    let image = decode_with(&bytes, &srgb()).unwrap();
    let coded = decode(&bytes).unwrap();
    assert_eq!(image.components.len(), 4);
    assert_eq!(image.components[3], coded.components[4]);
    assert_eq!(
        image.jp2.unwrap().channels[3],
        ChannelDefinition {
            kind: ChannelType::Opacity,
            association: Association::WholeImage,
        }
    );
}
