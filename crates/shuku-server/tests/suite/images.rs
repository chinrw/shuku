use super::{Env, Fixture, arr, restarted};
use axum::http::StatusCode as S;
use image::{
    Delay, DynamicImage, Frame, GenericImageView, ImageEncoder, ImageFormat, Rgb, RgbImage, Rgba,
    RgbaImage,
    codecs::{gif::GifEncoder, jpeg::JpegEncoder},
};
use std::{
    fs::{self, File},
    io::{Cursor, Write},
    time::{Duration, UNIX_EPOCH},
};
use zip::CompressionMethod;
use zune_core::{bit_depth::BitDepth, colorspace::ColorSpace, options::EncoderOptions};

fn dims(b: &[u8]) -> (u32, u32) {
    image::load_from_memory(b).unwrap().dimensions()
}
async fn check_jpeg(e: &Env, uri: &str, exp: (u32, u32)) -> super::Resp {
    let r = e.gs(uri, S::OK).await;
    assert_eq!(r.headers["content-type"], "image/jpeg");
    assert_eq!(dims(&r.bytes), exp);
    r
}
async fn gh_inm(e: &Env, uri: &str, inm: &str, st: S) -> super::Resp {
    e.gh(uri, &[("if-none-match", inm)]).await.is(st)
}
async fn check_inm(e: &Env, uri: &str, r: &super::Resp, st: S) {
    gh_inm(e, uri, r.headers["etag"].to_str().unwrap(), st).await;
}
async fn boot_zip_item0(entry: &str, bytes: &[u8]) -> (Env, serde_json::Value) {
    let f = Fixture::new();
    f.zip("book.cbz", CompressionMethod::Stored, &[(entry, bytes)]);
    let e = f.boot().await;
    assert_eq!(e.scan().await.added, 1, "{entry}");
    let item = e.search("").await["items"][0].clone();
    (e, item)
}

#[tokio::test]
async fn every_archive_image_format_has_original_and_jpeg_variants() {
    let source = DynamicImage::ImageRgb8(RgbImage::from_pixel(32, 48, Rgb([120, 60, 30])));
    for (ext, format, mime) in [
        ("jpg", Some(ImageFormat::Jpeg), "image/jpeg"),
        ("jpeg", Some(ImageFormat::Jpeg), "image/jpeg"),
        ("png", Some(ImageFormat::Png), "image/png"),
        ("gif", Some(ImageFormat::Gif), "image/gif"),
        ("webp", Some(ImageFormat::WebP), "image/webp"),
        ("avif", Some(ImageFormat::Avif), "image/avif"),
        ("jxl", None, "image/jxl"),
        ("bmp", Some(ImageFormat::Bmp), "image/bmp"),
    ] {
        let mut bytes = Cursor::new(Vec::new());
        if let Some(format) = format {
            source.write_to(&mut bytes, format).unwrap();
        } else {
            let opt = EncoderOptions::new(32, 48, ColorSpace::RGB, BitDepth::Eight);
            zune_jpegxl::JxlSimpleEncoder::new(source.as_bytes(), opt)
                .encode(bytes.get_mut())
                .unwrap();
        }
        let bytes = bytes.into_inner();
        let (e, item) = boot_zip_item0(&format!("1.{ext}"), &bytes).await;
        let u = e.page0_url(item["id"].as_i64().unwrap()).await;
        let r = e.gs(&u, S::OK).await;
        assert_eq!(r.headers["content-type"], mime);
        assert_eq!(r.bytes, bytes);
        check_jpeg(&e, item["cover_url"].as_str().unwrap(), (32, 48)).await;
    }
}

#[tokio::test]
async fn folder_images_still_check_other_pages_before_cache_hits_and_304() {
    let f = Fixture::new();
    let png = Fixture::png_bytes(30, 40);
    f.folder("book", &[("1.png", &png), ("2.png", &png)]);
    let e = f.boot_scan().await;
    let pages = e.pages(e.id("book")).await;
    let url = pages["pages"][0]["url"].as_str().unwrap();
    let thumb = pages["pages"][0]["thumbnail_url"].as_str().unwrap();
    let cached = e.gs(thumb, S::OK).await;
    check_inm(&e, thumb, &cached, S::NOT_MODIFIED).await;
    assert_eq!(e.gs(url, S::OK).await.bytes, png);

    // 只改第二页的修改时间，目录本身和第一页不变。
    File::open(e.p("book/2.png"))
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(123))
        .unwrap();
    e.gs(url, S::CONFLICT).await;
    e.gs(thumb, S::CONFLICT).await;
    check_inm(&e, thumb, &cached, S::CONFLICT).await;
}

