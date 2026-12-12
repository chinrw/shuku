use std::process::Command;

use shuku_index::{ParsedQuery, Query, Term, parse_query};

#[test]
fn web_tag_clicks_and_completions_parse_as_exact_tags() {
    // 共用 target 时，编译期写死的路径可能指向另一个工作树。
    let output = Command::new("node")
        .current_dir(std::env::var_os("CARGO_MANIFEST_DIR").expect("请用 cargo test 运行"))
        .arg("tests/web_query.mjs")
        .output()
        .expect("需要仓库 nix develop 环境中的 Node.js");
    assert!(
        output.status.success(),
        "生成网页搜索词条失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let (mut cases, mut failures) = (0, 0);
    for line in String::from_utf8(output.stdout).unwrap().lines() {
        // 合法标签不含制表符或换行，直接保留词条里的引号和反斜杠。
        let fields: Vec<_> = line.split('\t').collect();
        let [tag, click, completion] = fields[..] else {
            panic!("无法读出标签及两个入口的词条：{line:?}");
        };
        let expected = Ok(ParsedQuery {
            query: Query {
                include: vec![Term::Tag(tag.into())],
                ..Query::default()
            },
            degraded: false,
            read: vec![],
        });
        for (source, term) in [("tagTerm", click), ("completeTerm", completion)] {
            cases += 1;
            let actual = parse_query(term);
            if actual != expected {
                if failures == 0 {
                    eprintln!("{source} 生成 {term:?}，应精确匹配 {tag:?}，实际解析为 {actual:?}");
                }
                failures += 1;
            }
        }
    }
    assert_eq!(cases, 3_264, "网页搜索词条生成数量不符");
    assert_eq!(failures, 0, "{cases} 个词条中有 {failures} 个未精确匹配");
}
