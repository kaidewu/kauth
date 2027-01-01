mod common;

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode, header};
use common::attestation::{Attestation, USER_PRESENT_AND_VERIFIED, USER_PRESENT_ONLY};
use common::http::{
    ORIGIN, RP_ID, assert_not_in_audit_api, forwarder, post, redis_store, redis_url,
    router as public_app, text,
};
use common::{TestDatabase, audit_row, audit_rows, count, execute};
use kauth::domain::{EnrollmentCode, EnrollmentPurpose, Username};
use kauth::storage::{BootstrapOutcome, EphemeralStore, PostgresStore, ReissueOutcome};
use serde_json::{Value, json};
use sqlx::PgConnection;
use tower::ServiceExt;
use uuid::Uuid;

const OPTIONS: &str = "/api/v1/enrollment/options";
const CREDENTIAL: &str = "/api/v1/enrollment/credential";
const REJECTED: &str = r#"{"error":"enrollment_rejected"}"#;
const UNAVAILABLE: &str = r#"{"error":"unavailable"}"#;
const USERNAME: &str = "test-admin";
const CREDENTIAL_ID: &[u8] = b"synthetic-credential-1";

struct Fixture {
    database: TestDatabase,
    store: PostgresStore,
    redis: EphemeralStore,
    raw: PgConnection,
    router: Router,
    account_id: Uuid,
    code: EnrollmentCode,
}

struct Ceremony {
    id: Uuid,
    challenge: String,
}

impl Ceremony {
    fn key(&self) -> String {
        format!("kauth:enrollment:ceremony:{}", self.id)
    }

    fn attestation(&self) -> Attestation<'_> {
        Attestation {
            challenge: &self.challenge,
            origin: ORIGIN,
            rp_id: RP_ID,
            flags: USER_PRESENT_AND_VERIFIED,
            credential_id: CREDENTIAL_ID,
        }
    }

    fn finish_body(&self, attestation: &Attestation<'_>) -> Value {
        json!({ "ceremony_id": self.id, "credential": attestation.build() })
    }
}

fn router(postgres: PostgresStore, redis: EphemeralStore) -> Router {
    public_app(postgres, redis, &std::env::temp_dir())
}

impl Fixture {
    async fn new() -> Self {
        let database = TestDatabase::create().await;
        let store = database.store().await;
        store.migrate().await.expect("migrate");
        let raw = database.raw().await;
        let username = Username::parse(USERNAME).expect("username");
        let outcome = store.bootstrap_administrator(&username).await;
        let BootstrapOutcome::Created(issued) = outcome.expect("bootstrap") else {
            panic!("expected a new administrator");
        };
        let redis = redis_store(&redis_url()).await;
        Self {
            router: router(store.clone(), redis.clone()),
            database,
            store,
            redis,
            raw,
            account_id: issued.account_id,
            code: issued.code,
        }
    }

    async fn drop_database(self) {
        drop((self.store, self.router, self.raw));
        self.database.drop_database().await;
    }

    async fn options(&self, code: &EnrollmentCode) -> Response<Body> {
        let body = json!({ "username": USERNAME, "code": code.expose() });
        post(&self.router, OPTIONS, &body).await
    }

    async fn begin(&self) -> Ceremony {
        ceremony(self.options(&self.code).await).await
    }

    async fn finish(&self, ceremony: &Ceremony, attestation: &Attestation<'_>) -> Response<Body> {
        post(&self.router, CREDENTIAL, &ceremony.finish_body(attestation)).await
    }

    async fn age_code(&mut self, seconds: u32) {
        sqlx::query(
            "UPDATE enrollment_codes \
             SET issued_at = clock_timestamp() - make_interval(secs => $1)",
        )
        .bind(f64::from(seconds))
        .execute(&mut self.raw)
        .await
        .expect("age");
    }

    /// (status, code consumed, denied attempts, passkeys)
    async fn state(&mut self) -> (String, bool, i16, i64) {
        let (status, consumed, denied): (String, bool, i16) = sqlx::query_as(
            "SELECT a.status, c.consumed_at IS NOT NULL, c.denied_attempts \
             FROM accounts a JOIN enrollment_codes c ON c.account_id = a.id WHERE a.id = $1",
        )
        .bind(self.account_id)
        .fetch_one(&mut self.raw)
        .await
        .expect("state");
        let passkeys = count(&mut self.raw, "passkeys").await;
        (status, consumed, denied, passkeys)
    }

