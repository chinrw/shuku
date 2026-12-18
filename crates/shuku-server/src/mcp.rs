//! 给 agent 用的 MCP 服务（Streamable HTTP），挂在 `/mcp`。
//! 进程内复用缓存路由转发到 `/api`，校验、认证与写入规则和网页端完全一致。

use crate::{App, Error, Result};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Map, Value, json};
use std::sync::OnceLock;
use tower::ServiceExt;

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const RESULT_LIMIT: usize = 200_000;
const MAX_BATCH: usize = 64;
const INSTRUCTIONS: &str = "Shuku 是自用的漫画书库。用 search 找书（语法同 LRR：逗号分隔词条，\
`artist:某某` 匹配标签前缀，末尾加 $ 精确匹配，前面加 - 排除，`pages:>20`、`read:0` 比较页数和已读页），\
get_archive 看一本书的详情，get_archive_sources 看单本多来源与证据明细，lookup_archives 按精确 GID/规范化来源 URL/相对路径批量查书（区分当前版本与仅历史/不同译本关联），\
list_source_reviews 与 preview_source_migration 只读查看来源待审核列表和迁移统计，\
list_archive_files 分页列出主文件与附本，get_archive_pages 和 page_sha256 查页清单和单页原始字节 SHA-256，\
version_preview 只读预览两个版本的页序与进度迁移冲突。改元数据用 edit_archive，或 batch_edit 一次改很多本。\
帮忙翻译或整理在线来源查到的元数据时：metadata_candidates 列出待确认的候选，\
把 found 里的标签、简介译好后用 update_metadata_candidate 写回，再 approve_metadata_candidate 批准，\
不合适的用 reject_metadata_candidate 拒绝；queue_metadata 把书放进某个来源的查找队列。\
标签写成 `命名空间:值`，不能含英文逗号。";

