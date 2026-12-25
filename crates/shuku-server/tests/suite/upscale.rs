use super::{Env, Fixture, arr};
use axum::http::StatusCode as S;
use image::{
    ColorType, Delay, DynamicImage, Frame, GenericImageView, GrayImage, ImageDecoder, ImageEncoder,
    ImageFormat, ImageReader, Luma, Rgb, RgbImage, Rgba, RgbaImage,
    codecs::{gif::GifEncoder, jpeg::JpegEncoder},
};
use serde_json::json;
use shuku_server::UpscaleConfig;
use std::{
    fs,
    io::Cursor,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime},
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
        json!({
            "enabled": false,
            "scale": 2,
            "max_edge": 1600,
            "mode": "gpu",
            "concurrency": 0,
            "gpu_available": false,
            "cpu_available": false
        })
    );

    // Enabled via Config (GPU only)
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
        json!({
            "enabled": true,
            "scale": 2,
            "max_edge": 1200,
            "mode": "gpu",
            "concurrency": 1,
            "gpu_available": true,
            "cpu_available": false
        })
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
            "SHUKU_UPSCALE_CPU_BIN",
            "SHUKU_UPSCALE_MODE",
            "SHUKU_UPSCALE_GPU",
            "SHUKU_UPSCALE_TILE",
            "SHUKU_UPSCALE_CPU_TILE",
            "SHUKU_UPSCALE_CPU_THREADS",
            "SHUKU_UPSCALE_MAX_EDGE",
            "SHUKU_UPSCALE_MODEL",
            "SHUKU_UPSCALE_MODELS_DIR",
        ] {
            cmd.env_remove(var);
        }
        cmd
    };

    for bad_args in [
        &["scan", "--upscale-tile", "513"][..],
        &["scan", "--upscale-tile", "1024"],
        &["scan", "--upscale-tile", "32"],
        &["scan", "--upscale-cpu-tile", "32"],
        &["scan", "--upscale-cpu-tile", "513"],
        &["scan", "--upscale-cpu-threads", "0"],
        &["scan", "--upscale-cpu-threads", "65"],
        &["scan", "--upscale-mode", "npu"],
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

    // Non-existent --upscale-models-dir fails cleanly on startup
    let out = shuku()
        .args(["scan", "--upscale-bin"])
        .arg(&fake.bin)
        .arg("--upscale-models-dir")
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
    assert_eq!(r_dis.headers["cache-control"], "no-store");
    assert!(r_dis.headers.get("etag").is_none());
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

    // High-res page skipped due to runtime max_edge config -> must not be immutably cached
    let r_hi = e.gs(&urls[0], S::OK).await;
    assert_eq!(r_hi.headers["x-shuku-upscaled"], "skipped");
    assert_eq!(r_hi.headers["cache-control"], "no-store");
    assert!(r_hi.headers.get("etag").is_none());
    assert_eq!(r_hi.bytes, high_res);

    // Animated GIF skipped (permanent page property) -> keeps private immutable cache
    let r_gif = e.gs(&urls[1], S::OK).await;
    assert_eq!(r_gif.headers["x-shuku-upscaled"], "skipped");
    assert_eq!(
        r_gif.headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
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
    assert_eq!(r.headers["server-timing"], "shuku-upscaled;desc=fallback");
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

    // Detached execution & queued cancellation contract:
    // 1) Once a job acquires its worker permit, client disconnect does NOT kill the in-progress
    //    upscale — it finishes, commits to cache, cleans up `.tmp`, and a subsequent request joins
    //    the same singleflight without spawning a duplicate subprocess.
    // 2) A second page still waiting in the queue when its client disconnects IS cancelled before
    //    acquiring the permit and never spawns a subprocess.
    let mut f2 = Fixture::new();
    let orig2 = varied_png(64, 96, 81);
    f2.zip(
        "book.cbz",
        CompressionMethod::Stored,
        &[("01.png", &orig), ("02.png", &orig2)],
    );
    let good2 = f2.root.path().join("good.png");
    fs::write(&good2, varied_png(128, 192, 90)).unwrap();
    let started_marker = f2.root.path().join("started.marker");
    let fake2 = standard_fake(
        f2.root.path(),
        &good2,
        &format!("touch '{}'\nsleep 0.45\n", started_marker.display()),
    );
    f2.config.upscale = Some(UpscaleConfig::new(&fake2.bin));
    let e2 = f2.boot_scan().await;
    let pages2 = e2
        .j(&format!("/api/archives/{}/pages", e2.id("book.cbz")))
        .await;
    let u2_p0 = format!("{}&upscale=1", pages2["pages"][0]["url"].as_str().unwrap());
    let u2_p1 = format!("{}&upscale=1", pages2["pages"][1]["url"].as_str().unwrap());

    // Start p0 (acquires GPU permit) and cancel client once subprocess has started.
    let cancelled_p0 = tokio::time::timeout(Duration::from_millis(200), e2.g(&u2_p0)).await;
    assert!(
        cancelled_p0.is_err(),
        "expected first p0 request to time out while subprocess is still running"
    );
    assert!(started_marker.exists(), "p0 subprocess should have started");

    // Queue p1 behind busy GPU permit and cancel it BEFORE p0 releases the permit.
    let cancelled_p1 = tokio::time::timeout(Duration::from_millis(80), e2.g(&u2_p1)).await;
    assert!(
        cancelled_p1.is_err(),
        "expected queued p1 request to time out and cancel while waiting"
    );

    // Subsequent p0 request joins the detached in-flight job (or hits its cache) with only 1 total run.
    let r2 = e2.gs(&u2_p0, S::OK).await;
    assert_eq!(r2.headers["x-shuku-upscaled"], "1");
    assert_eq!(dims(&r2.bytes), (128, 192));
    assert_eq!(
        fake2.invocations().len(),
        1,
        "detached p0 must not restart and cancelled queued p1 must never run"
    );
    assert!(!fake2.had_concurrency_violation());
    assert_eq!(
        fs::read_dir(e2.config.data_dir.join("cache/upscale/.tmp"))
            .unwrap()
            .count(),
        0
    );
}

fn read_icc_and_color(bytes: &[u8]) -> (Option<Vec<u8>>, ColorType) {
    let mut dec = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .unwrap()
        .into_decoder()
        .unwrap();
    let color = dec.color_type();
    let icc = dec.icc_profile().unwrap();
    (icc, color)
}

#[tokio::test]
async fn upscale_and_resize_preserve_icc_profile() {
    let icc_payload = b"SHUKU-TEST-DISPLAY-P3-ICC-PROFILE-0123456789ABCDEF".to_vec();
    let color_img = RgbImage::from_fn(800, 600, |x, y| {
        Rgb([
            ((x * 3) % 256) as u8,
            ((y * 5) % 256) as u8,
            (((x + y) * 7) % 256) as u8,
        ])
    });
    let mut jpg = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut jpg, 95);
    enc.set_icc_profile(icc_payload.clone()).unwrap();
    enc.encode(color_img.as_raw(), 800, 600, image::ExtendedColorType::Rgb8)
        .unwrap();

    let mut f = Fixture::new();
    f.zip("color.cbz", CompressionMethod::Stored, &[("01.jpg", &jpg)]);
    let good_2x = f.root.path().join("good-2x.png");
    fs::write(&good_2x, varied_png(1600, 1200, 21)).unwrap();
    let fake = standard_fake(f.root.path(), &good_2x, "");
    f.config.upscale = Some(UpscaleConfig::new(&fake.bin));

    let e = f.boot_scan().await;
    let url = e.page0_url(e.id("color.cbz")).await;

    // 1. Normal ?w=720 resize preserves ICC profile
    let resized = e.gs(&format!("{url}&w=720"), S::OK).await;
    assert_eq!(dims(&resized.bytes), (720, 540));
    let (resized_icc, resized_color) = read_icc_and_color(&resized.bytes);
    assert_eq!(resized_color, ColorType::Rgb8);
    assert_eq!(resized_icc.as_deref(), Some(icc_payload.as_slice()));

    // 2. 2x upscaled JPEG preserves ICC profile
    let up = e.gs(&format!("{url}&upscale=1"), S::OK).await;
    assert_eq!(up.headers["x-shuku-upscaled"], "1");
    assert_eq!(dims(&up.bytes), (1600, 1200));
    let (up_icc, up_color) = read_icc_and_color(&up.bytes);
    assert_eq!(up_color, ColorType::Rgb8);
    assert_eq!(up_icc.as_deref(), Some(icc_payload.as_slice()));

    // 3. Downscaled 2x upscaled JPEG (?upscale=1&w=720) preserves ICC profile too
    let up_w = e.gs(&format!("{url}&upscale=1&w=720"), S::OK).await;
    assert_eq!(up_w.headers["x-shuku-upscaled"], "1");
    assert_eq!(dims(&up_w.bytes), (720, 540));
    let (up_w_icc, up_w_color) = read_icc_and_color(&up_w.bytes);
    assert_eq!(up_w_color, ColorType::Rgb8);
    assert_eq!(up_w_icc.as_deref(), Some(icc_payload.as_slice()));
}