    async fn assert_untouched(&mut self) {
        assert_eq!(self.state().await, ("pending".to_owned(), false, 0, 0));
    }

    async fn completion_audits(&mut self) -> Vec<common::AuditRow> {
        let mut rows = audit_rows(&mut self.raw).await;
        rows.retain(|row| row.0 == "enrollment_complete");
        rows
    }

    fn completion(&self, reason: Option<&str>) -> common::AuditRow {
        let outcome = if reason.is_some() {
            "denied"
        } else {
            "success"
        };
        audit_row(
            "enrollment_complete",
            outcome,
            "unauthenticated",
            Some(self.account_id),
            reason,
        )
    }
}

async fn ceremony(response: Response<Body>) -> Ceremony {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    let body: Value = serde_json::from_str(&text(response).await).expect("json");
    let options = &body["options"]["publicKey"];
    assert_eq!(options["rp"]["id"], RP_ID);
    assert_eq!(
        options["authenticatorSelection"]["userVerification"],
        "required"
    );
    Ceremony {
        id: body["ceremony_id"]
            .as_str()
            .expect("id")
            .parse()
            .expect("uuid"),
        challenge: options["challenge"].as_str().expect("challenge").to_owned(),
    }
}

async fn assert_rejected(response: Response<Body>) {
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(text(response).await, REJECTED);
}

