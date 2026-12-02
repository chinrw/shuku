mod common;

use axum::http::StatusCode;
use common::{Fixture, json, request};
use image::GenericImageView;

#[tokio::test]
async fn every_archive_image_format_has_original_and_jpeg_variants() {
    use image::{DynamicImage, ImageFormat, RgbImage};
    use std::{
        fs::File,
        io::{Cursor, Write},
    };
    use zip::{ZipWriter, write::SimpleFileOptions};
    use zune_core::{bit_depth::BitDepth, colorspace::ColorSpace, options::EncoderOptions};

    let source = DynamicImage::ImageRgb8(RgbImage::from_pixel(32, 48, image::Rgb([120, 60, 30])));
    for (extension, format, mime) in [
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
            zune_jpegxl::JxlSimpleEncoder::new(
                source.as_bytes(),
                EncoderOptions::new(32, 48, ColorSpace::RGB, BitDepth::Eight),
            )
            .encode(bytes.get_mut())
            .unwrap();
        }
        let bytes = bytes.into_inner();
        let fixture = Fixture::new();
        let mut zip =
            ZipWriter::new(File::create(fixture.config.content_dir.join("book.cbz")).unwrap());
        zip.start_file(format!("1.{extension}"), SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&bytes).unwrap();
        zip.finish().unwrap();
        let app = fixture.app().await;
        assert_eq!(app.scan().await.unwrap().added, 1, "{extension}");
        let router = app.router();
        let item = &json(&router, "/api/search").await["items"][0];
        let pages = json(&router, &format!("/api/archives/{}/pages", item["id"])).await;
        let url = pages["pages"][0]["url"].as_str().unwrap();
        let (status, headers, original) = request(&router, "GET", url, None, &[]).await;
        assert_eq!(status, StatusCode::OK, "{extension}");
        assert_eq!(headers["content-type"], mime);
        assert_eq!(original, bytes);
        // 封面总是重新编码成 JPEG，每种格式都会经过解码和缩放。
        {
            let uri = item["cover_url"].as_str().unwrap();
            let dimensions = (32, 48);
            let (status, headers, jpeg) = request(&router, "GET", uri, None, &[]).await;
            assert_eq!(
                status,
                StatusCode::OK,
                "{extension}: {}",
                String::from_utf8_lossy(&jpeg)
            );
            assert_eq!(headers["content-type"], "image/jpeg");
            assert_eq!(
                image::load_from_memory(&jpeg).unwrap().dimensions(),
                dimensions
            );
        }
    }
}

