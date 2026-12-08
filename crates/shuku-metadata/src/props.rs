//! 零依赖确定性属性测试：覆盖 `INV-Q5`、`INV-P1`–`INV-P4` 与全部历史边界缺陷。

use crate::{
    Error, Metadata, anilist as al, bangumi as bgm, comicinfo as ci, ehentai as eh,
    filename as fnm, http::fake::FakeHttp, parse_tag, series::series_query, test_util::tag,
    translate::Translations, unescape_html,
};
use serde_json::{Value, json};
use shuku_store::Tag;

/// 极简确定性 SplitMix64 PRNG，失败时打印 `seed` 可 100% 复现。
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn range(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
    fn bit(&mut self) -> bool {
        self.next() & 1 == 1
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.range(xs.len())]
    }
    fn choose<T>(&mut self, a: T, b: T) -> T {
        if self.bit() { a } else { b }
    }
    fn join(&mut self, xs: &[&str], min: usize, max: usize) -> String {
        (0..min + self.range(max - min + 1))
            .map(|_| *self.pick(xs))
            .collect()
    }
}

fn list(s: &str) -> Vec<&str> {
    s.split('|').collect()
}
fn trimmed(s: Option<&str>, max: usize) -> bool {
    s.is_none_or(|t| !t.is_empty() && t.trim() == t && t.chars().count() <= max)
}
fn ok_url(u: Option<&str>, max: usize) -> bool {
    trimmed(u, max) && u.is_none_or(|s| !s.contains(char::is_whitespace))
}
fn ok_tag(t: &Tag) -> bool {
    trimmed(Some(&t.value), 500)
        && !t.namespace.contains([':', ','])
        && !t.value.contains(',')
        && !t.value.chars().any(char::is_control)
}
fn tag_val<'a>(m: &'a Metadata, ns: &str) -> Option<&'a str> {
    m.tags
        .iter()
        .find(|t| t.namespace == ns)
        .map(|t| t.value.as_str())
}
fn fn_parser(trailing: bool, keep: bool) -> fnm::FilenameParser {
    let o = fnm::FilenameOptions {
        trailing_tags: trailing,
        keep_all_captures: keep,
        regex: String::new(),
    };
    fnm::FilenameParser::new(&o).unwrap()
}
fn stops_or_retries(e: &Error) -> bool {
    matches!(
        e,
        Error::Banned | Error::EmptyPage | Error::Throttled | Error::Http(_)
    ) || matches!(e, Error::Status(401 | 403 | 500..))
}

#[test]
fn prop_inv_q5_ehentai_api_ban_empty_throttle() {
    let (ws, noise) = (
        list(" |\t|\n|\r|\u{3000}"),
        list("|<html>|Error: |中文|</html>"),
    );
    let bans = list("Your IP address has been temporarily banned|YOUR IP ADDRESS HAS BEEN banned");
    let fast = list("You are opening pages too fast|YOU ARE OPENING too many pages");
    let opts = eh::EhOptions::default();
    for seed in 1..=200u64 {
        let mut rng = Rng::new(seed ^ 0x51a7_0005);
        let err = eh::gallery_metadata(&rng.join(&ws, 0, 8), &opts, rng.bit()).unwrap_err();
        assert!(
            matches!(err, Error::EmptyPage) && stops_or_retries(&err),
            "seed={seed}"
        );
        for (pool, ban) in [(&bans, true), (&fast, false)] {
            let msg = format!("{}{}{}", rng.pick(&noise), rng.pick(pool), rng.pick(&noise));
            let bodies = [
                msg.clone(),
                json!({"error": msg}).to_string(),
                json!({"gmetadata": [{"gid": 1, "error": msg}]}).to_string(),
            ];
            for body in bodies {
                let err = eh::gallery_metadata(&body, &opts, rng.bit()).unwrap_err();
                let ok = if ban {
                    matches!(err, Error::Banned)
                } else {
                    matches!(err, Error::Throttled)
                };
                assert!(ok && stops_or_retries(&err), "seed={seed} err={err:?}");
            }
        }
        let pool = if rng.bit() { &bans } else { &fast };
        let title = *rng.pick(pool);
        let ok =
            json!({"gmetadata": [{"title": title, "category": "Manga", "tags": []}]}).to_string();
        let got = eh::gallery_metadata(&ok, &opts, false).unwrap().title;
        assert_eq!(got.as_deref(), Some(title), "seed={seed}");
    }
}