#[tokio::test]
async fn originals_resizing_singleflight_cache_and_conditional_requests() {
    let f = Fixture::new();
    let original = f.archive("book.cbz", 1600, 2400);
    let e = f.boot_scan().await;
    let item = &e.search("").await["items"][0];
    let id = item["id"].as_i64().unwrap();
    let listing = e.pages(id).await;
    let url = listing["pages"][0]["url"].as_str().unwrap();

    for page in arr(&listing, "pages") {
        let p_url = page["url"].as_str().unwrap();
        let r = e.gs(p_url, S::OK).await;
        assert_eq!(r.bytes, original);
        assert_eq!(r.headers["content-type"], "image/png");
        let cc = "public, max-age=31536000, immutable";
        assert_eq!(r.headers["cache-control"], cc);
        let etag = r.headers["etag"].to_str().unwrap();
        for cond in [etag.to_string(), format!("\"other\", W/{etag}"), "*".into()] {
            let r304 = gh_inm(&e, p_url, &cond, S::NOT_MODIFIED).await;
            assert!(
                r304.bytes.is_empty()
                    && r304.headers["etag"] == etag
                    && r304.headers["cache-control"] == cc
            );
        }
    }

    let original_etag = e.g(url).await.headers["etag"].clone();
    let small_url = format!("{url}&w=720");
    let small = check_jpeg(&e, &small_url, (720, 1080)).await;
    assert_ne!(small.headers["etag"], original_etag);
    check_inm(&e, &small_url, &small, S::NOT_MODIFIED).await;

    let full = e.g(&format!("{url}&w=2160")).await;
    assert_eq!(full.bytes, original);
    assert_eq!(full.headers["content-type"], "image/png");
    assert_eq!(full.headers["etag"], original_etag);

    let cover_url = item["cover_url"].as_str().unwrap();
    let cover = check_jpeg(&e, cover_url, (500, 750)).await;
    check_inm(&e, cover_url, &cover, S::NOT_MODIFIED).await;

    let cached_jpgs = || {
        walkdir::WalkDir::new(&e.config.data_dir)
            .into_iter()
            .map(Result::unwrap)
            .filter(|x| x.path().extension().is_some_and(|ext| ext == "jpg"))
            .map(|x| x.into_path())
            .collect::<Vec<_>>()
    };
    let cache = cached_jpgs();
    assert_eq!(cache.len(), 2);
    let mtimes: Vec<_> = cache
        .iter()
        .map(|p| fs::metadata(p).unwrap().modified().unwrap())
        .collect();
    let cold_url = format!("{url}&w=1440");
    let (a, b) = tokio::join!(e.g(&cold_url), e.g(&cold_url));
    assert_eq!((a.status, b.status), (S::OK, S::OK));
    assert_eq!(
        (
            a.headers["content-type"].to_str().unwrap(),
            dims(&a.bytes),
            &a.bytes
        ),
        ("image/jpeg", (1440, 2160), &b.bytes)
    );
    assert_eq!(cached_jpgs().len(), 3);
    let after: Vec<_> = cache
        .iter()
        .map(|p| fs::metadata(p).unwrap().modified().unwrap())
        .collect();
    assert_eq!(mtimes, after);

    for (uri, st) in [
        (format!("{url}&w=0"), S::BAD_REQUEST),
        (format!("{url}&w=400"), S::BAD_REQUEST),
        (format!("{url}&w=-1"), S::BAD_REQUEST),
        (format!("/api/archives/{id}/pages/0"), S::BAD_REQUEST),
        (format!("/api/archives/{id}/pages/0?v=stale"), S::NOT_FOUND),
        (url.replace("/pages/0", "/pages/2"), S::NOT_FOUND),
        (url.replace("/pages/0", "/pages/-1"), S::BAD_REQUEST),
    ] {
        assert!(
            e.gs(&uri, st).await.parse_json()["error"].is_string(),
            "{uri}"
        );
    }

    e.archive("book.cbz", 900, 1300);
    e.gs(url, S::CONFLICT).await;
    e.scan().await;
    e.gs(url, S::NOT_FOUND).await;
    assert_ne!(e.page0_url(id).await, url);
}