#[tokio::test]
async fn upscale_locks_grayscale_pages_to_l8_and_preserves_small_color_stamps() {
    // Page 0: Luma8 grayscale PNG
    let luma_img = GrayImage::from_fn(100, 100, |x, y| Luma([((x * 2 + y) % 250) as u8]));
    let mut luma_png = Cursor::new(Vec::new());
    DynamicImage::ImageLuma8(luma_img)
        .write_to(&mut luma_png, ImageFormat::Png)
        .unwrap();

    // Page 1: Near-gray Rgb8 manga scan (subtle scanner chroma <= 3)
    let near_gray = RgbImage::from_fn(100, 100, |x, y| {
        let v = ((x * 3 + y * 2) % 240) as u8;
        Rgb([v, v.saturating_add(2), v.saturating_add(3)])
    });
    let mut near_gray_png = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(near_gray.clone())
        .write_to(&mut near_gray_png, ImageFormat::Png)
        .unwrap();

    // Page 2: B&W Rgb8 manga scan with a small 6x6 bright red stamp (0.36% >= 0.05%)
    let mut stamped = near_gray;
    for y in 10..16 {
        for x in 10..16 {
            stamped.put_pixel(x, y, Rgb([245, 20, 20]));
        }
    }
    let mut stamped_png = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(stamped)
        .write_to(&mut stamped_png, ImageFormat::Png)
        .unwrap();

    // Fake upscaler writes a strongly green/magenta-tinted 200x200 RGB PNG
    let tinted_2x = RgbImage::from_fn(200, 200, |x, y| {
        let base = ((x + y) % 180) as u8;
        if (x + y) % 2 == 0 {
            Rgb([base, base.saturating_add(65), base])
        } else {
            Rgb([base.saturating_add(60), base, base.saturating_add(60)])
        }
    });
    let mut tinted_png = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(tinted_2x)
        .write_to(&mut tinted_png, ImageFormat::Png)
        .unwrap();

    let mut f = Fixture::new();
    f.zip(
        "bw.cbz",
        CompressionMethod::Stored,
        &[
            ("01.png", luma_png.get_ref()),
            ("02.png", near_gray_png.get_ref()),
            ("03.png", stamped_png.get_ref()),
        ],
    );
    let tinted_path = f.root.path().join("tinted-2x.png");
    fs::write(&tinted_path, tinted_png.into_inner()).unwrap();
    let fake = standard_fake(f.root.path(), &tinted_path, "");
    f.config.upscale = Some(UpscaleConfig::new(&fake.bin));

    let e = f.boot_scan().await;
    let pages = e.pages(e.id("bw.cbz")).await;
    let urls: Vec<_> = arr(&pages, "pages")
        .iter()
        .map(|p| format!("{}&upscale=1", p["url"].as_str().unwrap()))
        .collect();

    // Luma8 input -> pure L8 JPEG (zero chroma, no RGB ICC)
    let r0 = e.gs(&urls[0], S::OK).await;
    assert_eq!(r0.headers["x-shuku-upscaled"], "1");
    assert_eq!(dims(&r0.bytes), (200, 200));
    let (icc0, color0) = read_icc_and_color(&r0.bytes);
    assert_eq!(color0, ColorType::L8);
    assert!(icc0.is_none());

    // Near-gray Rgb8 input -> pure L8 JPEG (strong tint completely eliminated!)
    let r1 = e.gs(&urls[1], S::OK).await;
    assert_eq!(r1.headers["x-shuku-upscaled"], "1");
    let (icc1, color1) = read_icc_and_color(&r1.bytes);
    assert_eq!(color1, ColorType::L8);
    assert!(icc1.is_none());
    let rgb1 = image::load_from_memory(&r1.bytes).unwrap().into_rgb8();
    assert!(
        rgb1.pixels().all(|p| p.0[0] == p.0[1] && p.0[1] == p.0[2]),
        "grayscale-locked output must have zero chroma"
    );

    // B&W page with small bright red stamp stays Rgb8
    let r2 = e.gs(&urls[2], S::OK).await;
    assert_eq!(r2.headers["x-shuku-upscaled"], "1");
    let (_, color2) = read_icc_and_color(&r2.bytes);
    assert_eq!(color2, ColorType::Rgb8);
}

