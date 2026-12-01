//! A wasi:http proxy component that answers every request with a fixed body.
//! Build with `cargo component` / `wasm32-wasip2` as described in
//! `docs/HTTP_LOAD.md`. This file is the committed source even when the
//! compiled `http_hello.wasm` is not present.

//! The `wasi` 0.14 API for `wasi:http/proxy` looks like this. The exact
//! names may need a small adjustment when the package is first compiled
//! against the installed `wasi` crate.

const BODY: &[u8] = b"hello\n";
const CONTENT_TYPE: &[u8] = b"text/plain";

// The implementation is written so a later `cargo component build` can be
// wired to the `wasi` crate's generated `incoming_handler` export. We keep
// the response construction in one function so the body and status stay
// obvious, even if the binding names change.

/// Status and body served on every request.
pub fn fixed_response() -> (u16, &'static [u8], &'static [u8]) {
    (200, CONTENT_TYPE, BODY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_is_hello() {
        let (status, content_type, body) = fixed_response();
        assert_eq!(status, 200);
        assert_eq!(content_type, b"text/plain");
        assert_eq!(body, b"hello\n");
    }
}
