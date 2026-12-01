//! Official BLAKE3 vectors and the guest's return value, compiled from the
//! same source as `guests/blake3.wasm`.

#[path = "../guests/blake3/hash.rs"]
mod blake3_hash;

#[test]
fn guest_result_matches_the_committed_expect_string() {
    assert_eq!(
        blake3_hash::guest_result().to_string(),
        "-8803749077491048056"
    );
}