#[tokio::test]
async fn upscale_passes_models_dir_symlink_and_upscayl_z_flag() {
    let orig = varied_png(64, 96, 42);

    // Case 1: models_dir WITHOUT "models" in path + upscayl-bin filename
    let mut f = Fixture::new();
    f.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let weights_dir = f.root.path().join("custom-weights");
    fs::create_dir_all(&weights_dir).unwrap();
    fs::write(weights_dir.join("sentinel.param"), b"ok").unwrap();

    let good_2x = f.root.path().join("good-2x.png");
    fs::write(&good_2x, varied_png(128, 192, 43)).unwrap();
    let upscayl_bin = f.root.path().join("upscayl-bin");
    let log_file = f.root.path().join("upscayl.log");
    let script = format!(
        r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> '{}'
OUT=""
MDIR=""
while [ $# -gt 0 ]; do
    case "$1" in
        -o) OUT="$2"; shift 2 ;;
        -m) MDIR="$2"; shift 2 ;;
        *) shift ;;
    esac
done
test -f "$MDIR/sentinel.param"
cp '{}' "$OUT"
"#,
        log_file.display(),
        good_2x.display(),
    );
    write_executable(&upscayl_bin, &script);

    let mut ucfg = UpscaleConfig::new(&upscayl_bin);
    ucfg.models_dir = Some(weights_dir.clone());
    f.config.upscale = Some(ucfg);

    let e = f.boot_scan().await;
    let url = format!("{}&upscale=1", e.page0_url(e.id("book.cbz")).await);
    let r = e.gs(&url, S::OK).await;
    assert_eq!(r.headers["x-shuku-upscaled"], "1");
    assert_eq!(dims(&r.bytes), (128, 192));
    // Verify -z 2 -s 2 and -m <job_dir>/models were passed, and job_dir symlink cleaned up
    let logged = fs::read_to_string(&log_file).unwrap();
    assert!(logged.contains("-z 2 -s 2"), "{logged}");
    assert!(logged.contains("-m "), "{logged}");
    let m_arg = logged
        .split_whitespace()
        .skip_while(|a| *a != "-m")
        .nth(1)
        .unwrap();
    assert!(m_arg.contains("models"), "{m_arg}");
    assert_ne!(Path::new(m_arg), weights_dir.as_path());
    assert_eq!(
        fs::read_dir(e.config.data_dir.join("cache/upscale/.tmp"))
            .unwrap()
            .count(),
        0
    );

    // Case 2: models_dir WITH "models" in path + standard realesrgan binary name
    let mut f2 = Fixture::new();
    f2.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let models_dir = f2.root.path().join("my-models");
    fs::create_dir_all(&models_dir).unwrap();
    let good2 = f2.root.path().join("good-2x.png");
    fs::write(&good2, varied_png(128, 192, 44)).unwrap();
    let fake2 = standard_fake(f2.root.path(), &good2, "");
    let mut ucfg2 = UpscaleConfig::new(&fake2.bin);
    ucfg2.models_dir = Some(models_dir.clone());
    f2.config.upscale = Some(ucfg2);

    let e2 = f2.boot_scan().await;
    let u2 = format!("{}&upscale=1", e2.page0_url(e2.id("book.cbz")).await);
    let r2 = e2.gs(&u2, S::OK).await;
    assert_eq!(r2.headers["x-shuku-upscaled"], "1");
    let call = &fake2.invocations()[0];
    assert!(
        call.contains(&format!("-m {}", models_dir.display())),
        "{call}"
    );
    assert!(!call.contains("-z "), "{call}");
}

