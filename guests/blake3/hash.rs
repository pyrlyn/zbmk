//! A compact, no-dependency BLAKE3 implementation used by the blake3 guest and by
//! host-side tests (official test vectors). It supports messages up to one chunk
//! (1024 bytes), which is exactly the guest's workload.
//!
//! Constants for the guest workload live here so the suite, the docs and the
//! module stay in agreement.

/// Size of the buffer hashed by the guest, in bytes (1 KiB).
pub const MESSAGE_BYTES: usize = 1024;
/// Times the guest hashes that buffer in one run.
pub const ITERATIONS: u32 = 1000;

const OUT_LEN: usize = 32;
const BLOCK_LEN: usize = 64;
const CHUNK_LEN: usize = 1024;
const WORD_BYTES: usize = 4;
const WORDS_PER_BLOCK: usize = BLOCK_LEN / WORD_BYTES;
const ROUNDS: usize = 7;
const IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];
/// The BLAKE3 message permutation, applied between compression rounds.
const MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
const CHUNK_START: u32 = 1 << 0;
const CHUNK_END: u32 = 1 << 1;
const ROOT: u32 = 1 << 3;

fn load_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn g(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(mx);
    state[d] = (state[d] ^ state[a]).rotate_right(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(12);
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(my);
    state[d] = (state[d] ^ state[a]).rotate_right(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(7);
}

fn permute(message: &mut [u32; 16]) {
    let mut permuted = [0u32; 16];
    let mut i = 0;
    while i < 16 {
        permuted[i] = message[MSG_PERMUTATION[i]];
        i += 1;
    }
    *message = permuted;
}

fn round(state: &mut [u32; 16], message: &[u32; 16]) {
    g(state, 0, 4, 8, 12, message[0], message[1]);
    g(state, 1, 5, 9, 13, message[2], message[3]);
    g(state, 2, 6, 10, 14, message[4], message[5]);
    g(state, 3, 7, 11, 15, message[6], message[7]);
    g(state, 0, 5, 10, 15, message[8], message[9]);
    g(state, 1, 6, 11, 12, message[10], message[11]);
    g(state, 2, 7, 8, 13, message[12], message[13]);
    g(state, 3, 4, 9, 14, message[14], message[15]);
}

fn compress(cv: &[u32; 8], block: &[u8], block_len: u32, counter: u64, flags: u32) -> [u32; 16] {
    let mut message = [0u32; WORDS_PER_BLOCK];
    let mut i = 0;
    while i < WORDS_PER_BLOCK {
        message[i] = load_u32_le(block, i * WORD_BYTES);
        i += 1;
    }
    let mut state = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        IV[0],
        IV[1],
        IV[2],
        IV[3],
        counter as u32,
        (counter >> 32) as u32,
        block_len,
        flags,
    ];
    let mut r = 0;
    while r < ROUNDS {
        round(&mut state, &message);
        if r + 1 < ROUNDS {
            permute(&mut message);
        }
        r += 1;
    }
    i = 0;
    while i < 8 {
        state[i] ^= state[i + 8];
        state[i + 8] ^= cv[i];
        i += 1;
    }
    state
}

/// BLAKE3 hash of `input`. `input` must not be longer than one chunk (1024 bytes).
pub fn hash(input: &[u8]) -> [u8; OUT_LEN] {
    debug_assert!(input.len() <= CHUNK_LEN);
    let mut cv = IV;
    let mut block = [0u8; BLOCK_LEN];
    if input.is_empty() {
        let state = compress(&cv, &block, 0, 0, CHUNK_START | CHUNK_END | ROOT);
        return words_to_bytes(&state[0..8]);
    }
    let mut offset = 0;
    let mut block_index = 0;
    let block_count = input.len().div_ceil(BLOCK_LEN);
    while offset < input.len() {
        block.fill(0);
        let take = core::cmp::min(BLOCK_LEN, input.len() - offset);
        block[..take].copy_from_slice(&input[offset..offset + take]);
        let mut flags = 0;
        if block_index == 0 {
            flags |= CHUNK_START;
        }
        if block_index + 1 == block_count {
            flags |= CHUNK_END | ROOT;
        }
        let state = compress(&cv, &block, take as u32, 0, flags);
        if block_index + 1 == block_count {
            return words_to_bytes(&state[0..8]);
        }
        let mut i = 0;
        while i < 8 {
            cv[i] = state[i];
            i += 1;
        }
        offset += take;
        block_index += 1;
    }
    // Unreachable for a non-empty input: the last block always returns.
    words_to_bytes(&cv)
}

fn words_to_bytes(words: &[u32]) -> [u8; OUT_LEN] {
    let mut out = [0u8; OUT_LEN];
    let mut i = 0;
    while i < 8 {
        let bytes = words[i].to_le_bytes();
        out[i * WORD_BYTES..i * WORD_BYTES + WORD_BYTES].copy_from_slice(&bytes);
        i += 1;
    }
    out
}

/// The 1 KiB pattern hashed by the guest: `buf[i] = i as u8`.
pub fn message_pattern() -> [u8; MESSAGE_BYTES] {
    let mut buf = [0u8; MESSAGE_BYTES];
    let mut i = 0;
    while i < MESSAGE_BYTES {
        buf[i] = i as u8;
        i += 1;
    }
    buf
}

/// First 8 bytes of the last digest, as a little-endian `i64`, after hashing the
/// pattern buffer [`ITERATIONS`] times. This is the guest's return value.
pub fn guest_result() -> i64 {
    let buf = message_pattern();
    let mut digest = [0u8; 8];
    let mut round = 0;
    while round < ITERATIONS {
        let full = hash(&buf);
        digest.copy_from_slice(&full[..8]);
        round += 1;
    }
    i64::from_le_bytes(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    /// Official BLAKE3 test vector for the empty message (test_vectors.json, input_len 0).
    fn official_empty_vector() {
        assert_eq!(
            hex(&hash(b"")),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
    }

    #[test]
    /// BLAKE3("abc") from the official reference implementation.
    fn official_abc_vector() {
        assert_eq!(
            hex(&hash(b"abc")),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
    }

    #[test]
    fn guest_result_is_deterministic() {
        assert_eq!(guest_result(), guest_result());
    }
}
