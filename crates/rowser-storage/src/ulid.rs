//! The from-scratch ULID generator (D10: ULIDs for ids — D136): a
//! 48-bit millisecond timestamp + 80-bit OS randomness, Crockford base32
//! encoded to 26 chars. The time-sortable id shape D10 locked for storage
//! ids; the randomness rides the OS CSPRNG (the D99 getrandom precedent —
//! already locked in the tree).
//!
//! The encoding walks the 130-bit bit stream (the two leading zero bits +
//! the 48 timestamp bits + the 80 entropy bits) five bits at a time —
//! exactly 26 Crockford chars, no big-integer machinery. The vectors ride
//! tests cross-checked against an independent encoder (the D39
//! measure-before-derive posture).

use crate::StorageError;

/// The Crockford base32 alphabet (the ULID spec's encoding — excludes
/// `I`, `L`, `O`, and `U` to keep the chars visually distinct).
const ULID_ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The exclusive upper bound of the 48-bit timestamp field (milliseconds
/// since the Unix epoch — the ULID spec's timestamp shape).
const TIMESTAMP_MAX: u64 = 1u64 << 48;

/// Generates a ULID for `timestamp_ms` (milliseconds since the Unix
/// epoch) with 80 bits of OS randomness, encoded as 26 Crockford base32
/// chars.
///
/// Fail-closed (the D36 posture): a timestamp at or beyond the 48-bit
/// range, or a failing randomness source, is a [`StorageError::Id`] —
/// never a silently truncated id.
pub(crate) fn generate(timestamp_ms: u64) -> Result<String, StorageError> {
    if timestamp_ms >= TIMESTAMP_MAX {
        return Err(StorageError::Id(format!(
            "the visit timestamp {timestamp_ms} exceeds the 48-bit ULID range"
        )));
    }
    let mut entropy = [0u8; 10];
    getrandom::getrandom(&mut entropy).map_err(|error| {
        StorageError::Id(format!("the system randomness source failed: {error}"))
    })?;
    Ok(encode(timestamp_ms, &entropy))
}

/// Encodes a 48-bit `timestamp_ms` + 80-bit `entropy` as 26 Crockford
/// base32 chars. Pure — `timestamp_ms` must sit below
/// [`TIMESTAMP_MAX`] (the [`generate`] gate owns that check).
fn encode(timestamp_ms: u64, entropy: &[u8; 10]) -> String {
    // The bit stream: two leading zero bits (the ULID's top padding) +
    // the 48 timestamp bits (big-endian, the top two bytes of the u64
    // are zero under the gate) + the 80 entropy bits = 130 bits =
    // exactly 26 five-bit groups.
    let timestamp_bytes = timestamp_ms.to_be_bytes();
    let mut out = String::with_capacity(26);
    let mut value: u32 = 0;
    let mut held: u32 = 2;
    for &byte in timestamp_bytes[2..].iter().chain(entropy.iter()) {
        value = (value << 8) | u32::from(byte);
        held += 8;
        while held >= 5 {
            let shift = held - 5;
            let index = usize::try_from((value >> shift) & 0x1f)
                .expect("a five-bit index always fits usize");
            out.push(ULID_ALPHABET.as_bytes()[index] as char);
            value &= (1u32 << shift) - 1;
            held -= 5;
        }
    }
    debug_assert_eq!(held, 0, "130 bits emit exactly 26 groups");
    out
}

#[cfg(test)]
mod tests {
    use crate::StorageError;

    use super::{ULID_ALPHABET, encode, generate};

    #[test]
    fn should_encode_the_zero_vector_when_encoding() {
        assert_eq!(
            encode(0, &[0u8; 10]),
            "00000000000000000000000000",
            "the zero timestamp + zero entropy encodes to 26 zero chars"
        );
    }

    #[test]
    fn should_encode_the_known_vectors_when_encoding() {
        // Cross-checked against an independent encoder (the D39
        // measure-before-derive posture — nothing assumed).
        assert_eq!(
            encode(1, &[0u8; 10]),
            "00000000010000000000000000",
            "timestamp 1 lands its unit bit in the tenth char"
        );
        assert_eq!(
            encode(281474976710655, &[0u8; 10]),
            "7ZZZZZZZZZ0000000000000000",
            "the 48-bit maximum timestamp encodes to 7 followed by nine Z"
        );
        assert_eq!(
            encode(1469918176385, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
            "01ARYZ6S41000G40R40M30E209",
            "a realistic timestamp + entropy vector"
        );
        assert_eq!(
            encode(
                1700000000000,
                &[0xde, 0xad, 0xbe, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab]
            ),
            "01HF7YAT00VTPVXVR14D2PF2DB",
            "the deadbeef entropy vector"
        );
    }

    #[test]
    fn should_produce_26_crockford_chars_when_generating() {
        let id = generate(1700000000000).expect("the id generates");
        assert_eq!(id.len(), 26, "the ULID encodes to 26 chars");
        assert!(
            id.chars().all(|c| ULID_ALPHABET.contains(c)),
            "every char rides the Crockford alphabet"
        );
    }

    #[test]
    fn should_produce_distinct_ids_when_generating_in_the_same_millisecond() {
        let first = generate(1700000000000).expect("the first id generates");
        let second = generate(1700000000000).expect("the second id generates");
        assert_ne!(
            first, second,
            "the 80-bit entropy separates same-millisecond ids"
        );
    }

    #[test]
    fn should_sort_lexically_by_timestamp_when_generating() {
        let earlier = generate(1000).expect("the earlier id generates");
        let later = generate(2000).expect("the later id generates");
        assert!(
            earlier < later,
            "the 48-bit timestamp prefix keeps ids time-sortable"
        );
    }

    #[test]
    fn should_fail_closed_when_the_timestamp_exceeds_the_48_bit_range() {
        let error = generate(1u64 << 48).expect_err("the overflow fails closed");
        assert!(
            matches!(error, StorageError::Id(_)),
            "the range gate reports as an id-generation failure: {error}"
        );
    }
}
