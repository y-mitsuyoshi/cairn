#![cfg(feature = "http-tls")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use cairn_core::{
    encode_basic_auth, format_amz_date_from_unix_secs, hmac_sha256, percent_encode_path_segment,
    percent_encode_query_component, sha256_hex, sign_aws_sigv4, AwsSigV4Params, CairnError,
    HttpClient, HttpClientConfig, HttpRequest, HttpScheme, SecretString, TlsConfig,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

async fn spawn_mock_http_server(raw_response: Vec<u8>) -> (u16, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut req_buf = vec![0u8; 4096];
        let n = socket.read(&mut req_buf).await.unwrap_or(0);
        let _ = socket.write_all(&raw_response).await;
        let _ = socket.shutdown().await;
        String::from_utf8_lossy(&req_buf[..n]).into_owned()
    });
    (port, handle)
}

#[tokio::test]
async fn http_client_skips_100_continue_and_decodes_chunked_streaming() {
    let raw = concat!(
        "HTTP/1.1 100 Continue\r\n",
        "\r\n",
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: application/x-ndjson\r\n",
        "Transfer-Encoding: chunked\r\n",
        "\r\n",
        "10;ext=val\r\n",
        "{\"row\":1}\n{\"row\"\r\n",
        "5\r\n",
        ":2}\n\n\r\n",
        "0\r\n",
        "X-Checksum: ok\r\n",
        "\r\n"
    )
    .as_bytes()
    .to_vec();

    // 1. Buffered send()
    let (port, server) = spawn_mock_http_server(raw.clone()).await;
    let client =
        HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", port)).unwrap();
    let req = HttpRequest::post("/?query=SELECT%201")
        .header("X-ClickHouse-Key", "secret-ch-key")
        .json_body(r#"{"ping":true}"#);

    // Redacted Debug must never leak secret headers
    let dbg = format!("{req:?}");
    assert!(!dbg.contains("secret-ch-key"), "{dbg}");
    assert!(dbg.contains("[REDACTED]"), "{dbg}");

    let resp = client.send(&req, &CancellationToken::new()).await.unwrap();
    assert_eq!(resp.status, 200);
    assert!(resp.is_success());
    assert_eq!(resp.body_text().unwrap(), "{\"row\":1}\n{\"row\":2}\n\n");
    let received_wire = server.await.unwrap();
    assert!(received_wire.starts_with("POST /?query=SELECT%201 HTTP/1.1\r\n"));
    assert!(received_wire.contains("Content-Length: 13\r\n"));

    // 2. Streaming send_streaming() reading line-by-line via AsyncBufRead
    let (port2, _server2) = spawn_mock_http_server(raw).await;
    let client2 =
        HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", port2)).unwrap();
    let mut stream_resp = client2
        .send_streaming(&HttpRequest::get("/stream"), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stream_resp.status, 200);
    let mut lines = Vec::new();
    let mut line = String::new();
    while stream_resp.body.read_line(&mut line).await.unwrap() > 0 {
        lines.push(line.trim_end_matches('\n').to_string());
        line.clear();
    }
    assert_eq!(lines, vec![r#"{"row":1}"#, r#"{"row":2}"#, ""]);
}

#[tokio::test]
async fn http_client_detects_truncation_enforces_caps_and_does_not_follow_redirects() {
    // 1. Truncated Content-Length fails cleanly
    let trunc_cl = b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nshort".to_vec();
    let (p1, _s1) = spawn_mock_http_server(trunc_cl).await;
    let c1 = HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", p1)).unwrap();
    let err1 = c1
        .send(&HttpRequest::get("/"), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err1.code(), "PROTOCOL");

    // 2. Truncated chunked body (missing 0\r\n\r\n terminator) fails cleanly
    let trunc_chunk =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n".to_vec();
    let (p2, _s2) = spawn_mock_http_server(trunc_chunk).await;
    let c2 = HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", p2)).unwrap();
    let err2 = c2
        .send(&HttpRequest::get("/"), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err2.code(), "PROTOCOL");

    // 3. Body size cap enforced
    let big_body = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n".to_vec();
    let (p3, _s3) = spawn_mock_http_server(big_body).await;
    let mut cfg3 = HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", p3);
    cfg3.max_response_bytes = 32;
    let c3 = HttpClient::new(cfg3).unwrap();
    let err3 = c3
        .send(&HttpRequest::get("/"), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err3.code(), "PROTOCOL");

    // 4. 302 redirect is NEVER followed automatically (zero credential leakage)
    let redirect =
        b"HTTP/1.1 302 Found\r\nLocation: http://evil.example/steal\r\nContent-Length: 0\r\n\r\n"
            .to_vec();
    let (p4, _s4) = spawn_mock_http_server(redirect).await;
    let c4 = HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", p4)).unwrap();
    let resp4 = c4
        .send(
            &HttpRequest::get("/secret").header("Authorization", "Bearer top-secret"),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(resp4.status, 302);
    assert_eq!(resp4.header("location"), Some("http://evil.example/steal"));

    // 5. HEAD and 204 return empty body cleanly even when Content-Length > 0 on HEAD
    let head_resp = b"HTTP/1.1 200 OK\r\nETag: \"rev-1\"\r\nContent-Length: 9999\r\n\r\n".to_vec();
    let (p5, _s5) = spawn_mock_http_server(head_resp).await;
    let c5 = HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", p5)).unwrap();
    let resp5 = c5
        .send(&HttpRequest::head("/db/doc1"), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(resp5.status, 200);
    assert_eq!(resp5.header("etag"), Some("\"rev-1\""));
    assert!(resp5.body.is_empty());
}

#[tokio::test]
async fn http_client_blocks_crlf_injection_and_honors_timeout_and_cancellation() {
    let client = HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", 1)).unwrap();

    // CRLF / NUL rejected before dialing network
    let bad_path = HttpRequest::get("/ok HTTP/1.1\r\nX-Injected: yes");
    assert_eq!(
        client
            .send(&bad_path, &CancellationToken::new())
            .await
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
    let bad_hdr = HttpRequest::get("/ok").header("X-Test", "val\r\nEvil: 1");
    assert_eq!(
        client
            .send(&bad_hdr, &CancellationToken::new())
            .await
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
    let bad_method = HttpRequest::new("GET /evil", "/");
    assert_eq!(
        client
            .send(&bad_method, &CancellationToken::new())
            .await
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );

    // Pre-cancelled token returns Cancelled immediately
    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    assert!(matches!(
        client.send(&HttpRequest::get("/"), &pre_cancel).await,
        Err(CairnError::Cancelled)
    ));

    // Stalled server triggers Timeout and mid-flight CancellationToken
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let _stalled = tokio::spawn(async move {
        let (_s1, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });

    let mut cfg = HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", port);
    cfg.io_timeout = Duration::from_millis(80);
    let timeout_client = HttpClient::new(cfg).unwrap();
    let err = timeout_client
        .send(&HttpRequest::get("/slow"), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err.code(), "TIMEOUT");
}

#[test]
fn http_url_parsing_encoding_basic_auth_and_tls_debug_redaction() {
    let (cfg, base) = HttpClientConfig::from_url("libsql://my-db.turso.io/v2/").unwrap();
    assert_eq!(cfg.scheme, HttpScheme::Https);
    assert_eq!(cfg.host, "my-db.turso.io");
    assert_eq!(cfg.port, 443);
    assert_eq!(base, "/v2");
    assert!(!cfg.is_loopback_host());

    let (v6, _) = HttpClientConfig::from_url("http://[::1]:8123").unwrap();
    assert_eq!(v6.scheme, HttpScheme::Http);
    assert_eq!(v6.host, "::1");
    assert_eq!(v6.port, 8123);
    assert!(v6.is_loopback_host());
    assert_eq!(v6.host_header_value(), "[::1]:8123");

    // Embedded userinfo credentials rejected
    assert_eq!(
        HttpClientConfig::from_url("https://user:pass@db.example.com")
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );

    assert_eq!(percent_encode_path_segment(".."), "%2E%2E");
    assert_eq!(percent_encode_path_segment("."), "%2E");
    assert_eq!(
        percent_encode_path_segment("my index/a?b#c"),
        "my%20index%2Fa%3Fb%23c"
    );
    assert_eq!(percent_encode_query_component("a=1&b=2"), "a%3D1%26b%3D2");
    assert_eq!(
        encode_basic_auth("alice", "s3cr3t"),
        "Basic YWxpY2U6czNjcjN0"
    );

    let tls = TlsConfig {
        enabled: true,
        ca_cert_pem: None,
        client_cert_pem: None,
        client_key_pem: Some(SecretString::new("PRIVATE-KEY-MATERIAL")),
        accept_invalid_certs: false,
    };
    let tls_dbg = format!("{tls:?}");
    assert!(!tls_dbg.contains("PRIVATE-KEY-MATERIAL"));
    assert!(tls_dbg.contains("[REDACTED]"));
}

#[test]
fn rfc4231_hmac_sha256_and_official_aws_sigv4_vectors() {
    let to_hex = |bytes: [u8; 32]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };

    // RFC 4231 Test Case 1
    assert_eq!(
        to_hex(hmac_sha256(&[0x0bu8; 20], b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
    // RFC 4231 Test Case 2
    assert_eq!(
        to_hex(hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    // RFC 4231 Test Case 3
    assert_eq!(
        to_hex(hmac_sha256(&[0xaau8; 20], &[0xddu8; 50])),
        "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
    );
    // RFC 4231 Test Case 6 (key > 64-byte SHA-256 block size)
    assert_eq!(
        to_hex(hmac_sha256(
            &[0xaau8; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        )),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );

    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(format_amz_date_from_unix_secs(0), "19700101T000000Z");
    assert_eq!(
        format_amz_date_from_unix_secs(1_440_938_160),
        "20150830T123600Z"
    );
    assert_eq!(
        format_amz_date_from_unix_secs(1_709_251_199),
        "20240229T235959Z"
    );

    // Official AWS Signature Version 4 Reference Example (IAM GET ListUsers)
    let secret = SecretString::new("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY");
    let headers = sign_aws_sigv4(&AwsSigV4Params {
        method: "GET",
        host: "iam.amazonaws.com",
        path: "/",
        query: "Version=2010-05-08&Action=ListUsers",
        region: "us-east-1",
        service: "iam",
        access_key_id: "AKIDEXAMPLE",
        secret_access_key: &secret,
        session_token: None,
        amz_date: "20150830T123600Z",
        extra_headers: &[(
            "Content-Type",
            "application/x-www-form-urlencoded; charset=utf-8",
        )],
        payload: b"",
        include_payload_sha256_header: false,
    })
    .unwrap();

    let auth = headers
        .iter()
        .find(|(k, _)| k == "Authorization")
        .map(|(_, v)| v.as_str())
        .unwrap();
    assert_eq!(
        auth,
        "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, SignedHeaders=content-type;host;x-amz-date, Signature=5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
    );

    // DynamoDB SigV4 with session token + X-Amz-Content-Sha256
    let session = SecretString::new("AQoDYXdzEJr...");
    let ddb_headers = sign_aws_sigv4(&AwsSigV4Params {
        method: "POST",
        host: "dynamodb.us-east-1.amazonaws.com",
        path: "/",
        query: "",
        region: "us-east-1",
        service: "dynamodb",
        access_key_id: "AKIDEXAMPLE",
        secret_access_key: &secret,
        session_token: Some(&session),
        amz_date: "20150830T123600Z",
        extra_headers: &[
            ("Content-Type", "application/x-amz-json-1.0"),
            ("X-Amz-Target", "DynamoDB_20120810.ListTables"),
        ],
        payload: b"{}",
        include_payload_sha256_header: true,
    })
    .unwrap();
    assert!(ddb_headers.iter().any(|(k, _)| k == "X-Amz-Content-Sha256"));
    assert!(ddb_headers.iter().any(|(k, _)| k == "X-Amz-Security-Token"));
    let ddb_auth = ddb_headers
        .iter()
        .find(|(k, _)| k == "Authorization")
        .map(|(_, v)| v.as_str())
        .unwrap();
    assert!(ddb_auth.contains(
        "SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date;x-amz-security-token;x-amz-target"
    ));
}

#[tokio::test]
async fn round5_http_client_chunk_plus_rejection_response_redaction_and_config_guards() {
    // Reject leading `+` in chunked hex length (`+5`)
    let plus_chunk =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n+5\r\nhello\r\n0\r\n\r\n".to_vec();
    let (port, server) = spawn_mock_http_server(plus_chunk).await;
    let client =
        HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", port)).unwrap();
    let err = client
        .send(&HttpRequest::get("/"), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err.code(), "PROTOCOL");
    let wire = server.await.unwrap();
    assert!(
        wire.contains("Accept-Encoding: identity\r\n"),
        "expected Accept-Encoding: identity in wire request:\n{wire}"
    );

    // HttpResponse redacted Debug hides Set-Cookie and raw body
    let cookie_resp = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Set-Cookie: AuthSession=super_secret_cookie\r\n",
        "Content-Length: 14\r\n",
        "\r\n",
        "secret_payload"
    )
    .as_bytes()
    .to_vec();
    let (p2, _s2) = spawn_mock_http_server(cookie_resp).await;
    let c2 = HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", p2)).unwrap();
    let resp = c2
        .send(&HttpRequest::get("/_session"), &CancellationToken::new())
        .await
        .unwrap();
    let dbg = format!("{resp:?}");
    assert!(!dbg.contains("super_secret_cookie"), "{dbg}");
    assert!(!dbg.contains("secret_payload"), "{dbg}");
    assert!(dbg.contains("[REDACTED]"), "{dbg}");

    // Non-IPv6 colon in host rejected; scheme=Http + tls.enabled=true rejected
    assert_eq!(
        HttpClient::new(HttpClientConfig::new(HttpScheme::Http, "evil.com:80", 80))
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
    let mut bad_tls = HttpClientConfig::new(HttpScheme::Http, "127.0.0.1", 8080);
    bad_tls.tls.enabled = true;
    assert_eq!(
        HttpClient::new(bad_tls).unwrap_err().code(),
        "INVALID_INPUT"
    );
}