#[tokio::test]
async fn upscale_cache_max_mb_triggers_lru_eviction_and_reports_upscale_storage_metrics() {
    let mut f = Fixture::new();
    let orig = varied_png(64, 96, 51);
    f.zip("book.cbz", CompressionMethod::Stored, &[("01.png", &orig)]);
    let good_2x = f.root.path().join("good-2x.png");
    fs::write(&good_2x, varied_png(128, 192, 52)).unwrap();
    let fake = standard_fake(f.root.path(), &good_2x, "");
    f.config.upscale = Some(UpscaleConfig::new(&fake.bin));

    let e = f.boot_scan().await;
    let id = e.id("book.cbz");
    let cover_url = e.book(id).await["cover_url"].as_str().unwrap().to_owned();
    let url = e.page0_url(id).await;

    // Default upscale_cache_max_mb is 2048; validation rejects > 1_048_576
    assert_eq!(
        e.j("/api/admin/settings/server").await["upscale_cache_max_mb"],
        2048
    );
    e.ms(
        "PUT",
        "/api/admin/settings/server",
        json!({"upscale_cache_max_mb": 1_048_577}),
        S::BAD_REQUEST,
    )
    .await;

    // Create 1 normal thumbnail cache file (cache/images) + 1 upscaled cache file (cache/upscale)
    e.gs(&cover_url, S::OK).await;
    let up_url = format!("{url}&upscale=1");
    let up_resp = e.gs(&up_url, S::OK).await;
    assert_eq!(up_resp.headers["x-shuku-upscaled"], "1");
    let up_etag = up_resp.headers["etag"].to_str().unwrap().to_owned();

    // Verify storage metrics report upscale_cache_* separately alongside total cache_*
    let st = e.j("/api/admin/status").await;
    assert_eq!(st["storage"]["cache_files"], 2);
    assert_eq!(st["storage"]["upscale_cache_files"], 1);
    assert!(
        st["storage"]["cache_bytes"].as_u64().unwrap()
            > st["storage"]["upscale_cache_bytes"].as_u64().unwrap()
    );
    assert!(st["storage"]["upscale_cache_bytes"].as_u64().unwrap() > 0);

    // Locate the real upscaled cache file (~15 KiB) and age it to 600s ago
    let upscale_dir = e.config.data_dir.join("cache/upscale");
    let real_up_file = fs::read_dir(&upscale_dir)
        .unwrap()
        .map(Result::unwrap)
        .map(|entry| entry.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "jpg"))
        .unwrap();
    let now = SystemTime::now();
    fs::File::options()
        .write(true)
        .open(&real_up_file)
        .unwrap()
        .set_modified(now - Duration::from_secs(600))
        .unwrap();

    // Hit real_up_file via 304 Not Modified so touch_lru_if_stale refreshes its mtime to now
    e.gh(&up_url, &[("if-none-match", &up_etag)])
        .await
        .is(S::NOT_MODIFIED);

    // Seed two additional 550 KiB cached files (one stale, one newer) + a .tmp file
    let stale_file = upscale_dir.join("stale-old.jpg");
    let newer_file = upscale_dir.join("recent-new.jpg");
    fs::write(&stale_file, vec![1u8; 550 * 1024]).unwrap();
    fs::File::options()
        .write(true)
        .open(&stale_file)
        .unwrap()
        .set_modified(now - Duration::from_secs(400))
        .unwrap();
    fs::write(&newer_file, vec![2u8; 550 * 1024]).unwrap();
    fs::File::options()
        .write(true)
        .open(&newer_file)
        .unwrap()
        .set_modified(now - Duration::from_secs(10))
        .unwrap();
    let tmp_guard_file = upscale_dir.join(".tmp/keep.png");
    fs::write(&tmp_guard_file, vec![3u8; 200 * 1024]).unwrap();

    // Setting upscale_cache_max_mb = 0 disables eviction (keeps all 3 upscale files)
    e.set("server", json!({"upscale_cache_max_mb": 0})).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(stale_file.exists() && newer_file.exists() && real_up_file.exists());

    // Lowering upscale_cache_max_mb = 1 (1 MiB, 90% watermark = 943_718 B) triggers async LRU eviction:
    // total ~1115 KiB > 1024 KiB -> evicts only stale_file (550 KiB), leaving ~565 KiB <= 921 KiB
    e.set("server", json!({"upscale_cache_max_mb": 1})).await;
    let started = Instant::now();
    loop {
        if !stale_file.exists() {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "expected stale upscale cache file to be evicted by LRU"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Wait briefly for cache_usage invalidation to settle
    let mut final_st = e.j("/api/admin/status").await;
    while final_st["storage"]["upscale_cache_files"] != 2
        && started.elapsed() < Duration::from_secs(5)
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
        final_st = e.j("/api/admin/status").await;
    }
    assert!(!stale_file.exists());
    assert!(
        real_up_file.exists(),
        "recently 304-touched file must be kept"
    );
    assert!(newer_file.exists(), "newer file must be kept");
    assert!(tmp_guard_file.exists(), ".tmp files must never be evicted");
    assert_eq!(final_st["storage"]["upscale_cache_files"], 2);
    assert!(final_st["storage"]["upscale_cache_bytes"].as_u64().unwrap() <= 1024 * 1024 * 9 / 10);
}