#[derive(Clone, Copy)]
enum Prop {
    Int,
    Str,
    Bool,
    OptStr,
    IntArr,
    StrArr,
    StrOrIntArr,
    TagArr,
    IntDesc(&'static str),
    StrDesc(&'static str),
    Lim(u64),
    Enum(&'static [&'static str]),
    GroupSeries,
    SearchObj,
    FoundObj,
}

type Field = (&'static str, Prop, bool);

const SEARCH_F: &[Field] = &[
    ("q", Prop::StrDesc("LRR 风格的搜索语句，空串是全部"), false),
    ("category", Prop::IntDesc("只在这个分类里找"), false),
    (
        "filter",
        Prop::StrDesc(
            "逗号分隔的 new、unread、reading、finished、unfinished、untagged、missing_source（缺来源）",
        ),
        false,
    ),
];
const SEARCH_EXTRA: &[Field] = &[
    (
        "sort",
        Prop::StrDesc("title、date、pages 或 ns:<命名空间>"),
        false,
    ),
    ("order", Prop::Enum(&["asc", "desc"]), false),
    ("group", Prop::GroupSeries, false),
    ("after", Prop::Int, false),
    ("limit", Prop::Lim(200), false),
];
const PAGE_F: &[Field] = &[
    ("provider", Prop::Str, false),
    ("after", Prop::Int, false),
    ("after_provider", Prop::Str, false),
    ("limit", Prop::Lim(500), false),
];
const FOUND_F: &[Field] = &[
    ("title", Prop::OptStr, false),
    ("summary", Prop::OptStr, false),
    ("source_url", Prop::OptStr, false),
    ("tags", Prop::TagArr, false),
];
const EDIT_F: &[Field] = &[
    ("title", Prop::Str, false),
    ("summary", Prop::Str, false),
    ("source_url", Prop::StrDesc("空串清除来源"), false),
    ("tags", Prop::StrArr, false),
    ("add_tags", Prop::StrArr, false),
    ("remove_tags", Prop::StrArr, false),
];
const BATCH_F: &[Field] = &[
    ("ids", Prop::IntArr, false),
    ("search", Prop::SearchObj, false),
    ("add_tags", Prop::StrArr, false),
    ("remove_tags", Prop::StrArr, false),
    ("add_to_category", Prop::Int, false),
    ("remove_from_category", Prop::Int, false),
];
const FETCH_F: &[Field] = &[
    (
        "provider",
        Prop::Enum(&["filename", "comicinfo", "ehentai", "bangumi", "anilist"]),
        true,
    ),
    ("url", Prop::StrDesc("直接用这个画廊或条目，不搜索"), false),
    ("apply", Prop::Bool, false),
];
const ID_F: &[Field] = &[("id", Prop::Int, true)];
const CAND_F: &[Field] = &[("id", Prop::Int, true), ("provider", Prop::Str, true)];
const LIM100_F: &[Field] = &[("limit", Prop::Lim(crate::api::LIST_LIMIT as u64), false)];
const LOOKUP_F: &[Field] = &[
    ("gids", Prop::StrOrIntArr, false),
    ("source_urls", Prop::StrArr, false),
    ("paths", Prop::StrArr, false),
];
const FILES_F: &[Field] = &[
    ("after", Prop::Int, false),
    ("limit", Prop::Lim(500), false),
    ("include_missing", Prop::Bool, false),
];
const PAGE_SHA_F: &[Field] = &[
    ("id", Prop::Int, true),
    ("page", Prop::IntDesc("从 0 开始的页码"), true),
    (
        "v",
        Prop::StrDesc("可选的归档版本号（来自 pages/cover_url 的 v 参数，用于校验与重定向）"),
        false,
    ),
];
const VERSION_PREVIEW_F: &[Field] = &[
    ("source_id", Prop::Int, true),
    ("target_id", Prop::Int, true),
    ("source_image_revision", Prop::Int, false),
    ("target_image_revision", Prop::Int, false),
];
const DUPS_F: &[Field] = &[
    ("limit", Prop::Lim(500), false),
    ("cursor", Prop::Str, false),
];
const NEAR_VERSIONS_F: &[Field] = &[
    ("archive_id", Prop::Int, false),
    ("offset", Prop::Int, false),
    ("limit", Prop::Lim(100), false),
    ("verify_pages", Prop::Bool, false),
];
const SOURCE_REVIEW_LIST_F: &[Field] = &[
    (
        "filter",
        Prop::Enum(&[
            "needs_review",
            "conflicts",
            "placeholders",
            "multi_source",
            "confirmed",
            "rejected",
        ]),
        false,
    ),
    ("after", Prop::Int, false),
    ("limit", Prop::Lim(200), false),
];
const MIGRATION_PREVIEW_F: &[Field] = &[("limit", Prop::Lim(200), false)];

#[derive(Clone, Copy)]
enum Dispatch {
    /// GET `path`，把 `fields` 里的全部键原样转成查询参数。
    Get(&'static str),
    /// GET `{base}/{id}`。
    GetId(&'static str),
    /// GET `{base}/{id}{tail}`。
    GetIdTail(&'static str, &'static str),
    /// GET `/api/archives/{id}/pages/{page}/sha256`（可选 `?v=`）。
    PageSha256,
    /// POST `path`，把 `fields` 里的全部键原样放进 JSON 请求体。
    Post(&'static str),
    /// PATCH `{base}/{id}`，把 `fields` 里除 `id` 外的键放进 JSON 请求体。
    PatchId(&'static str),
    /// POST `{base}/{id}{tail}`，把 `fields` 里除 `id` 外的键放进 JSON 请求体。
    PostId(&'static str, &'static str),
    CandGet,
    CandPut,
    CandApprove,
    CandDelete,
    SetMember,
}

type ToolSpec = (
    &'static str,
    bool,
    &'static str,
    &'static [&'static [Field]],
    Dispatch,
);

macro_rules! tools {
    ($( $name:literal $ro:literal $desc:literal => [$($f:expr),*] => $d:expr; )*) => {
        const TOOLS: &[ToolSpec] = &[$(($name, $ro, $desc, &[$($f),*], $d)),*];
    };
}

// 全部 22 个 MCP 工具的声明式真源：同时驱动 `tools/list` schema 与参数转发，消除双份字段清单。
tools! {
    "search" true "搜索书库，返回一页结果（标题、页数、标签、进度）。next_after 不为空时把它作为 after 取下一页。" => [SEARCH_F, SEARCH_EXTRA] => Dispatch::Get("/api/search");
    "get_archive" true "一本书的详情：标题、简介、标签、来源、所在分类、阅读进度。" => [ID_F] => Dispatch::GetId("/api/archives");
    "get_archive_sources" true "一本书的多来源记录、角色、确认状态、冲突原因与脱敏证据（只读）。" => [ID_F] => Dispatch::GetIdTail("/api/archives", "/sources");
    "list_source_reviews" true "分页查看待审核、存在冲突、历史占位、多来源或已审核来源的归档（只读，不修改数据）。" => [SOURCE_REVIEW_LIST_F] => Dispatch::Get("/api/admin/sources/review");
    "preview_source_migration" true "只读统计多来源覆盖、冲突、历史占位与跳过原因（不修改数据库）。" => [MIGRATION_PREVIEW_F] => Dispatch::Get("/api/admin/sources/migration-preview");
    "get_archive_pages" true "一本书的页面清单（页数、尺寸、坏页标记与当前版本号 v，不返回图片字节）。" => [ID_F] => Dispatch::GetIdTail("/api/archives", "/pages");
    "page_sha256" true "按 0 起始页码计算单页原始解压图片字节的 SHA-256（只读，不返回图片或绝对路径）。" => [PAGE_SHA_F] => Dispatch::PageSha256;
    "lookup_archives" true "按已知画廊 GID、规范化来源 URL 或库内相对路径批量精确查书（只读，不联网、不按标题模糊匹配）。" => [LOOKUP_F] => Dispatch::Post("/api/archives/lookup");
    "list_archive_files" true "分页列出归档主文件与附本的库内相对路径、大小与指纹元数据（只读，不返回绝对路径）。" => [FILES_F] => Dispatch::Get("/api/archives/files");
    "version_preview" true "只读预览两本不同版本的页序内容差异、阅读进度迁移冲突与元数据差异（不修改任何数据）。" => [VERSION_PREVIEW_F] => Dispatch::Post("/api/archives/version-preview");
    "list_duplicates" true "按稳定游标分页列出完整文件哈希重复组，库变更时自动失效游标。" => [DUPS_F] => Dispatch::Get("/api/admin/duplicates");
    "near_versions" true "基于现有索引的有界本地近似版本只读报告（区分同文件、重打包同页、疑似修订与不同翻译，不合并也不删除）。" => [NEAR_VERSIONS_F] => Dispatch::Get("/api/admin/near-versions");
    "preview_18comic_metadata" true "只读预览 ZIP 内嵌 18comic_metadata.json 的校验结果、拟新增与冲突（不写 ZIP，不自动回填，不视为下载凭证）。" => [ID_F] => Dispatch::GetIdTail("/api/archives", "/metadata/18comic-preview");
    "get_series" true "一个系列的全部归档，按序号排列。" => [ID_F] => Dispatch::GetId("/api/series");
    "random_archive" true "在搜索条件范围里随机挑一本，返回它的 ID。" => [SEARCH_F] => Dispatch::Get("/api/random");
    "recent" true "最近读过的书，新的在前。" => [LIM100_F, &[("group", Prop::GroupSeries, false)]] => Dispatch::Get("/api/recent");
    "suggest_tags" true "以给定前缀开头的标签和用到它们的本数，用来查一个标签在书库里的写法。" => [&[("prefix", Prop::Str, true)], LIM100_F] => Dispatch::Get("/api/tags");
    "tag_facets" true "搜索结果里出现最多的标签。" => [SEARCH_F, LIM100_F] => Dispatch::Get("/api/facets");
    "list_categories" true "全部分类和各自的本数。dynamic 为真的分类由搜索语句决定成员，不能手动加减。" => [] => Dispatch::Get("/api/categories");
    "edit_archive" false "改一本书的标题、简介、来源或标签。tags 整体替换；add_tags、remove_tags 只加或只删，不能和 tags 同时给。" => [ID_F, EDIT_F] => Dispatch::PatchId("/api/archives");
    "batch_edit" false "一次给很多本加减标签、加进或移出分类，一个事务，最多 10000 本。ids 和 search 二选一；search 是和搜索相同的条件，改全部结果。" => [BATCH_F] => Dispatch::Post("/api/batch");
    "set_category_member" false "把一本书加进静态分类（member 为真）或移出。" => [&[("category", Prop::Int, true), ("archive", Prop::Int, true), ("member", Prop::Bool, true)]] => Dispatch::SetMember;
    "create_category" false "新建分类。search 非空是动态分类。" => [&[("name", Prop::Str, true), ("search", Prop::Str, false), ("pinned", Prop::Bool, false)]] => Dispatch::Post("/api/categories");
    "rename_tag" false "把标签 from 改名为 to；to 已经存在时两个合并。" => [&[("from", Prop::Str, true), ("to", Prop::Str, true)]] => Dispatch::Post("/api/admin/tags/rename");
    "fetch_metadata" false "对一本书运行一个元数据来源（filename、comicinfo、ehentai、bangumi、anilist）。apply 为假时只预览、不写入。" => [ID_F, FETCH_F] => Dispatch::PostId("/api/archives", "/metadata");
    "metadata_status" true "每个在线来源的队列长度、待确认的候选数、是否暂停，以及翻译数据库的状态。" => [] => Dispatch::Get("/api/admin/metadata");
    "metadata_queue" true "在线来源查找队列里的书。翻页时把上一页最后一条的 id、provider 作为 after、after_provider。" => [PAGE_F] => Dispatch::Get("/api/metadata/queue");
    "queue_metadata" false "把书放进一个在线来源（ehentai、bangumi、anilist）的后台查找队列，一次 1 到 1000 本。" => [&[("provider", Prop::Str, true), ("ids", Prop::IntArr, true)]] => Dispatch::Post("/api/metadata/queue");
    "metadata_candidates" true "在线来源查到、等确认的候选：archive 是书现在的元数据，found 是将要写入的内容。翻页同 metadata_queue。" => [PAGE_F] => Dispatch::Get("/api/metadata/candidates");
    "get_metadata_candidate" true "一条候选。" => [CAND_F] => Dispatch::CandGet;
    "update_metadata_candidate" false "整个替换一条候选将要写入的内容，例如把标签、简介译成中文后写回。" => [CAND_F, FOUND_F] => Dispatch::CandPut;
    "approve_metadata_candidate" false "批准一条候选并写入。给了 found 时写它，不管存着的内容。" => [CAND_F, &[("found", Prop::FoundObj, false)]] => Dispatch::CandApprove;
    "reject_metadata_candidate" false "拒绝一条候选，删掉它，不写入。" => [CAND_F] => Dispatch::CandDelete;
}

fn prop_json(prop: Prop) -> Value {
    match prop {
        Prop::Int => json!({ "type": "integer" }),
        Prop::Str => json!({ "type": "string" }),
        Prop::Bool => json!({ "type": "boolean" }),
        Prop::OptStr => json!({ "type": ["string", "null"] }),
        Prop::IntArr => json!({ "type": "array", "items": { "type": "integer" } }),
        Prop::StrArr => json!({ "type": "array", "items": { "type": "string" } }),
        Prop::StrOrIntArr => json!({ "type": "array", "items": { "type": ["string", "integer"] } }),
        Prop::TagArr => json!({
            "type": "array",
            "items": {
                "type": "object",
                "properties": { "namespace": { "type": "string" }, "value": { "type": "string" } },
                "required": ["namespace", "value"],
            }
        }),
        Prop::IntDesc(d) => json!({ "type": "integer", "description": d }),
        Prop::StrDesc(d) => json!({ "type": "string", "description": d }),
        Prop::Lim(max) => json!({ "type": "integer", "minimum": 1, "maximum": max }),
        Prop::Enum(v) => json!({ "type": "string", "enum": v }),
        Prop::GroupSeries => {
            json!({ "type": "string", "enum": ["series"], "description": "按系列合并，每个系列只列一项" })
        }
        Prop::SearchObj => json!({ "type": "object", "properties": fields_map(&[SEARCH_F]).0 }),
        Prop::FoundObj => json!({ "type": "object", "properties": fields_map(&[FOUND_F]).0 }),
    }
}

fn fields_map(groups: &[&[Field]]) -> (Map<String, Value>, Vec<&'static str>) {
    let (mut props, mut req) = (Map::new(), Vec::new());
    for group in groups {
        for &(name, prop, required) in *group {
            props.insert(name.into(), prop_json(prop));
            if required {
                req.push(name);
            }
        }
    }
    (props, req)
}

struct ToolCache {
    list_result: Value,
    schemas: Vec<Value>,
}

fn tool_cache() -> &'static ToolCache {
    static CACHE: OnceLock<ToolCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        let schemas: Vec<Value> = TOOLS
            .iter()
            .map(|&(_, _, _, fields, _)| {
                let (props, req) = fields_map(fields);
                json!({ "type": "object", "properties": props, "required": req })
            })
            .collect();
        let tools: Vec<Value> = TOOLS
            .iter()
            .zip(&schemas)
            .map(|(&(name, ro, desc, _, _), s)| {
                json!({"name": name, "description": desc, "inputSchema": s, "annotations": {"readOnlyHint": ro}})
            })
            .collect();
        ToolCache { list_result: json!({ "tools": tools }), schemas }
    })
}

struct Call {
    method: Method,
    path: String,
    query: Vec<(&'static str, String)>,
    body: Option<Value>,
}

fn build_call(
    fields: &[&[Field]],
    dispatch: Dispatch,
    a: &Map<String, Value>,
) -> std::result::Result<Call, String> {
    let int = |k: &str| {
        a.get(k)
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("缺少整数参数 {k}"))
    };
    let keys = || fields.iter().flat_map(|g| g.iter().map(|&(k, ..)| k));
    let pick_except = |skip: Option<&str>| {
        Value::Object(
            keys()
                .filter(|&k| Some(k) != skip)
                .filter_map(|k| Some((k.into(), a.get(k)?.clone())))
                .collect(),
        )
    };
    let cand = || -> std::result::Result<String, String> {
        let p = a
            .get("provider")
            .and_then(Value::as_str)
            .ok_or("缺少字符串参数 provider")?;
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err("provider 无效".into());
        }
        Ok(format!("/api/metadata/candidates/{}/{p}", int("id")?))
    };
    let req = |method, path, body| Call {
        method,
        path,
        query: Vec::new(),
        body,
    };
    match dispatch {
        Dispatch::Get(path) => {
            let mut query = Vec::new();
            for k in keys() {
                match a.get(k) {
                    None | Some(Value::Null) => {}
                    Some(Value::String(s)) => query.push((k, s.clone())),
                    Some(Value::Number(n)) => query.push((k, n.to_string())),
                    Some(Value::Bool(b)) => query.push((k, b.to_string())),
                    Some(_) => return Err(format!("参数 {k} 的类型不对")),
                }
            }
            Ok(Call {
                method: Method::GET,
                path: path.into(),
                query,
                body: None,
            })
        }
        Dispatch::GetId(base) => Ok(req(Method::GET, format!("{base}/{}", int("id")?), None)),
        Dispatch::GetIdTail(base, tail) => Ok(req(
            Method::GET,
            format!("{base}/{}{tail}", int("id")?),
            None,
        )),
        Dispatch::PageSha256 => {
            let page = int("page")?;
            if page < 0 {
                return Err("参数 page 不能为负数".into());
            }
            let mut query = Vec::new();
            match a.get("v") {
                None | Some(Value::Null) => {}
                Some(Value::String(s)) => query.push(("v", s.clone())),
                Some(_) => return Err("参数 v 必须是字符串".into()),
            }
            Ok(Call {
                method: Method::GET,
                path: format!("/api/archives/{}/pages/{page}/sha256", int("id")?),
                query,
                body: None,
            })
        }
        Dispatch::Post(path) => Ok(req(Method::POST, path.into(), Some(pick_except(None)))),
        Dispatch::PatchId(base) => Ok(req(
            Method::PATCH,
            format!("{base}/{}", int("id")?),
            Some(pick_except(Some("id"))),
        )),
        Dispatch::PostId(base, tail) => Ok(req(
            Method::POST,
            format!("{base}/{}{tail}", int("id")?),
            Some(pick_except(Some("id"))),
        )),
        Dispatch::CandGet => Ok(req(Method::GET, cand()?, None)),
        Dispatch::CandPut => Ok(req(
            Method::PUT,
            cand()?,
            Some(Value::Object(
                FOUND_F
                    .iter()
                    .filter_map(|&(k, ..)| Some((k.into(), a.get(k)?.clone())))
                    .collect(),
            )),
        )),
        Dispatch::CandApprove => Ok(req(
            Method::POST,
            format!("{}/approve", cand()?),
            a.get("found").cloned(),
        )),
        Dispatch::CandDelete => Ok(req(Method::DELETE, cand()?, None)),
        Dispatch::SetMember => {
            let m = a
                .get("member")
                .and_then(Value::as_bool)
                .ok_or("缺少布尔参数 member")?;
            let method = if m { Method::PUT } else { Method::DELETE };
            Ok(req(
                method,
                format!(
                    "/api/categories/{}/archives/{}",
                    int("category")?,
                    int("archive")?
                ),
                None,
            ))
        }
    }
}

impl App {
    pub(crate) fn mcp_router(&self) -> Router<App> {
        Router::new()
            .route("/mcp", post(handle))
            .layer(axum::middleware::from_fn(crate::admin::same_origin))
    }

