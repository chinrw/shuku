use super::{Env, arr, restarted};
use axum::http::StatusCode as S;
use serde_json::{Value, json as v};

struct McpClient {
    env: Env,
    bearer: String,
}

impl McpClient {
    async fn new() -> (Self, i64) {
        let (env, ids) = Env::scanned(&["a.cbz"]).await;
        let (_, token) = env.app.create_device_token("agent").unwrap();
        let mc = Self {
            env,
            bearer: format!("Bearer {token}"),
        };
        assert_eq!(mc.ok("search", v!({})).await["items"][0]["id"], ids[0]);
        (mc, ids[0])
    }
    async fn post(&self, body: Value) -> super::Resp {
        let h = [("authorization", self.bearer.as_str())];
        self.env.req("POST", "/mcp", Some(body), &h).await
    }
    async fn rpc(&self, method: &str, params: Value) -> Value {
        let b = v!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
        let reply = self.post(b).await.expect_json(S::OK);
        chk!(reply; "jsonrpc" => "2.0", "id" => 7);
        reply
    }
    async fn call(&self, name: &str, args: Value) -> (bool, Value) {
        let res = &self
            .rpc("tools/call", v!({"name": name, "arguments": args}))
            .await["result"];
        let text = res["content"][0]["text"].as_str().unwrap();
        (
            res["isError"].as_bool().unwrap(),
            serde_json::from_str(text).unwrap(),
        )
    }
    async fn ok(&self, name: &str, args: Value) -> Value {
        let (e, b) = self.call(name, args).await;
        assert!(!e, "{name}: {b}");
        b
    }
    async fn err(&self, name: &str, args: Value) -> Value {
        let (e, b) = self.call(name, args).await;
        assert!(e, "{name}: {b}");
        b
    }
}