#[tokio::test]
async fn upscale_supports_cpu_only_and_hybrid_gpu_cpu_pool_with_live_mode_switching() {
    let mut f = Fixture::new();
    let pages: Vec<(String, Vec<u8>)> = (0..4)
        .map(|i| (format!("{:02}.png", i + 1), varied_png(64, 96, 10 + i)))
        .collect();
    let refs: Vec<(&str, &[u8])> = pages
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    f.zip("book.cbz", CompressionMethod::Stored, &refs);

    let good = f.root.path().join("good-2x.png");
    fs::write(&good, varied_png(128, 192, 55)).unwrap();

    let gpu_dir = f.root.path().join("gpu-worker");
    let cpu_dir = f.root.path().join("cpu-worker");
    let gpu_models = gpu_dir.join("models");
    fs::create_dir_all(&gpu_models).unwrap();
    fs::create_dir_all(cpu_dir.join("models")).unwrap();

    let hybrid_barrier = f.root.path().join("hybrid.barrier");
    let gpu_arrived = f.root.path().join("gpu.arrived");
    let cpu_arrived = f.root.path().join("cpu.arrived");
    let hybrid_overlap = f.root.path().join("hybrid.overlap");
    let cpu_env_log = f.root.path().join("cpu.env");

    // Deterministic two-party rendezvous barrier (active only while `hybrid.barrier` exists):
    // both GPU and CPU workers must be inside their subprocess simultaneously before either exits.
    let gpu_fake = standard_fake(
        &gpu_dir,
        &good,
        &format!(
            r#"
if [ -f '{bar}' ]; then
    touch '{ga}'
    i=0
    while [ ! -f '{ca}' ] && [ "$i" -lt 500 ]; do
        sleep 0.01
        i=$((i + 1))
    done
    if [ -f '{ca}' ]; then
        echo "OVERLAP" >> '{ov}'
    fi
fi
"#,
            bar = hybrid_barrier.display(),
            ga = gpu_arrived.display(),
            ca = cpu_arrived.display(),
            ov = hybrid_overlap.display()
        ),
    );
    let cpu_fake = standard_fake(
        &cpu_dir,
        &good,
        &format!(
            r#"
printf 'OMP=%s GOMP=%s\n' "${{OMP_WAIT_POLICY:-}}" "${{GOMP_SPINCOUNT:-}}" >> '{env}'
if [ -f '{bar}' ]; then
    touch '{ca}'
    i=0
    while [ ! -f '{ga}' ] && [ "$i" -lt 500 ]; do
        sleep 0.01
        i=$((i + 1))
    done
    if [ -f '{ga}' ]; then
        echo "OVERLAP" >> '{ov}'
    fi
fi
"#,
            env = cpu_env_log.display(),
            bar = hybrid_barrier.display(),
            ca = cpu_arrived.display(),
            ga = gpu_arrived.display(),
            ov = hybrid_overlap.display()
        ),
    );

    let mut ucfg = UpscaleConfig::new_hybrid(&gpu_fake.bin, &cpu_fake.bin);
    ucfg.cpu_threads = 3;
    ucfg.cpu_tile = 192;
    f.config.upscale = Some(ucfg);
    let e = f.boot_scan().await;

    let list = e
        .j(&format!("/api/archives/{}/pages", e.id("book.cbz")))
        .await;
    let urls: Vec<String> = arr(&list, "pages")
        .iter()
        .map(|p| format!("{}&upscale=1", p["url"].as_str().unwrap()))
        .collect();

    // Default mode is GPU only (concurrency 1), both backends reported available
    let info = e.j("/api/info").await;
    assert_eq!(info["upscale"]["mode"], "gpu");
    assert_eq!(info["upscale"]["concurrency"], 1);
    assert_eq!(info["upscale"]["gpu_available"], true);
    assert_eq!(info["upscale"]["cpu_available"], true);
    let st = e.j("/api/admin/status").await;
    assert_eq!(st["upscale"]["mode"], "gpu");
    assert_eq!(st["upscale"]["cpu_threads"], 3);

    // Page 0 runs strictly on GPU
    let r0 = e.gs(&urls[0], S::OK).await;
    assert_eq!(r0.headers["x-shuku-upscaled"], "1");
    assert_eq!(gpu_fake.invocations().len(), 1);
    assert_eq!(cpu_fake.invocations().len(), 0);

    // Live switch to CPU-only mode via admin settings (no restart)
    e.set("server", json!({"upscale_mode": "cpu"})).await;
    let info_cpu = e.j("/api/info").await;
    assert_eq!(info_cpu["upscale"]["mode"], "cpu");
    assert_eq!(info_cpu["upscale"]["concurrency"], 1);

    let r1 = e.gs(&urls[1], S::OK).await;
    assert_eq!(r1.headers["x-shuku-upscaled"], "1");
    assert_eq!(gpu_fake.invocations().len(), 1);
    assert_eq!(cpu_fake.invocations().len(), 1);
    let cpu_args = &cpu_fake.invocations()[0];
    // Hybrid mode must use the GPU package's models before the CPU defaults.
    assert!(cpu_args.contains(&format!("-m {}", gpu_models.display())));
    assert!(
        cpu_args.contains("-t 192"),
        "expected cpu_tile 192: {cpu_args}"
    );
    assert!(
        cpu_args.contains("-j 3"),
        "expected cpu_threads 3: {cpu_args}"
    );
    let env_text = fs::read_to_string(&cpu_env_log).unwrap();
    assert!(env_text.contains("OMP= GOMP=5000"), "env: {env_text}");

    // Live switch to Hybrid mode -> concurrency 2 -> pages 2 and 3 run simultaneously on GPU + CPU
    e.set("server", json!({"upscale_mode": "hybrid"})).await;
    let info_hyb = e.j("/api/info").await;
    assert_eq!(info_hyb["upscale"]["mode"], "hybrid");
    assert_eq!(info_hyb["upscale"]["concurrency"], 2);

    fs::write(&hybrid_barrier, b"1").unwrap();
    let (r2, r3) = tokio::join!(e.gs(&urls[2], S::OK), e.gs(&urls[3], S::OK));
    assert_eq!(r2.headers["x-shuku-upscaled"], "1");
    assert_eq!(r3.headers["x-shuku-upscaled"], "1");
    assert_eq!(gpu_fake.invocations().len(), 2);
    assert_eq!(cpu_fake.invocations().len(), 2);
    assert!(
        hybrid_overlap.exists(),
        "expected GPU and CPU workers to overlap in hybrid mode"
    );
    assert!(!gpu_fake.had_concurrency_violation());
    assert!(!cpu_fake.had_concurrency_violation());

    // CPU-only server configuration degrades effective_mode to cpu and rejects gpu/hybrid switch
    let mut f_cpu = Fixture::new();
    f_cpu.zip(
        "book.cbz",
        CompressionMethod::Stored,
        &[("01.png", &pages[0].1)],
    );
    let good_cpu = f_cpu.root.path().join("good-cpu.png");
    fs::write(&good_cpu, varied_png(128, 192, 66)).unwrap();
    let cpu_only_fake = standard_fake(f_cpu.root.path(), &good_cpu, "");
    f_cpu.config.upscale = Some(UpscaleConfig::new_cpu(&cpu_only_fake.bin));
    let e_cpu = f_cpu.boot_scan().await;

    let cpu_info = e_cpu.j("/api/info").await;
    assert_eq!(cpu_info["upscale"]["enabled"], true);
    assert_eq!(cpu_info["upscale"]["mode"], "cpu");
    assert_eq!(cpu_info["upscale"]["concurrency"], 1);
    assert_eq!(cpu_info["upscale"]["gpu_available"], false);
    assert_eq!(cpu_info["upscale"]["cpu_available"], true);

    e_cpu
        .ms(
            "PUT",
            "/api/admin/settings/server",
            json!({"upscale_mode": "gpu"}),
            S::BAD_REQUEST,
        )
        .await;
    e_cpu
        .ms(
            "PUT",
            "/api/admin/settings/server",
            json!({"upscale_mode": "hybrid"}),
            S::BAD_REQUEST,
        )
        .await;

    let u_cpu = format!("{}&upscale=1", e_cpu.page0_url(e_cpu.id("book.cbz")).await);
    let r_cpu = e_cpu.gs(&u_cpu, S::OK).await;
    assert_eq!(r_cpu.headers["x-shuku-upscaled"], "1");
    assert_eq!(cpu_only_fake.invocations().len(), 1);
}