    async fn call_api(&self, call: Call, credentials: &HeaderMap) -> Result<(StatusCode, Vec<u8>)> {
        let mut uri = call.path;
        if !call.query.is_empty() {
            uri.push('?');
            uri.push_str(&serde_urlencoded::to_string(&call.query).map_err(Error::bad_request)?);
        }
        let body_str = call.body.map(|b| b.to_string());
        let mut hops = 0usize;
        loop {
            let mut req = Request::builder().method(call.method.clone()).uri(&uri);
            for name in [header::AUTHORIZATION, header::COOKIE] {
                for val in credentials.get_all(&name) {
                    req = req.header(&name, val);
                }
            }
            let body = match &body_str {
                Some(b) => {
                    req = req.header(header::CONTENT_TYPE, "application/json");
                    Body::from(b.clone())
                }
                None => Body::empty(),
            };
            let resp = self
                .api_router()
                .oneshot(req.body(body).map_err(Error::bad_request)?)
                .await
                .unwrap_or_else(|n| match n {});
            let status = resp.status();
            if call.method == Method::GET
                && status == StatusCode::TEMPORARY_REDIRECT
                && hops == 0
                && let Some(loc) = resp
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                && loc.starts_with("/api/")
            {
                uri = loc.to_owned();
                hops += 1;
                continue;
            }
            let bytes = to_bytes(resp.into_body(), usize::MAX)
                .await
                .map_err(|e| Error::Write(e.to_string()))?;
            return Ok((status, bytes.to_vec()));
        }
    }
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}
fn rpc_err(id: Value, code: i64, msg: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg.into() } })
}

