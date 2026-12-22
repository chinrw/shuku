#![allow(
    dead_code,
    reason = "shared integration test helpers may not all be used"
)]

macro_rules! chk {
    ($v:expr; $($k:literal => $e:tt),+ $(,)?) => {{
        let val = &$v;
        $(assert_eq!($crate::suite::json_at(val, $k), &serde_json::json!($e), "field {}", $k);)+
    }};
}

pub mod admin_ops;
pub mod auth;
pub mod copies_preflight;
pub mod editions;
pub mod images;
pub mod library_ops;
pub mod maintenance;
pub mod metadata;
pub mod prop;
pub mod properties;
pub mod scan_series;
pub mod search_api;
pub mod sources;
pub mod upscale;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
};
use image::{DynamicImage, ImageFormat, RgbImage};
use serde_json::{Value, json};
use shuku_index::Query;
use shuku_server::{App, Config, HashReport, ScanReport};
use shuku_store::{Archive, LrrArchive, LrrPending, Store, Tag};
use std::{
    fs::{self, File},
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Once,
    time::{Duration, UNIX_EPOCH},
};
use tempfile::TempDir;
use tower::ServiceExt;
use tracing_subscriber::layer::SubscriberExt;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

/// 进程级日志捕获订阅者，仅安装一次。
pub fn capture_logs() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let sub = tracing_subscriber::registry().with(shuku_server::log_layer());
        let _ = tracing::subscriber::set_global_default(sub);
    });
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub bytes: Vec<u8>,
}

impl Resp {
    pub fn parse_json(&self) -> Value {
        serde_json::from_slice(&self.bytes)
            .unwrap_or_else(|e| panic!("JSON ({e}): {}", self.text()))
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
    pub fn is(self, exp: StatusCode) -> Self {
        assert_eq!(self.status, exp, "body: {}", self.text());
        self
    }
    pub fn expect_json(self, exp: StatusCode) -> Value {
        self.is(exp).parse_json()
    }
}

pub struct Fixture {
    pub root: TempDir,
    pub config: Config,
}

impl Fixture {
    pub fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let p = root.path();
        let cfg = Config {
            content_dir: p.join("content"),
            data_dir: p.join("data"),
            web_dir: p.join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        fs::create_dir(&cfg.content_dir).unwrap();
        fs::create_dir(&cfg.web_dir).unwrap();
        fs::write(cfg.web_dir.join("index.html"), "<html>书库</html>").unwrap();
        fs::write(cfg.web_dir.join("app.js"), "const shuku = true;").unwrap();
        Self { root, config: cfg }
    }

    pub fn p(&self, rel: &str) -> PathBuf {
        self.config.content_dir.join(rel)
    }
    fn db_path(&self) -> PathBuf {
        self.config.data_dir.join("shuku.sqlite")
    }
    pub fn store(&self) -> Store {
        Store::open(self.db_path()).unwrap()
    }
    pub fn sql_batch(&self, sql: &str) {
        shuku_store::open_connection(self.db_path())
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }
    pub fn sql_exec_i64(&self, sql: &str, arg: i64) {
        shuku_store::open_connection(self.db_path())
            .unwrap()
            .execute(sql, [arg])
            .unwrap();
    }
    pub fn series_names(&self) -> Vec<String> {
        let c = shuku_store::open_connection(self.db_path()).unwrap();
        let mut st = c.prepare("SELECT name FROM series").unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
    pub fn archive_series_rows(&self) -> Vec<(String, String, bool)> {
        let c = shuku_store::open_connection(self.db_path()).unwrap();
        let sql = "SELECT path, title, series_id IS NOT NULL FROM archive ORDER BY path";
        let mut st = c.prepare(sql).unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
    pub fn find(&self, path: &str) -> Option<i64> {
        self.store().find_by_path(path).unwrap()
    }
    pub fn id(&self, path: &str) -> i64 {
        self.find(path).unwrap()
    }
    pub fn arch(&self, path: &str) -> Archive {
        self.store().archive(self.id(path)).unwrap().unwrap()
    }

    fn ensure_parent(dst: &Path) {
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p).unwrap();
        }
    }
    pub fn write_raw(&self, rel: &str, bytes: &[u8]) {
        let p = self.p(rel);
        Self::ensure_parent(&p);
        fs::write(p, bytes).unwrap();
    }
    pub fn mv(&self, from: &str, to: &str) {
        let dst = self.p(to);
        Self::ensure_parent(&dst);
        fs::rename(self.p(from), dst).unwrap();
    }
    pub fn rm(&self, rel: &str) {
        fs::remove_file(self.p(rel)).unwrap();
    }
    pub fn cp(&self, from: &str, to: &str) {
        let dst = self.p(to);
        Self::ensure_parent(&dst);
        fs::copy(self.p(from), dst).unwrap();
    }