#[tokio::test]
async fn prop_inv_p1_utf8_ssrf_dtd_and_single_pass_unescape() {
    let tok = list(
        "a|0|99| |\t|\n|:|,|;|&|<|>|{|}|(|)|[|]|【|】|（|）|〔|〕|《|》|/|?|=|-|_\
         |&amp;|&#32;|&#x27;|&nbsp;|<br/>|<i>|葬送のフリーレン|第01卷|📖|مرحبا|e\u{0301}\
         |https://|e-hentai.org/g/1/ab|bgm.tv/subject/1|anilist.co/manga/1",
    );
    let evil = list(
        "evil.com|e-hentai.org.evil.com|bgm.tv.evil.com|anilist.co.evil.com|e-hentai.org@evil.com|127.0.0.1",
    );
    let (schs, ents) = (
        list("ftp|file|javascript|data"),
        list("&lt;|&gt;|&quot;|&apos;|&#32;|&#x27;"),
    );
    let (p0, p1) = (fn_parser(false, false), fn_parser(true, true));
    let db = r#"{"data":[{"namespace":"female","frontMatters":{"name":"女性"},"data":{"a":{"name":"甲"}}}]}"#;
    let tr = Translations::from_json(db.as_bytes()).unwrap();

    for seed in 1..=300u64 {
        let mut rng = Rng::new(seed ^ 0x51a7_0001);
        let s = rng.join(&tok, 0, 24);
        if let Some(t) = parse_tag(&s) {
            assert!(trimmed(Some(&t.value), usize::MAX) && !t.namespace.contains(':'));
            let _ = tr.translate(&t);
        }
        let q1 = series_query(&s, &[tag("series", &s)], Some(&s));
        let q2 = series_query(&s, &[], None);
        assert!(trimmed(q1.as_deref(), usize::MAX) && trimmed(q2.as_deref(), usize::MAX));
        for p in [&p0, &p1] {
            if let Some(m) = p.parse(&s) {
                let ok_g = m.tags.iter().all(|t| trimmed(Some(&t.value), usize::MAX));
                assert!(
                    trimmed(m.title.as_deref(), usize::MAX) && ok_g,
                    "seed={seed}"
                );
            }
        }
        let plain = al::plain_text(&s);
        assert!(plain.is_empty() || plain.trim() == plain, "seed={seed}");
        let raw: Vec<u8> = (0..rng.range(32)).map(|_| rng.next() as u8).collect();
        let _ = (
            unescape_html(&s),
            eh::gallery_id(&s),
            bgm::subject_id(&s),
            al::media_id(&s),
        );
        let _ = (
            eh::parse_search(&s),
            eh::gallery_metadata(&s, &Default::default(), rng.bit()),
        );
        let _ = (ci::parse(s.as_bytes()), ci::parse(&raw));

        // SSRF 白名单、单遍反转义、XML DTD 拒收。
        let (id, h, sc) = (
            (rng.next() % 9_000_000) + 1,
            *rng.pick(&evil),
            *rng.pick(&schs),
        );
        let hex = format!("{:08x}", rng.next() as u32);
        for bad in [
            format!("https://{h}/g/{id}/{hex}/"),
            format!("{sc}://e-hentai.org/g/{id}/{hex}/"),
            format!("https://{h}/subject/{id}"),
            format!("{sc}://bgm.tv/subject/{id}"),
            format!("https://{h}/manga/{id}"),
            format!("{sc}://anilist.co/manga/{id}"),
        ] {
            let ids = (
                eh::gallery_id(&bad),
                bgm::subject_id(&bad),
                al::media_id(&bad),
            );
            assert_eq!(ids, (None, None, None), "seed={seed}");
        }
        let url = format!("https://e-hentai.org/g/{id}/{hex}/?ref=exhentai.org&s={seed}");
        assert_eq!(eh::gallery_id(&url), Some((id, hex.clone())));
        if seed <= 20 {
            let http = FakeHttp::ok(&[r#"{"gmetadata":[{"title":"T","tags":[]}]}"#]);
            let req = eh::Lookup {
                gallery_url: Some(&url),
                ..Default::default()
            };
            let got = eh::lookup(&http, &Default::default(), &req, None)
                .await
                .unwrap()
                .metadata;
            let want = format!("https://e-hentai.org/g/{id}/{hex}/");
            assert_eq!(got.source_url.as_deref(), Some(want.as_str()));
        }
        let e = *rng.pick(&ents);
        assert_eq!(
            unescape_html(&format!("&amp;{}", &e[1..])),
            e,
            "seed={seed}"
        );
        let dtd = format!(
            "<!DOCTYPE a [<!ENTITY x \"v{seed}\">]><ComicInfo><Title>&x;</Title></ComicInfo>"
        );
        assert!(
            matches!(ci::parse(dtd.as_bytes()), Err(Error::Xml(_))),
            "seed={seed}"
        );
    }
}

#[test]
fn prop_inv_p2_comicinfo_and_filename_valid_fields() {
    let urls = list("https://a.example/1|https://b.example/g/42/ab|exhentai.org/g/1/abc");
    let seps = list(" |\t|\n|,| , ");
    let words = list("Alpha|Beta|C99|社团甲|作者乙|full color|2024|digital");
    let nums = list("1|10.5|-1|inf|NaN|4294967296|番外");
    let parsers = [fn_parser(true, false), fn_parser(true, true)];

    for seed in 1..=200u64 {
        let mut rng = Rng::new(seed ^ 0x51a7_0022);
        let long_u = format!("https://long.example/{} ", "a".repeat(2050));
        let mut web = rng.choose(long_u, String::new());
        for _ in 0..rng.range(4) {
            web.push_str(rng.pick(&seps));
            if rng.bit() {
                web.push_str(rng.pick(&urls));
            }
        }
        let w = [0; 9].map(|_| *rng.pick(&words));
        let title = rng.choose("x".repeat(1050), format!(" {} ", w[0]));
        let num = *rng.pick(&nums);
        let xml = format!(
            "<ComicInfo><Title>{title}</Title><Series>S{seed}</Series><Writer>{}, {}</Writer>\
             <LanguageISO>en, zh</LanguageISO><Genre>a:b, {}</Genre><Web>{web}</Web>\
             <Number>{num}</Number><Volume>3</Volume></ComicInfo>",
            w[1], w[2], w[3]
        );
        let m = ci::parse(xml.as_bytes()).unwrap();
        let ok = trimmed(m.title.as_deref(), 1000)
            && ok_url(m.source_url.as_deref(), 2000)
            && m.tags.len() <= 1000
            && m.tags.iter().all(ok_tag);
        assert!(ok, "seed={seed}");

        let p = &parsers[usize::from(rng.bit())];
        let stem = format!(
            "({}, {}) [{}, {} ({}, {})] Title{seed} ({}) [zh] {{{}, {}}}",
            w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7], w[8]
        );
        let m = p.parse(&stem).unwrap();
        assert!(
            m.tags
                .iter()
                .all(|t| !t.value.contains(',') && !t.namespace.contains(',')),
            "seed={seed}"
        );
        assert!(
            p.parse("{full color, anthology}")
                .unwrap()
                .tags
                .iter()
                .any(|t| t.value == "full color")
        );
    }
}

#[test]
fn prop_inv_p3_entities_fallbacks_and_nulls() {
    let blanks = list("| |\t|&#32;|&#x20;|&#10;|&nbsp;");
    let names = list("山田鐘人|Kanehito Yamada|作者A|Artist B");
    let maybe = |rng: &mut Rng| -> (Value, Option<&str>) {
        match rng.range(4) {
            0 => (Value::Null, None),
            1 => (Value::String(String::new()), None),
            2 => (Value::String(" \t ".into()), None),
            _ => {
                let s = *rng.pick(&names);
                (Value::String(format!(" {s} ")), Some(s))
            }
        }
    };
    let eh_opts = eh::EhOptions {
        japanese_title: true,
        extra_tags: true,
        ..Default::default()
    };
    let al_opts = [
        al::AnilistOptions {
            native_names: false,
            ..Default::default()
        },
        al::AnilistOptions {
            native_names: true,
            ..Default::default()
        },
    ];
    let bgm_opts = [
        bgm::BangumiOptions {
            prefer_chinese: false,
            tag_limit: 5,
        },
        bgm::BangumiOptions {
            prefer_chinese: true,
            tag_limit: 5,
        },
    ];

    for seed in 1..=200u64 {
        let mut rng = Rng::new(seed ^ 0x51a7_0033);
        let jpn = rng.join(&blanks, 1, 4);
        let en = format!(
            "{}{}{}",
            rng.pick(&blanks),
            rng.pick(&names),
            rng.pick(&blanks)
        );
        let (tv, jv) = (
            rng.choose(Value::String(en), Value::String(jpn.clone())),
            rng.choose(Value::Null, Value::String(jpn)),
        );
        let eh_body = json!({"gmetadata": [{"title": tv, "title_jpn": jv, "category": null, "uploader": null, "posted": null, "tags": null}]}).to_string();
        let m = eh::gallery_metadata(&eh_body, &eh_opts, rng.bit()).unwrap();
        assert!(trimmed(m.title.as_deref(), usize::MAX), "seed={seed}");

        let ((nv, ne), (fv, fe), nat) = (maybe(&mut rng), maybe(&mut rng), rng.bit());
        let site = match rng.range(4) {
            0 => Value::Null,
            1 => Value::String(String::new()),
            2 => Value::String("https://a.org/1 https://b.org/2".into()),
            _ => Value::String(format!("https://anilist.co/manga/{seed}")),
        };
        let t_obj = rng.choose(
            Value::Null,
            json!({"romaji": null, "english": "", "native": "作品"}),
        );
        let media = json!({
            "id": seed, "siteUrl": site, "description": null, "genres": null, "title": t_obj,
            "tags": [{"name": "Magic", "rank": null, "isMediaSpoiler": null, "isGeneralSpoiler": null}],
            "staff": {"edges": [{"role": "Story (vol 1)", "node": {"name": {"full": fv, "native": nv}}}]}
        });
        let m = al::media_metadata(&media, &al_opts[usize::from(nat)]).unwrap();
        assert_eq!(
            tag_val(&m, "artist"),
            if nat { ne.or(fe) } else { fe.or(ne) },
            "seed={seed}"
        );
        assert!(
            m.source_url.is_some() && ok_url(m.source_url.as_deref(), usize::MAX),
            "seed={seed}"
        );

        let ((ov, oe), (cv, ce), cn) = (maybe(&mut rng), maybe(&mut rng), rng.bit());
        let bt = rng.choose(Value::Null, json!([{"name": null, "count": null}]));
        let bi = rng.choose(Value::Null, json!([{"key": null, "value": null}]));
        let sub = json!({"id": seed, "name": ov, "name_cn": cv, "summary": null, "tags": bt, "infobox": bi});
        let m = bgm::subject_metadata(&sub, &bgm_opts[usize::from(cn)]).unwrap();
        assert_eq!(
            tag_val(&m, "series"),
            if cn { ce.or(oe) } else { oe.or(ce) },
            "seed={seed}"
        );
    }
}

#[test]
fn prop_inv_p4_series_nested_brackets_and_volumes() {
    let bases = list("Frieren|葬送的芙莉莲|葬送のフリーレン|Dungeon Meshi|20th Century Boys");
    let pre =
        list("[Circle (Artist)]|[A [B (C)]]|【汉化组（翻译）】|(C99 [Circle (Pen)])|〔Raw (JP)〕");
    let vols = list("Vol.1|v03|第01卷|第三巻|#4|01|- 12");
    let suf = list("(Digital)|[2024 (v2)]|【完结】|(漢化 [DL])");
    for seed in 1..=200u64 {
        let mut rng = Rng::new(seed ^ 0x51a7_0044);
        let base = *rng.pick(&bases);
        let core = rng.choose(format!("《{base}》"), base.to_owned());
        let mut parts = Vec::new();
        if rng.bit() {
            parts.push(*rng.pick(&pre));
        }
        parts.push(&core);
        if rng.bit() {
            parts.push(*rng.pick(&vols));
        }
        if rng.bit() {
            parts.push(*rng.pick(&suf));
        }
        let title = parts.join(" ");
        assert_eq!(
            series_query(&title, &[], None).as_deref(),
            Some(base),
            "seed={seed} {title:?}"
        );
        let mut tags: Vec<_> = (0..rng.range(4)).map(|_| tag("series", " \t ")).collect();
        tags.push(tag("Series", &format!(" {base} ")));
        assert_eq!(
            series_query("Ignored 01", &tags, Some("Fallback")).as_deref(),
            Some(base)
        );
    }
}
