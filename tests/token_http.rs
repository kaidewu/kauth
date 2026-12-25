mod common;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use common::http::{ORIGIN, assert_not_in_audit_api, redis_store, redis_url, router, text};
use common::{TestDatabase, count, execute};
use kauth::config::LogLevel;
use kauth::domain::{
    ActiveSession, ApplicationName, AuthorizationDecision, AuthorizationRequest, BrowserToken,
    Callbacks, GroupName, TokenPurpose,
};
use kauth::storage::PostgresStore;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use tower::ServiceExt;
use url::form_urlencoded;
use uuid::Uuid;

const ADMIN: Uuid = Uuid::from_u128(1);
const MEMBER: Uuid = Uuid::from_u128(2);
const CALLBACK: &str = "https://app-one.kauth.test/cb";
const VERIFIER: &str = "canary-verifier-0123456789-0123456789-0123456789";
const NONCE: &str = "canary-nonce";
const FORM: &str = "application/x-www-form-urlencoded";

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    raw: PgConnection,
    router: Router,
    acting: ActiveSession,
    group: Uuid,
    application: Uuid,
    secret: String,
}

/// The production log filter, captured once for the whole binary.
fn logs() -> Arc<Mutex<Vec<u8>>> {
    static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOGS.get_or_init(|| {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let sink = buffer.clone();
        kauth::telemetry::init(LogLevel::Debug, move || Sink(sink.clone()));
        buffer
    })
    .clone()
}

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn open_session(raw: &mut PgConnection, account: Uuid) -> BrowserToken {
    let token = BrowserToken::generate().expect("token");
    sqlx::query("INSERT INTO sso_sessions (account_id, token_hash) VALUES ($1, $2)")
        .bind(account)
        .bind(token.hash(TokenPurpose::Session).as_slice())
        .execute(raw)
        .await
        .expect("session");
    token
}

fn basic(id: &str, secret: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{id}:{secret}")))
}