async fn assert_enrolled(response: Response<Body>) {
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    assert!(text(response).await.is_empty());
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn enrollment_activates_without_a_session_and_stores_only_the_public_credential() {
    let mut fixture = Fixture::new().await;
    let ceremony = fixture.begin().await;
    let ttl = fixture
        .redis
        .ttl_millis(&ceremony.key())
        .await
        .expect("ttl");
    assert!((1..=300_000).contains(&ttl), "{ttl}");
    let state = fixture.redis.get(&ceremony.key()).await.expect("get");
    let state = state.expect("state");
    assert!(!state.contains(&fixture.code.expose()) && !state.contains(USERNAME));

    assert_enrolled(fixture.finish(&ceremony, &ceremony.attestation()).await).await;
    assert_eq!(fixture.state().await, ("active".to_owned(), true, 0, 1));
    assert_eq!(
        fixture.completion_audits().await,
        vec![fixture.completion(None)]
    );
    let admin = Request::builder().uri("/admin").body(Body::empty());
    let admin = fixture
        .router
        .clone()
        .oneshot(admin.expect("request"))
        .await;
    assert_eq!(admin.expect("response").status(), StatusCode::NOT_FOUND);

    let stored: Value = sqlx::query_scalar("SELECT credential FROM passkeys")
        .fetch_one(&mut fixture.raw)
        .await
        .expect("credential");
    let keys = |value: &Value| {
        let mut keys: Vec<String> = value.as_object().expect("object").keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(keys(&stored), ["cred"]);
    assert_eq!(
        keys(&stored["cred"]),
        [
            "attestation",
            "attestation_format",
            "backup_eligible",
            "backup_state",
            "counter",
            "cred",
            "cred_id",
            "extensions",
            "registration_policy",
            "transports",
            "user_verified",
        ]
    );

    let reissued = fixture.store.reissue_administrator_code().await;
    assert!(matches!(
        reissued.expect("reissue"),
        ReissueOutcome::Refused(_)
    ));
    assert_rejected(fixture.options(&fixture.code).await).await;
    assert_no_secrets_in_audit(&mut fixture).await;
    fixture.drop_database().await;
}

async fn assert_no_secrets_in_audit(fixture: &mut Fixture) {
    let rows: Vec<String> = sqlx::query_scalar("SELECT e::text FROM audit_events e")
        .fetch_all(&mut fixture.raw)
        .await
        .expect("rows");
    let (hash, credential_id, encoded): (String, String, String) = sqlx::query_as(
        "SELECT encode(c.code_hash, 'hex'), encode(p.credential_id, 'hex'), \
         p.credential->'cred'->>'cred_id' FROM enrollment_codes c, passkeys p",
    )
    .fetch_one(&mut fixture.raw)
    .await
    .expect("secrets");
    let code = fixture.code.expose();
    let all = rows.join("\n");
    for secret in [
        &code,
        &code.replace('-', ""),
        &hash,
        &credential_id,
        &encoded,
        &USERNAME.to_owned(),
    ] {
        assert!(!all.contains(secret.as_str()), "{secret}");
    }
    let plain = code.replace('-', "");
    let secrets = [&code, &plain, &hash, &credential_id, &encoded].map(String::as_str);
    let (router, raw) = (&fixture.router, &mut fixture.raw);
    assert_not_in_audit_api(router, raw, "enrollment_complete", &secrets).await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn each_broken_webauthn_property_is_rejected() {
    let mut fixture = Fixture::new().await;
    type Break = fn(&mut Attestation<'_>);
    let cases: [(&str, Break); 6] = [
        ("foreign origin", |a| a.origin = "https://evil.example.com"),
        ("subdomain", |a| a.origin = "https://sub.auth.kauth.test"),
        ("port", |a| a.origin = "https://auth.kauth.test:8443"),
        ("rp id", |a| a.rp_id = "kauth.test"),
        ("challenge", |a| {
            a.challenge = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        }),
        ("no user verification", |a| a.flags = USER_PRESENT_ONLY),
    ];
    for (name, apply) in cases {
        let ceremony = fixture.begin().await;
        let mut attestation = ceremony.attestation();
        apply(&mut attestation);
        let response = fixture.finish(&ceremony, &attestation).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{name}");
        assert_eq!(text(response).await, REJECTED, "{name}");
    }
    fixture.assert_untouched().await;
    let denial = fixture.completion(Some("passkey_invalid"));
    assert_eq!(fixture.completion_audits().await, vec![denial; 6]);
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_ceremony_is_spent_by_one_attempt() {
    let mut fixture = Fixture::new().await;
    let spent = fixture.begin().await;
    let mut unverified = spent.attestation();
    unverified.flags = USER_PRESENT_ONLY;
    assert_rejected(fixture.finish(&spent, &unverified).await).await;
    assert_rejected(fixture.finish(&spent, &spent.attestation()).await).await;

    let unknown = Ceremony {
        id: Uuid::new_v4(),
        challenge: spent.challenge.clone(),
    };
    assert_rejected(fixture.finish(&unknown, &unknown.attestation()).await).await;

    let lost = fixture.begin().await;
    assert!(
        fixture
            .redis
            .take(&lost.key())
            .await
            .expect("take")
            .is_some()
    );
    assert_rejected(fixture.finish(&lost, &lost.attestation()).await).await;
    fixture.assert_untouched().await;

    let fresh = fixture.begin().await;
    assert_enrolled(fixture.finish(&fresh, &fresh.attestation()).await).await;
    assert_rejected(fixture.finish(&fresh, &fresh.attestation()).await).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn concurrent_ceremonies_redeem_the_code_once() {
    let mut fixture = Fixture::new().await;
    let (first, second) = (fixture.begin().await, fixture.begin().await);
    let mut other = second.attestation();
    other.credential_id = b"synthetic-credential-2";
    let mine = first.attestation();
    let (a, b) = tokio::join!(
        fixture.finish(&first, &mine),
        fixture.finish(&second, &other),
    );
    let mut statuses = [a.status(), b.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::FORBIDDEN]);
    assert_eq!(fixture.state().await, ("active".to_owned(), true, 0, 1));
    let mut audits = fixture.completion_audits().await;
    audits.sort();
    assert_eq!(
        audits,
        [
            fixture.completion(Some("consumed")),
            fixture.completion(None)
        ]
    );
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn reissue_supersedes_the_code_and_its_ceremony() {
    let mut fixture = Fixture::new().await;
    let stale = fixture.begin().await;
    let reissued = fixture.store.reissue_administrator_code().await;
    let ReissueOutcome::Issued(issued) = reissued.expect("reissue") else {
        panic!("expected a new code");
    };
    assert_rejected(fixture.finish(&stale, &stale.attestation()).await).await;
    fixture.assert_untouched().await;
    assert_eq!(
        fixture.completion_audits().await,
        vec![fixture.completion(Some("superseded"))]
    );
    assert_rejected(fixture.options(&fixture.code).await).await;
    let fresh = ceremony(fixture.options(&issued.code).await).await;
    assert_enrolled(fixture.finish(&fresh, &fresh.attestation()).await).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn wrong_codes_block_neither_an_open_ceremony_nor_the_code() {
    let mut fixture = Fixture::new().await;
    let open = fixture.begin().await;
    let wrong = EnrollmentCode::generate().expect("code");
    for _ in 0..6 {
        assert_rejected(fixture.options(&wrong).await).await;
    }
    fixture.begin().await;
    assert_enrolled(fixture.finish(&open, &open.attestation()).await).await;
    assert_eq!(fixture.state().await, ("active".to_owned(), true, 5, 1));
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn expiry_applies_at_verify_and_finish() {
    let mut fixture = Fixture::new().await;
    let ceremony = fixture.begin().await;
    fixture.age_code(600).await;
    assert_rejected(fixture.finish(&ceremony, &ceremony.attestation()).await).await;
    assert_eq!(
        fixture.completion_audits().await,
        vec![fixture.completion(Some("expired"))]
    );
    assert_rejected(fixture.options(&fixture.code).await).await;
    assert_eq!(fixture.state().await, ("pending".to_owned(), false, 1, 0));

    fixture.age_code(590).await;
    let late = fixture.begin().await;
    let ttl = fixture.redis.ttl_millis(&late.key()).await.expect("ttl");
    assert!((1..=10_000).contains(&ttl), "{ttl}");
    assert_enrolled(fixture.finish(&late, &late.attestation()).await).await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn a_credential_id_belongs_to_one_account() {
    let mut fixture = Fixture::new().await;
    let ceremony_one = fixture.begin().await;
    let response = fixture
        .finish(&ceremony_one, &ceremony_one.attestation())
        .await;
    assert_enrolled(response).await;

    let other_id: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (username, status) VALUES ('test-other', 'pending') RETURNING id",
    )
    .fetch_one(&mut fixture.raw)
    .await
    .expect("account");
    let code = EnrollmentCode::generate().expect("code");
    let code_id = Uuid::new_v4();
    let purpose = EnrollmentPurpose::Activation;
    sqlx::query(
        "INSERT INTO enrollment_codes (account_id, code_id, purpose, code_hash) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(other_id)
    .bind(code_id)
    .bind(purpose.as_str())
    .bind(code.hash(code_id, other_id, purpose).to_vec())
    .execute(&mut fixture.raw)
    .await
    .expect("code row");

    fixture.account_id = other_id;
    let body = json!({ "username": "test-other", "code": code.expose() });
    let other = ceremony(post(&fixture.router, OPTIONS, &body).await).await;
    assert_rejected(fixture.finish(&other, &other.attestation()).await).await;
    assert_eq!(fixture.state().await, ("pending".to_owned(), false, 0, 1));
    let audits = fixture.completion_audits().await;
    assert_eq!(
        audits.last(),
        Some(&fixture.completion(Some("credential_in_use")))
    );
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn failed_audit_insert_rolls_back_the_enrollment() {
    let mut fixture = Fixture::new().await;
    let ceremony = fixture.begin().await;
    execute(
        &mut fixture.raw,
        "ALTER TABLE audit_events ADD CHECK (operation <> 'enrollment_complete')",
    )
    .await;
    let response = fixture.finish(&ceremony, &ceremony.attestation()).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(text(response).await, UNAVAILABLE);
    fixture.assert_untouched().await;
    fixture.drop_database().await;
}

#[tokio::test]
#[ignore = "requires KAUTH_TEST_DATABASE_ADMIN_URL and KAUTH_TEST_REDIS_URL"]
async fn redis_failure_returns_503_and_leaves_the_code_unconsumed() {
    let mut fixture = Fixture::new().await;
    let (proxy, url) = forwarder().await;
    fixture.router = router(fixture.store.clone(), redis_store(&url).await);
    let ceremony = fixture.begin().await;
    proxy.abort();
    let _ = proxy.await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    for response in [
        fixture.finish(&ceremony, &ceremony.attestation()).await,
        fixture.options(&fixture.code).await,
    ] {
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(text(response).await, UNAVAILABLE);
    }
    fixture.assert_untouched().await;
    fixture.drop_database().await;
}
