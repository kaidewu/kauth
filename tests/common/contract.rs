//! One HTTP call and its check against `openapi.json`, shared by the management API tests.

use std::collections::BTreeSet;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode, header};
use serde_json::Value;
use tower::ServiceExt;

use super::http::{ORIGIN, text};

pub const DOCUMENT: &str = include_str!("../../src/api/openapi.json");
pub const JSON: &str = "application/json";

/// One management request. The constructors build one that would succeed.
#[derive(Clone)]
pub struct Call {
    pub method: Method,
    pub template: &'static str,
    pub uri: String,
    pub cookie: Option<String>,
    pub origin: Option<&'static str>,
    pub content_type: &'static str,
    pub body: String,
}

impl Call {
    pub fn new(method: Method, template: &'static str, uri: String, cookie: &str) -> Self {
        let origin = (method != Method::GET).then_some(ORIGIN);
        Self {
            method,
            template,
            uri,
            cookie: Some(cookie.to_owned()),
            origin,
            content_type: JSON,
            body: String::new(),
        }
    }

    pub fn body(mut self, body: &str) -> Self {
        body.clone_into(&mut self.body);
        self
    }

    pub fn uri(mut self, uri: &str) -> Self {
        uri.clone_into(&mut self.uri);
        self
    }

    pub fn anonymous(mut self) -> Self {
        self.cookie = None;
        self
    }

    pub fn origin(mut self, origin: Option<&'static str>) -> Self {
        self.origin = origin;
        self
    }

    pub fn content_type(mut self, content_type: &'static str) -> Self {
        self.content_type = content_type;
        self
    }

    pub async fn send(&self, router: &Router) -> Response<Body> {
        let mut request = Request::builder()
            .method(self.method.clone())
            .uri(&self.uri)
            .header(header::CONTENT_TYPE, self.content_type);
        if let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, cookie);
        }
        if let Some(origin) = self.origin {
            request = request.header(header::ORIGIN, origin);
        }
        let request = request.body(Body::from(self.body.clone()));
        router
            .clone()
            .oneshot(request.expect("request"))
            .await
            .expect("response")
    }
}

pub async fn read(response: Response<Body>) -> (StatusCode, Value) {
    let status = response.status();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    if status == StatusCode::NO_CONTENT {
        assert!(!response.headers().contains_key(header::CONTENT_TYPE));
        assert_eq!(text(response).await, "");
        return (status, Value::Null);
    }
    assert_eq!(response.headers()[header::CONTENT_TYPE], JSON);
    let body = serde_json::from_str(&text(response).await).expect("json");
    (status, body)
}

fn follow<'a>(document: &'a Value, node: &'a Value) -> &'a Value {
    match node["$ref"].as_str() {
        Some(reference) => document.pointer(&reference[1..]).expect("reference"),
        None => node,
    }
}

/// Only the keywords the document uses; any other one fails rather than being skipped.
fn validate(document: &Value, schema: &Value, value: &Value) {
    for (keyword, rule) in schema.as_object().expect("schema") {
        match keyword.as_str() {
            "$ref" => validate(document, follow(document, schema), value),
            "type" => {
                let types = rule
                    .as_array()
                    .map_or(std::slice::from_ref(rule), Vec::as_slice);
                let matches = types.iter().any(|name| match name.as_str() {
                    Some("object") => value.is_object(),
                    Some("array") => value.is_array(),
                    Some("string") => value.is_string(),
                    Some("boolean") => value.is_boolean(),
                    Some("integer") => value.is_i64() || value.is_u64(),
                    Some("null") => value.is_null(),
                    _ => panic!("unsupported type {name}"),
                });
                assert!(matches, "{value} is not {rule}");
            }
            "properties" => {
                for (name, nested) in rule.as_object().expect("properties") {
                    if let Some(value) = value.get(name) {
                        validate(document, nested, value);
                    }
                }
            }
            "required" => {
                for name in rule.as_array().expect("required") {
                    let name = name.as_str().expect("name");
                    assert!(value.get(name).is_some(), "{name} missing in {value}");
                }
            }
            "additionalProperties" => {
                assert_eq!(rule, &Value::Bool(false));
                for name in value.as_object().expect("object").keys() {
                    assert!(schema["properties"].get(name).is_some(), "extra {name}");
                }
            }
            "items" => {
                for item in value.as_array().expect("array") {
                    validate(document, rule, item);
                }
            }
            "enum" => assert!(rule.as_array().expect("enum").contains(value), "{value}"),
            "description" | "format" | "pattern" | "examples" => {}
            other => panic!("unsupported keyword {other}"),
        }
    }
}

pub type Exercised = BTreeSet<(String, String, String)>;

pub async fn conforms(
    router: &Router,
    exercised: &mut Exercised,
    name: &str,
    call: Call,
    status: StatusCode,
    error: Option<&str>,
) -> Value {
    let document: Value = serde_json::from_str(DOCUMENT).expect("document");
    let (actual, body) = read(call.send(router).await).await;
    assert_eq!(actual, status, "{name}: {body}");
    assert_eq!(body["error"].as_str(), error, "{name}");
    let method = call.method.as_str().to_lowercase();
    let operation = &document["paths"][call.template][&method];
    // A refused request may be invalid on purpose, and other operations ignore a body.
    let request = &operation["requestBody"]["content"][JSON]["schema"];
    if status.is_success() && request.is_object() {
        let sent = serde_json::from_str(&call.body).expect("request json");
        validate(&document, request, &sent);
    }
    let response = &operation["responses"][status.as_str()];
    let response = follow(&document, response);
    assert!(response.is_object(), "{name}: undocumented {status}");
    if status == StatusCode::NO_CONTENT {
        assert!(response.get("content").is_none(), "{name}");
    } else {
        let schema = &response["content"][JSON]["schema"];
        assert!(schema.is_object(), "{name}: undocumented {status}");
        validate(&document, schema, &body);
    }
    exercised.insert((call.template.to_owned(), method, status.as_str().to_owned()));
    body
}

/// Every documented response below `prefix`, without the 500s no test can provoke.
pub fn documented(prefix: &str) -> Exercised {
    let document: Value = serde_json::from_str(DOCUMENT).expect("document");
    let mut all = Exercised::new();
    let paths = document["paths"].as_object().expect("paths");
    for (path, operations) in paths.iter().filter(|(path, _)| path.starts_with(prefix)) {
        for (method, operation) in operations.as_object().expect("operations") {
            for status in operation["responses"]
                .as_object()
                .expect("responses")
                .keys()
            {
                if status != "500" {
                    all.insert((path.clone(), method.clone(), status.clone()));
                }
            }
        }
    }
    all
}
