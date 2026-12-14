# HTTP API（M1）

服务端和网页客户端共同遵守本文件定义的接口。所有接口都在 `/api` 下，请求和响应都是 JSON（图片接口除外）。出错时返回合适的状态码和 `{"error": "说明"}`。认证见下面的“认证”一节，默认不需要令牌；Host 不是 IP、`localhost`、不带点的主机名或控制台设置里允许的域名时，所有路径都返回 421（防 DNS rebinding）。

ID 都是 SQLite 的归档主键，JSON 里用数字表示。时间戳都是 Unix 毫秒，只有 `date_added` 是 Unix 秒（沿用 LRR 的数据）。

## 认证

每台设备（浏览器、阅读程序、agent）一个令牌，可以单独吊销。令牌形如 `shuku_` 加 64 个十六进制字符，只在新建时显示一次，服务端只存它的摘要。

- `/mcp` 总是要令牌。
- `/api` 默认不要，和以前一样只在局域网里用。控制台打开“网页端也需要令牌”（`require_token`）以后，除了 `GET /api/auth`、`GET /api/info` 和 `/api/auth/session`，都要令牌。
- 网页、网页端的静态文件不要令牌；网页端收到 401 时转到 `/login`。

令牌放在 `Authorization: Bearer <令牌>` 头里，`Bearer` 不分大小写；网页端登录后由服务端放进 HttpOnly、`SameSite=Strict` 的 cookie，名字是 `shuku_token_<监听端口>`，同一台机器上的几个实例互不覆盖。请求带了 `Authorization` 头而令牌无效、已吊销或者头的格式不对时，即使这个接口不需要令牌也返回 401，好让程序发现令牌失效。401 带 `WWW-Authenticate: Bearer`。需要令牌时，图片接口的 `Cache-Control` 从 `public` 改成 `private`，共享缓存不会把一台设备取到的图片转给别的设备。

`GET /api/info`：服务器信息，总是不需要令牌，带 `Access-Control-Allow-Origin: *`，桌面和 Android 客户端添加服务器时用它确认地址并看要不要令牌。

```json
{ "name": "本子", "version": "0.1.0", "archives": 12804, "require_token": true }
```

`name` 是控制台设置的书库名，没设置时是“书库”；`archives` 是书库里的本数。

`GET /api/auth`：`{"require_token": false, "device": {"id": 3, "name": "客厅 iPad"}}`，没登录时 `device` 为 `null`。

`PUT /api/auth`：`{"require_token": true}` 打开或关闭。打开时这个请求本身必须带有效的令牌，否则返回 409，免得一打开就把自己挡在外面。

`POST /api/auth/session`：网页端登录，请求体 `{"token": "shuku_…"}`，令牌有效时返回 `{"device": {...}}` 并设置 cookie，无效时返回 401。`DELETE /api/auth/session` 清掉 cookie，返回 204。

`GET /api/admin/tokens`：`{"tokens": [{"id": 3, "name": "客厅 iPad", "created_at": 1761800000000, "last_used_at": 1761900000000}]}`，时间是 Unix 毫秒，最近使用时间最多每 10 分钟更新一次，从没用过时为 `null`。

`POST /api/admin/tokens`：请求体 `{"name": "客厅 iPad"}`，名字去掉首尾空白后不能为空，最多 100 个字。返回 201 和上面的一项，外加只出现这一次的 `token`。

`DELETE /api/admin/tokens/{id}`：吊销，返回 204；不存在时返回 404。

令牌也可以在服务器上用命令行管理，服务运行时也能用，马上生效：`shuku token create <设备名>`、`shuku token list`、`shuku token revoke <ID>`。

## MCP

`POST /mcp` 是给 agent 用的 MCP 服务（Streamable HTTP 传输，协议版本 2025-06-18，也接受 2025-03-26 和 2024-11-05）。总是要令牌。每次 POST 一条 JSON-RPC 消息，请求回一条 JSON，通知回 202；2025-03-26 版的批量（一个数组）也接受，按顺序回每个请求的结果。格式不对的消息（`jsonrpc` 不是 `"2.0"`、`id` 不是字符串或数字、`method` 不是字符串、`params` 不是对象）返回 -32600，什么都不做。不开 SSE 流，也没有会话，`GET /mcp` 返回 405。

每个工具对应上面的一个 `/api` 接口：调用工具时服务端在进程里带着调用方的令牌请求那个接口，校验、认证和写入规则和网页端一样，接口的 JSON 响应原样放进工具结果的文本里（超过 200 KB 截断）。接口返回 4xx、5xx 时工具结果的 `isError` 为真，文本是 `{"error": "..."}`；参数缺了、类型不对、有工具不认识的参数或者工具不存在时返回 JSON-RPC 错误 -32602，什么都不做。

| 工具 | 接口 |
| --- | --- |
| `search`、`random_archive`、`recent`、`tag_facets`、`suggest_tags` | 搜索、随机、最近阅读、标签统计和补全 |
| `get_archive`、`get_series`、`list_categories` | 详情、系列、分类列表 |
| `edit_archive`、`batch_edit`、`rename_tag` | 编辑、批量修改、标签改名 |
| `create_category`、`set_category_member` | 新建分类、加进或移出分类 |
| `fetch_metadata`、`metadata_status`、`metadata_queue`、`queue_metadata` | 运行元数据来源、来源状态、查找队列 |
| `metadata_candidates`、`get_metadata_candidate`、`update_metadata_candidate`、`approve_metadata_candidate`、`reject_metadata_candidate` | 候选的列出、读取、改写、批准和拒绝 |

请 agent 帮忙翻译在线来源查到的元数据时，先在控制台给那个来源打开 `review`，用 `queue_metadata` 把书放进队列，再让 agent 用 `metadata_candidates` 读候选、`update_metadata_candidate` 写回译好的标签和简介、`approve_metadata_candidate` 批准。

## 共用对象

`Progress`：

```json
{ "page": 12, "client_time": 1761800000000, "finished": false }
```

`page` 从 0 开始。`finished` 是这本读到过最后一页，之后重读到前面也保持为真。没有进度时字段为 `null`。

`ArchiveItem`（列表项）：

```json
{
  "id": 42,
  "title": "作品名 第1卷",
  "page_count": 180,
  "is_new": false,
  "progress": { "page": 12, "client_time": 1761800000000, "finished": false },
  "cover_url": "/api/archives/42/thumbnail?v=<图片版本>",
  "date_added": 1700000000,
  "source_url": null,
  "tags": [
    { "namespace": "", "values": ["独立标签"] },
    { "namespace": "artist", "values": ["某某"] }
  ],
  "categories": [2],
  "series": { "id": 3, "name": "作品名", "volume": 1, "volumes": 12, "unit": "volume" }
}
```

