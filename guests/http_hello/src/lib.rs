//! A wasi:http proxy component that answers every request with a fixed body.
//! Build with `cargo component` / `wasm32-wasip2` as described in
//! `docs/HTTP_LOAD.md`.

const BODY: &[u8] = b"hello\n";
const CONTENT_TYPE: &[u8] = b"text/plain";

/// Status and body served on every request.
pub fn fixed_response() -> (u16, &'static [u8], &'static [u8]) {
    (200, CONTENT_TYPE, BODY)
}

#[cfg(target_arch = "wasm32")]
mod guest {
    use super::fixed_response;
    use wasi::http::types::{
        Fields, IncomingRequest, OutgoingBody, OutgoingResponse, ResponseOutparam,
    };

    struct Component;

    wasi::http::proxy::export!(Component);

    impl wasi::exports::http::incoming_handler::Guest for Component {
        fn handle(_request: IncomingRequest, response_out: ResponseOutparam) {
            let (status, content_type, body) = fixed_response();
            let headers = Fields::new();
            let _ = headers.set("content-type", &[content_type.to_vec()]);
            let resp = OutgoingResponse::new(headers);
            let _ = resp.set_status_code(status);
            let outgoing = resp.body().expect("response body");
            ResponseOutparam::set(response_out, Ok(resp));
            let out = outgoing.write().expect("body stream");
            out.blocking_write_and_flush(body).expect("write body");
            drop(out);
            OutgoingBody::finish(outgoing, None).expect("finish body");
        }
    }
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