async fn handle(
    State(app): State<App>,
    headers: HeaderMap,
    body: std::result::Result<Json<Value>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return Json(rpc_err(Value::Null, -32700, "请求体不是 JSON")).into_response();
    };
    let replies = match body {
        Value::Array(msgs) if msgs.is_empty() => {
            Some(rpc_err(Value::Null, -32600, "批量请求不能是空数组"))
        }
        Value::Array(msgs) if msgs.len() > MAX_BATCH => Some(rpc_err(
            Value::Null,
            -32600,
            format!("批量请求最多 {MAX_BATCH} 条"),
        )),
        Value::Array(msgs) => {
            let mut out = Vec::new();
            for m in msgs {
                out.extend(handle_message(&app, &headers, m).await);
            }
            (!out.is_empty()).then_some(Value::Array(out))
        }
        msg => handle_message(&app, &headers, msg).await,
    };
    replies.map_or_else(
        || StatusCode::ACCEPTED.into_response(),
        |r| Json(r).into_response(),
    )
}

async fn handle_message(app: &App, headers: &HeaderMap, message: Value) -> Option<Value> {
    let bad = |m: &str| Some(rpc_err(Value::Null, -32600, m));
    let Value::Object(f) = &message else {
        return bad("消息必须是对象");
    };
    if f.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return bad("jsonrpc 必须是 \"2.0\"");
    }
    let id = match f.get("id") {
        None => None,
        Some(v @ (Value::String(_) | Value::Number(_))) => Some(v.clone()),
        Some(_) => return bad("id 必须是字符串或数字"),
    };
    let method = match f.get("method") {
        Some(Value::String(m)) => m.clone(),
        Some(_) => return bad("method 必须是字符串"),
        None if id.is_some() && (f.contains_key("result") || f.contains_key("error")) => {
            return None;
        }
        None => return bad("缺少 method"),
    };
    let params = match f.get("params") {
        None | Some(Value::Null) => Value::Null,
        Some(p @ Value::Object(_)) => p.clone(),
        Some(_) => {
            return Some(rpc_err(
                id.unwrap_or(Value::Null),
                -32600,
                "params 必须是对象",
            ));
        }
    };
    let id = id?;
    Some(match method.as_str() {
        "initialize" => {
            let req = params.get("protocolVersion").and_then(Value::as_str);
            let ver = PROTOCOL_VERSIONS
                .iter()
                .find(|v| Some(**v) == req)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            rpc_ok(
                id,
                json!({
                    "protocolVersion": ver, "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "shuku", "version": env!("CARGO_PKG_VERSION") }, "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(id, tool_cache().list_result.clone()),
        "tools/call" => call_tool(app, id, &params, headers).await,
        other => rpc_err(id, -32601, format!("不支持的方法 {other}")),
    })
}

async fn call_tool(app: &App, id: Value, params: &Value, credentials: &HeaderMap) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return rpc_err(id, -32602, "缺少工具名 name");
    };
    let Some((idx, &(_, _, _, fields, dispatch))) =
        TOOLS.iter().enumerate().find(|(_, t)| t.0 == name)
    else {
        return rpc_err(id, -32602, format!("没有工具 {name}"));
    };
    let empty = Map::new();
    let args = match params.get("arguments") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(a)) => a,
        Some(_) => return rpc_err(id, -32602, "arguments 必须是对象"),
    };
    if let Some(unknown) = args.keys().find(|k| {
        tool_cache().schemas[idx]["properties"]
            .get(k.as_str())
            .is_none()
    }) {
        return rpc_err(id, -32602, format!("工具 {name} 没有参数 {unknown}"));
    }
    let call = match build_call(fields, dispatch, args) {
        Ok(call) => call,
        Err(msg) => return rpc_err(id, -32602, msg),
    };
    let (text, is_error) = match app.call_api(call, credentials).await {
        Ok((status, bytes)) => {
            let mut text = if bytes.is_empty() {
                json!({ "status": status.as_u16() }).to_string()
            } else {
                String::from_utf8_lossy(&bytes).into_owned()
            };
            if text.len() > RESULT_LIMIT {
                let cut = (0..=RESULT_LIMIT)
                    .rev()
                    .find(|&i| text.is_char_boundary(i))
                    .unwrap_or(0);
                text.truncate(cut);
                text.push_str("\n…（结果太长，已截断，请缩小范围或减小 limit）");
            }
            (text, !status.is_success())
        }
        Err(e) => (e.to_string(), true),
    };
    rpc_ok(
        id,
        json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }),
    )
}