fn form(pairs: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

impl Fixture {
    /// MEMBER is in the one group allowed on the one application.
    async fn new() -> Self {
        logs();
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let mut raw = database.raw().await;
        execute(
            &mut raw,
            "INSERT INTO accounts (id, username, status, is_administrator, activated_at) VALUES \
             ('00000000-0000-0000-0000-000000000001', 'test-admin', 'active', true, now()), \
             ('00000000-0000-0000-0000-000000000002', 'test-member', 'active', false, now())",
        )
        .await;
        let admin = open_session(&mut raw, ADMIN).await;
        let acting = store.use_session(&admin.hash(TokenPurpose::Session)).await;
        let acting = acting.expect("use").expect("live session");
        let name = GroupName::parse("test-group").expect("synthetic group name");
        let group = store.create_group(&acting, &name).await;
        let group = group.expect("create").expect("accepted").id;
        let added = store.add_group_member(&acting, group, MEMBER).await;
        assert_eq!(added, Ok(Ok(true)));
        let name = ApplicationName::parse("test-wiki").expect("synthetic application name");
        let callbacks = Callbacks::parse(&[CALLBACK]).expect("synthetic callbacks");
        let secret = BrowserToken::generate().expect("secret");
        let hash = secret.hash(TokenPurpose::ClientSecret);
        let registered = store
            .register_application(&acting, &name, &callbacks, &hash)
            .await;
        let application = registered.expect("register").expect("accepted").id;
        let added = store
            .add_application_group(&acting, application, group)
            .await;
        assert_eq!(added, Ok(Ok(true)));
        let redis = redis_store(&redis_url()).await;
        let router = router(store.clone(), redis, &std::env::temp_dir());
        Self {
            database,
            store,
            raw,
            router,
            acting,
            group,
            application,
            secret: secret.expose(),
        }
    }

    async fn drop_database(self) {
        drop((self.store, self.router, self.raw));
        self.database.drop_database().await;
    }

    async fn code(&mut self, nonce: Option<&str>) -> (String, BrowserToken) {
        let session = open_session(&mut self.raw, MEMBER).await;
        let code = BrowserToken::generate().expect("code");
        let request = AuthorizationRequest {
            application_id: self.application,
            callback: CALLBACK.to_owned(),
            state: "test-state".to_owned(),
            nonce: nonce.map(str::to_owned),
            code_challenge: Sha256::digest(VERIFIER).into(),
            prompt_none: false,
            max_age: None,
        };
        let hash = code.hash(TokenPurpose::AuthorizationCode);
        let decision = self
            .store
            .authorize(&session.hash(TokenPurpose::Session), &request, &hash)
            .await;
        assert_eq!(decision, Ok(AuthorizationDecision::Granted));
        (code.expose(), session)
    }

    fn authorization(&self) -> String {
        basic(&self.application.to_string(), &self.secret)
    }

    async fn send(&self, headers: &[(header::HeaderName, &str)], body: &str) -> Response<Body> {
        let mut request = Request::builder().method(Method::POST).uri("/oidc/token");
        for (name, value) in headers {
            request = request.header(name, *value);
        }
        let request = request.body(Body::from(body.to_owned())).expect("request");
        let response = self.router.clone().oneshot(request).await;
        let response = response.expect("response");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
        response
    }

    async fn post(&self, body: &str) -> Response<Body> {
        let authorization = self.authorization();
        let headers = [
            (header::AUTHORIZATION, authorization.as_str()),
            (header::CONTENT_TYPE, FORM),
        ];
        self.send(&headers, body).await
    }

    async fn audit(&mut self) -> String {
        let rows: Vec<String> = sqlx::query_scalar("SELECT e::text FROM audit_events e")
            .fetch_all(&mut self.raw)
            .await
            .expect("audit");
        rows.join("\n")
    }

    async fn audit_count(&mut self) -> i64 {
        count(&mut self.raw, "audit_events").await
    }
}

async fn assert_error(response: Response<Body>, error: &str) {
    let status = if error == "invalid_client" {
        StatusCode::UNAUTHORIZED
    } else {
        StatusCode::BAD_REQUEST
    };
    assert_eq!(response.status(), status, "{error}");
    assert_eq!(response.headers()[header::PRAGMA], "no-cache");
    let challenge = response.headers().get(header::WWW_AUTHENTICATE);
    let expected = (error == "invalid_client").then_some(r#"Basic realm="kauth""#);
    assert_eq!(challenge.map(|v| v.to_str().expect("ascii")), expected);
    assert_eq!(text(response).await, format!(r#"{{"error":"{error}"}}"#));
}

async fn issued(response: Response<Body>) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::PRAGMA], "no-cache");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    serde_json::from_str(&text(response).await).expect("json")
}

/// The claims, after verifying the signature with the served key.
async fn claims(router: &Router, id_token: &str) -> Value {
    let request = Request::builder().uri("/oidc/jwks").body(Body::empty());
    let response = router.clone().oneshot(request.expect("request")).await;
    let keys: Value = serde_json::from_str(&text(response.expect("jwks")).await).expect("json");
    let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).expect("base64url");
    let part = |name: &str| decode(keys["keys"][0][name].as_str().expect("key part"));
    let (input, signature) = id_token.rsplit_once('.').expect("compact form");
    let (head, payload) = input.split_once('.').expect("compact form");
    RsaPublicKeyComponents {
        n: part("n"),
        e: part("e"),
    }
    .verify(
        &RSA_PKCS1_2048_8192_SHA256,
        input.as_bytes(),
        &decode(signature),
    )
    .expect("signature of the served key");
    let head: Value = serde_json::from_slice(&decode(head)).expect("header");
    assert_eq!(head, json!({"alg": "RS256", "kid": keys["keys"][0]["kid"]}));
    serde_json::from_slice(&decode(payload)).expect("claims")
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_id_token_states_exactly_the_authorization() {
    let mut fixture = Fixture::new().await;
    for nonce in [Some(NONCE), None] {
        let (code, _) = fixture.code(nonce).await;
        execute(
            &mut fixture.raw,
            "UPDATE authorization_codes SET \
             decided_at = clock_timestamp() - interval '30 seconds' WHERE consumed_at IS NULL",
        )
        .await;
        execute(
            &mut fixture.raw,
            "UPDATE sso_sessions SET authenticated_at = clock_timestamp() - interval '3 hours'",
        )
        .await;
        let hash = BrowserToken::parse(&code)
            .expect("code")
            .hash(TokenPurpose::AuthorizationCode);
        let (decided, authenticated, before): (i64, i64, i64) = sqlx::query_as(
            "SELECT floor(extract(epoch FROM c.decided_at))::bigint, \
             floor(extract(epoch FROM s.authenticated_at))::bigint, \
             floor(extract(epoch FROM clock_timestamp()))::bigint \
             FROM authorization_codes c JOIN sso_sessions s ON s.id = c.session_id \
             WHERE c.code_hash = $1",
        )
        .bind(hash.as_slice())
        .fetch_one(&mut fixture.raw)
        .await
        .expect("times");

        let answer = issued(fixture.post(&body(&code, "", "")).await).await;
        let id_token = answer["id_token"].as_str().expect("id token");
        let claims = claims(&fixture.router, id_token).await;
        let iat = claims["iat"].as_i64().expect("iat");
        assert!((before..=before + 5).contains(&iat));
        let mut expected = json!({
            "iss": ORIGIN,
            "sub": MEMBER.to_string(),
            "aud": fixture.application.to_string(),
            "exp": decided + 300,
            "iat": iat,
            "auth_time": authenticated,
        });
        if let Some(nonce) = nonce {
            expected["nonce"] = json!(nonce);
        }
        assert_eq!(claims, expected);
        let access = answer["access_token"].as_str().expect("access token");
        assert!(BrowserToken::parse(access).is_some());
        assert_eq!(
            answer,
            json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": decided + 300 - iat,
                "id_token": id_token,
            })
        );
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_client_without_valid_credentials_learns_and_writes_nothing() {
    let mut fixture = Fixture::new().await;
    let (code, session) = fixture.code(None).await;
    let id = fixture.application.to_string();
    let valid = fixture.authorization();
    let wrong = BrowserToken::generate().expect("secret").expose();
    let unknown = basic(&Uuid::from_u128(9).to_string(), &fixture.secret);
    let cookie = format!("__Host-kauth_session={}", session.expose());
    let authorization = header::AUTHORIZATION;
    let form_type = (header::CONTENT_TYPE, FORM);
    let rows = fixture.audit_count().await;
    let bearer = valid.replace("Basic", "Bearer");
    let wrong = basic(&id, &wrong);
    for headers in [
        vec![],
        vec![(header::COOKIE, cookie.as_str())],
        vec![(authorization.clone(), bearer.as_str())],
        vec![(authorization.clone(), unknown.as_str())],
        vec![(authorization.clone(), wrong.as_str())],
        vec![
            (authorization.clone(), valid.as_str()),
            (authorization.clone(), valid.as_str()),
        ],
    ] {
        let mut headers = headers;
        headers.push(form_type.clone());
        let response = fixture.send(&headers, &body(&code, "", "")).await;
        assert_error(response, "invalid_client").await;
        // Authentication comes before the content type and the body.
        headers.pop();
        let response = fixture.send(&headers, "client_secret=x").await;
        assert_error(response, "invalid_client").await;
    }
    assert_eq!(fixture.audit_count().await, rows);

    let get = Request::builder()
        .uri("/oidc/token")
        .header(header::AUTHORIZATION, &valid)
        .body(Body::empty())
        .expect("request");
    let response = fixture.router.clone().oneshot(get).await;
    assert_eq!(response.expect("response").status(), StatusCode::NOT_FOUND);

    // The code survived all of it, and a `%2D` in the client id is decoded.
    let encoded = basic(&id.replace('-', "%2D"), &fixture.secret);
    let headers = [
        (authorization, encoded.as_str()),
        (
            header::CONTENT_TYPE,
            "Application/X-WWW-Form-Urlencoded ; charset=UTF-8",
        ),
        (header::ORIGIN, "https://other.example"),
    ];
    issued(fixture.send(&headers, &body(&code, "", "")).await).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn refusals_answer_as_the_table_says() {
    let mut fixture = Fixture::new().await;
    let (code, _) = fixture.code(None).await;
    let valid = body(&code, "", "");
    let authorization = fixture.authorization();
    let rows = fixture.audit_count().await;

    for content_type in [None, Some("application/json"), Some("text/plain")] {
        let mut headers = vec![(header::AUTHORIZATION, authorization.as_str())];
        headers.extend(content_type.map(|value| (header::CONTENT_TYPE, value)));
        let response = fixture.send(&headers, &valid).await;
        assert_error(response, "invalid_request").await;
    }
    let other = Uuid::nil().to_string();
    let id = fixture.application;
    for bad in [
        format!("{valid}&redirect_uri=x"),
        format!("{valid}&code_verifier=x"),
        format!("{valid}&client_id={id}&client_id={id}"),
        format!("{valid}&code={code}"),
        format!("{valid}&client_secret={}", fixture.secret),
        format!("{valid}&client_id={other}"),
        format!("{}&grant_type=password", body(&code, "grant_type", "")),
        body(&code, "grant_type", "password") + "&client_secret=x",
        body(&code, "grant_type", ""),
        body(&code, "code", ""),
        body(&code, "redirect_uri", ""),
        body(&code, "code_verifier", ""),
    ] {
        let expected = if bad.ends_with("&grant_type=password") {
            "unsupported_grant_type"
        } else {
            "invalid_request"
        };
        assert_error(fixture.post(&bad).await, expected).await;
    }
    assert_eq!(fixture.audit_count().await, rows);

    let malformed = body("canary-malformed", "", "");
    assert_error(fixture.post(&malformed).await, "invalid_grant").await;
    assert_eq!(fixture.audit_count().await, rows + 1);
    assert!(fixture.audit().await.contains("unknown_code"));
    for bad in [
        body(&code, "redirect_uri", "https://app-two.kauth.test/cb"),
        body(&code, "code_verifier", "other-verifier"),
    ] {
        assert_error(fixture.post(&bad).await, "invalid_grant").await;
    }

    // A failed audit write issues nothing and leaves the code usable.
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CONSTRAINT no_exchange \
         CHECK (operation <> 'token_exchange') NOT VALID",
    )
    .await;
    let response = fixture.post(&valid).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(text(response).await, r#"{"error":"unavailable"}"#);
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events DROP CONSTRAINT no_exchange",
    )
    .await;

    let same_client = format!("{valid}&client_id={}", fixture.application);
    issued(fixture.post(&same_client).await).await;
    assert_error(fixture.post(&valid).await, "invalid_grant").await;

    let (code, _) = fixture.code(None).await;
    let removed = fixture
        .store
        .remove_group_member(&fixture.acting, fixture.group, MEMBER)
        .await;
    assert_eq!(removed, Ok(Ok(true)));
    let denied = fixture.post(&body(&code, "", "")).await;
    assert_error(denied, "invalid_grant").await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn neither_the_log_nor_the_audit_holds_secrets() {
    let mut fixture = Fixture::new().await;
    let (code, _) = fixture.code(Some(NONCE)).await;
    let answer = issued(fixture.post(&body(&code, "", "")).await).await;
    assert_error(fixture.post(&body(&code, "", "")).await, "invalid_grant").await;
    let wrong = body(&code, "grant_type", "password");
    assert_error(fixture.post(&wrong).await, "unsupported_grant_type").await;
    let rows = fixture.audit_count().await;
    let unauthenticated = fixture.send(&[], &body(&code, "", "")).await;
    assert_error(unauthenticated, "invalid_client").await;
    assert_eq!(fixture.audit_count().await, rows);

    let log = String::from_utf8(logs().lock().expect("log lock").clone()).expect("utf-8");
    let application = fixture.application.to_string();
    let member = MEMBER.to_string();
    for event in [
        "token_issued",
        "token_refused",
        "code_used",
        "token_request_invalid",
        "unsupported_grant_type",
        "token_client_refused",
        "oidc_token",
        application.as_str(),
        member.as_str(),
    ] {
        assert!(log.contains(event), "{event}");
    }
    let audit = fixture.audit().await;
    assert!(audit.contains("token_exchange"));
    let authorization = fixture.authorization();
    let basic = authorization.trim_start_matches("Basic ");
    for (index, secret) in [
        code.as_str(),
        VERIFIER,
        NONCE,
        fixture.secret.as_str(),
        basic,
        answer["access_token"].as_str().expect("access token"),
        answer["id_token"].as_str().expect("id token"),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(!log.contains(secret), "log holds secret {index}");
        assert!(!audit.contains(secret), "audit holds secret {index}");
    }
    let client_hash: String =
        sqlx::query_scalar("SELECT encode(secret_hash, 'hex') FROM applications")
            .fetch_one(&mut fixture.raw)
            .await
            .expect("client secret hash");
    let secrets = [
        code.as_str(),
        "test-state",
        VERIFIER,
        NONCE,
        fixture.secret.as_str(),
        &client_hash,
        basic,
        answer["access_token"].as_str().expect("access token"),
        answer["id_token"].as_str().expect("id token"),
        "app-one.kauth.test",
    ];
    let (router, raw) = (&fixture.router, &mut fixture.raw);
    assert_not_in_audit_api(router, raw, "token_exchange", &secrets).await;
    fixture.drop_database().await;
}

/// A valid body with one parameter replaced, or removed by an empty value.
fn body(code: &str, name: &str, value: &str) -> String {
    let mut pairs = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", CALLBACK),
        ("code_verifier", VERIFIER),
    ];
    for pair in pairs.iter_mut().filter(|pair| pair.0 == name) {
        pair.1 = value;
    }
    form(&pairs)
}
