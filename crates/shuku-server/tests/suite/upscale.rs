use super::{Env, Fixture, arr};
use axum::http::StatusCode as S;
use image::{
    Delay, DynamicImage, Frame, GenericImageView, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage,
    codecs::gif::GifEncoder,
};
use serde_json::json;
use shuku_server::UpscaleConfig;
use std::{
    fs,
    io::Cursor,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use zip::CompressionMethod;

fn varied_png(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let img = RgbImage::from_fn(w, h, |x, y| {
        let r = ((x.wrapping_mul(7) + y.wrapping_mul(3) + u32::from(seed)) % 256) as u8;
        let g = ((x.wrapping_mul(5) + y.wrapping_mul(11) + u32::from(seed)) % 256) as u8;
        let b = ((x.wrapping_mul(13) + y.wrapping_mul(17) + u32::from(seed)) % 256) as u8;
        Rgb([r, g, b])
    });
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut out, ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn solid_png(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let img = RgbImage::from_pixel(w, h, Rgb(color));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut out, ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn dims(bytes: &[u8]) -> (u32, u32) {
    image::load_from_memory(bytes).unwrap().dimensions()
}

fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct FakeUpscaler {
    bin: PathBuf,
    log: PathBuf,
    violation: PathBuf,
}

impl FakeUpscaler {
    fn create(root: &Path, script_body: &str) -> Self {
        let bin = root.join("fake-upscaler.sh");
        let log = root.join("invocations.log");
        let violation = root.join("concurrency-violation.log");
        let full = format!(
            "#!/bin/sh\nset -eu\nLOG_FILE='{}'\nVIOLATION_FILE='{}'\nLOCK_DIR='{}'\n{}",
            log.display(),
            violation.display(),
            root.join("gpu.lock").display(),
            script_body
        );
        write_executable(&bin, &full);
        Self {
            bin,
            log,
            violation,
        }
    }

    fn invocations(&self) -> Vec<String> {
        match fs::read_to_string(&self.log) {
            Ok(text) => text.lines().map(ToOwned::to_owned).collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => panic!("read log: {e}"),
        }
    }

    fn had_concurrency_violation(&self) -> bool {
        self.violation.exists()
    }
}

fn standard_fake(root: &Path, good_png: &Path, extra_before_copy: &str) -> FakeUpscaler {
    let body = format!(
        r#"
printf '%s\n' "$*" >> "$LOG_FILE"
if ! mkdir "$LOCK_DIR" 2>/dev/null; then
    echo "OVERLAP" >> "$VIOLATION_FILE"
fi
trap 'rmdir "$LOCK_DIR" 2>/dev/null || true' EXIT
OUT=""
TILE=""
while [ $# -gt 0 ]; do
    case "$1" in
        -o) OUT="$2"; shift 2 ;;
        -t) TILE="$2"; shift 2 ;;
        *) shift ;;
    esac
done
{extra_before_copy}
cp '{}' "$OUT"
"#,
        good_png.display()
    );
    FakeUpscaler::create(root, &body)
}

#[tokio::test]
async fn info_reports_upscale_capability_and_cli_validates_flags() {
    // Default (upscale disabled)
    let e = Env::new().await;
    let info = e.j("/api/info").await;
    assert_eq!(
        info["upscale"],
        json!({"enabled": false, "scale": 2, "max_edge": 1600})
    );

    // Enabled via Config
    let mut f = Fixture::new();
    let good = f.root.path().join("good.png");
    fs::write(&good, varied_png(64, 96, 1)).unwrap();
    let fake = standard_fake(f.root.path(), &good, "");
    let mut ucfg = UpscaleConfig::new(&fake.bin);
    ucfg.max_edge = 1200;
    f.config.upscale = Some(ucfg);
    let e2 = f.boot().await;
    assert_eq!(
        e2.j("/api/info").await["upscale"],
        json!({"enabled": true, "scale": 2, "max_edge": 1200})
    );
    assert!(e2.config.data_dir.join("cache/mesa").is_dir());

    // CLI flag validation
    let shuku = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_shuku"));
        for var in [
            "SHUKU_CONTENT_DIR",
            "SHUKU_DATA_DIR",
            "SHUKU_WEB_DIR",
            "SHUKU_LISTEN",
            "SHUKU_SETTINGS",
            "SHUKU_UPSCALE_BIN",
            "SHUKU_UPSCALE_GPU",
            "SHUKU_UPSCALE_TILE",
            "SHUKU_UPSCALE_MAX_EDGE",
            "SHUKU_UPSCALE_MODEL",
        ] {
            cmd.env_remove(var);
        }
        cmd
    };

    for bad_args in [
        &["scan", "--upscale-tile", "513"][..],
        &["scan", "--upscale-tile", "1024"],
        &["scan", "--upscale-tile", "32"],
        &["scan", "--upscale-max-edge", "100"],
        &["scan", "--upscale-max-edge", "9000"],
        &["scan", "--upscale-model", "../evil"],
        &["scan", "--upscale-model", "-flag"],
        &["scan", "--upscale-model", "bad model"],
    ] {
        let out = shuku()
            .args(bad_args)
            .env("SHUKU_CONTENT_DIR", &e2.config.content_dir)
            .env("SHUKU_DATA_DIR", &e2.config.data_dir)
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected failure for {bad_args:?}");
    }

    // Non-existent --upscale-bin fails cleanly on startup
    let missing = e2.root.path().join("does-not-exist");
    let out = shuku()
        .args(["scan", "--upscale-bin"])
        .arg(&missing)
        .env("SHUKU_CONTENT_DIR", &e2.config.content_dir)
        .env("SHUKU_DATA_DIR", &e2.config.data_dir)
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[tokio::test]
async fn upscale_happy_path_caching_resize_admin_clear_and_source_immutability() {
    let mut f = Fixture::new();
    let page_bytes = varied_png(400, 600, 7);
    f.zip(
        "book.cbz",
        CompressionMethod::Stored,
        &[("01.png", &page_bytes)],
    );

    let archive_path = f.p("book.cbz");
    let meta_before = fs::metadata(&archive_path).unwrap();
    let hash_before = shuku_archive::content_hash(&archive_path).unwrap();

    let good_2x = f.root.path().join("good-2x.png");
    fs::write(&good_2x, varied_png(800, 1200, 19)).unwrap();
    let fake = standard_fake(f.root.path(), &good_2x, "");

    let mut ucfg = UpscaleConfig::new(&fake.bin);
    ucfg.gpu = 0;
    ucfg.tile = 512;
    ucfg.max_edge = 1600;
    ucfg.model = "realesr-animevideov3".into();
    f.config.upscale = Some(ucfg);

    let e = f.boot_scan().await;
    let id = e.id("book.cbz");
    let page_url = e.page0_url(id).await;

    // Invalid upscale param -> 400
    e.gs(&format!("{page_url}&upscale=maybe"), S::BAD_REQUEST)
        .await;

    // upscale=0 / upscale=false bypass upscaler cleanly
    for off in ["0", "false"] {
        let r = e.gs(&format!("{page_url}&upscale={off}"), S::OK).await;
        assert!(r.headers.get("x-shuku-upscaled").is_none());
        assert_eq!(r.bytes, page_bytes);
    }
    assert!(fake.invocations().is_empty());

    // First upscaled request -> invokes binary once, caches under cache/upscale/
    let up_url = format!("{page_url}&upscale=1");
    let r1 = e.gs(&up_url, S::OK).await;
    assert_eq!(r1.headers["content-type"], "image/jpeg");
    assert_eq!(r1.headers["x-shuku-upscaled"], "1");
    assert_eq!(
        r1.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(dims(&r1.bytes), (800, 1200));
    let etag = r1.headers["etag"].to_str().unwrap().to_owned();

    let calls = fake.invocations();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains("-n realesr-animevideov3"), "{}", calls[0]);
    assert!(calls[0].contains("-s 2"), "{}", calls[0]);
    assert!(calls[0].contains("-t 512"), "{}", calls[0]);
    assert!(calls[0].contains("-j 1:1:2"), "{}", calls[0]);
    assert!(calls[0].contains("-g 0"), "{}", calls[0]);
    assert!(calls[0].contains("-f png"), "{}", calls[0]);

    // Temp directory cleaned by RAII guard
    assert_eq!(
        fs::read_dir(e.config.data_dir.join("cache/upscale/.tmp"))
            .unwrap()
            .count(),
        0
    );

    // Second request (upscale=true) hits disk cache without re-invoking binary
    let r2 = e.gs(&format!("{page_url}&upscale=true"), S::OK).await;
    assert_eq!(r2.headers["x-shuku-upscaled"], "1");
    assert_eq!(r2.bytes, r1.bytes);
    assert_eq!(fake.invocations().len(), 1);

    // Conditional request returns 304 Not Modified without invoking binary
    let r304 = e
        .gh(&up_url, &[("if-none-match", &etag)])
        .await
        .is(S::NOT_MODIFIED);
    assert!(r304.bytes.is_empty());
    assert_eq!(r304.headers["x-shuku-upscaled"], "1");
    assert_eq!(
        r304.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(fake.invocations().len(), 1);

    // Combining upscale=1 with w >= upscaled width serves 2x directly
    let r_big_w = e.gs(&format!("{up_url}&w=1080"), S::OK).await;
    assert_eq!(r_big_w.headers["x-shuku-upscaled"], "1");
    assert_eq!(dims(&r_big_w.bytes), (800, 1200));
    assert_eq!(fake.invocations().len(), 1);

    // Combining upscale=1 with w < upscaled width downscales the 2x image (720 < 800)
    let r_small_w = e.gs(&format!("{up_url}&w=720"), S::OK).await;
    assert_eq!(r_small_w.headers["x-shuku-upscaled"], "1");
    assert_eq!(
        r_small_w.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(dims(&r_small_w.bytes), (720, 1080));
    assert_eq!(fake.invocations().len(), 1);

    // Admin status counts cache/upscale files, and DELETE /api/admin/cache removes them
    let status = e.j("/api/admin/status").await;
    assert_eq!(status["storage"]["cache_files"], 2);
    assert!(status["storage"]["cache_bytes"].as_u64().unwrap() > 0);
    let cleared = e.ds("/api/admin/cache", S::OK).await.parse_json();
    assert_eq!(cleared["removed_files"], 2);
    assert!(cleared["removed_bytes"].as_u64().unwrap() > 0);
    assert_eq!(e.j("/api/admin/status").await["storage"]["cache_files"], 0);
    assert!(e.config.data_dir.join("cache/upscale/.tmp").is_dir());
    assert!(e.config.data_dir.join("cache/mesa").is_dir());

    // Original archive file is completely untouched
    let meta_after = fs::metadata(&archive_path).unwrap();
    let hash_after = shuku_archive::content_hash(&archive_path).unwrap();
    assert_eq!(meta_before.len(), meta_after.len());
    assert_eq!(
        meta_before.modified().unwrap(),
        meta_after.modified().unwrap()
    );
    assert_eq!(hash_before, hash_after);

    // Re-upscaling works after cache clear, and source modification invalidates with 409 Conflict
    let r_again = e.gs(&up_url, S::OK).await;
    assert_eq!(r_again.headers["x-shuku-upscaled"], "1");
    assert_eq!(fake.invocations().len(), 2);

    e.archive("book.cbz", 300, 450);
    e.gs(&up_url, S::CONFLICT).await;
}

#[tokio::test]
async fn upscale_skips_when_disabled_oversized_animated_or_broken() {
    // 1. Disabled on server -> X-Shuku-Upscaled: skipped
    let f_dis = Fixture::new();
    let small_png = varied_png(200, 300, 3);
    f_dis.zip(
        "small.cbz",
        CompressionMethod::Stored,
        &[("01.png", &small_png)],
    );
    let e_dis = f_dis.boot_scan().await;
    let u_dis = format!("{}&upscale=1", e_dis.page0_url(e_dis.id("small.cbz")).await);
    let r_dis = e_dis.gs(&u_dis, S::OK).await;
    assert_eq!(r_dis.headers["x-shuku-upscaled"], "skipped");
    assert_eq!(r_dis.bytes, small_png);

    // 2. Enabled on server, but high-res (> max_edge), animated GIF, and broken 0x0 page all skip
    let mut f = Fixture::new();
    let high_res = varied_png(600, 900, 5);
    let mut anim_gif = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut anim_gif);
        for shade in [20, 220] {
            let img = RgbaImage::from_pixel(200, 200, Rgba([shade, 40, 80, 255]));
            enc.encode_frame(Frame::from_parts(
                img,
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            ))
            .unwrap();
        }
    }
    f.zip(
        "mixed.cbz",
        CompressionMethod::Stored,
        &[
            ("01.png", &high_res),
            ("02.gif", &anim_gif),
            ("03.jpg", &[0_u8; 2048]),
        ],
    );
    let good = f.root.path().join("unused.png");
    fs::write(&good, varied_png(400, 400, 1)).unwrap();
    let fake = standard_fake(f.root.path(), &good, "");
    let mut ucfg = UpscaleConfig::new(&fake.bin);
    ucfg.max_edge = 800; // 600x900 has max edge 900 > 800
    f.config.upscale = Some(ucfg);

    let e = f.boot_scan().await;
    let pages = e.pages(e.id("mixed.cbz")).await;
    let urls: Vec<_> = arr(&pages, "pages")
        .iter()
        .map(|p| format!("{}&upscale=1", p["url"].as_str().unwrap()))
        .collect();

    // High-res page skipped
    let r_hi = e.gs(&urls[0], S::OK).await;
    assert_eq!(r_hi.headers["x-shuku-upscaled"], "skipped");
    assert_eq!(r_hi.bytes, high_res);

    // Animated GIF skipped
    let r_gif = e.gs(&urls[1], S::OK).await;
    assert_eq!(r_gif.headers["x-shuku-upscaled"], "skipped");
    assert_eq!(r_gif.headers["content-type"], "image/gif");
    assert_eq!(r_gif.bytes, anim_gif);

    // Broken 0x0 page returns normal 422 without invoking binary
    e.gs(&urls[2], S::UNPROCESSABLE_ENTITY).await;

    assert!(fake.invocations().is_empty());
}

#[tokio::test]
async fn upscale_rejects_silent_black_frame_and_wrong_dimensions_without_caching() {
    // 1. Silent all-black exit-0 frame
    let mut f = Fixture::new();
    let orig = varied_png(64, 96, 11);
    f.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let black_2x = f.root.path().join("black-2x.png");
    fs::write(&black_2x, solid_png(128, 192, [0, 0, 0])).unwrap();
    let fake = standard_fake(f.root.path(), &black_2x, "");
    f.config.upscale = Some(UpscaleConfig::new(&fake.bin));

    let e = f.boot_scan().await;
    let url = format!("{}&upscale=1", e.page0_url(e.id("book.cbz")).await);
    let r = e.gs(&url, S::OK).await;
    assert_eq!(r.headers["x-shuku-upscaled"], "fallback");
    assert_eq!(r.headers["cache-control"], "no-store");
    assert!(r.headers.get("etag").is_none());
    assert_eq!(r.headers["content-type"], "image/png");
    assert_eq!(r.bytes, orig);
    assert_eq!(fake.invocations().len(), 1);
    assert_eq!(e.j("/api/admin/status").await["storage"]["cache_files"], 0);
    assert_eq!(
        fs::read_dir(e.config.data_dir.join("cache/upscale/.tmp"))
            .unwrap()
            .count(),
        0
    );

    // 2. Wrong output dimensions (1x instead of 2x) -> rejected & fallback
    let mut f2 = Fixture::new();
    f2.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let wrong_1x = f2.root.path().join("wrong-1x.png");
    fs::write(&wrong_1x, varied_png(64, 96, 22)).unwrap();
    let fake2 = standard_fake(f2.root.path(), &wrong_1x, "");
    f2.config.upscale = Some(UpscaleConfig::new(&fake2.bin));

    let e2 = f2.boot_scan().await;
    let url2 = format!("{}&upscale=1", e2.page0_url(e2.id("book.cbz")).await);
    let r2 = e2.gs(&url2, S::OK).await;
    assert_eq!(r2.headers["x-shuku-upscaled"], "fallback");
    assert_eq!(r2.headers["cache-control"], "no-store");
    assert_eq!(r2.bytes, orig);
    assert_eq!(e2.j("/api/admin/status").await["storage"]["cache_files"], 0);
}

#[tokio::test]
async fn upscale_retries_with_tile_256_on_vulkan_error_and_timeout() {
    let orig = varied_png(64, 96, 33);

    // Case A: vkQueueSubmit failed -4 (even with exit 0) on -t 512 -> retries with -t 256 -> succeeds
    let mut f1 = Fixture::new();
    f1.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let good = f1.root.path().join("good.png");
    let black = f1.root.path().join("black.png");
    fs::write(&good, varied_png(128, 192, 44)).unwrap();
    fs::write(&black, solid_png(128, 192, [0, 0, 0])).unwrap();
    let fake1 = standard_fake(
        f1.root.path(),
        &good,
        &format!(
            r#"
if [ "$TILE" = "512" ]; then
    echo "vkQueueSubmit failed -4" >&2
    cp '{}' "$OUT"
    exit 0
fi
"#,
            black.display()
        ),
    );
    f1.config.upscale = Some(UpscaleConfig::new(&fake1.bin));
    let e1 = f1.boot_scan().await;
    let u1 = format!("{}&upscale=1", e1.page0_url(e1.id("book.cbz")).await);
    let r1 = e1.gs(&u1, S::OK).await;
    assert_eq!(r1.headers["x-shuku-upscaled"], "1");
    assert_eq!(
        r1.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(dims(&r1.bytes), (128, 192));
    let calls1 = fake1.invocations();
    assert_eq!(calls1.len(), 2);
    assert!(calls1[0].contains("-t 512"), "{}", calls1[0]);
    assert!(calls1[1].contains("-t 256"), "{}", calls1[1]);

    // Case B: context is lost on BOTH -t 512 and -t 256 -> fallback with no-store, not cached
    let mut f2 = Fixture::new();
    f2.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let good2 = f2.root.path().join("good.png");
    fs::write(&good2, varied_png(128, 192, 55)).unwrap();
    let fake2 = standard_fake(
        f2.root.path(),
        &good2,
        r#"
echo "radv/amdgpu: The CS has been cancelled because the context is lost." >&2
"#,
    );
    f2.config.upscale = Some(UpscaleConfig::new(&fake2.bin));
    let e2 = f2.boot_scan().await;
    let u2 = format!("{}&upscale=1", e2.page0_url(e2.id("book.cbz")).await);
    let r2 = e2.gs(&u2, S::OK).await;
    assert_eq!(r2.headers["x-shuku-upscaled"], "fallback");
    assert_eq!(r2.headers["cache-control"], "no-store");
    assert!(r2.headers.get("etag").is_none());
    assert_eq!(r2.bytes, orig);
    let calls2 = fake2.invocations();
    assert_eq!(calls2.len(), 2);
    assert!(calls2[0].contains("-t 512"));
    assert!(calls2[1].contains("-t 256"));
    assert_eq!(e2.j("/api/admin/status").await["storage"]["cache_files"], 0);

    // Case C: timeout on -t 512 -> killed and retried with -t 256 -> succeeds
    let mut f3 = Fixture::new();
    f3.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let good3 = f3.root.path().join("good.png");
    fs::write(&good3, varied_png(128, 192, 66)).unwrap();
    let fake3 = standard_fake(
        f3.root.path(),
        &good3,
        r#"
if [ "$TILE" = "512" ]; then
    rmdir "$LOCK_DIR" 2>/dev/null || true
    exec sleep 5
fi
"#,
    );
    let mut ucfg3 = UpscaleConfig::new(&fake3.bin);
    ucfg3.timeout = Duration::from_millis(250);
    f3.config.upscale = Some(ucfg3);
    let e3 = f3.boot_scan().await;
    let u3 = format!("{}&upscale=1", e3.page0_url(e3.id("book.cbz")).await);
    let r3 = e3.gs(&u3, S::OK).await;
    assert_eq!(r3.headers["x-shuku-upscaled"], "1");
    assert_eq!(dims(&r3.bytes), (128, 192));
    let calls3 = fake3.invocations();
    assert_eq!(calls3.len(), 2);
    assert!(calls3[0].contains("-t 512"));
    assert!(calls3[1].contains("-t 256"));

    // Case D: timeout on BOTH attempts -> killed, .tmp cleaned, fallback with no-store
    let mut f4 = Fixture::new();
    f4.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let fake4 = standard_fake(
        f4.root.path(),
        &good3,
        r#"
rmdir "$LOCK_DIR" 2>/dev/null || true
exec sleep 5
"#,
    );
    let mut ucfg4 = UpscaleConfig::new(&fake4.bin);
    ucfg4.timeout = Duration::from_millis(200);
    f4.config.upscale = Some(ucfg4);
    let e4 = f4.boot_scan().await;
    let u4 = format!("{}&upscale=1", e4.page0_url(e4.id("book.cbz")).await);
    let r4 = e4.gs(&u4, S::OK).await;
    assert_eq!(r4.headers["x-shuku-upscaled"], "fallback");
    assert_eq!(r4.headers["cache-control"], "no-store");
    assert_eq!(r4.bytes, orig);
    assert_eq!(fake4.invocations().len(), 2);
    assert_eq!(
        fs::read_dir(e4.config.data_dir.join("cache/upscale/.tmp"))
            .unwrap()
            .count(),
        0
    );

    // Case E: non-zero exit + w param -> falls back to normal w-resized page with no-store
    let mut f5 = Fixture::new();
    let big_orig = varied_png(800, 600, 77);
    f5.zip(
        "book.cbz",
        CompressionMethod::Stored,
        &[("01.png", &big_orig)],
    );
    let fake5 = standard_fake(f5.root.path(), &good3, "exit 1");
    f5.config.upscale = Some(UpscaleConfig::new(&fake5.bin));
    let e5 = f5.boot_scan().await;
    let u5 = format!("{}&upscale=1&w=720", e5.page0_url(e5.id("book.cbz")).await);
    let r5 = e5.gs(&u5, S::OK).await;
    assert_eq!(r5.headers["x-shuku-upscaled"], "fallback");
    assert_eq!(r5.headers["cache-control"], "no-store");
    assert_eq!(r5.headers["content-type"], "image/jpeg");
    assert_eq!(dims(&r5.bytes), (720, 540));
    assert_eq!(fake5.invocations().len(), 1);
    assert!(
        fs::read_dir(e5.config.data_dir.join("cache/upscale"))
            .unwrap()
            .filter_map(Result::ok)
            .all(|entry| entry.path().extension().is_none_or(|ext| ext != "jpg"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upscale_serializes_gpu_and_deduplicates_singleflight() {
    let mut f = Fixture::new();
    let p0 = varied_png(64, 96, 1);
    let p1 = varied_png(64, 96, 2);
    let p2 = varied_png(64, 96, 3);
    f.zip(
        "book.cbz",
        CompressionMethod::Stored,
        &[("01.png", &p0), ("02.png", &p1), ("03.png", &p2)],
    );
    let good = f.root.path().join("good.png");
    fs::write(&good, varied_png(128, 192, 99)).unwrap();
    // Sleep 120ms inside fake upscaler while holding LOCK_DIR so any concurrent overlap triggers VIOLATION_FILE
    let fake = standard_fake(f.root.path(), &good, "sleep 0.12");
    f.config.upscale = Some(UpscaleConfig::new(&fake.bin));

    let e = f.boot_scan().await;
    let pages = e.pages(e.id("book.cbz")).await;
    let urls: Vec<_> = arr(&pages, "pages")
        .iter()
        .map(|p| format!("{}&upscale=1", p["url"].as_str().unwrap()))
        .collect();

    // 1. Singleflight: 4 concurrent requests for the SAME page invoke binary exactly once
    let (a, b, c, d) = tokio::join!(
        e.gs(&urls[0], S::OK),
        e.gs(&urls[0], S::OK),
        e.gs(&urls[0], S::OK),
        e.gs(&urls[0], S::OK),
    );
    for r in [&a, &b, &c, &d] {
        assert_eq!(r.headers["x-shuku-upscaled"], "1");
        assert_eq!(r.bytes, a.bytes);
    }
    assert_eq!(fake.invocations().len(), 1);
    assert!(!fake.had_concurrency_violation());

    // 2. Semaphore(1): concurrent requests for DIFFERENT pages serialize strictly (never overlap)
    let (r1, r2) = tokio::join!(e.gs(&urls[1], S::OK), e.gs(&urls[2], S::OK));
    assert_eq!(r1.headers["x-shuku-upscaled"], "1");
    assert_eq!(r2.headers["x-shuku-upscaled"], "1");
    assert_eq!(fake.invocations().len(), 3);
    assert!(
        !fake.had_concurrency_violation(),
        "GPU upscaler invocations overlapped concurrently!"
    );
}

#[tokio::test]
async fn upscale_preserves_cache_control_under_require_token_and_cleans_up_on_cancel() {
    let mut f = Fixture::new();
    let orig = varied_png(64, 96, 88);
    f.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let good = f.root.path().join("good.png");
    fs::write(&good, varied_png(128, 192, 89)).unwrap();
    let fake = standard_fake(f.root.path(), &good, "");
    f.config.upscale = Some(UpscaleConfig::new(&fake.bin));

    let e = f.boot_scan().await;
    let (_, token) = e.create_token("reader").await;
    let bearer = format!("Bearer {token}");
    let auth_hdr = [("authorization", bearer.as_str())];
    e.req(
        "PUT",
        "/api/auth",
        Some(json!({"require_token": true})),
        &auth_hdr,
    )
    .await
    .is(S::OK);

    let url = format!(
        "{}&upscale=1",
        e.req(
            "GET",
            &format!("/api/archives/{}/pages", e.id("book.cbz")),
            None,
            &auth_hdr
        )
        .await
        .expect_json(S::OK)["pages"][0]["url"]
            .as_str()
            .unwrap()
    );
    // Unauthenticated rejected
    e.gs(&url, S::UNAUTHORIZED).await;
    // Authenticated upscaled response preserves private immutable cache header
    let r = e.gh(&url, &auth_hdr).await.is(S::OK);
    assert_eq!(r.headers["x-shuku-upscaled"], "1");
    assert_eq!(
        r.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );

    // Client cancellation mid-flight cleans up RAII temp dir and allows subsequent upscale
    let mut f2 = Fixture::new();
    f2.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let good2 = f2.root.path().join("good.png");
    fs::write(&good2, varied_png(128, 192, 90)).unwrap();
    let marker = f2.root.path().join("first-run.marker");
    let fake2 = standard_fake(
        f2.root.path(),
        &good2,
        &format!(
            r#"
if [ ! -f '{}' ]; then
    touch '{}'
    rmdir "$LOCK_DIR" 2>/dev/null || true
    exec sleep 5
fi
"#,
            marker.display(),
            marker.display()
        ),
    );
    f2.config.upscale = Some(UpscaleConfig::new(&fake2.bin));
    let e2 = f2.boot_scan().await;
    let u2 = format!("{}&upscale=1", e2.page0_url(e2.id("book.cbz")).await);

    // Abort first request once subprocess has started
    let cancelled = tokio::time::timeout(Duration::from_millis(250), e2.g(&u2)).await;
    assert!(
        cancelled.is_err(),
        "expected first request to time out and drop"
    );
    assert_eq!(
        fs::read_dir(e2.config.data_dir.join("cache/upscale/.tmp"))
            .unwrap()
            .count(),
        0
    );

    // Subsequent request succeeds cleanly
    let r2 = e2.gs(&u2, S::OK).await;
    assert_eq!(r2.headers["x-shuku-upscaled"], "1");
    assert_eq!(dims(&r2.bytes), (128, 192));
}