`categories` 和归档详情里的一样，是这本书所在的静态分类，书库列表视图每行的书签按钮靠它判断收藏了没有。

`series` 是这本书所属的系列、它的序号、这个系列一共几本，以及系列单位 `unit`（`"volume"` 表示按卷、`"chapter"` 表示按话、`null` 表示裸数字、无编号或卷话混杂），不属于系列时为 `null`。`volume` 是系列里排序用的序号：卷号或话数，`第10.2話` 这样的带小数；番外等附加篇是 10000 加它自己的序号（`番外` 是 10000，`番外2` 是 10002）；第一级目录为一部作品时名字里认不出序号的书是 20000。只有一本的系列不算系列，这时也是 `null`。系列由扫描按路径认出，规则见 [docs/server.md](server.md#系列和卷)。

列表项带上全部标签和加入时间、来源，网页端在列表和标签弹窗里直接显示，不用逐本请求详情。LRR 把加入时间和来源存成 `date_added`、`source` 标签，Shuku 存在归档表的列里，显示时由网页端还原成这两行。`tags` 的格式与归档详情相同。

`cover_url` 和页面 URL 都由服务端生成，客户端原样使用，不自己拼接。URL 里的 `v` 是不透明的图片版本，不能从快速指纹推算。重扫换版后，旧 URL 回源返回 404，此时重新读取页面清单。

## 搜索

`GET /api/search?q=&category=&filter=&sort=&order=&after=&limit=&group=`

- `q`：LRR 风格的搜索语句，语法见 `docs/plan/m1-backend.md` 的 T3。为空时返回全部。和 LRR 一样支持 `pages:` 和 `read:` 数值条件：后面跟 `>`、`<`、`>=`、`<=`、`=` 或不带运算符的非负整数，例如 `pages:>20`、`read:0`，前面加 `-` 表示排除。`read:` 比较的是读到的页码，从 1 开始，没读过是 0，所以 `read:0` 是没读过的书。查询同名标签时要转义命名空间的首字母，例如 `"\read:0"`；只加双引号仍是数值条件。
- `category`：分类 ID（见下面的分类接口），只返回这个分类里的归档，和 `q` 同时生效。静态分类按成员筛选；动态分类按它的搜索语句筛选，语句 Shuku 还不能解析时这个分类为空。分类不存在时返回 400。
- `tag`：可以重复，每个都是要完整匹配的标签名（`artist:某某`，没有命名空间时只有值，不分大小写），全部同时生效。书库筛选行上选中的收藏标签用它查：搜索语句里没有命名空间的词条总是子串匹配，表达不了“正好是这个标签”。随机接口也接受，批量接口按搜索条件选书时写成 `"tags": [...]`。
- `filter`：书库页的快捷筛选，逗号分隔，同时生效。`new` 是新入库还没读过的书（`is_new` 为真且没有进度），`unread` 是没读过的，`reading` 是现在停在最后一页之前的（包括读完以后又从头重看的），`finished` 是读到过最后一页的（之后重读到前面也算，见进度上报），`unfinished` 是从没读到过最后一页的（包括没读过的，书库页“隐藏读完的”开关用它），`untagged` 是一个标签都没有的。其他值返回 400。
- `sort`：`title`（默认，标题自然序）、`date`（加入时间）、`pages`（页数）或 `ns:<命名空间>`（按这个命名空间下的标签值自然序，例如 `ns:artist` 按作者）。按命名空间排序时，一本有几个值取自然序最小的那个，没有这个命名空间的在升序时排在最后，同值按标题；`order` 反向时整个排列倒过来，没有这个命名空间的排到最前，同值的标题次序也倒过来。某个命名空间第一次用来排序时要先算一遍排列（30 万本的合成数据上约 60 ms），之后缓存到快照重建。其他值返回 400。
- `order`：`asc` 或 `desc`。不给时加入时间是新的在前，其余从小到大。
- `after`：上一页响应里的 `next_after`，第一页不传。
- `offset`：在 `after` 之后再跳过这么多条，书库页按页码翻页用，默认 0。
- `limit`：默认 50，上限 200。
- `group`：`series` 时同一系列在结果里只留卷号最小的一卷，`total` 也按留下的算，书库页据此给每个系列只显示一张卡。搜到系列里的某几卷时留下的是其中卷号最小的那一卷。不给时每卷单独列出。其他值返回 400。

响应：

```json
{
  "reading_revision": 1797000000000,
  "total": 1234,
  "next_after": 99,
  "degraded": false,
  "items": [ArchiveItem]
}
```

`next_after` 为 `null` 表示没有下一页。`degraded` 为 `true` 表示语句里有 M1 还不支持的通配符位置，已经降级为分段子串匹配，结果可能比预期多，客户端可以提示用户。语句有错误或用到还不支持的写法（例如 `pages:!=20`、`rating:>3` 这类比较，或排除条件中间的通配符）时返回 400。`after` 指向的归档已不存在时返回 400，客户端应从第一页重新开始。

扫描确认缺失的归档不参与搜索、计数、系列分组、最近阅读和推荐。详情仍可按原 ID 访问。搜索结果和列表项来自服务端的内存快照。阅读进度提交后，服务端先增量更新列表项、`read:` 和阅读状态筛选，再确认写入。已经在途的查询仍可能返回旧快照，可用下文的 `reading_revision` 追上新进度。

## 分类

`GET /api/categories`

书库页搜索框下面的一排按钮，和 LRR 首页一样是用户自己的分类（从 LRR 导入），置顶的在前，再按名字排。`count` 是分类里的本数，和搜索结果一样来自内存快照。`new_count` 是同一快照里全库的新书本数，等于不带其他条件、也不折叠系列的 `filter=new` 搜索总数。

```json
{
  "reading_revision": 1797000000000,
  "new_count": 17,
  "categories": [
    {
      "id": 2, "name": "Favorites", "pinned": true, "dynamic": false, "count": 812,
      "bookmark": true, "duplicates": false
    }
  ]
}
```

`bookmark` 为真的是书签按钮对应的分类，和 LRR 的书签一样，点一下把书加进或移出它。迁移工具不读 LRR 的设置，所以服务端按名字认：名字是 `Favorites`（不分大小写）或“收藏”的静态分类，同名的取编号最小的一个，最多一个分类为真。`duplicates` 为真的是 LRR 查重插件留下的 `DuplicateArchives` 静态分类（同名的取编号最小的一个），书库页不把它当书架显示，控制台的问题页把它的书列在“重复文件”下面。

下面几个接口修改分类。没有打开“网页端也需要令牌”时，它们和进度上报一样不要令牌，只在局域网里用；和控制台一样，`Sec-Fetch-Site` 不是 `same-origin` 或 `none`、或者 `Origin` 与 `Host` 不一致的请求返回 403。写入提交后服务端立即刷新快照里的分类，紧接着的分类列表和按分类搜索已经是新的。

`POST /api/categories`：新建分类，请求体 `{"name": "收藏", "search": "", "pinned": false}`，`search` 和 `pinned` 可省略。`name` 去掉首尾空白后不能为空，最多 100 个字。`search` 非空是动态分类，语句要能被搜索接口解析，否则返回 400。成功返回 201 和 `{"id": 7}`。名字可以重复。

`PATCH /api/categories/{id}`：改 `name`、`search`、`pinned` 中给出的字段，校验同上，成功返回 204。静态分类和动态分类不能互相转换：给静态分类设非空的 `search`、或者把动态分类的 `search` 设为空，返回 400。

`DELETE /api/categories/{id}`：删除分类和它的成员关系，归档本身不动，返回 204。

`PUT /api/categories/{id}/archives/{archive}`、`DELETE /api/categories/{id}/archives/{archive}`：把归档加进静态分类或移出，返回 204。已经在（或已经不在）分类里时同样返回 204。动态分类返回 400。

以上接口在分类或归档不存在时返回 404。迁移工具重新导入 LRR 的分类时，会按 LRR 的现状整体替换那些从 LRR 来的分类的成员，在 Shuku 里对它们做的增删会被覆盖；在 Shuku 里新建的分类不受影响。

## 收藏的标签

`GET /api/saved-tags`：`{"tags": ["artist:某某", "long hair"]}`，按收藏的先后排列。书库页把它们放在筛选行的分类后面，选中的用搜索接口的 `tag` 参数查，和其他条件取交集。列表存在服务端，所有设备共用。

`PUT /api/saved-tags` 收藏、`DELETE /api/saved-tags` 取消，请求体都是 `{"tag": "artist:某某"}`，返回改完的整个列表。标签去掉首尾空白、转成小写后存，不能为空，最多 200 个字，最多收藏 100 个；收藏过的再收藏、没收藏的取消都不报错。写请求和分类一样要求同源。

## 标签统计和补全

`GET /api/facets?q=&category=&filter=&limit=`

返回搜索语句 `q` 的结果里出现最多的标签。`q`、`category`、`filter` 的语法和错误处理与搜索相同。`limit` 默认 20，范围 1 到 100。网页端的书库页现在显示分类，不再用这个接口。

`GET /api/tags?prefix=&limit=`

搜索框补全用，返回完整名或冒号后的值以 `prefix` 开头的标签（按小写匹配），按全库的本数排序；不够 `limit` 个时，再按本数补上值的中间含有 `prefix` 的标签（输入“hair”也能提示“long hair”）。`prefix` 必填，为空时返回空列表。`limit` 默认 10，范围 1 到 100。

两个接口的响应格式相同。标签统计按本数从多到少、同数时按标签名排列；补全先列开头就匹配的、再列中间含有的，两组各自这样排列。`tag` 是小写的完整标签名，没有命名空间的标签不带冒号：

```json
{ "tags": [{ "tag": "artist:某某", "count": 12 }] }
```

## 入库前查重

`POST /api/archives/check-duplicate` 是只读查询，沿用本实例的 API 认证。调用方不必上传漫画、提供暂存路径或调用 MCP。查询覆盖这个 Shuku 实例所有未标为缺失的归档，包括多卷系列里的每一卷，不受书库分页、分类和搜索条件限制。

请求体的 `page_sha256` 是**每页图片文件解压后的原始字节**的 SHA-256，编码为 64 位十六进制，大小写均可。每页填一次，哪怕两页相同。只取 Shuku 支持的图片（jpg、jpeg、jfif、png、gif、webp、avif、jxl、bmp），不取目录、`__MACOSX` 和 `._` 条目、ComicInfo.xml 或其他附带文件。至少需要一页；空列表、非法摘要或错误的 JSON 返回 400。

```json
{"page_sha256":["6c63cc5063ac82d8bbc925f9a31adf3a87f1510c021e0fde51854d60484b5019","4495c163ec0c65f1326b768135003cc49f436e67d59c98ac8011e6d59c9f19b9"]}
```

服务端不比较页名、顺序、归档名、压缩方式或书籍元数据。只有所有页的摘要和每种摘要的出现次数都相同才算完全重复。重新编码图片或改写图片文件内的 EXIF 会改变字节，不是这里的完全重复。

```json
{"status":"duplicate","matches":[{"id":42,"path":"漫画/作品.cbz"}],"pending_archives":0}
```

| `status` | 含义 |
| --- | --- |
| `duplicate` | 索引完整。返回所有命中的归档 ID 和各自一个相对内容目录的文件路径；同一 ID 有多份文件也只列一次。 |
| `no_duplicate` | 最近一次完整扫描的书库已全部建好索引，没有命中。 |
| `unknown` | 未能判定。可能仍在扫描、扫描有失败、尚有归档未取得页面指纹，或命中的路径已变。即使 `matches` 为空，也不能当作无重复；非空时只表示已核实的部分命中。 |

当 `status` 为 `unknown` 时，`coverage.reason` 说明查重范围受限的原因。`archive_format_failures` 表示最近一次稳定的扫描只遇到单个归档的格式或解析错误，其余已登记归档的页面指纹已齐，`coverage.failed_archives` 给出失败数量。若此时 `matches` 为空，客户端可以提示已索引范围内没有命中。其它原因包括 `scan_not_started`、`scan_in_progress`、`scan_changed`、`scan_failed`、`pending_fingerprints` 和 `indexed_match_changed`。

三种结果均为 HTTP 200。`pending_archives` 是已登记但尚未取得页面指纹的非缺失归档数；它不包含扫描失败而未入库的文件，不能代替 `status`。查重请求不会启动扫描、补算索引、合并记录或删除文件。尚未扫描到的新文件不在这次查询的范围内。

## 归档详情

`GET /api/archives/{id}`

```json
{
  "id": 42,
  "title": "作品名 第1卷",
  "summary": "",
  "page_count": 180,
  "is_new": false,
  "date_added": 1700000000,
  "source_url": null,
  "file_size": 123456789,
  "path": "作品/作品名 第1卷.cbz",
  "missing": false,
  "progress": null,
  "cover_url": "/api/archives/42/thumbnail?v=<图片版本>",
  "categories": [2],
  "tags": [
    { "namespace": "", "values": ["独立标签"] },
    { "namespace": "artist", "values": ["某某"] }
  ]
}
```

`categories` 是这本书所在的静态分类的 ID，按 ID 升序；动态分类不列出。

属于系列的书另有 `"series": {"id": 3, "name": "作品名", "previous": 41, "next": 43, "unit": "volume"}`，`previous` 和 `next` 是按序号排的前一本和后一本，没有时为 `null`；`unit` 直接读取当前内存快照的系列单位缓存（刚入库尚未刷新快照时为 `null`）；不属于系列时 `series` 为 `null`。详情直接读数据库，扫描刚认出的系列和前后跳转在这里立即可见，列表项里的 `series` 要等快照刷新。

## 系列

`GET /api/series/{id}`

```json
{ "id": 3, "name": "作品名", "unit": "volume", "items": [ArchiveItem] }
```

`items` 是该系列的全部归档，按序号排列，同序号按归档 ID；`unit` 为 `"volume"`、`"chapter"` 或 `null`。系列不存在或只有一本时返回 404。

## 相似作品

`GET /api/archives/{id}/similar?limit=`

按标签和这本最相似的书，最相似的在前，详情页最后一排和书库详情抽屉里的“相似作品”用它。`limit` 默认 12，范围 1 到 100。

```json
{ "items": [ArchiveItem] }
```

两本共有的每个标签记一份权重 ln(全部本数 / 带这个标签的本数)，越少见的标签权重越高，按总分排，同分按标题自然序。带这个标签的书超过全部的 1/10 且多于 100 本时（例如语言）不计。不含这本自己和同一系列的其他卷；别的系列只列得分最高的一卷。和搜索一样读内存快照，还不在快照里的编号返回空列表。

`tags` 按命名空间分组，组按命名空间名排序，没有命名空间的标签放在 `namespace` 为空字符串的组里。

`path` 是相对内容目录的路径。`missing` 为 `true` 表示扫描已确认归档缺失，或打开详情时发现路径不存在。有副本时，`path` 优先返回可读路径，`files` 列出所有登记的相对路径和各自的 `missing`、`deletable`。删除记录时会再次核实所有路径。`deletable` 为 `true` 表示服务能写原文件所在的目录（散放图片的文件夹看文件夹本身），可以用下面的 `?file=true` 连文件一起删除；内容目录只读挂载时为 `false`。

## 编辑和删除

下面几个接口修改数据。和分类接口一样默认不要令牌，跨站请求返回 403。

`PATCH /api/archives/{id}`

改一本书的标题、简介、来源或标签，只改给出的字段，成功时返回改完的详情（格式同上）。

```json
{ "title": "新标题", "summary": "简介", "source_url": "exhentai.org/g/1/abc",
  "tags": ["artist:某某", "language:chinese", "独立标签"] }
```

- `title` 去掉首尾空白后不能为空，最多 1000 个字。`summary` 最多 2 万字，原样保存。
- `source_url` 去掉首尾空白后为空字符串时清除来源；不要求带协议，LRR 的来源常常写成 `exhentai.org/g/…`。中间不能有空白，最多 2000 个字。
- 标签写成 `命名空间:值`，在第一个冒号处分开，没有冒号的是不带命名空间的标签，冒号两边和首尾的空白去掉。值不能为空，标签里不能有英文逗号（LRR 和网页端的编辑框都用它分隔）和换行等控制字符，每个最多 500 个字。按小写去重，已有标签保留第一次写入时的大小写；只改大小写要用下面的改名接口。
- `tags` 整体替换全部标签。`add_tags`、`remove_tags` 只加或只删，其余标签不变，适合插件补标签；它们不能和 `tags` 同时给出。每个数组最多 1000 项。
- 不认识的字段、校验失败返回 400，归档不存在返回 404。

详情立即是新的；搜索结果和列表项来自内存快照，约 10 秒后更新。被换掉的标签不再有归档用到时从标签表里删除，不再出现在补全里。

`DELETE /api/archives/{id}`

删除所有文件均已不在内容目录里的记录，连同阅读进度、分类和 Tankoubon 里的成员关系，原始文件不动，编号以后也不会再分给别的书。成功返回 204；正常返回时书库快照已刷新。记录不存在返回 404。下列情况返回 409，什么都不删：

- 文件还在（删了记录，下次扫描会把它当作新书重新入库，元数据就丢了）。
- 扫描正在进行：扫描开始时读出的失踪记录可能正要被改了名的同一个文件认领。
- 内容目录是空的：网络盘没挂载时每本书都像是丢了。

`POST /api/admin/missing/delete`

一次删除多条，请求体 `{"ids": [42, 43]}`，最多 1000 个，在一个事务里删除。条件同上，文件还在的和已经没有的不删，分别列出。三个列表按请求里的顺序，重复给出的 ID 只删一次，但照样列出：

```json
{ "deleted": [42], "present": [43], "not_found": [] }
```

删掉的记录同时从问题页的失踪列表里拿掉。扫描进行中或内容目录为空时整批返回 409。

`DELETE /api/archives/{id}?file=true`

多路径归档必须再传 URL 编码的 `path`，其值来自详情的 `files`；只删除指定文件，其他路径和书库记录保留。单路径归档先从磁盘上删除原文件，再删记录，记录的删除范围同上。散放图片的文件夹只删页面清单里的图片，文件夹里别的文件和子目录不动，删完是空文件夹时把文件夹也删掉；页面先全部挪进文件夹里的 `.shuku-deleting` 再一起删，中途挪不动时放回原处。页面清单里的图片都已经不在、文件夹因为还有别的文件留着时，只删记录。文件已经不在时只删记录，但内容目录是空的（可能没挂载）时不删。成功返回 204，记录不存在返回 404。下列情况返回 409，什么都不删：扫描正在进行；服务不能写原文件所在的目录（例如内容目录只读挂载）；文件的大小、修改时间或快速指纹和上次扫描时不同（同一路径上可能换了另一个文件，扫描后再删）；上级目录被换成了指向内容目录以外的符号链接。删除后立即重建内存快照。MCP 不提供这个操作。

`POST /api/admin/tags/rename`

请求体 `{"from": "artist:alfa", "to": "artist:alpha"}`，写法同上。`to` 已经存在时两个标签合并，原来带 `from` 的归档和 Tankoubon 都改带 `to`；两个名字只差大小写时只改显示形式。返回 `{"archives": 12}`，即原来用到 `from` 的本数。`from` 不存在时返回 404。改名后立即重建内存快照，搜索和标签统计马上是新的。

## 批量修改

`POST /api/batch`

一次给很多本加减标签、加进或移出静态分类，对应 LRR 的批量操作。要改的书用 `ids` 列出，或者用 `search` 给出和搜索接口相同的条件，改全部结果，两者必须给且只给一个：

```json
{ "ids": [1, 2, 3], "add_tags": ["artist:某某"], "remove_tags": ["todo"],
  "add_to_category": 2, "remove_from_category": 5 }
{ "ids": [1, 2, 3], "finished": true }
{ "search": { "q": "artist:某某", "category": 2, "filter": "new" }, "add_tags": ["已整理"] }
```

五种改动至少给一种。`finished` 是标记读完（`true`）或取消（`false`），规则同下面的单本接口。标签的写法和校验同编辑接口，一次最多 100 个。一批最多 10000 本，超过返回 400，请缩小范围；一批在一个事务里提交，要么全改，要么都不改。`ids` 里的归档或分类不存在时返回 404，什么都不改；按 `search` 选出的书在快照之后被删掉的跳过。动态分类不能加减成员，返回 400。返回实际改了的本数：`{"archives": 3}`。

分类和读完标记在提交后立即生效。标签和编辑接口一样，搜索结果约 10 秒后更新。和其他写接口一样受同源检查。

## 页面清单

`GET /api/archives/{id}/pages`

```json
{
  "pages": [
    {
      "width": 1200,
      "height": 1700,
      "broken": false,
      "size": 482133,
      "url": "/api/archives/42/pages/0?v=<图片版本>",
      "thumbnail_url": "/api/archives/42/pages/0/thumbnail?v=<图片版本>"
    }
  ]
}
```

`size` 是这一页图片文件的字节数，阅读器在工具栏上显示。`thumbnail_url` 是这一页的缩略图，详情页和阅读器详情面板里的页面缩略图用。

响应另有 `"webtoon": true/false`：页面高宽比的中位数达到 2 时为 `true`，网页端据此把这本当条漫，用上下连续滚动阅读。控制台设置里关掉条漫判断时总是 `false`。阅读器里的手动开关存在浏览器里，优先于这个值。

`broken` 为 `true` 的是读不出尺寸的坏页（全是 0 的图、0 字节的文件、改了扩展名的别的文件），这时 `width` 和 `height` 是 1000×1414 的占位值，请求它的图片通常返回 422。和 LRR 一样，有坏页的书照样入库。

## 图片

`GET /api/archives/{id}/pages/{n}?v=<图片版本>[&w=<宽度>]`

返回第 `n` 页（从 0 开始）的图片。不带 `w` 时返回原始字节，`Content-Type` 按图片格式设置。带 `w` 时返回缩到该宽度的 JPEG，原图不比 `w` 宽或者是动图（GIF、APNG、动画 WebP）时返回原图；缩放结果缓存在数据目录。`w` 只接受 720、1080、1440、2160 这几档，其他值返回 400，避免同一页缓存过多变体。超过 6400 万像素的图片不缩放，请求 `w` 或缩略图时返回 422。认不出格式的坏页也返回 422。

`GET /api/archives/{id}/thumbnail?v=<图片版本>`

返回封面缩到 500 宽的 JPEG。封面是第一张不是坏页的页，通常就是第 0 页。

`GET /api/archives/{id}/pages/{n}/thumbnail?v=<图片版本>`

返回第 `n` 页缩到 500 宽的 JPEG，规则和封面相同，第 0 页与封面共用同一份缓存。

这些图片接口都带 `ETag` 和 `Cache-Control: public, max-age=31536000, immutable`，受保护图片将 `public` 换成 `private`。验源通过后，匹配的 `If-None-Match` 返回 304。

服务端准备图片响应耗时达到 1 秒时，控制台日志会记录归档 ID、请求类型（页号从 0 开始）、排队时间 `queue_ms`、查库与验源时间 `lookup_verify_ms`、取图与转码时间 `image_ms`。这些时间不含网络传输和客户端解码。

## 下载原文件

`GET /api/archives/{id}/file`

返回原始归档文件，带 `Content-Disposition: attachment` 和原文件名（`filename*` 是 UTF-8 原名）。`Content-Type` 固定为 `application/octet-stream`，免得浏览器按类型改扩展名。支持 `Range` 断点续传（`If-Range` 只认响应里的 `Last-Modified`，不一致时返回整个文件）和 `If-Modified-Since`；Range 越界时返回 416，带 `Content-Range: bytes */<长度>`；不带内容指纹，所以不加永久缓存头。归档不存在或文件已经不在内容目录里时返回 404；散放图片的文件夹没有单个原文件，返回 422。

## 阅读进度

`PUT /api/archives/{id}/progress`

请求体：

```json
{ "page": 13, "client_time": 1761800005000 }
```

`client_time` 是客户端翻到这一页的时间。服务端只接受比已有记录新的上报。响应带回服务端当前的进度，客户端据此判断自己是否落后于别的设备：

```json
{ "accepted": true, "progress": { "page": 13, "client_time": 1761800005000, "finished": false } }
```

`page` 超出页数时返回 400，归档不存在时返回 404。

被接受的上报到了最后一页时，服务端记下这本“读完过”，之后再上报前面的页也不清掉，进度里的 `finished` 和 `finished` 筛选都按它算。迁移 012 给已有进度里停在最后一页的补记上。

客户端合并连续翻页时可带 `last_page_time`：本次翻页期间到达末页的 Unix 毫秒时间，不得晚于 `client_time`。只有它比之前已接受的进度更新时才补记读完，重试旧的末页记录不会撤销后来的手动取消。

服务端把一秒内到达的上报合并成一次提交。空闲后的第一条立即提交，后续请求可能为合批等待约 1 秒。提交失败不发布进度。收到成功响应时，本批接受的最终进度已写进数据库，并已更新可见书目的内存快照。

`PUT /api/archives/{id}/finished`

手动标记读完或取消，请求体是 `{"finished": true}` 或 `{"finished": false}`，返回 `{"progress": Progress}`。没有进度的书标记时记在最后一页，和读到最后一页一样；已有进度的只改 `finished`，页码和 `client_time` 不变，各设备之后的上报照常按时间比较。取消只清掉标记，没有进度时什么都不做，返回的 `progress` 是 `null`。归档不存在时返回 404。搜索结果和筛选随提交更新。

`GET /api/random?q=&category=&filter=`

在和搜索相同的条件下随机挑一本，返回 `{"id": 42}`；没有符合条件的书时返回 404。参数的语法和错误处理与搜索相同。

`GET /api/recent?limit=&group=`

最近读过的归档，按 `progress.client_time` 从新到旧，同一时刻按归档 ID 倒序。网页端书库首页的“最近阅读”一栏用它。`limit` 默认 20，范围 1 到 100。`group` 为 `series` 时按系列归并（先全量按系列取最新阅读项再截断，绝不先截断再去重），单本保留不变；若该系列最近读过的一本已读完且停在末页、且系列内存在下一本，该项附带 `"resume": { "id", "title", "page_count", "progress", "cover_url" }` 指向下一本续读目标。`group` 省略或为空时每本单独列出；其他值返回 400。从 LRR 导入的进度用 LRR 的 `lastreadtime` 作为翻页时间，所以导入后就有内容。和搜索一样读内存快照，随进度提交更新。

```json
{ "reading_revision": 1797000000000, "items": [ArchiveItem] }
```

### 订阅阅读进度

`GET /api/reading/changes?since=1797000000000`

`since` 必填，取自当前显示的搜索、分类和最近阅读结果的 `reading_revision`。这是版本号，只比较是否相等，不是翻页时间。并行请求版本不一致时传 `0` 要求重新同步。版本已变化立即返回；未变化最多等待 25 秒，超时返回 204，客户端沿用原版本继续等。响应不缓存。

```json
{ "reading_revision": 1797000000001, "patch": { "id": 42, "progress": { "page": 7, "client_time": 1797000000210, "finished": false } } }
```

- 只有一次提交、只改了一本书、最近阅读（含按系列合并榜单）的顺序、系列续读目标和各项计数都没变，才返回单本补丁。若阅读状态筛选的归属有变化，补丁还带 `filters_changed: true`。应用补丁后用新版本继续等。
- `patch: null` 表示重取列表，包括漏过多个版本、重建快照和榜单换序。搜索语句含 `read:`，或筛选可能受 `filters_changed` 影响时，也应重取列表。重取后使用列表自身的版本，以免漏掉加载期间的变化。

## 元数据功能

内置的元数据来源：本地的文件名解析和 ComicInfo.xml，在线的 E-Hentai/ExHentai（可以把标签译成中文，代替 LRR 的 ETagCN）、Bangumi 和 AniList。和 LRR 的插件一样只加标签、不删已有的标签；标题按设置决定换不换（Bangumi 和 AniList 查的是系列，不给标题）；来源地址和简介只在书还没有时写入。标题、来源或标签有变化时安排一次延迟的快照刷新。这些接口有和分类一样的同源检查。

扫描新加入的书（不是从 LRR 迁移来的，也不是移动了位置的旧书）时，打开了自动运行的文件名和 ComicInfo 在扫描的事务里直接写入；打开了自动运行的在线来源把这本书放进各自的后台队列。队列存在数据库里，服务重启后接着处理。每个来源各自限速：E-Hentai 两次查找至少隔 4 秒（被提示太快时 40 秒），Bangumi 1 秒（30 秒），AniList 2 秒（60 秒）。队列里的书不管自动运行开没开都会查，自动运行只决定新书放不放进来。只有 HTTP 服务处理队列，`shuku scan` 不联网。

在线来源打开 `review`（先放候选）后，后台查到的结果不直接写入，存成候选，等人或 agent 读取、改写（例如把标签译成中文）后批准或拒绝。每本书每个来源最多一条候选，再查一次会替换它。

Bangumi 和 AniList 按系列查：搜索词是书的 `series:` 标签（ComicInfo 的 Series、文件名解析的原作），没有时用扫描按文件夹和卷号认出的系列名，再没有时是去掉括号内容和卷号（`第3卷`、`Vol.3`、`v03`、`#3`、末尾的数字）的标题。书已有这个站的来源地址时直接取那个条目。Bangumi 加 `series:`、`artist:`（作者、作画、原作、脚本、插图）、`publisher:`、`magazine:` 和按人数排的用户标签；AniList 加 `series:`、`artist:`（Story、Art 等职位）、`genre:` 和按相关度筛过的标签。AniList 以英文和罗马字为主，中文书名多半搜不到。

`POST /api/archives/{id}/metadata`

对一本书运行一个来源。请求体 `{"provider": "filename"}`，`provider` 是 `filename`、`comicinfo`、`ehentai`、`bangumi` 或 `anilist`；在线来源还可以带 `"url"`，直接用这个画廊或条目、不搜索（`https://exhentai.org/g/123/abcdef/`、`https://bgm.tv/subject/305429`、`https://anilist.co/manga/118586`）。`"apply": false` 时只返回查到、将要写入的内容，不写入，也不存候选。返回实际写入（或将要写入）的内容，`title` 在不替换标题时为 `null`，`summary` 和 `source_url` 在书已有时为 `null`：

```json
{ "title": null, "summary": "简介", "tags": [{ "namespace": "artist", "value": "某作者" }],
  "source_url": "https://bgm.tv/subject/305429" }
```

E-Hentai 的查找顺序：指定的画廊地址、归档已有的 E-Hentai 来源地址、封面原图的 SHA-1（以图搜图）、标题里 `[数字]` 形式的画廊 ID、标题文字（有 ASCII 的 `artist` 标签时一并加入）。错误：文件名和正则匹配不上、书里没有 ComicInfo.xml、在线来源没找到都返回 422；地址无效 400；IP 被封或请求太快 503；E-Hentai 返回空页面（cookie 没设或过期）、对方出错或请求失败 502。

`GET /api/metadata/queue?provider=&after=&after_provider=&limit=`

队列里的书，按归档 ID、来源排序。`provider` 只列一个来源；翻页时把上一页最后一条的 `id` 和 `provider` 作为 `after` 和 `after_provider` 传回来；`limit` 默认 50，范围 1 到 500。`counts` 是每个来源排着的本数，`title` 来自快照，快照还没刷新到时为 `null`：

```json
{ "counts": { "bangumi": 120 }, "more": true,
  "items": [{ "id": 42, "provider": "bangumi", "title": "葬送的芙莉莲 第01卷" }] }
```

`POST /api/metadata/queue` 把书放进一个在线来源的队列，请求体 `{"provider": "bangumi", "ids": [42, 43]}`，一次 1 到 1000 本。对已在队列里的书重复请求会将任务标为手动，不重复排队，也不使在途任务失效。返回 `{"queued": [42], "not_found": [43]}`。`DELETE /api/metadata/queue?provider=` 清空一个来源的队列（不带 `provider` 时清空全部），返回 `{"removed": 12}`。

`GET /api/metadata/candidates?provider=&after=&after_provider=&limit=`

待确认的候选，排序和翻页同队列。每条带书现在的标题、简介、来源和标签（`archive`，书已经删了时为 `null`），和查到、将要写入的内容（`found`，格式同运行接口的返回）：

```json
{ "more": false,
  "items": [{ "id": 42, "provider": "anilist", "fetched_at": 1761800000000,
              "archive": { "title": "葬送的芙莉莲 第01卷", "summary": "", "source_url": null,
                           "tags": [{ "namespace": "artist", "value": "山田鐘人" }] },
              "found": { "title": null, "summary": "The adventure is over.",
                         "tags": [{ "namespace": "series", "value": "Sousou no Frieren" }],
                         "source_url": "https://anilist.co/manga/118586" } }] }
```

`GET /api/metadata/candidates/{id}/{provider}` 取一条，格式同列表里的一项。

`PUT /api/metadata/candidates/{id}/{provider}` 整个替换这条候选将要写入的内容，请求体是 `found` 那样的对象（字段都可省略，不认识的字段返回 400），按编辑接口的规则校验标签，例如 agent 把标签和简介译好后写回。返回 204。

`POST /api/metadata/candidates/{id}/{provider}/approve` 批准并写入，删掉这条候选，在一个事务里完成。请求体可以省略，也可以是 `found` 那样的对象，这时写它、不管存着的内容。返回实际写入的内容。`DELETE /api/metadata/candidates/{id}/{provider}` 拒绝，删掉候选，不写入，返回 204。候选不存在时两者都返回 404。

`GET /api/admin/settings/metadata`、`PUT /api/admin/settings/metadata`

读写设置。`PUT` 的请求体是补丁，只写要改的字段，对象逐层合并；不认识的字段返回 400，正则编译不过也返回 400。两者都返回合并后的完整设置：

```json
{
  "replace_title": true,
  "filename": { "auto": false, "trailing_tags": false, "keep_all_captures": false, "regex": "" },
  "comicinfo": { "auto": false },
  "ehentai": { "auto": false, "review": false, "exhentai": false, "language": "", "use_thumbnail": true,
               "search_gid": false, "japanese_title": false, "extra_tags": false, "expunged": false,
               "cookies_set": { "ipb_member_id": false, "ipb_pass_hash": false, "star": false, "igneous": false } },
  "translation": { "enabled": false },
  "bangumi": { "auto": false, "review": false, "prefer_chinese": true, "tag_limit": 10, "token_set": false },
  "anilist": { "auto": false, "review": false, "title": "native", "native_names": true,
               "min_tag_rank": 60, "spoilers": false }
}
```

登录 cookie 和 Bangumi 的令牌只写不读：读到的 `cookies_set` 和 `token_set` 只说有没有设置；写时用 `{"ehentai": {"cookies": {"ipb_member_id": "…", "ipb_pass_hash": "…"}}}` 和 `{"bangumi": {"token": "…"}}`，写空字符串清除。没有 Bangumi 令牌也能查，但搜不到被标成 NSFW 的条目。`filename.regex` 为空时用默认的同人志格式 `(活动) [作者] 标题 (原作) [语言]`，写法是 Rust 的 regex 语法（字符类里的 `[` 要转义），命名分组的名字就是标签的命名空间，`title` 分组是标题，`tag` 分组是不带命名空间的标签，`artist2` 这样带数字后缀的和 `artist` 是同一个命名空间。翻译数据库固定是数据目录里的 `db.text.json`，路径不能从接口改。打开翻译后，E-Hentai 的标签按 EhTagTranslation 的数据库译成中文，分类写成 `reclass:`，上传者和发布时间写成 `上传者:`、`时间戳:`，和 LRR 的 ETagCN 插件一致；不翻译时是 `category:`、`uploader:`、`timestamp:`。AniList 的 `title` 是 `series:` 用哪种标题（`native`、`romaji`、`english`）。保存设置会让暂停的来源继续。

`GET /api/admin/metadata`

每个在线来源的队列和运行状态，以及翻译数据库的状态。`queued` 和 `candidates` 是排着的本数和待确认的候选数；`done`、`failed` 和 `last_error` 只数这次启动以来的；`paused` 不为空时这个来源停着，原因是 IP 被封、cookie 或令牌无效、对方出错、网络不通或翻译数据库读不了，那本书留在队列里，别的来源照常。`translation.entries` 是载入的翻译条数。

```json
{
  "providers": {
    "ehentai": { "auto": true, "review": false, "queued": 12, "candidates": 0, "current": 4521,
                 "done": 30, "failed": 2, "last_error": "没有找到匹配的结果", "paused": null },
    "bangumi": { "auto": false, "review": true, "queued": 0, "candidates": 5, "current": null,
                 "done": 5, "failed": 0, "last_error": null, "paused": null },
    "anilist": { "auto": false, "review": false, "queued": 0, "candidates": 0, "current": null,
                 "done": 0, "failed": 0, "last_error": null, "paused": null }
  },
  "translation": { "enabled": true, "path": "/var/lib/shuku/db.text.json", "entries": 52000, "error": null },
  "cookies": true
}
```

`POST /api/admin/metadata/resume?provider=` 让暂停的来源继续（不带 `provider` 时全部），返回 204。

## 控制台

网页端的 `/admin` 页用下面这些接口。它们和其他接口一样默认不要令牌；删除失踪记录和标签改名见上面的“编辑和删除”。为了不让别的网页借浏览器触发任务，POST 和 DELETE 请求的 `Sec-Fetch-Site` 不是 `same-origin` 或 `none`、或者 `Origin` 与 `Host` 不一致时返回 403；两个头都没有的请求（curl 等）照常处理。

`GET /api/admin/status`

控制台每 5 秒请求一次。SQLite 的计数和内存快照各读一次，不逐本查询。

```json
{
  "server": { "version": "0.1.0", "started_at": 1761800000000, "content_dir": "/srv/comics",
              "data_dir": "/var/lib/shuku", "web_dir": "web/build", "listen": "0.0.0.0:3002" },
  "library": { "archives": 58756, "pages": 1912340, "bytes": 2001000000000, "hashed": 31020,
               "lrr_imported": 58548, "lrr_pending": 76403, "with_progress": 767,
               "read_last_week": 12, "categories": 3, "tankoubons": 0,
               "tags": 41207, "namespaces": 23 },
  "storage": { "database_bytes": 432013312, "wal_bytes": 3250000,
               "cache_bytes": 2576980378, "cache_files": 18302 },
  "snapshot": { "built_at": 1761800000000, "archives": 58756, "read_ms": 31, "build_ms": 58 },
  "scan": { "running": true, "started_at": 1761790000000, "finished_at": null,
            "total": 137012, "processed": 61880,
            "report": { "added": 3124, "updated": 0, "moved": 0, "unchanged": 58704, "skipped": 12, "failed": 40 },
            "error": null,
            "issues": { "failed": 37, "unreadable": 3, "missing": 0, "broken": 2 } },
  "hash": { "running": false, "started_at": null, "finished_at": null, "total": 0,
            "report": { "hashed": 0, "skipped": 0, "failed": 0 }, "error": null }
}
```

- `library.tags` 和 `namespaces` 只数至少被一本用到的标签；`read_last_week` 是翻页时间在最近 7 天内的本数。
- `storage.cache_*` 是 `数据目录/cache/images` 里的文件，每分钟最多统计一次。
- `scan` 是正在进行或服务启动以来最近一次的扫描，`report.skipped` 是不认得、只计数的其他文件。`total` 在遍历完内容目录后才有值；`issues` 是各类问题的数量，明细见下面的接口。`hash` 同理，`total` 是这轮开始时还没有完整指纹的本数。服务重启后两者都从空开始。

`GET /api/admin/issues`

当前或最近一次扫描遇到的问题，每类最多列 1000 条，`total` 是实际数量：

```json
{
  "scanning": false, "finished_at": 1761800000000,
  "failed": { "total": 1, "items": [{ "path": "a/broken.zip", "error": "zip 结构损坏" }] },
  "unreadable": { "total": 0, "items": [] },
  "missing": { "total": 1, "items": [{ "id": 42, "path": "c/gone.zip", "title": "已删除的书" }] },
  "broken": { "total": 1, "items": [{ "id": 7, "path": "d/book.zip", "title": "标题", "pages": ["01.jpg"] }] }
}
```

路径都相对内容目录。`unreadable` 是没有读权限的子目录；`missing` 列出扫描确认缺失的归档及其当前标题；重启和扫描失败都保留上次确认的状态。`broken` 是有坏页的书和坏页的条目名，存在库里（`archive.broken_pages`），不随扫描清空；状态接口的 `scan.issues.broken` 是它的本数。

`GET /api/admin/duplicates?limit=`

完整指纹相同的归档，每组按路径排列。`limit` 是最多返回的组数，默认 100，范围 1 到 500。还没算出完整指纹的归档不参与。

```json
{ "total": 214, "groups": [{ "hash": "<完整 BLAKE3>", "files": [{ "id": 7, "path": "a.zip", "title": "标题", "file_size": 43200000 }] }] }
```

同一组内多个路径可以已经指向同一个 ID。要合并仍有独立 ID 的 ZIP，发送 `POST /api/admin/duplicates/merge`，请求体为 `{"keep":7,"others":[9],"hash":"<该组完整 BLAKE3>"}`。服务端复核指纹后在一个事务里合并，返回 `{"id":7}`；指纹变化返回 409。旧详情和阅读链接转向保留的 ID；不会把对旧 ID 的删除请求转到新 ID。

`GET /api/admin/namespaces`

每个命名空间的标签数和使用次数，按使用次数从多到少。命名空间不分大小写，空字符串是没有命名空间的标签。某个命名空间下最常用的标签用 `GET /api/tags?prefix=<命名空间>:` 取。

```json
{ "namespaces": [{ "namespace": "artist", "tags": 18240, "uses": 61377 }] }
```

`GET /api/admin/logs?level=&after=&limit=`

进程内最近 1000 条日志，按时间顺序。`level` 是 `info`（默认，全部）、`warn`（警告和错误）或 `error`；`after` 是上次取到的最后一条的 `seq`，只返回更新的；`limit` 默认 200，范围 1 到 1000，超出时返回最新的那些。

```json
{ "entries": [{ "seq": 812, "time": 1761800000000, "level": "warn", "message": "扫描文件失败 path=… error=…" }],
  "started_at": 1761790000000 }
```

`seq` 每次启动从 1 开始；`started_at` 标识服务端进程，和上次不同时说明服务重启过，客户端要丢掉旧的 `after` 从头取。

`GET`、`PUT /api/admin/settings/scan` 和 `/api/admin/settings/server`

控制台设置页改的设置，存在数据库的 `setting` 表里（键 `scan` 和 `server`），所有设备共用、立即生效：

```json
{ "scan_hidden": false, "scan_interval_hours": 0, "extra_skip": ["@eaDir", "*.part"], "series_from_top_dir": false }
{ "name": "本子", "detect_webtoons": true, "allowed_hosts": ["nas.example.ts.net"] }
```

- `scan_hidden` 为 `true` 时也扫描以 `.` 开头的目录和文件。`scan_interval_hours` 是定时扫描的间隔，从上一次扫描结束算起，0（默认）表示不定时，最大 720。`extra_skip` 是额外跳过的目录或文件名，`*` 通配、不分大小写，不能带路径分隔符；它不作用于文件夹书里的单张图片，要跳过整本就写文件夹的名字。`series_from_top_dir` 为 `true` 时内容目录下每个第一级文件夹是一部作品，见 [docs/server.md](server.md#系列和卷)。
- `name` 是书库名，最多 100 个字、不能有换行，空字符串表示用默认的“书库”；它显示在书库页左上角和 `/api/info` 里。`detect_webtoons` 见页面清单的 `webtoon`。`allowed_hosts` 是除 IP、`localhost`、不带点的主机名以外允许的 Host，不带端口和通配。
- PUT 只需带要改的项，列表整体替换（去掉空白和重复项，最多 100 项）；未知字段或无效值返回 400，响应是改后的这一组设置。

`POST /api/admin/scan`、`POST /api/admin/hash`

在后台开始扫描（结束后接着补算指纹，和服务启动时一样）或补算指纹，立即返回 202 和 `{"started": true}`。同一种任务已经在运行时返回 409。进度从状态接口看。

`POST /api/admin/refresh`

立即按数据库重建内存快照，返回 `{"snapshot": {...}}`，格式同状态接口的 `snapshot`。服务运行时用迁移工具导入后可以用它让搜索结果马上更新。

`DELETE /api/admin/cache`

删除图片缓存里的文件，目录本身保留，返回 `{"removed_files": 18302, "removed_bytes": 2576980378}`。图片之后按需重新生成。

## 静态文件

`/api` 以外的路径由服务端从网页端的构建目录（`web/build`）提供。找不到对应文件时返回 `index.html`，交给客户端路由处理。
