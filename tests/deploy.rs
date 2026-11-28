#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The example proxy configuration is held to what the server actually streams.
use std::fs;
use std::path::Path;

/// Every route that answers with server-sent events, as a client would request it.
const STREAMS: &[&str] = &[
    "/ui/live",
    "/ui/ask/0190/stream",
    "/ui/decide/0190/stream",
    "/api/v1/ask/stream",
    "/api/v1/decide/stream",
    "/api/v1/search/stream",
    "/mcp",
];

#[test]
fn the_nginx_example_leaves_every_stream_unbuffered() {
    let conf = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("deploy/nginx.conf"))
        .unwrap();
    let block = conf
        .split("location ~ ")
        .find(|b| b.contains("proxy_buffering off"))
        .expect("no location switches buffering off");
    let pattern = block.split(" {").next().unwrap().trim();
    let re = regex::Regex::new(pattern).unwrap_or_else(|e| panic!("{pattern}: {e}"));
    for path in STREAMS {
        assert!(
            re.is_match(path),
            "{path} is buffered by the example: `{pattern}`"
        );
    }
    assert!(
        !re.is_match("/api/v1/search"),
        "an ordinary read needs no stream settings: `{pattern}`"
    );
}
