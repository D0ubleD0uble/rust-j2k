//! Canceling a decode from another thread with a `CancelToken`.
//!
//! The unit tests in `src/cancel.rs` stop the decode at each place it
//! checks the token, one at a time. These cancel a real decode of a large
//! file from a second thread, through the public API.

#[path = "support/skip.rs"]
mod skip;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use rust_j2k::{CancelToken, DecodeOptions, Error, IncrementalDecoder, decode_with};

/// ISO/IEC 15444-4 `p0_07.j2k`: 2048 x 2048, three components, 256 tiles of
/// 128 x 128, 7.9 MB. Its decode takes seconds in a test build.
fn large() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/conformance/codestreams/p0_07.j2k"
    ))
    .expect("p0_07.j2k")
}

/// Run `decode` on a second thread under a fresh token, cancel the token
/// once `wait` has passed, and give what the decode returned and how long it
/// took to return after the cancel.
fn cancel_after<T: Send + 'static>(
    wait: Duration,
    decode: impl FnOnce(CancelToken) -> T + Send + 'static,
) -> (T, Duration) {
    let token = CancelToken::new();
    let (done, finished) = mpsc::channel();
    let worker = {
        let token = token.clone();
        std::thread::spawn(move || {
            let result = decode(token);
            done.send(Instant::now()).unwrap();
            result
        })
    };
    std::thread::sleep(wait);
    let canceled = Instant::now();
    token.cancel();
    let returned = finished.recv().unwrap();
    let result = worker.join().unwrap();
    (result, returned.saturating_duration_since(canceled))
}

/// The most a decode of `p0_07.j2k` may run on after its token is canceled.
/// Its longest stretch between two checks is one code-block (at most 64 x
/// 64 samples here) or one component's inverse wavelet over a 128 x 128
/// tile, well under a millisecond; this leaves room for a loaded machine.
const LATENCY: Duration = Duration::from_secs(1);

#[test]
fn a_cancel_from_another_thread_stops_a_decode_partway() {
    if skip::excluded() {
        return;
    }
    let bytes = large();
    for strict in [true, false] {
        let started = Instant::now();
        let bytes = bytes.clone();
        let (decoded, latency) = cancel_after(Duration::from_millis(200), move |token| {
            let options = DecodeOptions::default()
                .with_strict(strict)
                .with_cancel(token);
            decode_with(&bytes, &options)
        });
        assert!(
            matches!(decoded, Err(Error::Canceled(_))),
            "strict {strict}: the decode ended before the cancel, after {:?}: {:?}",
            started.elapsed(),
            decoded.map(|image| (image.width, image.height))
        );
        assert!(latency < LATENCY, "strict {strict}: {latency:?} to stop");
        eprintln!("strict {strict}: stopped {latency:?} after the cancel");
    }
}

#[test]
fn a_cancel_from_another_thread_stops_a_refine_partway() {
    if skip::excluded() {
        return;
    }
    let bytes = large();
    let (refined, latency) = cancel_after(Duration::from_millis(200), move |token| {
        let mut decoder =
            IncrementalDecoder::new(DecodeOptions::default().with_cancel(token)).unwrap();
        decoder.feed(&bytes[..bytes.len() * 3 / 4]);
        decoder.refine().map(|refined| refined.image().is_some())
    });
    assert!(matches!(refined, Err(Error::Canceled(_))), "{refined:?}");
    assert!(latency < LATENCY, "{latency:?} to stop");
}

#[test]
fn a_token_never_canceled_changes_nothing() {
    if skip::excluded() {
        return;
    }
    let bytes = large();
    let token = CancelToken::new();
    let options = DecodeOptions::default().with_cancel(token.clone());
    assert_eq!(
        decode_with(&bytes, &options).unwrap(),
        decode_with(&bytes, &DecodeOptions::default()).unwrap()
    );
    assert!(!token.is_canceled());
}