    pub fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut b = Cursor::new(Vec::new());
        let img = RgbImage::from_pixel(w, h, image::Rgb([120, 60, 30]));
        DynamicImage::ImageRgb8(img)
            .write_to(&mut b, ImageFormat::Png)
            .unwrap();
        b.into_inner()
    }
    pub fn gif_bytes(c: [u8; 3]) -> Vec<u8> {
        let tail = b"\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
        [b"GIF89a\x01\0\x01\0\x80\0\0".as_slice(), &c, tail].concat()
    }

    pub fn zip_at(path: &Path, method: CompressionMethod, files: &[(&str, &[u8])]) {
        Self::ensure_parent(path);
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        let opt = SimpleFileOptions::default().compression_method(method);
        for (name, bytes) in files {
            zip.start_file(*name, opt).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
    pub fn zip(&self, rel: &str, m: CompressionMethod, files: &[(&str, &[u8])]) {
        Self::zip_at(&self.p(rel), m, files);
    }
    pub fn add_xml(&self, rel: &str, xml: &str) {
        let f = File::options()
            .read(true)
            .write(true)
            .open(self.p(rel))
            .unwrap();
        let mut zip = ZipWriter::new_append(f).unwrap();
        zip.start_file("ComicInfo.xml", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    pub fn folder(&self, rel: &str, files: &[(&str, &[u8])]) {
        for (name, bytes) in files {
            self.write_raw(&format!("{rel}/{name}"), bytes);
        }
    }
    pub fn archive_with_pages(&self, name: &str, pages: usize) {
        let png = Self::png_bytes(1, 1);
        let entries: Vec<_> = (0..pages).map(|p| (format!("{p:03}.png"), &png)).collect();
        let refs: Vec<_> = entries
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        self.zip(name, CompressionMethod::Deflated, &refs);
    }
    pub fn archive(&self, name: &str, w: u32, h: u32) -> Vec<u8> {
        let bytes = Self::png_bytes(w, h);
        let path = self.p(name);
        Self::ensure_parent(&path);
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (e, m) in [
            ("10.png", CompressionMethod::Deflated),
            ("2.png", CompressionMethod::Stored),
        ] {
            let opt = SimpleFileOptions::default().compression_method(m);
            zip.start_file(e, opt).unwrap();
            zip.write_all(&bytes).unwrap();
        }
        zip.finish().unwrap();
        bytes
    }

    pub fn set_mtime(&self, rel: &str, secs: u64) {
        let f = File::options().write(true).open(self.p(rel)).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }
    pub fn set_tags(&self, id: i64, pairs: &[(&str, &str)]) {
        let tags: Vec<_> = pairs.iter().map(|(ns, v)| tag(ns, v)).collect();
        self.store().replace_tags(id, &tags).unwrap();
    }
    pub fn stage_lrr(
        &self,
        path: &str,
        lrr_id: &str,
        title: &str,
        tags: &[(&str, &str)],
        date_added: Option<i64>,
        progress: Option<(u32, i64)>,
    ) {
        fs::create_dir_all(&self.config.data_dir).unwrap();
        let tags = tags.iter().map(|(ns, v)| tag(ns, v)).collect();
        let arch = LrrArchive {
            lrr_id: lrr_id.into(),
            title: title.into(),
            summary: String::new(),
            date_added,
            source_url: None,
            is_new: false,
            tags,
        };
        let p = LrrPending {
            archive: arch,
            progress,
            max_page: None,
            categories: Vec::new(),
            tankoubons: Vec::new(),
        };
        self.store()
            .write(|w| w.stage_lrr_pending(path, &p))
            .unwrap();
    }

    pub async fn app(&self) -> App {
        App::open(self.config.clone()).await.unwrap()
    }
    pub async fn boot(self) -> Env {
        let app = self.app().await;
        let router = app.router();
        Env {
            f: self,
            app,
            router,
        }
    }
    pub async fn boot_scan(self) -> Env {
        let e = self.boot().await;
        e.scan().await;
        e
    }
}

pub struct Env {
    pub f: Fixture,
    pub app: App,
    pub router: Router,
}

impl std::ops::Deref for Env {
    type Target = Fixture;
    fn deref(&self) -> &Fixture {
        &self.f
    }
}

impl Env {
    pub async fn new() -> Self {
        Fixture::new().boot().await
    }
    pub async fn scanned(names: &[&str]) -> (Self, Vec<i64>) {
        let f = Fixture::new();
        for n in names {
            f.archive(n, 10, 20);
        }
        let e = f.boot_scan().await;
        let ids = names.iter().map(|n| e.id(n)).collect();
        (e, ids)
    }
    pub async fn scanned_pages(spec: &[(&str, usize)]) -> (Self, Vec<i64>) {
        let f = Fixture::new();
        for (n, p) in spec {
            f.archive_with_pages(n, *p);
        }
        let e = f.boot_scan().await;
        let ids = spec.iter().map(|(n, _)| e.id(n)).collect();
        (e, ids)
    }

    pub async fn scan(&self) -> ScanReport {
        self.app.scan().await.unwrap()
    }
    pub async fn refresh(&self) {
        self.app.refresh().await.unwrap();
    }
    pub async fn hash(&self) -> HashReport {
        self.app.hash_contents().await.unwrap()
    }
    pub fn indexed(&self) -> Vec<i64> {
        self.app.index().search(&Query::default()).unwrap().ids
    }

    pub async fn req(
        &self,
        m: &str,
        uri: &str,
        body: Option<Value>,
        hdrs: &[(&str, &str)],
    ) -> Resp {
        let mut req = Request::builder().method(m).uri(uri);
        for (k, v) in hdrs {
            req = req.header(*k, *v);
        }
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let r = self
            .router
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let (parts, b) = r.into_parts();
        let bytes = to_bytes(b, usize::MAX).await.unwrap().to_vec();
        Resp {
            status: parts.status,
            headers: parts.headers,
            bytes,
        }
    }
    pub async fn g(&self, uri: &str) -> Resp {
        self.req("GET", uri, None, &[]).await
    }
    pub async fn gs(&self, uri: &str, exp: StatusCode) -> Resp {
        self.g(uri).await.is(exp)
    }
    pub async fn ds(&self, uri: &str, exp: StatusCode) -> Resp {
        self.req("DELETE", uri, None, &[]).await.is(exp)
    }
    pub async fn ms(&self, m: &str, u: &str, body: Value, exp: StatusCode) -> Resp {
        self.req(m, u, Some(body), &[]).await.is(exp)
    }
    pub async fn gh(&self, uri: &str, h: &[(&str, &str)]) -> Resp {
        self.req("GET", uri, None, h).await
    }
    pub async fn j(&self, uri: &str) -> Value {
        self.g(uri).await.expect_json(StatusCode::OK)
    }
    pub async fn ok(&self, m: &str, u: &str, body: Value) -> Value {
        self.req(m, u, Some(body), &[])
            .await
            .expect_json(StatusCode::OK)
    }
    pub async fn put(&self, u: &str, b: Value) -> Value {
        self.ok("PUT", u, b).await
    }
    pub async fn post(&self, u: &str, b: Value) -> Value {
        self.ok("POST", u, b).await
    }
    pub async fn patch(&self, u: &str, b: Value) -> Value {
        self.ok("PATCH", u, b).await
    }
    pub async fn call(&self, m: &str, u: &str, exp: StatusCode) -> Resp {
        self.req(m, u, None, &[]).await.is(exp)
    }
    pub async fn set(&self, kind: &str, b: Value) -> Value {
        self.put(&format!("/api/admin/settings/{kind}"), b).await
    }
    pub async fn book(&self, id: i64) -> Value {
        self.j(&format!("/api/archives/{id}")).await
    }
    pub async fn pages(&self, id: i64) -> Value {
        self.j(&format!("/api/archives/{id}/pages")).await
    }
    pub async fn page0_url(&self, id: i64) -> String {
        self.pages(id).await["pages"][0]["url"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    pub async fn s_titles(&self, id: &Value) -> Vec<String> {
        item_titles(&self.j(&format!("/api/series/{id}")).await)
    }
    pub async fn search(&self, q: &str) -> Value {
        let u = if q.is_empty() {
            "/api/search".into()
        } else {
            format!("/api/search?{q}")
        };
        self.j(&u).await
    }
    pub async fn ids(&self, q: &str) -> Vec<i64> {
        item_ids(&self.search(q).await)
    }
    pub async fn titles(&self, q: &str) -> Vec<String> {
        item_titles(&self.search(q).await)
    }
    pub async fn cross(&self, m: &str, u: &str, b: Option<Value>) {
        self.req(m, u, b, &[("sec-fetch-site", "cross-site")])
            .await
            .is(StatusCode::FORBIDDEN);
    }
    pub async fn create_cat(&self, body: Value) -> i64 {
        let r = self
            .ms("POST", "/api/categories", body, StatusCode::CREATED)
            .await;
        r.parse_json()["id"].as_i64().unwrap()
    }
    pub async fn create_token(&self, name: &str) -> (i64, String) {
        let j = json!({"name": name});
        let b = self
            .ms("POST", "/api/admin/tokens", j, StatusCode::CREATED)
            .await
            .parse_json();
        (
            b["id"].as_i64().unwrap(),
            b["token"].as_str().unwrap().to_owned(),
        )
    }
    pub async fn bad_bodies(&self, m: &str, u: &str, bodies: &[Value]) {
        for b in bodies {
            self.ms(m, u, b.clone(), StatusCode::BAD_REQUEST).await;
        }
    }
    pub async fn check_gets(&self, uris: &[&str], st: StatusCode) {
        for u in uris {
            assert!(
                self.gs(u, st).await.parse_json()["error"].is_string(),
                "{u}"
            );
        }
    }
}

pub async fn restarted(old: Env) -> Env {
    let f = old.f;
    drop(old.router);
    drop(old.app);
    f.boot().await
}
pub fn tag(ns: &str, val: &str) -> Tag {
    Tag {
        namespace: ns.into(),
        value: val.into(),
    }
}
pub fn json_at<'a>(mut cur: &'a Value, path: &str) -> &'a Value {
    for k in path.split('.') {
        cur = k.parse::<usize>().map_or(&cur[k], |i| &cur[i]);
    }
    cur
}
pub fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().unwrap()
}
pub fn item_ids(b: &Value) -> Vec<i64> {
    arr(b, "items")
        .iter()
        .map(|i| i["id"].as_i64().unwrap())
        .collect()
}
pub fn item_titles(b: &Value) -> Vec<String> {
    arr(b, "items")
        .iter()
        .map(|i| i["title"].as_str().unwrap().to_owned())
        .collect()
}
pub fn encode_q(s: &str) -> String {
    let f = |c: char| match c {
        ':' | '>' | '<' | '=' | ',' | ' ' | '!' => format!("%{:02X}", c as u32),
        _ => c.to_string(),
    };
    s.chars().map(f).collect()
}
