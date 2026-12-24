//! SHA-256 in hex lowercase — unified definition for federation.
//!
//! One implementation instead of copies in `stellwerk-task` and `stellwerk-gateway`
//! (see internal log (not published), family A2). Byte-wise hex in
//! `gateway/src/shaping.rs` here intentionally not folded: it has its own semantics and
//! its tests, it is a separate function.

use sha2::{Digest, Sha256};

/// SHA-256 in hex lowercase.
///
/// The body byte-by-byte matches copies in `session.rs` and `evidence.rs`:
/// `format!("{:x}", Sha256::digest(bytes))`. Hashed and empty input, because
/// «no data was» and «hash was not calculated» — different states, and empty
/// they would have merged into a line.
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::sha256_hex;

    /// FIPS 180-4 / RFC 6234 vectors, written as literals: oracle - standard,
    /// not a reimplementation of SHA-256 (otherwise the test would have mutated along with the code).
    /// Each is verified with `sha256sum` (coreutils) on x99; output - in report M8-04.
    #[test]
    fn matches_standard_vectors() {
        let vectors: [(&[u8], &str); 4] = [
            // FIPS 180-4: empty input, length 0 bytes.
            (
                b"",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            // FIPS 180-4: classical single-block vector.
            (
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            // FIPS 180-4: two blocks, 56 bytes — crossing the block boundary.
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            // FIPS 180-4: multi-block, 112 bytes.
            (
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu",
                "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
            ),
        ];
        for (input, expected) in vectors {
            assert_eq!(
                sha256_hex(input),
                expected,
                "sha256({:?}) disagrees with the standard",
                String::from_utf8_lossy(input)
            );
        }
    }

    /// Order and length of the input affect the result, format — exactly 64 characters
    /// lower hex without missing leading zeros
    #[test]
    fn order_and_length_matter() {
        // Shuffling the same set of bytes produces a different digest.
        assert_eq!(
            sha256_hex(b"ab"),
            "fb8e20fc2e4c3f248c60c39bd652f3c1347298bb977b8b4d5903b85055620603"
        );
        assert_eq!(
            sha256_hex(b"ba"),
            "970f519c2cadbcefb1e81694f904bc6229dd2a8300e98c6d0d4fc4bfca584140"
        );
        assert_ne!(sha256_hex(b"ab"), sha256_hex(b"ba"));
        // Registry: only lowercase hex digits, length exactly 64.
        let hex = sha256_hex(b"abc");
        assert_eq!(hex.len(), 64);
        assert!(hex
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
    }

    /// Multi-byte UTF-8: length is counted in bytes, not in characters,
    /// therefore a non-ASCII sample (5 bytes, 4 characters) differs from ASCII.
    #[test]
    fn multibyte_utf8_bytes_matter() {
        let sample = "café";
        assert_eq!(sample.len(), 5);
        assert_eq!(
            sha256_hex(sample.as_bytes()),
            "850f7dc43910ff890f8879c0ed26fe697c93a067ad93a7d50f466a7028a9bf4e"
        );
    }
}
