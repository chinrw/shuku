use shuku_index::{Comparison, ParseError, ParsedQuery, Query, ReadCondition, Term, parse_query};

fn either(t: &str) -> Term {
    Term::Any(vec![
        Term::TagContains(t.into()),
        Term::TitleContains(t.into()),
    ])
}
fn tag(t: &str) -> Term {
    Term::Tag(t.into())
}
fn prefix(t: &str) -> Term {
    Term::TagPrefix(t.into())
}
fn contains(t: &str) -> Term {
    Term::TagContains(t.into())
}
fn parsed(include: Vec<Term>, exclude: Vec<Term>, degraded: bool) -> ParsedQuery {
    ParsedQuery {
        query: Query {
            include,
            exclude,
            ..Query::default()
        },
        degraded,
        read: Vec::new(),
    }
}

#[test]
fn parses_terms_exclusions_exact_markers_and_escapes() {
    let ok_cases = [
        ("", vec![], vec![]),
        (" \t\n", vec![], vec![]),
        (" , , ", vec![], vec![]),
        (" artist:Alpha ", vec![prefix("artist:Alpha")], vec![]),
        ("\"artist:Alpha\"", vec![tag("artist:Alpha")], vec![]),
        ("artist:Alpha$", vec![tag("artist:Alpha")], vec![]),
        ("\"artist:Alpha\"$", vec![tag("artist:Alpha")], vec![]),
        ("Summer", vec![either("Summer")], vec![]),
        ("\"Summer\"", vec![either("Summer")], vec![]),
        ("Summer$", vec![either("Summer")], vec![]),
        (" 少女 ", vec![either("少女")], vec![]),
        (
            " , artist:Alpha, 少女 , - language:en$ , -\"冬日\", ",
            vec![prefix("artist:Alpha"), either("少女")],
            vec![tag("language:en"), either("冬日")],
        ),
        ("-rain", vec![], vec![either("rain")]),
        ("\"-rain\"", vec![either("-rain")], vec![]),
        (
            "\"artist:Alpha, Beta\"",
            vec![tag("artist:Alpha, Beta")],
            vec![],
        ),
        // 反斜杠字面转义（历史 bug bbb5bed / 1723858）。
        (r#""artist:foo\_bar""#, vec![tag("artist:foo_bar")], vec![]),
        (r#""artist:foo\?bar""#, vec![tag("artist:foo?bar")], vec![]),
        (r#""artist:foo\*bar""#, vec![tag("artist:foo*bar")], vec![]),
        (r#""artist:foo\%bar""#, vec![tag("artist:foo%bar")], vec![]),
        (r#""artist:foo\*""#, vec![tag("artist:foo*")], vec![]),
        (r"artist:foo\*", vec![prefix("artist:foo*")], vec![]),
        (r"artist:foo\$", vec![prefix("artist:foo$")], vec![]),
        (r#"-"artist:foo\_bar""#, vec![], vec![tag("artist:foo_bar")]),
        (r"a\,b", vec![either("a,b")], vec![]),
        (
            r#""title:say \"hi\"""#,
            vec![tag(r#"title:say "hi""#)],
            vec![],
        ),
        (r"a\\b", vec![either(r"a\b")], vec![]),
        (r"trail\", vec![either(r"trail\")], vec![]),
        (r"foo\ ,bar", vec![either("foo "), either("bar")], vec![]),
        (r"foo\ ", vec![either("foo ")], vec![]),
        (r"\-rain", vec![either("-rain")], vec![]),
        (r#"\"artist:a\""#, vec![prefix(r#""artist:a""#)], vec![]),
        (
            r#""artist:foo\_bar", -"group:x\,y""#,
            vec![tag("artist:foo_bar")],
            vec![tag("group:x,y")],
        ),
    ];
    for (input, inc, exc) in ok_cases {
        assert_eq!(parse_query(input), Ok(parsed(inc, exc, false)), "{input:?}");
    }
    for (input, bad) in [
        ("-", "-"),
        ("$", "$"),
        ("\"\"", "\"\""),
        ("\"open", "\"open"),
        ("artist:\"Alpha\"", "artist:\"Alpha\""),
        ("good, -", "-"),
    ] {
        assert_eq!(
            parse_query(input),
            Err(ParseError::InvalidTerm(bad.into())),
            "{input:?}"
        );
    }
}

#[test]
fn parses_wildcards_as_prefixes_or_degraded_fragments() {
    for (input, term) in [
        ("artist:Al*", prefix("artist:Al")),
        ("artist:Al%", prefix("artist:Al")),
        ("artist:*", prefix("artist:")),
        ("Al*", either("Al")),
        ("Al%", either("Al")),
        ("*", either("")),
        ("\"artist:Al*\"", prefix("artist:Al")),
        ("artist:Al%$", prefix("artist:Al")),
    ] {
        assert_eq!(
            parse_query(input),
            Ok(parsed(vec![term.clone()], vec![], false)),
            "{input:?}"
        );
        let neg = format!("-{input}");
        assert_eq!(
            parse_query(&neg),
            Ok(parsed(vec![], vec![term], false)),
            "{neg:?}"
        );
    }

    for (input, inc) in [
        (
            "artist:Al*pha",
            vec![contains("artist:Al"), contains("pha")],
        ),
        (
            "artist:Al%pha",
            vec![contains("artist:Al"), contains("pha")],
        ),
        (
            "artist:Al?pha",
            vec![contains("artist:Al"), contains("pha")],
        ),
        (
            "artist:Al_pha",
            vec![contains("artist:Al"), contains("pha")],
        ),
        ("*artist:Al", vec![contains("artist:Al")]),
        ("artist:Al?", vec![contains("artist:Al")]),
        ("artist:Al**", vec![contains("artist:Al")]),
        (
            "\"artist:Al_pha\"",
            vec![contains("artist:Al"), contains("pha")],
        ),
        ("full_color", vec![either("full"), either("color")]),
        ("Al?pha$", vec![either("Al"), either("pha")]),
        (
            "?少女_日%记*",
            vec![either("少女"), either("日"), either("记")],
        ),
        ("?", vec![]),
    ] {
        assert_eq!(
            parse_query(input),
            Ok(parsed(inc, vec![], true)),
            "{input:?}"
        );
        let neg = format!("-{input}");
        assert_eq!(
            parse_query(&neg),
            Err(ParseError::UnsupportedWildcard(neg.clone()))
        );
    }
    let mixed = parse_query("Al?pha, artist:Beta").unwrap();
    assert!(mixed.degraded);
    assert_eq!(
        mixed.query.include,
        vec![either("Al"), either("pha"), prefix("artist:Beta")]
    );
}

#[test]
fn web_tag_terms_are_exact_not_numeric() {
    for line in include_str!("../tag-terms.tsv").lines() {
        let (name, term) = line.split_once('\t').unwrap();
        assert_eq!(
            parse_query(term),
            Ok(parsed(vec![tag(name)], vec![], false))
        );
        assert_eq!(
            parse_query(&format!("-{term}, ")),
            Ok(parsed(vec![], vec![tag(name)], false))
        );
    }
}

#[test]
fn parses_numeric_conditions_and_inv_i6_operator_tags() {
    use Comparison::*;
    let pages = |c| Ok((vec![Term::Pages(c)], vec![], vec![]));
    let read = |c, excluded| {
        Ok((
            vec![],
            vec![],
            vec![ReadCondition {
                comparison: c,
                excluded,
            }],
        ))
    };

    for (input, expected) in [
        ("pages:>20", pages(Greater(20))),
        ("pages:<20", pages(Less(20))),
        ("pages:>=20", pages(AtLeast(20))),
        ("pages:<=20", pages(AtMost(20))),
        ("pages:=20", pages(Equal(20))),
        ("pages:20", pages(Equal(20))),
        ("PAGES:>20", pages(Greater(20))),
        ("pages: >20", pages(Greater(20))),
        ("\"pages:>20\"", pages(Greater(20))),
        (
            "-pages:<5",
            Ok((vec![], vec![Term::Pages(Less(5))], vec![])),
        ),
        ("read:0", read(Equal(0), false)),
        ("read:>0$", read(Greater(0), false)),
        ("-read:>0", read(Greater(0), true)),
        ("pages:!=20", Err("pages:!=20")),
        ("rating:>=3", Err("rating:>=3")),
        ("rating:!=3", Err("rating:!=3")),
        ("pages:>", Err("pages:>")),
        ("pages:>abc", Err("pages:>abc")),
        ("read:>-1", Err("read:>-1")),
        ("pages:-20", Err("pages:-20")),
        ("read:+1", Err("read:+1")),
        (
            "pages:999999999999999999999999999999",
            Err("pages:999999999999999999999999999999"),
        ),
    ] {
        let actual = parse_query(input).map(|p| (p.query.include, p.query.exclude, p.read));
        assert_eq!(
            actual,
            expected.map_err(|r: &str| ParseError::UnsupportedNumericCondition(r.into())),
            "{input:?}"
        );
    }

    let combo = parse_query("artist:Alpha, pages:>20, read:0").unwrap();
    assert_eq!(
        combo.query.include,
        vec![prefix("artist:Alpha"), Term::Pages(Greater(20))]
    );
    assert_eq!(combo.read.len(), 1);
    assert_eq!(
        parse_query("Al?pha, pages:!=20"),
        Err(ParseError::UnsupportedNumericCondition("pages:!=20".into()))
    );
    assert_eq!(
        parse_query("volume:20, volume:30$").unwrap().query.include,
        vec![prefix("volume:20"), tag("volume:30")]
    );

    // INV-I6：普通标签名及含比较符前缀的合法标签（非数字值、加引号、反斜杠转义）均可精确检索。
    for (input, term) in [
        ("pages:color", prefix("pages:color")),
        ("read:later$", tag("read:later")),
        ("pages:*", prefix("pages:")),
        ("pages:-draft", prefix("pages:-draft")),
        ("artist:=LOVE", prefix("artist:=LOVE")),
        ("artist:=LOVE$", tag("artist:=LOVE")),
        ("\"artist:=LOVE\"", tag("artist:=LOVE")),
        (r"artist:\=LOVE$", tag("artist:=LOVE")),
        ("\"other:<3\"", tag("other:<3")),
        (r"other:\<3$", tag("other:<3")),
        (r#""other:\<3""#, tag("other:<3")),
        (r"other:\<3", prefix("other:<3")),
        (r#""pages:\>20""#, tag("pages:>20")),
        (r#""pages:\20""#, tag("pages:20")),
        (r#""read:\0""#, tag("read:0")),
        (r#""rating:\>=3""#, tag("rating:>=3")),
    ] {
        assert_eq!(
            parse_query(input),
            Ok(parsed(vec![term], vec![], false)),
            "{input:?}"
        );
    }
}
