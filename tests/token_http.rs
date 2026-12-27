mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use common::contract::{Call, read};
use common::http::{ORIGIN, assert_not_in_audit_api, redis_store, redis_url, router, text};
use common::{TestDatabase, captured_log, count, execute, wait_for_lock_wait};
use kauth::domain::{
    ActiveSession, ApplicationName, AuthorizationDecision, AuthorizationRequest, BrowserToken,
    Callbacks, Email, GroupName, Scopes, TokenPurpose,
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
        captured_log();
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
            .register_application(&acting, &name, &callbacks, &Default::default(), &hash)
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

    async fn set_email(&self, account: Uuid, email: Option<&str>) {
        let email = email.map(|raw| Email::parse(raw).expect("synthetic email"));
        let changed = self
            .store
            .set_account_email(&self.acting, account, email.as_ref())
            .await;
        assert!(matches!(changed, Ok(Ok(_))), "{changed:?}");
    }

    async fn code(&mut self, nonce: Option<&str>) -> (String, BrowserToken) {
        let session = open_session(&mut self.raw, MEMBER).await;
        let code = self.code_for(&session, nonce, "openid").await;
        (code, session)
    }

    async fn code_for(&self, session: &BrowserToken, nonce: Option<&str>, scope: &str) -> String {
        let code = BrowserToken::generate().expect("code");
        let request = AuthorizationRequest {
            application_id: self.application,
            callback: CALLBACK.to_owned(),
            state: "test-state".to_owned(),
            nonce: nonce.map(str::to_owned),
            code_challenge: Sha256::digest(VERIFIER).into(),
            prompt_none: false,
            max_age: None,
            scopes: Scopes::parse(scope).expect("scope"),
        };
        let hash = code.hash(TokenPurpose::AuthorizationCode);
        let decision = self
            .store
            .authorize(&session.hash(TokenPurpose::Session), &request, &hash)
            .await;
        assert_eq!(decision, Ok(AuthorizationDecision::Granted));
        code.expose()
    }

    /// The token answer to `request` and the verified claims of its ID token.
    async fn exchanged(&self, request: &str) -> (Value, Value) {
        let answer = issued(self.post(request).await).await;
        let id_token = answer["id_token"].as_str().expect("id token");
        let claims = claims(&self.router, id_token).await;
        (answer, claims)
    }

    /// The refresh token of an exchange with `scope`, and the claims of its ID token.
    async fn refresh_token(&self, session: &BrowserToken, scope: &str) -> (String, Value) {
        let code = self.code_for(session, None, scope).await;
        let (answer, claims) = self.exchanged(&body(&code, "", "")).await;
        let token = answer["refresh_token"].as_str().expect("refresh token");
        (token.to_owned(), claims)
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

async fn user_info(router: &Router, token: Option<&str>) -> Response<Body> {
    let mut request = Request::builder().uri("/oidc/userinfo");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let request = request.body(Body::empty()).expect("request");
    router.clone().oneshot(request).await.expect("response")
}

async fn assert_user_info(router: &Router, access_token: &str, subject: Uuid) {
    let response = user_info(router, Some(access_token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let answer: Value = serde_json::from_str(&text(response).await).expect("json");
    assert_eq!(answer, json!({"sub": subject.to_string()}));
    let anonymous = user_info(router, None).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        anonymous.headers()[header::WWW_AUTHENTICATE],
        r#"Bearer realm="kauth""#
    );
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
        let sid: String = sqlx::query_scalar(
            "SELECT session_id::text FROM authorization_codes WHERE code_hash = $1",
        )
        .bind(hash.as_slice())
        .fetch_one(&mut fixture.raw)
        .await
        .expect("sid");
        let mut expected = json!({
            "sid": sid,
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
        assert_user_info(&fixture.router, access, MEMBER).await;
        let id_token_as_access = user_info(&fixture.router, Some(id_token)).await;
        assert_eq!(id_token_as_access.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            answer,
            json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": decided + 300 - iat,
                "id_token": id_token,
                "scope": "openid",
            })
        );
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn each_scope_adds_only_its_own_claims() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let address = "test-member@example.com";
    let scopes = [
        ("openid", false, false, false),
        ("openid profile", true, false, false),
        ("openid email", false, true, false),
        ("openid groups", false, false, true),
        ("openid profile groups", true, false, true),
        ("openid profile email groups", true, true, true),
    ];
    let cases = [None, Some(address)]
        .into_iter()
        .flat_map(|stored| scopes.map(|scope| (stored, scope)));
    for (stored, (scope, profile, email, groups)) in cases {
        fixture.set_email(MEMBER, stored).await;
        let code = fixture.code_for(&session, None, scope).await;
        let (answer, claims) = fixture.exchanged(&body(&code, "", "")).await;
        assert_eq!(answer["scope"], scope);
        let mut expected = json!({
            "iss": ORIGIN,
            "sub": MEMBER.to_string(),
            "aud": fixture.application.to_string(),
            "exp": claims["exp"],
            "iat": claims["iat"],
            "auth_time": claims["auth_time"],
            "sid": claims["sid"],
        });
        if profile {
            expected["preferred_username"] = json!("test-member");
            expected["name"] = json!("test-member");
        }
        if let (true, Some(address)) = (email, stored) {
            expected["email"] = json!(address);
            expected["email_verified"] = json!(true);
        }
        if groups {
            expected["groups"] = json!(["test-group"]);
        }
        assert_eq!(claims, expected, "{scope} {stored:?}");
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn an_address_that_moves_keeps_each_subject() {
    let mut fixture = Fixture::new().await;
    let added = fixture
        .store
        .add_group_member(&fixture.acting, fixture.group, ADMIN)
        .await;
    assert_eq!(added, Ok(Ok(true)));
    let first = open_session(&mut fixture.raw, MEMBER).await;
    let second = open_session(&mut fixture.raw, ADMIN).await;
    let address = "test-shared@example.com";
    fixture.set_email(MEMBER, Some(address)).await;
    fixture.set_email(MEMBER, None).await;
    fixture.set_email(ADMIN, Some(address)).await;
    for (session, subject, email) in [(&first, MEMBER, None), (&second, ADMIN, Some(address))] {
        let code = fixture.code_for(session, None, "openid email").await;
        let (_, claims) = fixture.exchanged(&body(&code, "", "")).await;
        assert_eq!(claims["sub"], subject.to_string());
        assert_eq!(claims.get("email"), email.map(|raw| json!(raw)).as_ref());
        let verified = email.map(|_| json!(true));
        assert_eq!(claims.get("email_verified"), verified.as_ref());
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_token_request_cannot_widen_the_scopes() {
    let mut fixture = Fixture::new().await;
    let (code, _) = fixture.code(None).await;
    fixture
        .set_email(MEMBER, Some("test-member@example.com"))
        .await;
    let widened = format!(
        "{}&scope=openid+profile+email+groups+offline_access",
        body(&code, "", "")
    );
    let (answer, claims) = fixture.exchanged(&widened).await;
    assert_eq!(answer["scope"], "openid");
    assert!(answer.get("refresh_token").is_none());
    assert_eq!(count(&mut fixture.raw, "refresh_tokens").await, 0);
    for claim in [
        "preferred_username",
        "name",
        "email",
        "email_verified",
        "groups",
    ] {
        assert!(claims.get(claim).is_none(), "{claim}");
    }
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn sid_names_the_session_and_nothing_that_opens_it() {
    let mut fixture = Fixture::new().await;
    let mut sids = Vec::new();
    for _ in 0..2 {
        let session = open_session(&mut fixture.raw, MEMBER).await;
        let (row, cookie_hash): (String, String) = sqlx::query_as(
            "SELECT id::text, encode(token_hash, 'hex') FROM sso_sessions WHERE token_hash = $1",
        )
        .bind(session.hash(TokenPurpose::Session).as_slice())
        .fetch_one(&mut fixture.raw)
        .await
        .expect("session id");
        for _ in 0..2 {
            let code = fixture.code_for(&session, None, "openid").await;
            let (_, claims) = fixture.exchanged(&body(&code, "", "")).await;
            assert_eq!(claims["sid"], row.as_str());
        }
        assert_ne!(row, session.expose());
        assert_ne!(row, cookie_hash);
        sids.push(row);
    }
    assert_ne!(sids[0], sids[1]);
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

    // A secret in the form is checked too, and does not rescue a bad header.
    let form_only = |secret: &str| {
        let credentials = form(&[("client_id", &id), ("client_secret", secret)]);
        format!("{}&{credentials}", body(&code, "", ""))
    };
    let bad_secret = BrowserToken::generate().expect("secret").expose();
    for (headers, body) in [
        (vec![form_type.clone()], form_only(&bad_secret)),
        (vec![], form_only(&fixture.secret)),
        (
            vec![(authorization.clone(), wrong.as_str()), form_type.clone()],
            form_only(&fixture.secret),
        ),
        (
            vec![(authorization.clone(), bearer.as_str()), form_type.clone()],
            form_only(&fixture.secret),
        ),
    ] {
        let response = fixture.send(&headers, &body).await;
        assert_error(response, "invalid_client").await;
    }
    assert_eq!(fixture.audit_count().await, rows);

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
async fn a_client_can_send_its_secret_in_the_form() {
    let mut fixture = Fixture::new().await;
    let (code, _) = fixture.code(None).await;
    let id = fixture.application.to_string();
    let credentials = form(&[("client_id", &id), ("client_secret", &fixture.secret)]);
    let headers = [(header::CONTENT_TYPE, FORM)];
    let without_verifier = format!("{}&{credentials}", body(&code, "code_verifier", ""));
    let response = fixture.send(&headers, &without_verifier).await;
    assert_error(response, "invalid_request").await;
    let valid = format!("{}&{credentials}", body(&code, "", ""));
    issued(fixture.send(&headers, &valid).await).await;

    let log = captured_log().lock().expect("log lock").clone();
    let log = String::from_utf8(log).expect("utf-8");
    assert!(!log.contains(&fixture.secret));
    assert!(!fixture.audit().await.contains(&fixture.secret));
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
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let address = "test-secret@example.com";
    fixture.set_email(MEMBER, Some(address)).await;
    let code = fixture
        .code_for(&session, Some(NONCE), "openid profile email groups")
        .await;
    let answer = issued(fixture.post(&body(&code, "", "")).await).await;
    assert_error(fixture.post(&body(&code, "", "")).await, "invalid_grant").await;
    let offline = "openid profile email groups offline_access";
    let (refresh, _) = fixture.refresh_token(&session, offline).await;
    let renewed = issued(fixture.post(&renewal(&refresh)).await).await;
    let wide = format!("{}&scope=openid+canary-scope", renewal(&refresh));
    assert_error(fixture.post(&wide).await, "invalid_scope").await;
    let wrong = body(&code, "grant_type", "password");
    assert_error(fixture.post(&wrong).await, "unsupported_grant_type").await;
    let rows = fixture.audit_count().await;
    let unauthenticated = fixture.send(&[], &body(&code, "", "")).await;
    assert_error(unauthenticated, "invalid_client").await;
    assert_eq!(fixture.audit_count().await, rows);

    let log = captured_log().lock().expect("log lock").clone();
    let log = String::from_utf8(log).expect("utf-8");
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
    // The log is shared by the whole binary, so the lines are those of this application.
    for event in ["token_issued", "token_refused"] {
        let renewal_line = log.lines().any(|line| {
            [
                application.as_str(),
                event,
                "grant_type",
                "\"refresh_token\"",
            ]
            .iter()
            .all(|part| line.contains(part))
        });
        assert!(renewal_line, "{event}");
    }
    let audit = fixture.audit().await;
    assert!(audit.contains("token_exchange"));
    assert!(audit.contains("token_renewal") && audit.contains("scope_not_granted"));
    let refresh_hash: String = sqlx::query_scalar(
        "SELECT encode(token_hash, 'hex') FROM refresh_tokens WHERE application_id = $1",
    )
    .bind(fixture.application)
    .fetch_one(&mut fixture.raw)
    .await
    .expect("refresh token hash");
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
        "test-member",
        "test-group",
        address,
        refresh.as_str(),
        refresh_hash.as_str(),
        "canary-scope",
        renewed["access_token"].as_str().expect("access token"),
        renewed["id_token"].as_str().expect("id token"),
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
        address,
        refresh.as_str(),
        refresh_hash.as_str(),
        "canary-scope",
        renewed["access_token"].as_str().expect("access token"),
        renewed["id_token"].as_str().expect("id token"),
    ];
    let (router, raw) = (&fixture.router, &mut fixture.raw);
    assert_not_in_audit_api(router, raw, "token_exchange", &secrets).await;
    assert_not_in_audit_api(router, raw, "token_renewal", &secrets).await;
    fixture.drop_database().await;
}

fn renewal(token: &str) -> String {
    form(&[("grant_type", "refresh_token"), ("refresh_token", token)])
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn offline_access_gives_a_refresh_token_that_renews() {
    let mut fixture = Fixture::new().await;
    let (code, session) = fixture.code(None).await;
    let answer = issued(fixture.post(&body(&code, "", "")).await).await;
    assert!(answer.get("refresh_token").is_none());
    assert_eq!(count(&mut fixture.raw, "refresh_tokens").await, 0);

    let scope = "openid offline_access";
    let code = fixture.code_for(&session, Some(NONCE), scope).await;
    let (answer, first) = fixture.exchanged(&body(&code, "", "")).await;
    let refresh = answer["refresh_token"].as_str().expect("refresh token");
    let token = BrowserToken::parse(refresh).expect("form");
    assert_eq!(
        answer,
        json!({
            "access_token": answer["access_token"],
            "token_type": "Bearer",
            "expires_in": first["exp"].as_i64().unwrap() - first["iat"].as_i64().unwrap(),
            "id_token": answer["id_token"],
            "scope": scope,
            "refresh_token": refresh,
        })
    );
    let stored: String = sqlx::query_scalar("SELECT r::text FROM refresh_tokens r")
        .fetch_one(&mut fixture.raw)
        .await
        .expect("row");
    assert!(!stored.contains(refresh), "{stored}");
    let hashed: bool = sqlx::query_scalar("SELECT token_hash = $1 FROM refresh_tokens")
        .bind(token.hash(TokenPurpose::RefreshToken).as_slice())
        .fetch_one(&mut fixture.raw)
        .await
        .expect("hash");
    assert!(hashed);

    // Few scopes: the renewal adds no claim of a scope that was not granted.
    fixture
        .set_email(MEMBER, Some("test-member@example.com"))
        .await;
    let (renewed, claims) = fixture.exchanged(&renewal(refresh)).await;
    assert_eq!(
        renewed,
        json!({
            "access_token": renewed["access_token"],
            "token_type": "Bearer",
            "expires_in": 300,
            "id_token": renewed["id_token"],
            "scope": scope,
        })
    );
    assert_ne!(renewed["access_token"], answer["access_token"]);
    let iat = claims["iat"].as_i64().expect("iat");
    assert_eq!(
        claims,
        json!({
            "iss": ORIGIN,
            "sub": MEMBER.to_string(),
            "aud": fixture.application.to_string(),
            "exp": iat + 300,
            "iat": iat,
            "auth_time": first["auth_time"],
            "sid": first["sid"],
        })
    );
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn the_tokens_after_a_group_rename_carry_the_new_name() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let scope = "openid groups offline_access";
    let (token, claims) = fixture.refresh_token(&session, scope).await;
    assert_eq!(claims["groups"], json!(["test-group"]));

    let name = GroupName::parse("test-renamed").expect("synthetic group name");
    let renamed = fixture
        .store
        .rename_group(&fixture.acting, fixture.group, &name)
        .await;
    assert!(matches!(renamed, Ok(Ok((_, true)))), "{renamed:?}");

    let (_, claims) = fixture.exchanged(&renewal(&token)).await;
    assert_eq!(claims["groups"], json!(["test-renamed"]));
    let (_, claims) = fixture.refresh_token(&session, scope).await;
    assert_eq!(claims["groups"], json!(["test-renamed"]));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_renewal_reads_scope_and_parameters_as_the_table_says() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    fixture
        .set_email(MEMBER, Some("test-member@example.com"))
        .await;
    let all = "openid profile email groups offline_access";
    let (token, _) = fixture.refresh_token(&session, all).await;
    let valid = renewal(&token);
    let unused = fixture.code_for(&session, None, "openid").await;
    let with_code = body(&unused, "redirect_uri", "https://app-two.kauth.test/cb")
        .replace("authorization_code", "refresh_token");

    for extra in [
        "",
        "&scope=",
        "&scope=%20",
        "&scope=openid",
        "&scope=profile",
        "&scope=offline_access+groups+email+profile+openid+openid",
    ] {
        // A narrower scope narrows neither the answer nor the claims.
        let (answer, claims) = fixture.exchanged(&format!("{valid}{extra}")).await;
        assert_eq!(answer["scope"], all, "{extra}");
        assert!(answer.get("refresh_token").is_none());
        assert_eq!(claims["name"], "test-member", "{extra}");
        assert_eq!(claims["email"], "test-member@example.com", "{extra}");
        assert_eq!(claims["groups"], json!(["test-group"]), "{extra}");
        assert!(claims.get("nonce").is_none());
    }
    // The parameters of the other grant are ignored, and the code stays usable.
    issued(
        fixture
            .post(&format!("{with_code}&refresh_token={token}"))
            .await,
    )
    .await;

    let other = Uuid::nil();
    for (bad, error) in [
        (format!("{valid}&scope=openid+unknown"), "invalid_scope"),
        (format!("{valid}&scope=openid%09profile"), "invalid_scope"),
        (
            format!("{valid}&scope=openid&scope=openid"),
            "invalid_request",
        ),
        (format!("{valid}&refresh_token={token}"), "invalid_request"),
        (format!("{valid}&code=a&code=a"), "invalid_request"),
        (
            format!("{valid}&redirect_uri=a&redirect_uri=a"),
            "invalid_request",
        ),
        (format!("{valid}&client_id={other}"), "invalid_request"),
        (renewal(""), "invalid_request"),
        (format!("refresh_token={token}"), "invalid_request"),
        (
            format!("{}&scope=a&scope=a", body(&unused, "", "")),
            "invalid_request",
        ),
        (
            format!("{}&refresh_token=a&refresh_token=a", body(&unused, "", "")),
            "invalid_request",
        ),
        (renewal("canary-malformed"), "invalid_grant"),
    ] {
        assert_error(fixture.post(&bad).await, error).await;
    }
    let exchange = format!("{}&refresh_token={token}", body(&unused, "", ""));
    issued(fixture.post(&exchange).await).await;

    // The claim of a removed address goes with it.
    fixture.set_email(MEMBER, None).await;
    let (_, claims) = fixture.exchanged(&valid).await;
    assert!(claims.get("email").is_none() && claims.get("email_verified").is_none());
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_renewal_needs_the_client_that_got_the_token() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let (token, _) = fixture
        .refresh_token(&session, "openid offline_access")
        .await;
    let secret = BrowserToken::generate().expect("secret");
    let name = ApplicationName::parse("test-notes").expect("synthetic application name");
    let callbacks = Callbacks::parse(&[CALLBACK]).expect("synthetic callbacks");
    let hash = secret.hash(TokenPurpose::ClientSecret);
    let registered = fixture
        .store
        .register_application(
            &fixture.acting,
            &name,
            &callbacks,
            &Default::default(),
            &hash,
        )
        .await;
    let other = registered.expect("register").expect("accepted").id;
    let id = fixture.application.to_string();
    let other = basic(&other.to_string(), &secret.expose());
    let wrong = basic(&id, &secret.expose());

    let rows = fixture.audit_count().await;
    for authorization in [None, Some(wrong.as_str())] {
        let mut headers = vec![(header::CONTENT_TYPE, FORM)];
        headers.extend(authorization.map(|value| (header::AUTHORIZATION, value)));
        let response = fixture.send(&headers, &renewal(&token)).await;
        assert_error(response, "invalid_client").await;
    }
    assert_eq!(fixture.audit_count().await, rows);

    // Another application cannot tell the token from one that never existed.
    let headers = [
        (header::AUTHORIZATION, other.as_str()),
        (header::CONTENT_TYPE, FORM),
    ];
    let never = BrowserToken::generate().expect("token").expose();
    let mut answers = Vec::new();
    for token in [&token, &never] {
        let response = fixture.send(&headers, &renewal(token)).await;
        let (parts, body) = response.into_parts();
        let body = text(Response::new(body)).await;
        answers.push((parts.status, format!("{:?}", parts.headers), body));
    }
    assert_eq!(answers[0].0, StatusCode::BAD_REQUEST);
    assert_eq!(answers[0].2, r#"{"error":"invalid_grant"}"#);
    assert_eq!(answers[0], answers[1]);

    let credentials = form(&[("client_id", &id), ("client_secret", &fixture.secret)]);
    let posted = format!("{}&{credentials}", renewal(&token));
    let headers = [(header::CONTENT_TYPE, FORM)];
    issued(fixture.send(&headers, &posted).await).await;
    fixture.drop_database().await;
}

/// Through the router, so that the log lines of the service are checked.
#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn an_edit_and_a_renewal_of_the_secret_apply_to_the_next_token_request() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let (refresh, _) = fixture
        .refresh_token(&session, "openid offline_access")
        .await;
    let admin = open_session(&mut fixture.raw, ADMIN).await;
    let cookie = format!("__Host-kauth_session={}", admin.expose());
    let id = fixture.application.to_string();
    let uri = format!("/api/v1/applications/{id}");
    let added = "https://app-edited.kauth.test/cb";
    // Callbacks only, the same again, then the name only.
    for name in ["test-wiki", "test-wiki", "test-edited"] {
        let edit = Call::new(Method::PUT, "", uri.clone(), &cookie).body(
            &json!({ "name": name, "callbacks": [CALLBACK, added], "sign_out_addresses": [] })
                .to_string(),
        );
        assert_eq!(edit.send(&fixture.router).await.status(), StatusCode::OK);
    }
    let renew = Call::new(Method::POST, "", format!("{uri}/secret"), &cookie);
    let (status, renewed) = read(renew.send(&fixture.router).await).await;
    assert_eq!(status, StatusCode::OK);
    let secret = renewed["client_secret"].as_str().expect("secret");
    let old = fixture.secret.clone();

    let posted = |request: &str, secret: &str| {
        let credentials = form(&[("client_id", &id), ("client_secret", secret)]);
        format!("{request}&{credentials}")
    };
    let headers = [(header::CONTENT_TYPE, FORM)];
    let code = fixture.code_for(&session, None, "openid").await;
    for request in [body(&code, "", ""), renewal(&refresh)] {
        assert_error(fixture.post(&request).await, "invalid_client").await;
        let response = fixture.send(&headers, &posted(&request, &old)).await;
        assert_error(response, "invalid_client").await;
    }
    fixture.secret = secret.to_owned();
    issued(fixture.post(&body(&code, "", "")).await).await;
    issued(fixture.post(&renewal(&refresh)).await).await;
    let code = fixture.code_for(&session, None, "openid").await;
    for request in [body(&code, "", ""), renewal(&refresh)] {
        issued(fixture.send(&headers, &posted(&request, secret)).await).await;
    }

    let log = captured_log().lock().expect("log lock").clone();
    let log = String::from_utf8(log).expect("utf-8");
    let lines = |event: &str| -> Vec<&str> {
        let event = format!(r#""{event}""#);
        log.lines()
            .filter(|line| line.contains(&id) && line.contains(&event))
            .collect()
    };
    let edited = lines("application_edited");
    assert_eq!(edited.len(), 2, "{edited:?}");
    for (line, name, callbacks) in [(edited[0], false, true), (edited[1], true, false)] {
        assert!(
            line.contains(&format!(r#""name_changed":{name}"#)),
            "{line}"
        );
        let callbacks = format!(r#""callbacks_changed":{callbacks}"#);
        assert!(line.contains(&callbacks), "{line}");
    }
    assert_eq!(lines("application_secret_renewed").len(), 1);
    let audit = fixture.audit().await;
    assert!(audit.contains("application_edit") && audit.contains("application_secret_renew"));
    for (index, value) in [old.as_str(), secret, "app-edited", "test-edited"]
        .into_iter()
        .enumerate()
    {
        assert!(!log.contains(value), "log holds value {index}");
        assert!(!audit.contains(value), "audit holds value {index}");
    }
    fixture.drop_database().await;
}

/// Neither the log nor the events hold a secret or an address.
async fn assert_nothing_leaked(fixture: &mut Fixture, secrets: &[&str]) {
    let log = captured_log().lock().expect("log lock").clone();
    let log = String::from_utf8(log).expect("utf-8");
    let audit = fixture.audit().await;
    for (index, value) in secrets.iter().enumerate() {
        assert!(!log.contains(value), "log holds value {index}");
        assert!(!audit.contains(value), "audit holds value {index}");
    }
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_deleted_application_is_an_unknown_client() {
    let mut fixture = Fixture::new().await;
    let session = open_session(&mut fixture.raw, MEMBER).await;
    let (refresh, _) = fixture
        .refresh_token(&session, "openid offline_access")
        .await;
    let code = fixture.code_for(&session, None, "openid").await;
    let admin = open_session(&mut fixture.raw, ADMIN).await;
    let cookie = format!("__Host-kauth_session={}", admin.expose());
    let uri = format!("/api/v1/applications/{}", fixture.application);
    let delete = Call::new(Method::DELETE, "", uri, &cookie);
    let status = delete.send(&fixture.router).await.status();
    assert_eq!(status, StatusCode::NO_CONTENT);
    let events = fixture.audit_count().await;

    for request in [body(&code, "", ""), renewal(&refresh)] {
        assert_error(fixture.post(&request).await, "invalid_client").await;
    }
    assert_eq!(fixture.audit_count().await, events);
    let secret = fixture.secret.clone();
    let secrets = [secret.as_str(), &code, &refresh, "app-one.kauth.test"];
    assert_nothing_leaked(&mut fixture, &secrets).await;
    fixture.drop_database().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_token_request_that_meets_a_delete_in_progress_is_an_unknown_client() {
    for grant in ["authorization_code", "refresh_token"] {
        let mut fixture = Fixture::new().await;
        let session = open_session(&mut fixture.raw, MEMBER).await;
        let (refresh, _) = fixture
            .refresh_token(&session, "openid offline_access")
            .await;
        let code = fixture.code_for(&session, None, "openid").await;
        let request = match grant {
            "refresh_token" => renewal(&refresh),
            _ => body(&code, "", ""),
        };
        let events = fixture.audit_count().await;
        let mut holder = fixture.database.raw().await;
        let mut watcher = fixture.database.raw().await;
        execute(&mut holder, "BEGIN").await;
        for statement in [
            "DELETE FROM application_groups WHERE application_id = $1",
            "DELETE FROM authorization_codes WHERE application_id = $1",
            "DELETE FROM refresh_tokens WHERE application_id = $1",
            "DELETE FROM applications WHERE id = $1",
        ] {
            let deleted = sqlx::query(statement).bind(fixture.application);
            deleted.execute(&mut holder).await.expect("raw delete");
        }
        let (response, ()) = tokio::join!(fixture.post(&request), async {
            wait_for_lock_wait(&mut watcher).await;
            execute(&mut holder, "COMMIT").await;
        });
        assert_error(response, "invalid_client").await;
        assert_eq!(fixture.audit_count().await, events, "{grant}");
        let secret = fixture.secret.clone();
        let secrets = [secret.as_str(), &code, &refresh, "app-one.kauth.test"];
        assert_nothing_leaked(&mut fixture, &secrets).await;
        drop((holder, watcher));
        fixture.drop_database().await;
    }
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