#[tokio::test]
async fn tokens_auth_session_and_server_info() {
    let e = Env::new().await;
    e.gs("/api/search", S::OK).await;
    let r = e.ms("POST", "/mcp", v!({}), S::UNAUTHORIZED).await;
    assert_eq!(r.headers["www-authenticate"], "Bearer");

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
        e.gh("/api/search", &[("authorization", header)])
            .await
            .is(S::UNAUTHORIZED);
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
    e2.gs("/api/search", S::UNAUTHORIZED).await;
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
async fn mcp_missing_source_tracks_source_only_edits_after_refresh() {
    let (mc, id) = McpClient::new().await;
    let args = v!({"filter": "missing_source", "sort": "date", "limit": 1});
    assert_eq!(mc.ok("search", args.clone()).await["items"][0]["id"], id);
    for (source, total) in [("example.org/book", 0), ("", 1)] {
        mc.ok("edit_archive", v!({"id": id, "source_url": source}))
            .await;
        mc.env.refresh().await;
        assert_eq!(mc.ok("search", args.clone()).await["total"], total);
    }
}

#[tokio::test]
async fn mcp_protocol_tools_cookie_and_batches() {
    let (mc, id) = McpClient::new().await;
    let ping = v!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    mc.env.ms("POST", "/mcp", ping, S::UNAUTHORIZED).await;
    let bh = [("authorization", mc.bearer.as_str())];
    mc.env.gh("/mcp", &bh).await.is(S::METHOD_NOT_ALLOWED);

    let init = v!({"protocolVersion": "2025-03-26", "capabilities": {}});
    let r1 = mc.rpc("initialize", init).await;
    chk!(r1; "result.protocolVersion" => "2025-03-26", "result.serverInfo.name" => "shuku");
    assert!(r1["result"]["capabilities"]["tools"].is_object());
    let r2 = mc
        .rpc("initialize", v!({"protocolVersion": "1999-01-01"}))
        .await;
    assert_eq!(r2["result"]["protocolVersion"], "2025-06-18");
    mc.post(v!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await
        .is(S::ACCEPTED);

    let tools = mc.rpc("tools/list", v!({})).await;
    let names: Vec<_> = arr(&tools["result"], "tools")
        .iter()
        .map(|t| {
            assert_eq!(t["inputSchema"]["type"], "object");
            t["name"].as_str().unwrap()
        })
        .collect();
    for name in [
        "search",
        "edit_archive",
        "batch_edit",
        "metadata_candidates",
        "approve_metadata_candidate",
    ] {
        assert!(names.contains(&name), "{name}");
    }
    assert_eq!(mc.rpc("nope", v!({})).await["error"]["code"], -32601);

    let ed = v!({"id": id, "add_tags": ["artist:某某"], "title": "新标题"});
    assert_eq!(mc.ok("edit_archive", ed).await["title"], "新标题");
    let got = mc.ok("get_archive", v!({"id": id})).await;
    assert_eq!(
        got["tags"][0],
        v!({"namespace": "artist", "values": ["某某"]})
    );
    let cat = mc.ok("create_category", v!({"name": "收藏"})).await["id"]
        .as_i64()
        .unwrap();
    let cm = v!({"category": cat, "archive": id, "member": true});
    mc.ok("set_category_member", cm).await;
    assert_eq!(
        mc.ok("list_categories", v!({})).await["categories"][0]["count"],
        1
    );
    assert_eq!(
        mc.ok("search", v!({"category": cat, "limit": 10})).await["total"],
        1
    );
    assert_eq!(
        mc.ok("recent", v!({"group": "series"})).await["items"],
        v!([])
    );
    mc.env
        .ds(&format!("/api/categories/{cat}"), S::NO_CONTENT)
        .await;

    assert!(mc.err("get_archive", v!({"id": id + 100})).await["error"].is_string());
    mc.err("edit_archive", v!({"id": id, "add_tags": ["a,b"]}))
        .await;
    assert_eq!(mc.ok("metadata_candidates", v!({})).await["items"], v!([]));
    let rej = v!({"id": id, "provider": "bangumi"});
    mc.err("reject_metadata_candidate", rej).await;

    for params in [
        v!({"name": "get_archive", "arguments": {}}),
        v!({"name": "missing_tool"}),
        v!({"name": "edit_archive", "arguments": {"id": id, "title": "不该改", "add_tag": ["x"]}}),
        v!({"name": "get_metadata_candidate", "arguments": {"id": id, "provider": "../x"}}),
        v!({"name": "search", "arguments": {"q": ["artist:foo"]}}),
        v!({"name": "search", "arguments": {"category": {}}}),
        v!({"name": "search", "arguments": {"limit": [1]}}),
    ] {
        assert_eq!(
            mc.rpc("tools/call", params.clone()).await["error"]["code"],
            -32602,
            "{params}"
        );
    }
    assert_eq!(
        mc.ok("get_archive", v!({"id": id})).await["title"],
        "新标题"
    );

    // 批量与错误信封
    let batch = v!([
        {"jsonrpc": "2.0", "id": 1, "method": "ping"}, {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": "b", "method": "tools/call", "params": {"name": "list_categories", "arguments": {}}}
    ]);
    let r = mc.post(batch).await.is(S::OK).parse_json();
    let ids: Vec<_> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].clone())
        .collect();
    assert_eq!(ids, [v!(1), v!("b")]);
    mc.post(v!([{"jsonrpc": "2.0", "method": "notifications/initialized"}]))
        .await
        .is(S::ACCEPTED);
    for bad in [
        v!({"jsonrpc": "1.0", "id": 1, "method": "tools/call", "params": {"name": "create_category", "arguments": {"name": "不该有"}}}),
        v!({"jsonrpc": "2.0", "id": {}, "method": "tools/call", "params": {"name": "create_category", "arguments": {"name": "不该有"}}}),
        v!({"jsonrpc": "2.0", "id": 1, "method": 42}),
        v!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": ["x"]}),
        v!([]),
    ] {
        assert_eq!(
            mc.post(bad.clone()).await.expect_json(S::OK)["error"]["code"],
            -32600,
            "{bad}"
        );
    }
    assert_eq!(mc.ok("list_categories", v!({})).await["categories"], v!([]));

    // 浏览器登录 Cookie 也可调用 MCP
    let token = mc.bearer.trim_start_matches("Bearer ");
    let set = mc
        .env
        .ms("POST", "/api/auth/session", v!({ "token": token }), S::OK)
        .await;
    let sc = set.headers["set-cookie"].to_str().unwrap();
    let ck = [("cookie", sc.split(';').next().unwrap())];
    mc.env
        .req("PUT", "/api/auth", Some(v!({"require_token": true})), &ck)
        .await
        .is(S::OK);
    let call = v!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "search", "arguments": {}}});
    let reply = mc
        .env
        .req("POST", "/mcp", Some(call), &ck)
        .await
        .expect_json(S::OK);
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}
