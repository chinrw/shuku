use super::{Env, restarted};
use axum::http::StatusCode as S;
use serde_json::json as v;

#[tokio::test]
async fn tokens_auth_session_and_server_info() {
    let e = Env::new().await;
    e.gs("/api/search", S::OK).await;

    let (id, token) = e.create_token("  手机  ").await;
    assert!(token.starts_with("shuku_") && token.len() == 70);
    let bearer = format!("Bearer {token}");
    let auth = e
        .gh("/api/auth", &[("authorization", &bearer)])
        .await
        .expect_json(S::OK);
    assert_eq!(
        auth,
        v!({"require_token": false, "device": {"id": id, "name": "手机"}})
    );
    let tokens = e.j("/api/admin/tokens").await;
    let t0 = &tokens["tokens"][0];
    assert_eq!(t0["name"], "手机");
    assert!(t0["last_used_at"].is_i64() && t0.get("token").is_none());

    for header in ["Bearer shuku_nope", "Basic abc", "Bearer", "shuku_nope"] {
        let r = e
            .gh("/api/search", &[("authorization", header)])
            .await
            .is(S::UNAUTHORIZED);
        assert_eq!(r.headers["www-authenticate"], "Bearer");
    }
    let bh = format!("bearer {token}");
    e.gh("/api/auth", &[("authorization", &bh)]).await.is(S::OK);
    for name in ["", "   ", &"名".repeat(101)] {
        let b = v!({ "name": name });
        e.ms("POST", "/api/admin/tokens", b, S::BAD_REQUEST).await;
    }
    let u = format!("/api/admin/tokens/{id}");
    e.ds(&u, S::NO_CONTENT).await;
    e.ds(&u, S::NOT_FOUND).await;
    e.gh("/api/auth", &[("authorization", &bearer)])
        .await
        .is(S::UNAUTHORIZED);

    // require_token 锁定 API 但保留登录与网页入口
    let (e2, _) = Env::scanned(&["a.cbz"]).await;
    let cov = e2.search("").await["items"][0]["cover_url"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        e2.g(&cov).await.headers["cache-control"]
            .to_str()
            .unwrap()
            .starts_with("public")
    );
    let (_, tok) = e2.create_token("电脑").await;
    let enable = v!({"require_token": true});
    e2.ms("PUT", "/api/auth", enable.clone(), S::CONFLICT).await;
    let bad_s = v!({"token": "shuku_wrong"});
    e2.ms("POST", "/api/auth/session", bad_s, S::UNAUTHORIZED)
        .await;
    let tok_b = v!({ "token": tok });
    let sess = e2.ms("POST", "/api/auth/session", tok_b, S::OK).await;
    let set_c = sess.headers["set-cookie"].to_str().unwrap().to_owned();
    assert_eq!(sess.parse_json()["device"]["name"], "电脑");
    assert!(set_c.contains("HttpOnly") && set_c.contains("SameSite=Strict"));
    let cookie = set_c.split(';').next().unwrap().to_owned();
    assert!(cookie.starts_with("shuku_token_0="), "{cookie}");
    let other_instance = cookie.replacen("shuku_token_0=", "shuku_token_3002=", 1);

    let wc = [("cookie", cookie.as_str())];
    e2.req("PUT", "/api/auth", Some(enable), &wc)
        .await
        .is(S::OK);
    let unauth = e2.gs("/api/search", S::UNAUTHORIZED).await;
    assert_eq!(unauth.headers["www-authenticate"], "Bearer");
    e2.gh("/api/search", &wc).await.is(S::OK);
    let r_cov = e2.gh(&cov, &wc).await.is(S::OK);
    let cc = r_cov.headers["cache-control"].to_str().unwrap();
    assert!(cc.starts_with("private") && !cc.contains("public"), "{cc}");
    e2.gs(&cov, S::UNAUTHORIZED).await;
    let oi = [("cookie", other_instance.as_str())];
    e2.gh("/api/search", &oi).await.is(S::UNAUTHORIZED);
    assert_eq!(
        e2.j("/api/auth").await,
        v!({"require_token": true, "device": null})
    );
    assert_eq!(e2.j("/api/info").await["require_token"], true);
    assert_eq!(e2.j("/api/info").await["pico_updates"], true);
    for path in [
        "/api/updates/pico-nightly/pico-update.json",
        "/api/updates/pico-stable/shuku-pico-arm64.apk",
    ] {
        e2.gs(path, S::UNAUTHORIZED).await;
    }
    for path in [
        "/api/updates/other/pico-update.json",
        "/api/updates/pico-stable/other.apk",
    ] {
        e2.gh(path, &wc).await.is(S::NOT_FOUND);
    }
    e2.gs("/", S::OK).await;
    e2.gs("/api/admin/tokens", S::UNAUTHORIZED).await;

    let out = e2
        .req("DELETE", "/api/auth/session", None, &wc)
        .await
        .is(S::NO_CONTENT);
    assert!(
        out.headers["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    let dis = Some(v!({"require_token": false}));
    e2.req("PUT", "/api/auth", dis, &wc).await.is(S::OK);
    e2.gs("/api/search", S::OK).await;

    // 重启保留与 server/info
    let e3 = Env::new().await;
    let (_, tok3) = e3.app.create_device_token("命令行").unwrap();
    let hdr = format!("Bearer {tok3}");
    let (en, ah) = (
        Some(v!({"require_token": true})),
        [("authorization", hdr.as_str())],
    );
    e3.req("PUT", "/api/auth", en, &ah).await.is(S::OK);
    restarted(e3).await.gs("/api/search", S::UNAUTHORIZED).await;

    let (e4, _) = Env::scanned(&["one.cbz", "two.cbz"]).await;
    let r = e4.gs("/api/info", S::OK).await;
    assert_eq!(r.headers["access-control-allow-origin"], "*");
    chk!(r.parse_json(); "name" => "书库", "version" => (env!("CARGO_PKG_VERSION")), "archives" => 2, "require_token" => false);
    assert_eq!(
        e4.set("server", v!({ "name": "  本子 " })).await["name"],
        "本子"
    );
    assert_eq!(e4.j("/api/info").await["name"], "本子");
    for bad in ["一\n二".to_owned(), "长".repeat(101)] {
        let nb = v!({ "name": bad });
        e4.ms("PUT", "/api/admin/settings/server", nb, S::BAD_REQUEST)
            .await;
    }
}

#[tokio::test]
async fn missing_source_tracks_source_only_edits_after_refresh() {
    let (e, ids) = Env::scanned(&["a.cbz"]).await;
    let id = ids[0];
    let q = "/api/search?filter=missing_source&sort=date&limit=1";
    assert_eq!(e.j(q).await["items"][0]["id"], id);
    for (source, total) in [("example.org/book", 0), ("", 1)] {
        e.patch(&format!("/api/archives/{id}"), v!({"source_url": source}))
            .await;
        e.refresh().await;
        assert_eq!(e.j(q).await["total"], total);
    }
}