fn vp8x_webp(w: u32, h: u32, flags: u8) -> Vec<u8> {
    let mut b = Vec::with_capacity(44);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&36_u32.to_le_bytes());
    b.extend_from_slice(b"WEBPVP8X");
    b.extend_from_slice(&10_u32.to_le_bytes());
    b.push(flags);
    b.extend_from_slice(&[0, 0, 0]);
    let (wm1, hm1) = (w - 1, h - 1);
    b.extend_from_slice(&[wm1 as u8, (wm1 >> 8) as u8, (wm1 >> 16) as u8]);
    b.extend_from_slice(&[hm1 as u8, (hm1 >> 8) as u8, (hm1 >> 16) as u8]);
    b.extend_from_slice(b"ANIM");
    b.extend_from_slice(&6_u32.to_le_bytes());
    b.extend_from_slice(&[0; 6]);
    b
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upscale_scans_animated_webp_and_never_blocks_behind_busy_worker() {
    let mut f = Fixture::new();
    let static_p0 = varied_png(64, 96, 12);
    let anim_p1 = vp8x_webp(400, 600, 0x02);
    let static_p2 = varied_png(64, 96, 34);
    let anim_p3 = vp8x_webp(400, 600, 0x02);
    f.zip(
        "anim.cbz",
        CompressionMethod::Stored,
        &[
            ("01.png", &static_p0),
            ("02.webp", &anim_p1),
            ("03.png", &static_p2),
            ("04.webp", &anim_p3),
        ],
    );

    let good = f.root.path().join("good-2x.png");
    fs::write(&good, varied_png(128, 192, 77)).unwrap();
    let started_marker = f.root.path().join("worker-busy.marker");
    let fake = standard_fake(
        f.root.path(),
        &good,
        &format!("touch '{}'\nsleep 1.2\n", started_marker.display()),
    );
    f.config.upscale = Some(UpscaleConfig::new(&fake.bin));

    let e = f.boot_scan().await;
    let id = e.id("anim.cbz");

    // 1. Freshly scanned archive sets `animated: true` on animated WebP pages in `/api/archives/{id}/pages`.
    let pages_json = e.pages(id).await;
    let page_arr = arr(&pages_json, "pages");
    assert_eq!(page_arr[0]["animated"], false);
    assert_eq!(page_arr[1]["animated"], true);
    assert_eq!(page_arr[2]["animated"], false);
    assert_eq!(page_arr[3]["animated"], true);

    let u0 = format!("{}&upscale=1", page_arr[0]["url"].as_str().unwrap());
    let u1 = format!("{}&upscale=1", page_arr[1]["url"].as_str().unwrap());
    let u2 = format!("{}&upscale=1", page_arr[2]["url"].as_str().unwrap());
    let u3 = format!("{}&upscale=1", page_arr[3]["url"].as_str().unwrap());

    // Scanned animated WebP skips immediately without invoking the upscaler.
    let r_scanned = e.gs(&u1, S::OK).await;
    assert_eq!(r_scanned.headers["x-shuku-upscaled"], "skipped");
    assert_eq!(r_scanned.headers["content-type"], "image/webp");
    assert_eq!(r_scanned.bytes, anim_p1);
    assert!(fake.invocations().is_empty());

    // 2. Simulate an un-rescanned legacy DB archive (`page_list.animated = NULL` -> `animated: false` in DB),
    //    hold the ONLY GPU Semaphore(1) slot with slow static page 0, and verify that concurrent `?upscale=1`
    //    requests for animated WebP pages return immediately WITHOUT queuing behind the busy worker!
    e.sql_batch("UPDATE page_list SET animated = NULL;");
    let legacy_pages = e.pages(id).await;
    assert_eq!(arr(&legacy_pages, "pages")[3]["animated"], false);

    let slow_task = tokio::spawn({
        let e_url = u0.clone();
        let router = e.router.clone();
        async move {
            let req = axum::http::Request::builder()
                .uri(&e_url)
                .body(axum::body::Body::empty())
                .unwrap();
            let resp = tower::ServiceExt::oneshot(router, req).await.unwrap();
            let status = resp.status();
            let upscaled = resp
                .headers()
                .get("x-shuku-upscaled")
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            (status, upscaled)
        }
    });

    // Wait until static page 0 is actively inside the fake GPU subprocess holding Semaphore(1).
    let wait_start = Instant::now();
    while !started_marker.exists() {
        assert!(
            wait_start.elapsed() < Duration::from_secs(5),
            "slow static upscale never acquired worker slot"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Fire two concurrent `?upscale=1` requests for legacy un-rescanned animated WebP page 3
    // while the ONLY worker permit is held by page 0 (sleeping 1.2s).
    let anim_start = Instant::now();
    let (r_legacy_a, r_legacy_b) = tokio::join!(e.gs(&u3, S::OK), e.gs(&u3, S::OK));
    let anim_elapsed = anim_start.elapsed();
    assert!(
        anim_elapsed < Duration::from_millis(500),
        "legacy animated WebP blocked behind busy static upscale worker ({anim_elapsed:?})"
    );
    for r in [&r_legacy_a, &r_legacy_b] {
        assert_eq!(r.headers["x-shuku-upscaled"], "skipped");
        assert_eq!(r.headers["content-type"], "image/webp");
        assert_eq!(r.bytes, anim_p3);
    }

    // Also verify page 1 (now also `animated = 0` in DB) skips immediately while page 0 is still busy.
    let anim1_start = Instant::now();
    let r_legacy_p1 = e.gs(&u1, S::OK).await;
    let anim1_elapsed = anim1_start.elapsed();
    assert!(
        anim1_elapsed < Duration::from_millis(500),
        "legacy animated WebP p1 blocked behind busy worker ({anim1_elapsed:?})"
    );
    assert_eq!(r_legacy_p1.headers["x-shuku-upscaled"], "skipped");
    assert_eq!(r_legacy_p1.bytes, anim_p1);

    // Static page 0 finishes normally and was the ONLY subprocess invocation.
    let (slow_status, slow_hdr) = slow_task.await.unwrap();
    assert_eq!(slow_status, S::OK);
    assert_eq!(slow_hdr.as_deref(), Some("1"));
    assert_eq!(fake.invocations().len(), 1);
    assert!(!fake.had_concurrency_violation());

    // Sanity check: static page 2 still upscales normally and hits warm cache on second request.
    let r_p2 = e.gs(&u2, S::OK).await;
    assert_eq!(r_p2.headers["x-shuku-upscaled"], "1");
    assert_eq!(fake.invocations().len(), 2);
    let r_p2_warm = e.gs(&u2, S::OK).await;
    assert_eq!(r_p2_warm.headers["x-shuku-upscaled"], "1");
    assert_eq!(r_p2_warm.headers["server-timing"], "shuku-upscaled;desc=1");
    assert_eq!(r_p2_warm.bytes, r_p2.bytes);
    assert_eq!(fake.invocations().len(), 2);
}

fn animated_gif(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = GifEncoder::new(&mut out);
    for shade in [20, 220] {
        let img = RgbaImage::from_pixel(w, h, Rgba([shade, 40, 80, 255]));
        enc.encode_frame(Frame::from_parts(
            img,
            0,
            0,
            Delay::from_numer_denom_ms(100, 1),
        ))
        .unwrap();
    }
    drop(enc);
    out
}

async fn wait_for_page_animated(e: &Env, id: i64, page_index: usize) -> serde_json::Value {
    let started = Instant::now();
    loop {
        let pages = e.pages(id).await;
        if arr(&pages, "pages")[page_index]["animated"] == true {
            return pages;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timed out waiting for page {page_index} animated bitmap self-heal: {pages}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_animated_pages_self_heal_preserve_revision_and_handle_w_with_upscale() {
    let mut f = Fixture::new();
    let static_p0 = varied_png(64, 96, 15);
    let gif_p1 = animated_gif(800, 600);
    let webp_p2 = vp8x_webp(800, 600, 0x02);
    let static_p3 = varied_png(64, 96, 42);
    f.zip(
        "legacy-anim.cbz",
        CompressionMethod::Stored,
        &[
            ("01.png", &static_p0),
            ("02.gif", &gif_p1),
            ("03.webp", &webp_p2),
            ("04.png", &static_p3),
        ],
    );

    let good = f.root.path().join("good-2x.png");
    fs::write(&good, varied_png(128, 192, 88)).unwrap();
    let fake = standard_fake(f.root.path(), &good, "");
    f.config.upscale = Some(UpscaleConfig::new(&fake.bin));

    let e = f.boot_scan().await;
    assert_eq!(e.hash().await.hashed, 1);
    let id = e.id("legacy-anim.cbz");
    assert_eq!(e.arch("legacy-anim.cbz").image_revision, 0);

    let initial_pages = e.pages(id).await;
    let initial_arr = arr(&initial_pages, "pages");
    assert_eq!(initial_arr[0]["animated"], false);
    assert_eq!(initial_arr[1]["animated"], true);
    assert_eq!(initial_arr[2]["animated"], true);
    assert_eq!(initial_arr[3]["animated"], false);

    let u0 = format!("{}&upscale=1", initial_arr[0]["url"].as_str().unwrap());
    let u1_w = format!(
        "{}&w=720&upscale=1",
        initial_arr[1]["url"].as_str().unwrap()
    );
    let u2 = format!("{}&upscale=1", initial_arr[2]["url"].as_str().unwrap());

    // 1. Scanned animated GIF with BOTH ?w=720&upscale=1 returns original bytes + skipped headers.
    let r_scanned_w = e.gs(&u1_w, S::OK).await;
    assert_eq!(r_scanned_w.headers["x-shuku-upscaled"], "skipped");
    assert_eq!(
        r_scanned_w.headers["server-timing"],
        "shuku-upscaled;desc=skipped"
    );
    assert_eq!(r_scanned_w.headers["content-type"], "image/gif");
    assert_eq!(r_scanned_w.bytes, gif_p1);
    assert!(fake.invocations().is_empty());

    // Warm static page 0 upscale cache so we can also prove revision & cache survive healing & rescan.
    let r_static = e.gs(&u0, S::OK).await;
    assert_eq!(r_static.headers["x-shuku-upscaled"], "1");
    assert_eq!(r_static.headers["server-timing"], "shuku-upscaled;desc=1");
    let etag0 = r_static.headers["etag"].to_str().unwrap().to_owned();
    let r_static_304 = e
        .gh(&u0, &[("if-none-match", &etag0)])
        .await
        .is(S::NOT_MODIFIED);
    assert_eq!(r_static_304.headers["x-shuku-upscaled"], "1");
    assert_eq!(
        r_static_304.headers["server-timing"],
        "shuku-upscaled;desc=1"
    );
    assert_eq!(fake.invocations().len(), 1);

    // 2. Simulate pre-migration-023 legacy book (`page_list.animated = NULL`):
    //    `?w=720&upscale=1` on GIF returns original bytes + skipped headers, asynchronously heals
    //    `page_list.animated` in SQLite without bumping `image_revision`, and deduplicates bursts.
    e.sql_batch("UPDATE page_list SET animated = NULL;");
    let legacy_before = e.pages(id).await;
    assert_eq!(arr(&legacy_before, "pages")[1]["animated"], false);
    assert_eq!(arr(&legacy_before, "pages")[2]["animated"], false);

    let (r_gif_a, r_gif_b) = tokio::join!(e.gs(&u1_w, S::OK), e.gs(&u1_w, S::OK));
    for r in [&r_gif_a, &r_gif_b] {
        assert_eq!(r.headers["x-shuku-upscaled"], "skipped");
        assert_eq!(r.headers["server-timing"], "shuku-upscaled;desc=skipped");
        assert_eq!(r.headers["content-type"], "image/gif");
        assert_eq!(r.bytes, gif_p1);
    }

    let healed_after_p1 = wait_for_page_animated(&e, id, 1).await;
    assert_eq!(arr(&healed_after_p1, "pages")[0]["animated"], false);
    assert_eq!(arr(&healed_after_p1, "pages")[1]["animated"], true);
    assert_eq!(arr(&healed_after_p1, "pages")[2]["animated"], false);
    assert_eq!(arr(&healed_after_p1, "pages")[3]["animated"], false);
    assert_eq!(e.arch("legacy-anim.cbz").image_revision, 0);

    // Request animated WebP page 2 as well -> heals bit 2 while preserving bit 1 & revision 0.
    let r_webp = e.gs(&u2, S::OK).await;
    assert_eq!(r_webp.headers["x-shuku-upscaled"], "skipped");
    assert_eq!(
        r_webp.headers["server-timing"],
        "shuku-upscaled;desc=skipped"
    );
    assert_eq!(r_webp.headers["content-type"], "image/webp");
    assert_eq!(r_webp.bytes, webp_p2);

    let healed_after_p2 = wait_for_page_animated(&e, id, 2).await;
    assert_eq!(arr(&healed_after_p2, "pages")[1]["animated"], true);
    assert_eq!(arr(&healed_after_p2, "pages")[2]["animated"], true);
    assert_eq!(e.arch("legacy-anim.cbz").image_revision, 0);
    assert_eq!(fake.invocations().len(), 1);
    assert!(
        !e.config.data_dir.join("cache/images").exists()
            || fs::read_dir(e.config.data_dir.join("cache/images"))
                .unwrap()
                .count()
                == 0,
        "animated ?w=720&upscale=1 must not write JPEG resize cache files"
    );

    // 3. Rescanning unchanged content with touched mtime transitions `animated` NULL -> non-NULL
    //    WITHOUT bumping `image_revision` or invalidating static page upscale caches.
    e.sql_batch("UPDATE page_list SET animated = NULL;");
    assert_eq!(arr(&e.pages(id).await, "pages")[1]["animated"], false);
    e.set_mtime("legacy-anim.cbz", 1_700_000_123);
    let report = e.scan().await;
    assert_eq!(report.updated, 1);
    assert_eq!(e.arch("legacy-anim.cbz").image_revision, 0);

    let rescanned_pages = e.pages(id).await;
    let rescanned_arr = arr(&rescanned_pages, "pages");
    assert_eq!(rescanned_arr[0]["animated"], false);
    assert_eq!(rescanned_arr[1]["animated"], true);
    assert_eq!(rescanned_arr[2]["animated"], true);
    assert_eq!(rescanned_arr[3]["animated"], false);
    assert_eq!(rescanned_arr[0]["url"], initial_arr[0]["url"]);

    // Existing static page 0 upscale cache is still a warm hit (zero extra upscaler runs).
    let r_still_warm = e.gs(&u0, S::OK).await;
    assert_eq!(r_still_warm.headers["x-shuku-upscaled"], "1");
    assert_eq!(r_still_warm.bytes, r_static.bytes);
    assert_eq!(fake.invocations().len(), 1);
}