#[tokio::test]
async fn prop_image_versions_never_reuse_an_old_sample_after_a_rescan() {
    for zipped in [false, true] {
        let e = Fixture::new().boot().await;
        let name = if zipped { "book.cbz" } else { "book" };
        let mut seen: Vec<(String, String, super::Resp)> = Vec::new();
        let mut hashes = Vec::new();
        // A → B → A′ → A″：既要防止跨代回到首尾相同的内容，也要发现连续的等长中段替换。
        for (i, (edge, center)) in [(128, 0), (64, 64), (128, 255), (128, 128)]
            .into_iter()
            .enumerate()
        {
            let pixels = RgbImage::from_fn(800, 128, |_, y| {
                Rgb([if (48..80).contains(&y) { center } else { edge }; 3])
            });
            let mut bmp = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(pixels)
                .write_to(&mut bmp, ImageFormat::Bmp)
                .unwrap();
            let bytes = bmp.into_inner();
            let file = if zipped {
                // 首尾样本之外还要容纳两个文件头里的 CRC32。
                let mut z = zip::ZipWriter::new(File::create(e.p(name)).unwrap());
                let opt = zip::write::SimpleFileOptions::default()
                    .compression_method(CompressionMethod::Stored);
                z.start_file("pad.bin", opt).unwrap();
                z.write_all(&vec![edge; 96 * 1024]).unwrap();
                z.start_file("1.bmp", opt).unwrap();
                z.write_all(&bytes).unwrap();
                z.set_comment("a".repeat(65535)).unwrap();
                z.finish().unwrap();
                name
            } else {
                e.folder(name, &[("1.bmp", &bytes)]);
                "book/1.bmp"
            };
            e.set_mtime(file, 1_700_000_000 + i as u64);
            if let Some((_, cover, resp)) = seen.last() {
                check_inm(&e, cover, resp, S::CONFLICT).await;
            }
            let report = e.scan().await;
            assert_eq!(report.added + report.updated, 1);
            let book = e.arch(name);
            hashes.push(book.metadata.quick_hash);
            let page = e.page0_url(book.id).await;
            let cover = e.book(book.id).await["cover_url"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_eq!(e.search("").await["items"][0]["cover_url"], cover);
            assert_eq!(e.gs(&page, S::OK).await.bytes, bytes);
            let thumbnail = e.gs(&cover, S::OK).await;
            for (old_page, old_cover, old) in &seen {
                e.gs(old_page, S::NOT_FOUND).await;
                check_inm(&e, old_cover, old, S::NOT_FOUND).await;
                check_inm(&e, &cover, old, S::OK).await;
            }
            for jpeg in [&thumbnail, &e.gs(&format!("{page}&w=720"), S::OK).await] {
                let im = image::load_from_memory(&jpeg.bytes).unwrap();
                let pixel = im.get_pixel(im.width() / 2, im.height() / 2)[0];
                assert!(pixel.abs_diff(center) <= 2);
            }
            seen.push((page, cover, thumbnail));
            assert_eq!(e.hash().await.hashed, 1);
        }
        assert_ne!(hashes[0], hashes[1]);
        assert_eq!(hashes[0], hashes[2]);
        assert_eq!(hashes[2], hashes[3]);
        // 重启及完整指纹已核实的纯移动不应造成缓存失效。
        let e = restarted(e).await;
        let id = e.id(name);
        e.mv(name, if zipped { "moved.cbz" } else { "moved" });
        assert_eq!(e.scan().await.moved, 1);
        let (page, cover, thumbnail) = seen.pop().unwrap();
        assert_eq!(e.page0_url(id).await, page);
        check_inm(&e, &cover, &thumbnail, S::NOT_MODIFIED).await;
    }
}

#[tokio::test]
async fn merged_image_links_track_only_the_verified_version_through_redirects() {
    let f = Fixture::new();
    f.archive("a.cbz", 16, 24);
    for path in ["b.cbz", "c.cbz", "d.cbz"] {
        f.cp("a.cbz", path);
    }
    let e = f.boot_scan().await;
    e.sql_batch("UPDATE archive SET auto_copy = 0");
    let [a, b, c, d] = ["a.cbz", "b.cbz", "c.cbz", "d.cbz"].map(|p| e.id(p));
    let original_b = e.page0_url(b).await;
    e.set_mtime("b.cbz", 1_700_000_000);
    e.scan().await;
    e.hash().await;
    let hash = shuku_archive::content_hash(e.p("a.cbz")).unwrap();
    let old = format!("{}&w=720", e.page0_url(a).await);
    for (source, target) in [(a, b), (b, c)] {
        let body = serde_json::json!({"keep": target, "others": [source], "hash": hash});
        e.post("/api/admin/duplicates/merge", body).await;
        let redirected = e.gs(&old, S::TEMPORARY_REDIRECT).await;
        let expected = format!("{}&w=720", e.page0_url(target).await);
        assert_eq!(redirected.headers["location"], expected);
        e.gs(&expected, S::OK).await;
    }
    e.gs(&original_b, S::NOT_FOUND).await;
    // 模拟目标书重建页面清单后又归并到另一条第 0 代记录。已过期的图片不能复活。
    e.sql_exec_i64(
        "UPDATE archive SET image_revision=image_revision+1 WHERE id=?1",
        c,
    );
    e.gs(&old, S::NOT_FOUND).await;
    let body = serde_json::json!({"keep": d, "others": [c], "hash": hash});
    e.post("/api/admin/duplicates/merge", body).await;
    e.gs(&old, S::NOT_FOUND).await;
    e.gs(&format!("/api/archives/{a}/pages"), S::TEMPORARY_REDIRECT)
        .await;
}

#[tokio::test]
async fn same_second_equal_length_zip_small_cover_and_page_thumbnails() {
    for legacy in [false, true] {
        let f = Fixture::new();
        let path = f.p("book.cbz");
        let replace = |f: &Fixture, color, millis: u64| {
            let mut px = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(RgbImage::from_pixel(2, 1, Rgb(color)))
                .write_to(&mut px, ImageFormat::Bmp)
                .unwrap();
            f.zip(
                "book.cbz",
                CompressionMethod::Stored,
                &[("1.bmp", px.get_ref())],
            );
            let t = UNIX_EPOCH + Duration::from_millis(1_700_000_000_000 + millis);
            File::open(f.p("book.cbz"))
                .unwrap()
                .set_modified(t)
                .unwrap();
            px.into_inner()
        };
        let first = replace(&f, [255, 0, 0], 100);
        let size = path.metadata().unwrap().len();
        let e = f.boot().await;
        e.scan().await;
        let item = &e.search("").await["items"][0];
        let id = item["id"].as_i64().unwrap();
        let (page, cover) = (e.page0_url(id).await, item["cover_url"].as_str().unwrap());
        assert_eq!(e.g(&page).await.bytes, first);
        let cover_r = e.gs(cover, S::OK).await;
        if legacy {
            e.store().write(|w| w.set_copy_stamp(id, None)).unwrap();
            assert_eq!(e.g(&page).await.bytes, first);
            assert_eq!(e.scan().await.unchanged, 1);
        }
        let second = replace(&e, [0, 0, 255], 800);
        assert_eq!(path.metadata().unwrap().len(), size);
        e.gs(&page, S::CONFLICT).await;
        e.gs(cover, S::CONFLICT).await;
        check_inm(&e, cover, &cover_r, S::CONFLICT).await;
        assert_eq!((e.scan().await.updated, e.scan().await.unchanged), (1, 1));
        e.gs(&page, S::NOT_FOUND).await;
        assert_eq!(e.g(&e.page0_url(id).await).await.bytes, second);
    }

    // 小封面不放大；分页缩略图 500 宽并共享封面缓存
    let f2 = Fixture::new();
    f2.archive("small.cbz", 20, 30);
    let e2 = f2.boot_scan().await;
    let scover = e2.search("").await["items"][0]["cover_url"]
        .as_str()
        .unwrap()
        .to_owned();
    check_jpeg(&e2, &scover, (20, 30)).await;

    let f3 = Fixture::new();
    f3.archive("book.cbz", 900, 1200);
    let e3 = f3.boot_scan().await;
    let item = &e3.search("").await["items"][0];
    let listing = e3.pages(item["id"].as_i64().unwrap()).await;
    let mut etags = Vec::new();
    for p in arr(&listing, "pages") {
        let r = check_jpeg(&e3, p["thumbnail_url"].as_str().unwrap(), (500, 666)).await;
        etags.push(r.headers["etag"].clone());
    }
    assert_ne!(etags[0], etags[1]);
    assert_eq!(
        e3.g(item["cover_url"].as_str().unwrap()).await.headers["etag"],
        etags[0]
    );
    let missing = listing["pages"][0]["thumbnail_url"]
        .as_str()
        .unwrap()
        .replace("/pages/0/", "/pages/2/");
    e3.gs(&missing, S::NOT_FOUND).await;
}

#[tokio::test]
async fn download_range_pixel_limit_animated_gif_and_exif() {
    let (e, ids) = Env::scanned(&["作品/第1卷.cbz"]).await;
    let original = fs::read(e.p("作品/第1卷.cbz")).unwrap();
    let uri = format!("/api/archives/{}/file", ids[0]);
    let r = e.gs(&uri, S::OK).await;
    assert_eq!(r.bytes, original);
    assert_eq!(r.headers["content-type"], "application/octet-stream");
    assert_eq!(
        r.headers["content-disposition"],
        "attachment; filename=\"_1_.cbz\"; filename*=UTF-8''%E7%AC%AC1%E5%8D%B7.cbz"
    );

    let part = e
        .gh(&uri, &[("range", "bytes=0-9")])
        .await
        .is(S::PARTIAL_CONTENT);
    assert_eq!(part.bytes, original[..10]);
    assert!(part.headers.contains_key("content-disposition"));
    let last_mod = part.headers["last-modified"].to_str().unwrap().to_owned();
    let p2 = e
        .gh(&uri, &[("range", "bytes=10-19"), ("if-range", &last_mod)])
        .await
        .is(S::PARTIAL_CONTENT);
    assert_eq!(p2.bytes, original[10..20]);

    let beyond = format!("bytes={}-", original.len() + 10);
    for (range, cond) in [
        ("bytes=10-19", "Thu, 01 Jan 1970 00:00:01 GMT"),
        ("bytes=10-19", "\"etag\""),
        (beyond.as_str(), "Thu, 01 Jan 1970 00:00:01 GMT"),
    ] {
        let got = e
            .gh(&uri, &[("range", range), ("if-range", cond)])
            .await
            .is(S::OK);
        assert_eq!(got.bytes, original, "{range} {cond}");
    }
    let bad_range = e
        .gh(&uri, &[("range", &beyond)])
        .await
        .is(S::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        bad_range.headers["content-range"],
        format!("bytes */{}", original.len())
    );
    assert!(
        !bad_range.headers.contains_key("content-disposition")
            && bad_range.parse_json()["error"].is_string()
    );

    // 1970 年前 mtime 归档：未重扫前返回 409（INV-V11），重扫后正常下载、Range 与 If-Range 不因 httpdate panic
    File::options()
        .write(true)
        .open(e.p("作品/第1卷.cbz"))
        .unwrap()
        .set_modified(UNIX_EPOCH - Duration::from_secs(60))
        .unwrap();
    e.gs(&uri, S::CONFLICT).await;
    e.scan().await;
    let pre_full = e.gs(&uri, S::OK).await;
    assert_eq!(pre_full.bytes, original);
    assert!(!pre_full.headers.contains_key("last-modified"));
    let pre_part = e
        .gh(&uri, &[("range", "bytes=0-9")])
        .await
        .is(S::PARTIAL_CONTENT);
    assert_eq!(pre_part.bytes, original[..10]);
    let pre_if_range = e
        .gh(
            &uri,
            &[
                ("range", "bytes=0-9"),
                ("if-range", "Thu, 01 Jan 1970 00:00:01 GMT"),
            ],
        )
        .await
        .is(S::OK);
    assert_eq!(pre_if_range.bytes, original);
    let pre_oob = e
        .gh(&uri, &[("range", &beyond)])
        .await
        .is(S::RANGE_NOT_SATISFIABLE);
    assert!(!pre_oob.headers.contains_key("content-disposition"));
    e.gh(&uri, &[("range", "bytes=0-4, 6-9")])
        .await
        .is(S::RANGE_NOT_SATISFIABLE);

    e.rm("作品/第1卷.cbz");
    assert!(e.gs(&uri, S::NOT_FOUND).await.parse_json()["error"].is_string());

    // 超像素限制、动图与 EXIF 方向
    let f2 = Fixture::new();
    let orig2 = f2.archive("book.cbz", 800, 1200);
    let e2 = f2.boot_scan().await;
    e2.hash().await;
    let mut store = e2.store();
    let id = e2.id("book.cbz");
    let old_page = e2.page0_url(id).await;
    let mut pages = store.pages(id).unwrap();
    (pages[0].width, pages[0].height) = (8000, 8001);
    store
        .save_archive(
            Some(id),
            &store.archive(id).unwrap().unwrap().metadata,
            &pages,
        )
        .unwrap();
    e2.refresh().await;
    e2.gs(&old_page, S::NOT_FOUND).await;
    let item = &e2.search("").await["items"][0];
    let purl = e2.page0_url(id).await;
    assert_eq!(e2.gs(&purl, S::OK).await.bytes, orig2);
    for u in [
        format!("{purl}&w=720"),
        item["cover_url"].as_str().unwrap().into(),
    ] {
        e2.gs(&u, S::UNPROCESSABLE_ENTITY).await;
    }

    let mut gif = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut gif);
        for shade in [0, 255] {
            let img = RgbaImage::from_pixel(800, 8, Rgba([shade, 0, 0, 255]));
            enc.encode_frame(Frame::from_parts(
                img,
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            ))
            .unwrap();
        }
    }
    let (e3, item3) = boot_zip_item0("1.gif", &gif).await;
    let url3 = e3.page0_url(item3["id"].as_i64().unwrap()).await;
    let rg = e3.gs(&format!("{url3}&w=720"), S::OK).await;
    assert_eq!(rg.headers["content-type"], "image/gif");
    assert_eq!(rg.bytes, gif);
    assert_eq!(
        e3.gs(item3["cover_url"].as_str().unwrap(), S::OK)
            .await
            .headers["content-type"],
        "image/jpeg"
    );

    let mut jpeg = Vec::new();
    let mut enc = JpegEncoder::new(&mut jpeg);
    enc.set_exif_metadata(
        b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec(),
    )
    .unwrap();
    enc.write_image(
        &RgbImage::from_pixel(800, 400, Rgb([90, 90, 90])),
        800,
        400,
        image::ExtendedColorType::Rgb8,
    )
    .unwrap();
    let (e4, item4) = boot_zip_item0("1.jpg", &jpeg).await;
    let url4 = e4.page0_url(item4["id"].as_i64().unwrap()).await;
    assert_eq!(
        dims(&e4.gs(&format!("{url4}&w=720"), S::OK).await.bytes),
        (400, 800)
    );
    assert_eq!(
        dims(&e4.g(item4["cover_url"].as_str().unwrap()).await.bytes),
        (400, 800)
    );
}

