//! Test keys made at run time. Also compiled into the unit tests, so it depends on std only.
#![allow(dead_code)]

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// One 2048-bit PKCS#8 key per test process.
pub fn signing_key_pem() -> &'static str {
    static PEM: OnceLock<String> = OnceLock::new();
    PEM.get_or_init(|| rsa_pem(2048))
}

pub fn rsa_pem(bits: u32) -> String {
    let bits = format!("rsa_keygen_bits:{bits}");
    openssl(&["genpkey", "-algorithm", "RSA", "-pkeyopt", &bits], "")
}

pub fn ec_pem() -> String {
    let curve = "ec_paramgen_curve:P-256";
    openssl(&["genpkey", "-algorithm", "EC", "-pkeyopt", curve], "")
}

pub fn pkcs1_pem() -> String {
    openssl(&["rsa", "-traditional"], signing_key_pem())
}

pub fn public_pem() -> String {
    openssl(&["pkey", "-pubout"], signing_key_pem())
}

fn openssl(args: &[&str], stdin: &str) -> String {
    let mut child = Command::new("openssl")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("run openssl");
    child
        .stdin
        .take()
        .expect("openssl stdin")
        .write_all(stdin.as_bytes())
        .expect("write to openssl");
    let output = child.wait_with_output().expect("openssl output");
    assert!(output.status.success(), "openssl {args:?} failed");
    String::from_utf8(output.stdout).expect("PEM is ASCII")
}
