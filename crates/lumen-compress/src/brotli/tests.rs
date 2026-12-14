//! Brotli decoder tests. The `.br` vectors were produced by the reference encoder from the
//! deterministic inputs that `text` and `binary` rebuild here.

use super::decompress;

const WORDS: [&[u8]; 22] = [
    b"the",
    b"quick",
    b"brown",
    b"fox",
    b"jumps",
    b"over",
    b"lazy",
    b"dog",
    b"<div class=\"",
    b"\">",
    b"</div>\n",
    b"function",
    b"return",
    b" ",
    b", ",
    b". ",
    b"Lumen",
    b"engine",
    b"render",
    "été".as_bytes(),
    "€".as_bytes(),
    b"0123456789",
];

fn next(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
    *state >> 16
}

fn text(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed;
    let mut out = Vec::new();
    while out.len() < len {
        out.extend_from_slice(WORDS[next(&mut state) as usize % WORDS.len()]);
    }
    out.truncate(len);
    out
}

fn binary(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed;
    (0..len).map(|_| (next(&mut state) & 0xff) as u8).collect()
}

fn check(compressed: &[u8], expected: &[u8]) {
    let decoded = decompress(compressed, 1 << 20).expect("valid stream");
    assert_eq!(decoded.len(), expected.len());
    assert!(decoded == expected, "decoded bytes differ");
}

#[test]
fn decodes_reference_encoder_output_at_every_quality_and_window() {
    check(include_bytes!("testdata/empty_q11.br"), b"");
    check(include_bytes!("testdata/text_q0.br"), &text(3000, 1));
    check(include_bytes!("testdata/text_q5.br"), &text(20_000, 2));
    check(include_bytes!("testdata/text_q9_w16.br"), &text(70_000, 3));
    check(include_bytes!("testdata/text_q11_w22.br"), &text(50_000, 4));
    check(include_bytes!("testdata/text_q11_w10.br"), &text(5000, 5));
    check(include_bytes!("testdata/binary_q6.br"), &binary(20_000, 6));
    check(include_bytes!("testdata/binary_q11.br"), &binary(4000, 7));
}

#[test]
fn decodes_static_dictionary_references_and_transforms() {
    check(
        include_bytes!("testdata/prose_q11.br"),
        include_bytes!("testdata/prose.txt"),
    );
}

#[test]
fn output_limit_is_enforced() {
    let error = decompress(include_bytes!("testdata/text_q5.br"), 1000).unwrap_err();
    assert_eq!(error.code, "BROTLI_OUTPUT_LIMIT");
}

#[test]
fn truncated_and_corrupted_streams_fail_without_panicking() {
    let stream: &[u8] = include_bytes!("testdata/text_q11_w22.br");
    for cut in [0, 1, 2, 10, stream.len() / 2, stream.len() - 1] {
        assert!(decompress(&stream[..cut], 1 << 20).is_err(), "cut at {cut}");
    }
    // Flipping bits anywhere must give an error or some output, never a panic.
    let mut state = 99;
    for _ in 0..300 {
        let mut corrupted = stream.to_vec();
        let at = next(&mut state) as usize % corrupted.len();
        corrupted[at] ^= 1 << (next(&mut state) % 8);
        let _ = decompress(&corrupted, 1 << 20);
    }
}

#[test]
fn large_window_streams_are_rejected() {
    // WBITS escape 0b0010001 selects the large-window extension (not RFC 7932).
    assert_eq!(
        decompress(&[0x11, 0x00], 1024).unwrap_err().code,
        "BROTLI_FORMAT_ERROR"
    );
}