#[tokio::test]
async fn truncated_valid_header_image_returns_422_and_detail_exposes_rescan_required() {
    // Build a valid PNG, then truncate it inside IDAT so `imagesize` still reads 800x600
    // during scanning while pixel decoding fails on resize/thumbnail.
    let mut full_png = Vec::new();
    image::DynamicImage::ImageRgb8(RgbImage::from_fn(800, 600, |x, y| {
        Rgb([(x % 251) as u8, (y % 241) as u8, ((x + y) % 233) as u8])
    }))
    .write_to(
        &mut std::io::Cursor::new(&mut full_png),
        image::ImageFormat::Png,
    )
    .unwrap();
    // Keep PNG signature (8) + IHDR chunk (25) + partial corrupt IDAT payload.
    let mut truncated = full_png[..45].to_vec();
    truncated.extend_from_slice(&[0xFF, 0x00, 0xDE, 0xAD]);

    let f = Fixture::new();
    f.zip(
        "truncated.cbz",
        CompressionMethod::Stored,
        &[("1.png", &truncated)],
    );
    let e = f.boot_scan().await;
    let id = e.id("truncated.cbz");
    let detail = e.j(&format!("/api/archives/{id}")).await;
    assert_eq!(detail["rescan_required"], false);

    // Header parsed as 800x600 (not marked broken at scan time), yet thumbnail and resized page
    // must return 422 Unprocessable Entity rather than 500 Internal Server Error.
    let cover = detail["cover_url"].as_str().unwrap().to_owned();
    e.gs(&cover, S::UNPROCESSABLE_ENTITY).await;
    let page0 = e.page0_url(id).await;
    e.gs(&format!("{page0}&w=720"), S::UNPROCESSABLE_ENTITY)
        .await;

    // Flip `rescan_required = 1` and verify `GET /api/archives/{id}` exposes it immediately.
    e.sql_batch(&format!(
        "UPDATE archive SET rescan_required = 1 WHERE id = {id};"
    ));
    let detail_after = e.j(&format!("/api/archives/{id}")).await;
    assert_eq!(detail_after["rescan_required"], true);
}
