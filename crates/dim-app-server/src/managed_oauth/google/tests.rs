use super::*;
use axum::{Json, Router, extract::State, http::HeaderMap, response::IntoResponse, routing::post};
use dim_agent_capabilities::file_storage::{FileStorage, FileStoragePlugin};
use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use rutis::{
    Ctx,
    host::{CtxHost, FiberState},
};
use serde_json::json;
use std::{collections::HashMap, sync::Mutex};

#[derive(Default)]
struct Grant {
    nonce: String,
    challenge: String,
    public_key: Vec<u8>,
    token_url: String,
    refreshed: bool,
}

async fn token(
    State(grant): State<Arc<Mutex<Grant>>>,
    headers: HeaderMap,
    body: String,
) -> axum::response::Response {
    let form: HashMap<_, _> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let mut g = grant.lock().unwrap();
    assert_eq!(form["client_id"], "fixture-client");
    assert_eq!(form["client_secret"], "fixture-secret");
    let parts: Vec<_> = headers["dpop"].to_str().unwrap().split('.').collect();
    let decode = |s: &str| serde_json::from_slice::<Value>(&B64.decode(s).unwrap()).unwrap();
    let hdr = decode(parts[0]);
    assert_eq!(hdr["typ"], "dpop+jwt");
    assert_eq!(hdr["alg"], "ES256");
    let jwk = &hdr["jwk"];
    let mut point = vec![4];
    for k in ["x", "y"] {
        point.extend(B64.decode(jwk[k].as_str().unwrap()).unwrap());
    }
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &point)
        .verify(
            parts[..2].join(".").as_bytes(),
            &B64.decode(parts[2]).unwrap(),
        )
        .unwrap();
    let claims = decode(parts[1]);
    assert_eq!(claims["htu"], g.token_url);
    assert_eq!(claims["htm"], "POST");
    if form["grant_type"] == "authorization_code" {
        assert_eq!(
            claims["jti"],
            B64.encode(Sha256::digest(form["code"].as_bytes()))
        );
        assert_eq!(
            g.challenge,
            B64.encode(Sha256::digest(form["code_verifier"].as_bytes()))
        );
        let id = json!({"iss":ISSUER,"aud":"fixture-client","nonce":g.nonce,"sub":"user-subject","exp":Service::now()/1000+3600});
        let scope = if form["code"] == "denied" {
            "openid"
        } else {
            SCOPE
        };
        g.public_key = point;
        return Json(json!({"id_token":format!("e30.{}.fixture", B64.encode(id.to_string())),"access_token":"access","refresh_token":"refresh","token_type":"Bearer","scope":scope,"expires_in":3600})).into_response();
    }
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["refresh_token"], "refresh");
    assert_eq!(g.public_key, point);
    if claims["nonce"].is_null() {
        return (
            StatusCode::BAD_REQUEST,
            [("DPoP-Nonce", "challenge")],
            Json(json!({"error":"use_dpop_nonce"})),
        )
            .into_response();
    }
    assert_eq!(claims["nonce"], "challenge");
    g.refreshed = true;
    Json(json!({"access_token":"renewed","expires_in":3600})).into_response()
}

#[tokio::test]
async fn google_plan_browser_grant_refresh_and_logout() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let cfg = config("fixture-client");
    let fixture = super::super::Config {
        issuer: base.clone(),
        authorization: Some(base.join("/authorize").unwrap()),
        token: base.join("/token").unwrap(),
        relay: base.join("/v1beta").unwrap(),
        ..cfg.clone()
    };
    let grant = Arc::new(Mutex::new(Grant {
        token_url: fixture.token.to_string(),
        ..Default::default()
    }));
    let server = tokio::spawn(
        axum::serve(
            listener,
            Router::new()
                .route("/token", post(token))
                .with_state(grant.clone()),
        )
        .into_future(),
    );
    let home = tempfile::tempdir().unwrap();
    let root = Ctx::root().unwrap();
    let files = root.plugin(FileStoragePlugin::new(vec![
        home.path().canonicalize().unwrap(),
    ]));
    let mut watch = files.watch();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while watch.borrow().state != FiberState::Active {
            assert_ne!(watch.borrow().state, FiberState::Failed);
            watch.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let service = Service::new(
        root.get::<FileStorage>().unwrap(),
        root.clone(),
        0,
        "googleAiUltra",
        fixture,
        &cfg,
        Some("fixture-secret".into()),
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let redirect = "http://127.0.0.1:9876/auth/callback";
    assert!(
        service
            .google_begin("https://example.org/auth/callback", &cancel)
            .await
            .is_err()
    );
    for code in ["unauthorized_client", "denied", "granted"] {
        let begin = service.google_begin(redirect, &cancel).await.unwrap();
        let query: HashMap<_, _> = begin.authorization_url.query_pairs().into_owned().collect();
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["redirect_uri"], redirect);
        {
            let mut g = grant.lock().unwrap();
            g.nonce = query["nonce"].clone();
            g.challenge = query["code_challenge"].clone();
        }
        let mut callback = Url::parse(redirect).unwrap();
        callback
            .query_pairs_mut()
            .append_pair(
                if code == "unauthorized_client" {
                    "error"
                } else {
                    "code"
                },
                code,
            )
            .append_pair("state", &query["state"]);
        let outcome = service
            .complete_browser(begin.attempt_id, callback, &cancel)
            .await;
        if code != "granted" {
            assert!(matches!(outcome, Err(OAuthError::InvalidResponse(_))));
            assert!(
                service
                    .google_status(&cancel)
                    .await
                    .unwrap()
                    .account
                    .is_none()
            );
        } else {
            outcome.unwrap();
        }
    }
    let account = service.google_status(&cancel).await.unwrap();
    assert_eq!(account.account.as_ref().unwrap().subject, "user-subject");
    let lease = service.credential(None, &cancel).await.unwrap();
    let renewed = service.credential(Some(&lease), &cancel).await.unwrap();
    assert_eq!(renewed.bearer(), "renewed");
    assert_eq!(renewed.google_account(), account);
    assert!(grant.lock().unwrap().refreshed);
    service.logout(&cancel).await.unwrap();
    assert!(
        service
            .google_status(&cancel)
            .await
            .unwrap()
            .account
            .is_none()
    );
    service.close().await;
    files.dispose().await.unwrap();
    server.abort();
}
