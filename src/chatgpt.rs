//! Public local client. Session secrets stay in memory and never enter workspace backups.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use reqwest::{Url, blocking::Client};
use ring::signature;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use uuid::Uuid;

const API: &str = "https://api.openai.com/v1";
const REGISTER: &str = "dynamic_agent_client";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
fn random() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
fn client() -> Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(35))
        .build()?)
}
fn decode(r: reqwest::blocking::Response) -> Result<Value> {
    if r.status().as_u16() == 429 {
        bail!("ChatGPT usage limit reached")
    }
    ensure!(r.status().is_success(), "OpenAI request declined");
    let mut buf = Vec::new();
    r.take(2_000_001).read_to_end(&mut buf)?;
    ensure!(buf.len() <= 2_000_000, "Response too large");
    Ok(serde_json::from_slice(&buf)?)
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Incomplete OpenAI response")
}
fn identity(token: &str, keys: &Value, id: &str, nonce: &str) -> Result<String> {
    let (signed, sig) = token.rsplit_once('.').context("Invalid ID token")?;
    let (header, payload) = signed.split_once('.').context("Invalid ID token")?;
    let header: Value = serde_json::from_slice(&B64.decode(header)?)?;
    let kid = field(&header, "kid")?;
    ensure!(header["alg"] == "RS256", "Unsupported ID token");
    let key = keys["keys"]
        .as_array()
        .and_then(|keys| {
            keys.iter()
                .find(|k| k["kid"] == kid && k["kty"] == "RSA" && k["alg"] == "RS256")
        })
        .context("Unknown signing key")?;
    signature::RsaPublicKeyComponents {
        n: B64.decode(field(key, "n")?)?,
        e: B64.decode(field(key, "e")?)?,
    }
    .verify(
        &signature::RSA_PKCS1_2048_8192_SHA256,
        signed.as_bytes(),
        &B64.decode(sig)?,
    )
    .map_err(|_| anyhow::anyhow!("Invalid ID signature"))?;
    let claims: Value = serde_json::from_slice(&B64.decode(payload)?)?;
    ensure!(
        claims["iss"] == "https://auth.openai.com"
            && (claims["aud"] == id || claims["aud"] == json!([id]))
            && claims["nonce"] == nonce
            && claims["exp"].as_i64().unwrap_or(0) > chrono::Utc::now().timestamp(),
        "Invalid sign-in claims"
    );
    Ok(field(&claims, "sub")?.to_owned())
}
fn callback(path: &str, state: &str, prior: Option<&str>) -> Result<(String, String)> {
    ensure!(path.starts_with("/auth/callback?"), "Invalid callback");
    let u = Url::parse(&format!("http://127.0.0.1{path}"))?;
    let mut args = std::collections::HashMap::new();
    for (k, v) in u.query_pairs() {
        ensure!(args.insert(k, v).is_none(), "Repeated parameter");
    }
    ensure!(
        args.get("state").is_some_and(|s| s == state) && !args.contains_key("error"),
        "Sign-in declined"
    );
    let id = args
        .get("client_id")
        .map(|s| s.as_ref())
        .or(prior)
        .context("Missing registration")?;
    ensure!(
        id != REGISTER && !id.is_empty() && prior.is_none_or(|p| id == p),
        "Unexpected registration"
    );
    Ok((
        id.into(),
        args.get("code")
            .filter(|v| !v.is_empty())
            .context("Missing authorization")?
            .to_string(),
    ))
}
pub struct Session {
    token: String,
    pub models: Vec<(String, String)>,
    pub first: bool,
}
pub fn login(
    root: &Path,
    new_account: bool,
    cancel: &AtomicBool,
    open: impl FnOnce(&str) -> Result<()>,
) -> Result<Session> {
    crate::storage::outside_repository(root)?;
    std::fs::create_dir_all(root)?;
    let db = rusqlite::Connection::open(root.join("chatgpt-registration.sqlite3"))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS host(id INTEGER PRIMARY KEY CHECK(id=1),host TEXT NOT NULL,client TEXT,subject TEXT)")?;
    db.execute(
        "INSERT OR IGNORE INTO host(id,host) VALUES(1,?1)",
        [format!("urn:uuid:{}", Uuid::new_v4())],
    )?;
    let (host, prior, subject): (String, Option<String>, Option<String>) =
        db.query_row("SELECT host,client,subject FROM host", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    let previous = prior.as_deref().filter(|_| !new_account);
    let socket = TcpListener::bind(("127.0.0.1", 0))?;
    socket.set_nonblocking(true)?;
    let redirect = format!("http://{}/auth/callback", socket.local_addr()?);
    let (state, nonce, verifier) = (random(), random(), random());
    let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = Url::parse("https://auth.openai.com/api/accounts/authorize")?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", previous.unwrap_or(REGISTER)),
        ("ext_agent_host_id", &host),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("resource", API),
        ("state", &state),
        ("nonce", &nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    if previous.is_none() {
        url.query_pairs_mut()
            .append_pair("agent_name_hint", "Fatrocu");
    }
    open(url.as_str())?;
    let start = Instant::now();
    let (id, code) = loop {
        ensure!(
            start.elapsed().as_secs() < 180 && !cancel.load(Ordering::Relaxed),
            "Sign-in cancelled or expired"
        );
        let mut stream = match socket.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut line = String::new();
        if BufReader::new(&stream)
            .take(16384)
            .read_line(&mut line)
            .is_err()
            || !line.starts_with("GET /auth/callback?")
        {
            continue;
        }
        let result = callback(
            line.split_whitespace().nth(1).unwrap_or_default(),
            &state,
            previous,
        );
        let _=stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\r\nReturn to Fatrocu to check your sign-in.");
        break result?;
    };
    let c = client()?;
    let response = decode(
        c.post("https://auth.openai.com/api/accounts/oauth/token")
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", &id),
                ("code", &code),
                ("code_verifier", &verifier),
                ("redirect_uri", &redirect),
                ("resource", API),
            ])
            .send()?,
    )?;
    let keys = decode(
        c.get("https://auth.openai.com/.well-known/jwks.json")
            .send()?,
    )?;
    let sub = identity(field(&response, "id_token")?, &keys, &id, &nonce)?;
    ensure!(
        previous.is_none() || subject.as_deref() == Some(&sub),
        "Wrong ChatGPT account"
    );
    ensure!(
        field(&response, "scope")?
            .split_whitespace()
            .any(|v| v == "chatgpt.tokens.use.direct"),
        "ChatGPT plan use is not enabled"
    );
    let token = field(&response, "access_token")?.to_owned();
    let catalog = decode(c.get(format!("{API}/models")).bearer_auth(&token).send()?)?;
    let models: Vec<_> = catalog["models"]
        .as_array()
        .context("Missing models")?
        .iter()
        .filter(|m| m["visibility"] == "list")
        .filter_map(|m| {
            Some((
                m["slug"].as_str()?.to_owned(),
                m["display_name"].as_str()?.to_owned(),
            ))
        })
        .collect();
    ensure!(
        !models.is_empty() && !cancel.load(Ordering::Relaxed),
        "No available models"
    );
    db.execute("UPDATE host SET client=?1,subject=?2 WHERE id=1", [id, sub])?;
    Ok(Session {
        token,
        models,
        first: prior.is_none(),
    })
}
impl Session {
    pub fn respond(&self, index: usize, input: &str) -> Result<String> {
        let (model, _) = self.models.get(index).context("Select a model")?;
        let r = client()?
            .post(format!("{API}/responses"))
            .bearer_auth(&self.token)
            .json(&json!({"input":input,"model":model,"stream":true,"store":false}))
            .send()?;
        if r.status().as_u16() == 429 {
            bail!("ChatGPT usage limit reached")
        }
        ensure!(
            r.status().is_success(),
            "Sign in again or check plan access"
        );
        events(r)
    }
}
fn events(stream: impl Read) -> Result<String> {
    let mut answer = String::new();
    for line in BufReader::new(stream.take(2_000_000)).lines() {
        let line = line?;
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let e: Value = serde_json::from_str(data)?;
        match e["type"].as_str() {
            Some("response.output_text.delta") => {
                answer.push_str(e["delta"].as_str().unwrap_or_default());
                ensure!(answer.len() <= 32000, "Response too large");
            }
            Some("response.completed") if !answer.is_empty() => return Ok(answer),
            Some("response.failed" | "response.incomplete" | "error") => {
                bail!("Incomplete response")
            }
            _ => {}
        }
    }
    bail!("Incomplete response")
}
#[test]
fn callback_and_stream_fail_closed() {
    let p = "/auth/callback?state=a&code=c&client_id=test";
    assert!(callback(p, "a", None).is_ok());
    assert!(callback(p, "b", None).is_err());
    assert!(callback(p, "a", Some("wrong")).is_err());
    assert!(callback(&format!("{p}&state=a"), "a", None).is_err());
    let d = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n";
    assert!(events(d.as_bytes()).is_err());
    assert_eq!(
        events(format!("{d}data: {{\"type\":\"response.completed\"}}\n").as_bytes()).unwrap(),
        "hello"
    );
    assert!(identity("bad.token.sig", &json!({}), "a", "b").is_err());
}