#[tokio::test]
async fn reads_originals_resizes_without_enlarging_and_caches_with_conditional_requests() {
    let fixture = Fixture::new();
    let original = fixture.archive("book.cbz", 800, 1200);
    let app = fixture.app().await;
    app.scan().await.unwrap();
    let router = app.router();
    let item = &json(&router, "/api/search").await["items"][0];
    let id = item["id"].as_i64().unwrap();
    let listing = json(&router, &format!("/api/archives/{id}/pages")).await;
    let url = listing["pages"][0]["url"].as_str().unwrap();
    for page in listing["pages"].as_array().unwrap() {
        let (status, headers, bytes) =
            request(&router, "GET", page["url"].as_str().unwrap(), None, &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, original);
        assert_eq!(headers["content-type"], "image/png");
        assert_eq!(
            headers["cache-control"],
            "public, max-age=31536000, immutable"
        );
        let etag = headers["etag"].to_str().unwrap();
        for condition in [etag.to_string(), format!("\"other\", W/{etag}"), "*".into()] {
            let (status, headers, body) = request(
                &router,
                "GET",
                page["url"].as_str().unwrap(),
                None,
                &[("if-none-match", &condition)],
            )
            .await;
            assert_eq!(status, StatusCode::NOT_MODIFIED);
            assert!(body.is_empty());
            assert_eq!(headers["etag"], etag);
            assert_eq!(
                headers["cache-control"],
                "public, max-age=31536000, immutable"
            );
        }
    }
    let original_etag = request(&router, "GET", url, None, &[]).await.1["etag"].clone();
    let small_url = format!("{url}&w=720");
    let (status, small_headers, small) = request(&router, "GET", &small_url, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(small_headers["content-type"], "image/jpeg");
    assert_ne!(small_headers["etag"], original_etag);
    assert_eq!(
        image::load_from_memory(&small).unwrap().dimensions(),
        (720, 1080)
    );
    assert_eq!(
        request(
            &router,
            "GET",
            &small_url,
            None,
            &[("if-none-match", small_headers["etag"].to_str().unwrap())]
        )
        .await
        .0,
        StatusCode::NOT_MODIFIED
    );
    let (_, headers, bytes) = request(&router, "GET", &format!("{url}&w=1080"), None, &[]).await;
    assert_eq!(bytes, original);
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(headers["etag"], original_etag);
    let cover_url = item["cover_url"].as_str().unwrap();
    let (status, headers, cover) = request(&router, "GET", cover_url, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/jpeg");
    assert_eq!(
        image::load_from_memory(&cover).unwrap().dimensions(),
        (500, 750)
    );
    assert_eq!(
        request(
            &router,
            "GET",
            cover_url,
            None,
            &[("if-none-match", headers["etag"].to_str().unwrap())]
        )
        .await
        .0,
        StatusCode::NOT_MODIFIED
    );
    let cache: Vec<_> = walkdir::WalkDir::new(&fixture.config.data_dir)
        .into_iter()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jpg"))
        .map(|entry| entry.into_path())
        .collect();
    assert_eq!(cache.len(), 2);
    let before: Vec<_> = cache
        .iter()
        .map(|path| std::fs::metadata(path).unwrap().modified().unwrap())
        .collect();
    let (a, b) = tokio::join!(
        request(&router, "GET", &small_url, None, &[]),
        request(&router, "GET", &small_url, None, &[])
    );
    assert_eq!(a.2, small);
    assert_eq!(b.2, small);
    assert_eq!(
        before,
        cache
            .iter()
            .map(|path| std::fs::metadata(path).unwrap().modified().unwrap())
            .collect::<Vec<_>>()
    );
    for (uri, expected) in [
        (format!("{url}&w=0"), StatusCode::BAD_REQUEST),
        (format!("{url}&w=400"), StatusCode::BAD_REQUEST),
        (format!("{url}&w=-1"), StatusCode::BAD_REQUEST),
        (
            format!("/api/archives/{id}/pages/0"),
            StatusCode::BAD_REQUEST,
        ),
        (
            format!("/api/archives/{id}/pages/0?v=stale"),
            StatusCode::NOT_FOUND,
        ),
        (url.replace("/pages/0", "/pages/2"), StatusCode::NOT_FOUND),
        (
            url.replace("/pages/0", "/pages/-1"),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, _, body) = request(&router, "GET", &uri, None, &[]).await;
        assert_eq!(status, expected, "{uri}");
        assert!(serde_json::from_slice::<serde_json::Value>(&body).unwrap()["error"].is_string());
    }
    fixture.archive("book.cbz", 900, 1300);
    assert_eq!(
        request(&router, "GET", url, None, &[]).await.0,
        StatusCode::CONFLICT
    );
    app.scan().await.unwrap();
    assert_eq!(
        request(&router, "GET", url, None, &[]).await.0,
        StatusCode::NOT_FOUND
    );
    assert_ne!(
        json(&router, &format!("/api/archives/{id}/pages")).await["pages"][0]["url"],
        url
    );
}

#[tokio::test]
async fn immutable_images_reject_same_second_equal_length_zip_replacements() {
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
    use std::{
        fs::File,
        io::{Cursor, Write},
        time::{Duration, UNIX_EPOCH},
    };
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    for legacy in [false, true] {
        let fixture = Fixture::new();
        let path = fixture.config.content_dir.join("book.cbz");
        let replace = |color, millis: u64| {
            let mut pixels = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(RgbImage::from_pixel(2, 1, Rgb(color)))
                .write_to(&mut pixels, ImageFormat::Bmp)
                .unwrap();
            let mut zip = ZipWriter::new(File::create(&path).unwrap());
            zip.start_file(
                "1.bmp",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
            zip.write_all(pixels.get_ref()).unwrap();
            zip.finish()
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_millis(1_700_000_000_000 + millis))
                .unwrap();
            pixels.into_inner()
        };
        let first = replace([255, 0, 0], 100);
        let size = path.metadata().unwrap().len();
        let app = fixture.app().await;
        app.scan().await.unwrap();
        let router = app.router();
        let item = &json(&router, "/api/search").await["items"][0];
        let id = item["id"].as_i64().unwrap();
        let listing = format!("/api/archives/{id}/pages");
        let old = json(&router, &listing).await;
        let page = old["pages"][0]["url"].as_str().unwrap();
        let cover = item["cover_url"].as_str().unwrap();
        assert_eq!(request(&router, "GET", page, None, &[]).await.2, first);
        let (status, headers, _) = request(&router, "GET", cover, None, &[]).await;
        assert_eq!(status, StatusCode::OK);
        if legacy {
            shuku_store::Store::open(fixture.database())
                .unwrap()
                .write(|writer| writer.set_copy_stamp(id, None))
                .unwrap();
            assert_eq!(request(&router, "GET", page, None, &[]).await.2, first);
            assert_eq!(app.scan().await.unwrap().unchanged, 1);
        }
        let second = replace([0, 0, 255], 800);
        assert_eq!(path.metadata().unwrap().len(), size);
        for (url, conditions) in [
            (page, vec![]),
            (cover, vec![]),
            (
                cover,
                vec![("if-none-match", headers["etag"].to_str().unwrap())],
            ),
        ] {
            assert_eq!(
                request(&router, "GET", url, None, &conditions).await.0,
                StatusCode::CONFLICT
            );
        }
        assert_eq!(app.scan().await.unwrap().updated, 1);
        assert_eq!(app.scan().await.unwrap().unchanged, 1);
        assert_eq!(
            request(&router, "GET", page, None, &[]).await.0,
            StatusCode::NOT_FOUND
        );
        let new = json(&router, &listing).await;
        let page = new["pages"][0]["url"].as_str().unwrap();
        assert_eq!(request(&router, "GET", page, None, &[]).await.2, second);
    }
}

#[tokio::test]
async fn thumbnail_of_small_cover_is_jpeg_without_enlargement() {
    let fixture = Fixture::new();
    fixture.archive("small.cbz", 20, 30);
    let app = fixture.app().await;
    app.scan().await.unwrap();
    let router = app.router();
    let item = &json(&router, "/api/search").await["items"][0];
    let (status, headers, bytes) = request(
        &router,
        "GET",
        item["cover_url"].as_str().unwrap(),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/jpeg");
    assert_eq!(
        image::load_from_memory(&bytes).unwrap().dimensions(),
        (20, 30)
    );
}

#[tokio::test]
async fn page_thumbnails_are_500_wide_and_share_the_cover_cache() {
    let fixture = Fixture::new();
    fixture.archive("book.cbz", 900, 1200);
    let app = fixture.app().await;
    app.scan().await.unwrap();
    let router = app.router();
    let item = &json(&router, "/api/search").await["items"][0];
    let listing = json(&router, &format!("/api/archives/{}/pages", item["id"])).await;
    let mut etags = Vec::new();
    for page in listing["pages"].as_array().unwrap() {
        let (status, headers, bytes) = request(
            &router,
            "GET",
            page["thumbnail_url"].as_str().unwrap(),
            None,
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/jpeg");
        assert_eq!(
            image::load_from_memory(&bytes).unwrap().dimensions(),
            (500, 666)
        );
        etags.push(headers["etag"].clone());
    }
    assert_ne!(etags[0], etags[1]);
    let (_, cover, _) = request(
        &router,
        "GET",
        item["cover_url"].as_str().unwrap(),
        None,
        &[],
    )
    .await;
    assert_eq!(cover["etag"], etags[0]);
    let missing = listing["pages"][0]["thumbnail_url"]
        .as_str()
        .unwrap()
        .replace("/pages/0/", "/pages/2/");
    assert_eq!(
        request(&router, "GET", &missing, None, &[]).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn download_returns_the_original_file_as_an_attachment() {
    let fixture = Fixture::new();
    fixture.archive("作品/第1卷.cbz", 20, 30);
    let original = std::fs::read(fixture.config.content_dir.join("作品/第1卷.cbz")).unwrap();
    let app = fixture.app().await;
    app.scan().await.unwrap();
    let router = app.router();
    let id = json(&router, "/api/search").await["items"][0]["id"].clone();
    let uri = format!("/api/archives/{id}/file");
    let (status, headers, bytes) = request(&router, "GET", &uri, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, original);
    assert_eq!(headers["content-type"], "application/octet-stream");
    assert_eq!(
        headers["content-disposition"],
        "attachment; filename=\"_1_.cbz\"; filename*=UTF-8''%E7%AC%AC1%E5%8D%B7.cbz"
    );
    let (status, headers, bytes) =
        request(&router, "GET", &uri, None, &[("range", "bytes=0-9")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(bytes, original[..10]);
    assert!(headers.contains_key("content-disposition"));
    let last_modified = headers["last-modified"].to_str().unwrap().to_owned();
    let (status, _, bytes) = request(
        &router,
        "GET",
        &uri,
        None,
        &[("range", "bytes=10-19"), ("if-range", &last_modified)],
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(bytes, original[10..20]);
    // 条件不成立时（文件换过、或者是 ETag 形式）忽略 Range，返回整个文件。
    let beyond = format!("bytes={}-", original.len() + 10);
    for (range, condition) in [
        ("bytes=10-19", "Thu, 01 Jan 1970 00:00:01 GMT"),
        ("bytes=10-19", "\"etag\""),
        (beyond.as_str(), "Thu, 01 Jan 1970 00:00:01 GMT"),
    ] {
        let (status, _, bytes) = request(
            &router,
            "GET",
            &uri,
            None,
            &[("range", range), ("if-range", condition)],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{range} {condition}");
        assert_eq!(bytes, original);
    }
    let (status, headers, bytes) = request(&router, "GET", &uri, None, &[("range", &beyond)]).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        headers["content-range"],
        format!("bytes */{}", original.len())
    );
    assert!(!headers.contains_key("content-disposition"));
    assert!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["error"].is_string());

    std::fs::remove_file(fixture.config.content_dir.join("作品/第1卷.cbz")).unwrap();
    let (status, _, bytes) = request(&router, "GET", &uri, None, &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["error"].is_string());
}

#[tokio::test]
async fn refuses_to_resize_pages_above_the_pixel_limit() {
    let fixture = Fixture::new();
    let original = fixture.archive("book.cbz", 800, 1200);
    let app = fixture.app().await;
    app.scan().await.unwrap();
    // 尺寸来自扫描时读到的图片头部，这里直接改记录来模拟超大图片。
    let mut store = shuku_store::Store::open(fixture.database()).unwrap();
    let id = store.find_by_path("book.cbz").unwrap().unwrap();
    let mut pages = store.pages(id).unwrap();
    (pages[0].width, pages[0].height) = (8000, 8001);
    let metadata = store.archive(id).unwrap().unwrap().metadata;
    store.save_archive(Some(id), &metadata, &pages).unwrap();
    let router = app.router();
    let item = &json(&router, "/api/search").await["items"][0];
    let listing = json(&router, &format!("/api/archives/{}/pages", item["id"])).await;
    let url = listing["pages"][0]["url"].as_str().unwrap();

    let (status, _, bytes) = request(&router, "GET", url, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, original);
    for uri in [
        format!("{url}&w=720"),
        item["cover_url"].as_str().unwrap().into(),
    ] {
        let (status, _, _) = request(&router, "GET", &uri, None, &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    }
}

#[tokio::test]
async fn animated_pages_are_returned_unchanged_when_a_width_is_requested() {
    use image::{Delay, Frame, RgbaImage, codecs::gif::GifEncoder};
    use std::{fs::File, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    let mut gif = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut gif);
        for shade in [0, 255] {
            let frame = RgbaImage::from_pixel(800, 8, image::Rgba([shade, 0, 0, 255]));
            let delay = Delay::from_numer_denom_ms(100, 1);
            encoder
                .encode_frame(Frame::from_parts(frame, 0, 0, delay))
                .unwrap();
        }
    }
    let fixture = Fixture::new();
    let mut zip =
        ZipWriter::new(File::create(fixture.config.content_dir.join("book.cbz")).unwrap());
    zip.start_file("1.gif", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&gif).unwrap();
    zip.finish().unwrap();
    let app = fixture.app().await;
    assert_eq!(app.scan().await.unwrap().added, 1);
    let router = app.router();
    let item = &json(&router, "/api/search").await["items"][0];
    let listing = json(&router, &format!("/api/archives/{}/pages", item["id"])).await;
    let url = listing["pages"][0]["url"].as_str().unwrap();

    let (status, headers, bytes) =
        request(&router, "GET", &format!("{url}&w=720"), None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/gif");
    assert_eq!(bytes, gif);
    // 缩略图不需要动，照样转成 JPEG。
    let (status, headers, _) = request(
        &router,
        "GET",
        item["cover_url"].as_str().unwrap(),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/jpeg");
}

#[tokio::test]
async fn resized_images_follow_the_exif_orientation() {
    use image::{ImageEncoder, RgbImage, codecs::jpeg::JpegEncoder};
    use std::{fs::File, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    // 存的是 800×400，EXIF 方向 6 表示显示时顺时针转 90 度，看到的是 400×800。
    let pixels = RgbImage::from_pixel(800, 400, image::Rgb([90, 90, 90]));
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new(&mut jpeg);
    let exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
    encoder.set_exif_metadata(exif).unwrap();
    encoder
        .write_image(&pixels, 800, 400, image::ExtendedColorType::Rgb8)
        .unwrap();
    let fixture = Fixture::new();
    let mut zip =
        ZipWriter::new(File::create(fixture.config.content_dir.join("book.cbz")).unwrap());
    zip.start_file("1.jpg", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&jpeg).unwrap();
    zip.finish().unwrap();
    let app = fixture.app().await;
    assert_eq!(app.scan().await.unwrap().added, 1);
    let router = app.router();
    let item = &json(&router, "/api/search").await["items"][0];
    let listing = json(&router, &format!("/api/archives/{}/pages", item["id"])).await;
    let url = listing["pages"][0]["url"].as_str().unwrap();

    let (status, _, bytes) = request(&router, "GET", &format!("{url}&w=720"), None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        image::load_from_memory(&bytes).unwrap().dimensions(),
        (400, 800)
    );
    let (_, _, cover) = request(
        &router,
        "GET",
        item["cover_url"].as_str().unwrap(),
        None,
        &[],
    )
    .await;
    assert_eq!(
        image::load_from_memory(&cover).unwrap().dimensions(),
        (400, 800)
    );
}
