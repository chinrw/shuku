# HTTP API

[English](../api.md) | 简体中文

服务端、网页客户端、桌面/移动端应用和外部工具共同遵守本文件定义的接口。所有接口都在 `/api` 下，请求和响应都是 JSON（图片和原文件下载接口除外）。出错时返回合适的状态码和 `{"error": "说明"}`；服务端生成的人类可读 `error`、元数据 `paused` 原因和来源审核 `diff.changes` 文本目前仅提供简体中文，脚本和 agent 应按 HTTP 状态码与结构化枚举字段（`status`、`conflict_reasons`、`classification` 等）分支判断。认证见[认证](#认证)，默认不需要令牌；`Host` 不是 IP、`localhost`、`*.localhost`、不带点的主机名或控制台设置里允许的域名时，所有路径都返回 421（防 DNS rebinding）。

ID 都是 SQLite 的归档主键，JSON 里用数字表示。时间戳都是 Unix 毫秒，只有 `date_added` 是 Unix 秒（沿用 LRR 的数据）。大部分 JSON 写接口与查询接口启用了严格字段校验（`deny_unknown_fields`，出现未知键返回 `400`：`PATCH /api/archives/{id}`、`PUT /api/archives/{id}/finished`、`POST /api/batch`、`POST`/`PATCH /api/editions`、`POST /api/archives/{id}/sources/review`、`POST /api/archives/sources/batch`、`POST /api/archives/lookup`、`POST /api/archives/check-duplicate`、`POST /api/archives/version-preview`、`POST`/`DELETE /api/admin/near-versions/review`、`PUT /api/admin/settings/*`、认证/令牌写接口及元数据写接口）；部分早期接口（`POST`/`PATCH /api/categories`、`PUT /api/archives/{id}/progress`、`PUT`/`DELETE /api/saved-tags`、`POST /api/admin/missing/delete`、`POST /api/admin/tags/rename` 与 `POST /api/admin/duplicates/merge`）会静默忽略未知字段。

## 目录

- **基础与认证**：[认证](#认证) · [共用对象](#共用对象) · [静态文件](#静态文件)
- **书库与检索**：[搜索](#搜索)（[搜索语句语法](#搜索语句语法)） · [分类](#分类) · [收藏的标签](#收藏的标签) · [标签统计和补全](#标签统计和补全) · [归档详情](#归档详情) · [系列](#系列) · [版本组](#版本组) · [相似作品](#相似作品)
- **阅读与同步**：[页面清单](#页面清单) · [图片](#图片) · [下载原文件](#下载原文件) · [阅读进度](#阅读进度)（[订阅阅读进度](#订阅阅读进度)）
- **编辑、元数据与控制台**：[编辑和删除](#编辑和删除) · [批量修改](#批量修改) · [元数据功能](#元数据功能) · [控制台](#控制台)
- **来源审计与只读维护**：[入库前查重](#入库前查重) · [多来源与人工审核](#多来源与人工审核) · [只读维护与精确查询](#只读维护与精确查询)

## 认证

每台设备（浏览器、阅读程序、agent）一个令牌，可以单独吊销。令牌形如 `shuku_` 加 64 个十六进制字符，只在新建时显示一次，服务端只存它的 BLAKE3 摘要。

- `/api` 默认不要令牌，适合局域网内使用。控制台打开“网页端也需要令牌”（`require_token`）以后，除了 `GET /api/auth`、`GET /api/info` 和 `/api/auth/session`（`POST` 和 `DELETE`），都要令牌。
- 网页和网页端的静态文件不要令牌；网页端收到 401 时转到 `/login`。

令牌放在 `Authorization: Bearer <令牌>` 头里，`Bearer` 不分大小写；网页端登录后由服务端放进 `HttpOnly`、`SameSite=Strict`、`Path=/`、`Max-Age` 为 400 天（34560000 秒）的 cookie，名字是 `shuku_token_<监听端口>`，同一台机器上的几个实例互不覆盖。发往 `/api` 的请求若带了 `Authorization` 头而令牌无效、已吊销或者头的格式不对，即使这个接口不需要令牌也返回 401，好让程序发现令牌失效。401 响应带 `WWW-Authenticate: Bearer`。需要令牌时，响应里含 `public` 的 `Cache-Control` 会改成 `private`（例如图片接口），共享缓存不会把一台设备取到的图片转给别的设备。

认证接口的所有非安全方法（`PUT`、`POST`、`DELETE`）和控制台、分类、收藏标签、编辑删除、来源审核、批量修改、元数据接口一样受同源检查保护（见[控制台](#控制台)），跨站浏览器请求返回 403。

`GET /api/info`：服务器信息，总是不需要令牌，带 `Access-Control-Allow-Origin: *`，桌面和 Android 客户端添加服务器时用它确认地址并看要不要令牌。

```json
{
  "name": "本子",
  "version": "0.2.1",
  "archives": 12804,
  "require_token": true,
  "pico_updates": true,
  "upscale": { "enabled": false, "scale": 2, "max_edge": 1600, "mode": "gpu", "concurrency": 0, "gpu_available": false, "cpu_available": false }
}
```

`name` 是控制台设置的书库名，没设置时是“书库”；`archives` 是书库里的本数。`upscale` 始终返回本地 2x 页面超分能力：当服务端配置了 `--upscale-bin` 和/或 `--upscale-cpu-bin` 时 `enabled` 为 `true`，`scale` 为 `2`，`max_edge` 是允许触发超分的源图最大边长上限（默认 `1600`），`mode` 为当前生效的算力模式（`"gpu"`、`"cpu"` 或 `"hybrid"`），`concurrency` 为当前并发槽位数（`hybrid` 为 `2`，`gpu`/`cpu` 为 `1`，未启用时为 `0`），`gpu_available` 与 `cpu_available` 表示对应后端是否可用。

`pico_updates: true` 表示支持更新中转。`GET /api/updates/{channel}/{asset}` 沿用书库认证。渠道仅限 `pico-stable` 和 `pico-nightly`，文件仅限 `pico-update.json`（上限 16 KiB）和 `shuku-pico-arm64.apk`（上限 256 MiB）。服务端从固定的 Shuku GitHub 发布地址获取并流式返回，使用 `private, no-store`，不转发客户端凭据、Cookie 或 URL 参数。资源未发布或路径无效返回 404；上游连接或响应异常返回 502。传输中断需丢弃未完成文件，安装前仍须校验清单摘要、包名、构建号和签名。

`GET /api/auth`：`{"require_token": false, "device": {"id": 3, "name": "客厅 iPad"}}`，没登录时 `device` 为 `null`。

`PUT /api/auth`：请求体 `{"require_token": true}` 打开或关闭，成功返回 `{"require_token": true}`（或 `false`）。打开时这个请求本身必须带有效的令牌（`Authorization` 或 cookie），否则返回 409，免得一打开就把自己挡在外面。

`POST /api/auth/session`：网页端登录，请求体 `{"token": "shuku_…"}`，令牌有效时返回 `{"device": {"id": 3, "name": "客厅 iPad"}}` 并设置 400 天有效的 cookie，无效时返回 401。`DELETE /api/auth/session` 清掉 cookie，返回 204。

`GET /api/admin/tokens`：`{"tokens": [{"id": 3, "name": "客厅 iPad", "created_at": 1761800000000, "last_used_at": 1761900000000}]}`，时间是 Unix 毫秒，最近使用时间最多每 10 分钟更新一次，从没用过时为 `null`。

`POST /api/admin/tokens`：请求体 `{"name": "客厅 iPad"}`，名字去掉首尾空白后不能为空，最多 100 个字，不能含控制字符。返回 201 和上面的一项，外加只出现这一次的 `token`。

`DELETE /api/admin/tokens/{id}`：吊销，返回 204；不存在时返回 404。

令牌也可以在服务器上用命令行管理，服务运行时也能用，马上生效：`shuku token create <设备名>`、`shuku token list`、`shuku token revoke <ID>`。

## 共用对象

`Progress`：

```json
{ "page": 12, "client_time": 1761800000000, "finished": false }
```

`page` 从 0 开始。`finished` 表示这本读到过最后一页，之后重读到前面也保持为 `true`。没有进度时字段为 `null`。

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

`series` 是这本书所属的系列、它的序号、这个系列一共几本，以及系列单位 `unit`（`"volume"` 表示按卷、`"chapter"` 表示按话、`null` 表示裸数字、无编号或卷话混杂），不属于系列时为 `null`。`volume` 是系列里排序用的序号：卷号或话数，`第10.2話` 这样的带小数；番外等附加篇是 10000 加它自己的序号（`番外` 是 10000，`番外2` 是 10002）；第一级目录为一部作品时名字里认不出序号的书是 20000。只有一本的系列不算系列，这时也是 `null`。系列由扫描按路径认出，规则见 [server.md](server.md#系列和卷)。

归档属于可见的平行[版本组](#版本组)（至少 2 本未缺失成员）时，`ArchiveItem` 附带 `"editions"` 徽章对象（`{ "group_id": 1, "count": 3, "primary_id": 42, "resume": { "id": 45, "title": "...", "page_count": 180, "progress": Progress | null, "cover_url": "..." } }`），独立书籍省略该字段。`editions.resume` 指向组内 `progress.client_time` 最大（`> 0`，同时间按 `id` 倒序破平局）的可见成员；全组无正向阅读记录时回退到 `primary_id`。

列表项带上全部标签、加入时间和投影出的主来源 `source_url`，网页端在列表和标签弹窗里直接显示，不用逐本请求详情。默认的 `GET /api/search`（以及 `/api/recent`、`/api/series/{id}`、`/api/archives/{id}/similar`）保持精简，绝不附带 `source_records` 或证据明细；需要多来源与证据时请调用 `GET /api/archives/{id}`、`GET /api/archives/{id}/sources`、`GET /api/archives/{id}/sources/audit`、`POST /api/archives/sources/batch`、`GET /api/admin/sources/review` 或 `POST /api/archives/lookup`。LRR 把加入时间和来源存成 `date_added`、`source` 标签，Shuku 存在归档表的列里，显示时由网页端还原成这两行。`tags` 的格式与归档详情相同。

`cover_url` 和页面 URL 都由服务端生成，客户端原样使用，不自己拼接。URL 里的 `v` 是不透明的图片版本，不能从快速指纹推算。重扫换版后，旧 URL 回源返回 404，此时重新读取页面清单。

## 搜索

`GET /api/search?q=&category=&tag=&filter=&sort=&order=&after=&offset=&limit=&group=&group_editions=&include_files=`

- `q`：LRR 风格的搜索语句，语法见[搜索语句语法](#搜索语句语法)。为空时返回全部。
- `category`：分类 ID（见 `GET /api/categories`），只返回这个分类里的归档，和 `q` 同时生效。静态分类按成员筛选；动态分类按它的搜索语句筛选，语句 Shuku 还不能解析时这个分类为空。分类不存在时返回 400。
- `tag`：可以重复，每个都是要完整匹配的标签名（`artist:某某`，没有命名空间时只有值，去掉首个冒号两侧空白并按小写匹配），全部同时生效。书库筛选行上选中的收藏标签用它查：搜索语句里没有命名空间的词条总是子串匹配，表达不了“正好是这个标签”。`GET /api/random` 也接受 `tag=`，`POST /api/batch` 按搜索条件选书时写成 `"tags": [...]`。
- `filter`：书库页的快捷筛选，逗号分隔，同时生效。`new` 是新入库还没读过的书（`is_new` 为真且没有进度），`unread` 是没读过的，`reading` 是现在停在最后一页之前的（包括读完以后又从头重看的），`finished` 是读到过最后一页的（之后重读到前面也算，见进度上报），`unfinished` 是从没读到过最后一页的（包括没读过的，书库页“隐藏读完的”开关用它），`untagged` 是一个标签都没有的，`missing_source` 是缺来源的（`source_url` 为 null、空串、纯空白或历史“无条目”占位，与标签无关）。其他值返回 400。
- `sort`：`title`（默认，标题自然序）、`date`（加入时间）、`pages`（页数）或 `ns:<命名空间>`（按这个命名空间下的标签值自然序，例如 `ns:artist` 按作者）。按命名空间排序时，一本有几个值取自然序最小的那个，没有这个命名空间的在升序时排在最后，同值按标题；`order` 反向时整个排列倒过来，没有这个命名空间的排到最前，同值的标题次序也倒过来。某个命名空间第一次用来排序时要先算一遍排列（30 万本的合成数据上约 60 ms），之后缓存到快照重建。其他值返回 400。
- `order`：`asc` 或 `desc`。不给时加入时间是新的在前，其余从小到大。
- `after`：上一页响应里的 `next_after`，第一页不传。
- `offset`：在 `after` 之后再跳过这么多条，书库页按页码翻页用，默认 0。
- `limit`：默认 50，范围 1 到 200。
- `group`：`series` 时同一系列在结果里只留序号最小的一名成员，`total` 也按留下的算，书库页据此给每个系列只显示一张卡。搜到系列里的部分成员时留下的是其中序号最小的那一本。此时每个系列项还会按整个系列的全部可见成员计算续读目标（全未读取第一本；否则取 `(progress.client_time, id)` 最大的一本，仅当该本已读完且停在末页且存在下一本时推进到下一本）；若续读目标与该列表项的 `id` 不同，则附带 `"resume": { "id", "title", "page_count", "progress", "cover_url" }`（否则省略，与 `GET /api/recent?group=series` 一致）。省略或为空时每名成员单独列出。其他值返回 400。
- `group_editions`：默认 `true`。把命中的同一平行[版本组](#版本组)成员折叠为 1 张代表卡（`total` 按折叠后的结果计数）：若组内主版本 `primary_id` 在命中集合内则优先保留主版本，否则保留当前 `sort`/`order` 排序最靠前的命中成员（确保按标签或分类筛选时仍准确展示命中的版本）。传入 `group_editions=false` 可展开列出每个版本。同时启用 `group=series` 与 `group_editions=true` 时，先按版本组折叠，再按系列折叠。
- `include_files`：默认 `false`。例如，`GET /api/search?filter=missing_source&sort=date&include_files=true` 会给每个列表项增加三个字段：`path`（主文件相对内容目录的路径）、`file_size`（字节数）和 `copy_count`（登记的附本数，不含主文件）。散图归档的路径是目录名，大小为目录内图片的总字节数。服务端只查本页，在同一个 SQLite 快照中读取这三个字段，不检查磁盘文件。如果记录已被删除、标为缺失、等待重扫，或文件版本与搜索快照不符，该项会省略全部三个字段，列表项本身、`total` 和游标不变。

要按入库时间从新到旧列出缺来源的书，调用 `GET /api/search?filter=missing_source&sort=date&limit=50`。把上一页的 `next_after` 作为下一页的 `after`，直到 `next_after` 为 null。只查近期时，遇到第一条 `date_added` 早于起始时间（Unix 秒）的记录就可以停止。`total` 仍是所有匹配的本数，不限于这段时间。修改来源后，筛选结果在下次快照刷新时更新。

### 搜索语句语法

- 分条与空白：词条以英文逗号 `,` 分隔；双引号内或用 `\` 转义的逗号属于词条本身。空词条（例如连续逗号或纯空白）忽略。每个词条首尾（以及 `-` 后、`$` 前、引号内首尾）未转义的空白会被去掉，反斜杠转义的空白（如 `foo\ `）保留。
- 排除：开头的 `-` 表示排除匹配的归档。
- 精确匹配：双引号 `"..."` 包住整个词条，或词条以 `$` 结尾，表示精确匹配。引号必须包住整个词条；词条中间出现未转义的 `"` 或空引号词条返回 400。
- 反斜杠转义：`\` 让下一个字符失去语法含义（`\"`、`\,`、`\-`、`\$`、`\*`、`\%`、`\?`、`\_`、`\ `、`\<`、`\>`、`\=` 等都当作普通字符），`\\` 表示一个字面反斜杠，词条末尾孤立的 `\` 按字面保留。`:` 无论是否转义都是命名空间分隔符。命名空间或值内只要用了反斜杠转义，就不再按数值条件解析，保证任意合法标签都能精确检索（例如 `pages:\>20$`、`other:\<3$`、`"\read:0"`）。
- 命名空间与匹配方式：
  - 带命名空间（含 `:`）的词条匹配标签：标记为精确匹配且末尾没有通配符时按完整标签匹配，否则按标签前缀匹配（例如 `artist:foo` 匹配所有以 `artist:foo` 开头的标签，不区分大小写）。
  - 不带命名空间的词条总是匹配标签名子串或标题子串，满足其一即可（即使加了引号或 `$` 也是子串匹配；要完整匹配无命名空间标签请用 `tag=` 参数）。
- 通配符：`*` 和 `%` 匹配任意多个字符，`?` 和 `_` 匹配单个字符。通配符规则优先于精确标记。
  - 词条末尾的单个 `*` 或 `%`（且词条内没有其他通配符）对带命名空间的词条转为标签前缀匹配。
  - 其他位置出现通配符（开头或中间的 `*`/`%`，或任意位置的 `?`/`_`）时，服务端在通配符处把词条切成若干非空段，要求每一段都作为子串出现（带命名空间时匹配标签子串，不带命名空间时匹配标签或标题子串），并在响应里设 `degraded: true`。因为这会产生真实匹配的超集，只允许用在包含条件中；排除条件（`-`）里出现这类通配符返回 400。
- 数值条件（`pages:` 和 `read:`）：
  - `pages:` 和 `read:`（命名空间不区分 ASCII 大小写）后面跟可选运算符（`>`、`<`、`>=`、`<=`、`=`，省略表示 `=`）和非负 32 位整数，解析为数值条件，例如 `pages:>20`、`pages:>=10`、`read:0`；前面加 `-` 表示排除。`read:` 比较的是读到的页码（从 1 开始，没读过是 0），所以 `read:0` 是没读过的书。
  - 只给 `pages:` 或 `read:` 加双引号（如 `"read:0"`）仍是数值条件；要查询同名的字面标签，需用反斜杠转义命名空间或值里的字符（如 `"\read:0"`、`pages:\>20$`）。
  - `pages:` 或 `read:` 后面不带运算符且值不是整数（如 `pages:color`）时按普通标签匹配。
  - 不支持并会返回 400 的数值写法：`!=`、带正负号的整数（如 `+10`、`-5`）、超出 `u32` 范围的整数、`pages:`/`read:` 带运算符但后面不是整数，以及未加引号的其他命名空间在运算符后跟整数（如 `rating:>3`）。
  - 非 `pages`/`read` 命名空间的标签如果值里含有 `<`、`>`、`=` 等符号，在以下任一情况下都按普通标签匹配而不报 400：用双引号包裹整个词条（如 `"other:<3"`、`"artist:=LOVE"`）、用反斜杠转义（如 `other:\<3$`），或运算符后面不是整数（如不加引号的 `artist:=LOVE`）。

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

`next_after` 为 `null` 表示没有下一页。`degraded` 为 `true` 表示语句里有降级为分段子串匹配的通配符位置，结果可能比预期多，客户端可以提示用户。语句有错误或用到不支持的写法时返回 400。`after` 指向的归档已不存在时返回 400，客户端应从第一页重新开始。

扫描确认缺失的归档不参与搜索、计数、系列分组、最近阅读和推荐。详情仍可按原 ID 访问。除可选的文件字段外，搜索结果和列表项来自服务端的内存快照。阅读进度提交后，服务端先增量更新列表项、`read:` 和阅读状态筛选，再确认写入。已经在途的查询仍可能返回旧快照，可用下文的 `reading_revision` 追上新进度。

## 分类

`GET /api/categories`

书库页搜索框下面的一排按钮，和 LRR 首页一样是用户自己的分类（从 LRR 导入或在 Shuku 中新建），置顶的在前，再按名字排。`count` 是分类里的本数，和搜索结果一样来自内存快照。`new_count` 是同一快照里全库的新书本数，等于不带其他条件、也不带 `group=series` 的 `GET /api/search?filter=new` 搜索总数。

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

`bookmark` 为 `true` 的是书签按钮对应的分类，和 LRR 的书签一样，点一下把书加进或移出它。迁移工具不读 LRR 的设置，所以服务端按名字认：去掉首尾非字母数字字符后名字是 `Favorites`（不分大小写）或“收藏”的静态分类，同名的取编号最小的一个，最多一个分类为 `true`。`duplicates` 为 `true` 的是 LRR 查重插件留下的 `DuplicateArchives` 静态分类（同名的取编号最小的一个），书库页不把它当书架显示，控制台的问题页把它的书列在“重复文件”下面。

下面几个接口修改分类。没有打开“网页端也需要令牌”时不要令牌；所有非安全方法（`POST`、`PUT`、`PATCH`、`DELETE`）受同源检查保护（`Sec-Fetch-Site` 不是 `same-origin` 或 `none`，或者 `Origin` 与 `Host` 不一致时返回 403）。写入提交后服务端立即刷新快照里的分类，紧接着的分类列表和按分类搜索已经是新的；纯分类修改不推进 `reading_revision`。

`POST /api/categories`：新建分类，请求体 `{"name": "收藏", "search": "", "pinned": false}`，`search` 和 `pinned` 可省略。`name` 去掉首尾空白后不能为空，最多 100 个字。`search` 非空是动态分类，语句要能被搜索接口解析，否则返回 400。成功返回 201 和 `{"id": 7}`。名字可以重复。

`PATCH /api/categories/{id}`：改 `name`、`search`、`pinned` 中给出的字段，校验同上，成功返回 204。静态分类和动态分类不能互相转换：给静态分类设非空的 `search`、或者把动态分类的 `search` 设为空，返回 400。

`DELETE /api/categories/{id}`：删除分类和它的成员关系，归档本身不动，返回 204。

`PUT /api/categories/{id}/archives/{archive}`、`DELETE /api/categories/{id}/archives/{archive}`：把归档加进静态分类或移出，返回 204。已经在（或已经不在）分类里时同样返回 204。动态分类返回 400。

以上接口在分类或归档不存在时返回 404。迁移工具重新导入 LRR 的分类时，会按 LRR 的现状整体替换那些从 LRR 来的分类的成员，在 Shuku 里对它们做的增删会被覆盖；在 Shuku 里新建的分类不受影响。

## 收藏的标签

`GET /api/saved-tags`：`{"tags": ["artist:某某", "long hair"]}`，按收藏的先后排列。书库页把它们放在筛选行的分类后面，选中的用搜索接口的 `tag` 参数查，和其他条件取交集。列表存在服务端，所有设备共用。

`PUT /api/saved-tags` 收藏、`DELETE /api/saved-tags` 取消，请求体都是 `{"tag": "artist:某某"}`，返回改完的整个列表。标签会去掉整体首尾和第一个冒号两侧的空白并转成小写后保存（冒号前为空如 `:foo` 规范为 `foo`），值不能为空（`""`、`":"`、`"artist:"` 等返回 400），最多 200 个字，最多收藏 100 个；收藏过的再收藏、没收藏的取消都不报错。写请求和分类一样要求同源。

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

`POST /api/archives/check-duplicate` 是只读查询，沿用本实例的 API 认证，不经过同源 CSRF 检查。调用方不必上传漫画或提供暂存路径。查询覆盖这个 Shuku 实例所有未标为缺失的归档，包括多卷系列里的每一卷，不受书库分页、分类和搜索条件限制。

请求体的 `page_sha256` 是每页图片文件解压后的原始字节的 SHA-256，编码为 64 位十六进制，大小写均可。每页填一次，哪怕两页相同。只取 Shuku 支持的图片（jpg、jpeg、jfif、png、gif、webp、avif、jxl、bmp），不取目录、`__MACOSX` 和 `._*` 条目、`ComicInfo.xml` 或其他附带文件。至少需要一页；空列表、非法摘要或错误的 JSON 返回 400。

```json
{"page_sha256":["6c63cc5063ac82d8bbc925f9a31adf3a87f1510c021e0fde51854d60484b5019","4495c163ec0c65f1326b768135003cc49f436e67d59c98ac8011e6d59c9f19b9"]}
```

服务端不比较页名、顺序、归档名、压缩方式或书籍元数据。只有所有页的摘要和每种摘要的出现次数都相同才算完全重复。重新编码图片或改写图片文件内的 EXIF 会改变字节，不是这里的完全重复。

命中示例：

```json
{"status":"duplicate","matches":[{"id":42,"path":"漫画/作品.cbz"}],"pending_archives":0}
```

未能判定时响应附带 `coverage` 对象，例如：

```json
{"status":"unknown","matches":[],"pending_archives":0,"coverage":{"reason":"archive_format_failures","failed_archives":2}}
```

| `status` | 含义 |
| --- | --- |
| `duplicate` | 索引完整。返回所有命中的归档 ID 和各自一个相对内容目录的文件路径；同一 ID 有多份文件也只列一次。 |
| `no_duplicate` | 最近一次完整扫描的书库已全部建好索引，没有命中。 |
| `unknown` | 未能判定。可能仍在扫描、扫描有失败、尚有归档未取得页面指纹，或命中的路径已变。即使 `matches` 为空，也不能当作无重复；非空时只表示已核实的部分命中。 |

当 `status` 为 `unknown` 时，`coverage.reason` 说明查重范围受限的原因。`archive_format_failures` 表示最近一次稳定的扫描只遇到单个归档的格式或解析错误，其余已登记归档的页面指纹已齐，`coverage.failed_archives` 给出失败数量。若此时 `matches` 为空，客户端可以提示已索引范围内没有命中。其它原因包括 `scan_not_started`、`scan_in_progress`、`scan_changed`、`scan_failed`、`pending_fingerprints` 和 `indexed_match_changed`（此时 `coverage` 仅含 `reason` 字段）。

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
  "source_url": "https://bgm.tv/subject/305429",
  "image_revision": 0,
  "source_version": 2,
  "source_placeholder": null,
  "primary_source_id": 7,
  "source_conflict": false,
  "conflict_reasons": [],
  "source_records": [
    {
      "id": 7,
      "archive_id": 42,
      "site": "bangumi",
      "kind": "url",
      "key": "https://bgm.tv/subject/305429",
      "url": "https://bgm.tv/subject/305429",
      "external_id": "305429",
      "role": "current_version",
      "status": "confirmed",
      "is_primary": true,
      "linked_image_revision": 0,
      "stale_revision": false,
      "note": "",
      "created_at": 1761800000000,
      "updated_at": 1761800100000,
      "reviewed_at": 1761800100000,
      "evidence": [
        {
          "id": 11,
          "kind": "legacy_source_url",
          "created_at": 1761800000000,
          "image_revision": 0,
          "related_archive_id": null,
          "ref_label": "source_url",
          "summary": null
        }
      ]
    }
  ],
  "file_size": 123456789,
  "path": "作品/作品名 第1卷.cbz",
  "files": [
    { "path": "作品/作品名 第1卷.cbz", "missing": false, "deletable": true }
  ],
  "missing": false,
  "rescan_required": false,
  "deletable": true,
  "progress": null,
  "tags": [
    { "namespace": "", "values": ["独立标签"] },
    { "namespace": "artist", "values": ["某某"] }
  ],
  "categories": [2],
  "cover_url": "/api/archives/42/thumbnail?v=<图片版本>",
  "series": { "id": 3, "name": "作品名", "previous": 41, "next": 43, "unit": "volume" },
  "editions": null
}
```

`GET /api/archives/{id}` 以向后兼容的增量方式新增 7 个多来源字段，同时保留 `source_url` 供旧客户端读写：`image_revision`（归档当前文件与页面版本）、`source_version`（来源变更递增版本号）、`source_placeholder`（当 `source_url` 为历史“无条目”占位时为非空字符串，否则 `null`）、`primary_source_id`（唯一 `is_primary: true` 来源记录 ID，无主来源时为 `null`）、`source_conflict`（布尔值）、`conflict_reasons`（机器可读冲突码数组）与 `source_records`（含脱敏 `evidence` 的完整 `ArchiveSourceRecord` 列表）。与详情接口不同，默认 `GET /api/search` 不携带这 7 个字段，只保留精简的 `source_url`。字段枚举、冲突码与审核流程见[多来源与人工审核](#多来源与人工审核)。

`tags` 按命名空间分组，组按命名空间名排序，没有命名空间的标签放在 `namespace` 为空字符串的组里。

`path` 是相对内容目录的路径。`missing` 为 `true` 表示扫描已确认归档缺失，或打开详情时发现路径不存在；`rescan_required` 为 `true` 表示读图时检测到磁盘文件已变更、等待重扫。有副本时，`path` 优先返回可读路径，`files` 列出所有登记的相对路径和各自的 `missing`、`deletable`。删除记录时会再次核实所有路径。`deletable` 为 `true` 表示服务能写原文件所在的目录（散放图片的文件夹看文件夹本身），可以用下面的 `?file=true` 连文件一起删除；内容目录只读挂载时为 `false`。

`categories` 是这本书所在的静态分类的 ID，按 ID 升序；动态分类不列出。

属于系列的书的 `series` 为 `{"id": 3, "name": "作品名", "previous": 41, "next": 43, "unit": "volume"}`，`previous` 和 `next` 是按序号排的前一本和后一本，没有时为 `null`；`unit` 直接读取当前内存快照的系列单位缓存（刚入库尚未刷新快照时为 `null`）；不属于系列时 `series` 为 `null`。详情直接读数据库，扫描刚认出的系列和前后跳转在这里立即可见，列表项里的 `series` 要等快照刷新。

属于平行版本组的书在 `editions` 中返回完整的 `EditionGroupDetail`（见[版本组](#版本组)），直接从 SQLite 读取；独立归档为 `editions: null`。

## 系列

`GET /api/series/{id}`

```json
{ "id": 3, "name": "作品名", "unit": "volume", "items": [ArchiveItem] }
```

`items` 是该系列的全部归档，按序号排列，同序号按归档 ID；`unit` 为 `"volume"`、`"chapter"` 或 `null`。系列不存在或只有一本时返回 404。

## 版本组

版本组把同一作品的 `>= 2` 个平行版本（如不同语言汉化、无修与有修、单行本与合集单篇）关联在一起，与顺序连载的[系列](#系列)互相独立。每本归档至多属于一个版本组，每组指定 1 个 `primary_id` 作为书库折叠卡片的封面/标题代表，并为各成员保存可选短标签 `label`。所有写接口（`POST`、`PATCH`、`DELETE`）均受同源 CSRF 检查保护（跨站浏览器请求返回 403），并在提交后立即刷新内存版本组快照，使 `/api/search` 与 `/api/recent` 无需等待全库重建即可生效。

`EditionGroupDetail`：

```json
{
  "group_id": 1,
  "primary_id": 42,
  "created_at": 1761800000000,
  "updated_at": 1761800100000,
  "members": [
    {
      "id": 42,
      "title": "作品名 [中文]",
      "label": "中文 · 完整版",
      "sort_order": 0,
      "is_primary": true,
      "page_count": 32,
      "file_size": 45678901,
      "cover_url": "/api/archives/42/thumbnail?v=<图片版本>",
      "image_revision": 0,
      "missing": false,
      "deletable": true,
      "progress": { "page": 12, "client_time": 1761800005000, "finished": false },
      "languages": ["chinese"],
      "categories": [2],
      "source_url": "https://e-hentai.org/g/8001/aaaaaaaaaa/"
    }
  ]
}
```

成员按 `(sort_order ASC, id ASC)` 排序。`label` 去除首尾空白并经过脱敏校验（最多 100 字符，拒绝控制字符、凭据、Cookie 与绝对路径）。

`GET /api/editions/{group_id}` 返回 `200 OK` 及 `EditionGroupDetail`，不存在时返回 404。

`POST /api/editions` 新建版本组；若传入的任一归档已属于其他版本组，则在同一事务内无损合并为单个版本组（保留已有成员与标签）：

```json
{
  "archive_ids": [42, 43],
  "primary_id": 42,
  "labels": { "42": "中文 · 完整版", "43": "日文原版" },
  "expected_revisions": [
    { "id": 42, "image_revision": 0 },
    { "id": 43, "image_revision": 0 }
  ]
}
```

- `archive_ids` 至少包含 2 个不同的已有归档 ID（单组上限 100 本；不足 2 本、标签非法、未知字段或 `primary_id` 不在合并后成员内返回 400；归档不存在返回 404）。
- `primary_id` 可省略：新建组默认取 `archive_ids[0]`，合并到已有组时默认沿用目标组原主版本。
- `expected_revisions` 可选：传入时在写事务内与 `archive_ids` 的实时排序 `(id, image_revision)` 精确核对，不一致时闭环拒绝并返回 `409 Conflict`（附带 `{"error", "live_members", "data_version"}`）。
- 成功返回 `200 OK` 及 `{"group": EditionGroupDetail, "data_version": 42}`。

`PATCH /api/editions/{group_id}` 更新 `primary_id`、`add_archive_ids`、`remove_archive_ids` 与 `labels` 中的非空子集（空更新、增删重叠、移除非成员、非法标签或主版本、未知字段返回 400；版本组或待加入归档不存在返回 404）。若待加入归档已属于其他版本组，会先将其从原组干净移出（原组不足 2 本时自动解散）。移除当前主版本会自动把首位剩余成员（`sort_order ASC, id ASC`）晋升为主版本；剩余不足 2 本时自动解散版本组（返回 `"dissolved": true, "group": null`）。成功返回 `200 OK` 及 `{"dissolved": false, "group": EditionGroupDetail | null, "data_version": 43}`。

`DELETE /api/editions/{group_id}` 解散版本组及成员关系，所有归档文件与记录保持不动，幂等返回 `200 OK` 及 `{"deleted": true | false, "data_version": 44}`。

删除归档（`DELETE /api/archives/{id}`、`POST /api/admin/missing/delete`）或合并完全相同副本（`POST /api/admin/duplicates/merge`）时，服务端在同一 SQLite 事务内自动维护版本组：副本合并会把归属重新绑定或合并到保留归档，删除主版本会自动晋升首位剩余成员，剩余不足 2 本的版本组会自动解散，不会因外键约束导致删除或合并失败。

## 相似作品

`GET /api/archives/{id}/similar?limit=`

按标签和这本最相似的书，最相似的在前，详情页最后一排和书库详情抽屉里的“相似作品”用它。`limit` 默认 12，范围 1 到 100。

```json
{ "items": [ArchiveItem] }
```

两本共有的每个标签记一份权重 ln(全部本数 / 带这个标签的本数)，越少见的标签权重越高，按总分排，同分按标题自然序。带这个标签的书超过全部的 1/10 且多于 100 本时（例如语言）不计。不含这本自己和同一系列的其他成员；别的系列只列得分最高的一本。和搜索一样读内存快照，还不在快照里的编号返回空列表。

## 编辑和删除

下面几个接口修改数据。和分类接口一样默认不要令牌，非安全方法的跨站请求返回 403。

`PATCH /api/archives/{id}`

改一本书的标题、简介、来源或标签，只改给出的字段，成功时返回改完的详情（格式同上）。

```json
{ "title": "新标题", "summary": "简介", "source_url": "bgm.tv/subject/305429",
  "tags": ["artist:某某", "language:chinese", "独立标签"] }
```

- `title` 去掉首尾空白后不能为空，最多 1000 个字。`summary` 最多 2 万字，原样保存。
- `source_url` 去掉首尾空白后为空字符串时清除来源；不要求带协议（LRR 导入的来源常省略 `https://`）。中间不能有空白，最多 2000 个字。修改 `source_url` 会在同一事务内同步 `archive_source`、`archive.source_version` 与 `archive_source_index`：写入有效 URL 会提升或创建唯一的 `is_primary: true` 记录（绝不自动确认：新记录为 `current_version` + `unverified`，已有 `confirmed` 仅在角色未变化时保持 `confirmed`，通过旧接口把已确认的非当前 `other_translation`/`revision_or_historical` 记录提升为主来源或恢复曾 `rejected` 的 URL 时均会重置 `status` 为 `unverified` 并清空 `linked_image_revision` 与 `reviewed_at`）；改写或清空 `source_url` 时会降级原主来源而不删除已审核（`confirmed`/`rejected`）或仍有标签/导入证据的附加来源。增删 `source:` 或 `gid:` 标签只会同步标签派生的 `unverified_lead` 证据，不改动已审核决定或当前主来源。
- 标签写成 `命名空间:值`，在第一个冒号处分开，没有冒号的是不带命名空间的标签，冒号两边和首尾的空白去掉。值不能为空，标签里不能有英文逗号（LRR 和网页端的编辑框都用它分隔）和换行等控制字符，每个最多 500 个字。按小写去重，已有标签保留第一次写入时的大小写；只改大小写要用下面的改名接口。
- `tags` 整体替换全部标签。`add_tags`、`remove_tags` 只加或只删，其余标签不变，适合插件补标签；它们不能和 `tags` 同时给出。每个数组最多 1000 项。
- 不认识的字段、校验失败返回 400，归档不存在返回 404。

详情立即是新的；搜索结果和列表项来自内存快照，约 10 秒后更新。被换掉的标签不再有归档用到时从标签表里删除，不再出现在补全里。

`DELETE /api/archives/{id}`

删除所有文件均已不在内容目录里的记录，连同阅读进度、分类和 Tankoubon 里的成员关系，原始文件不动，编号以后也不会再分给别的书。未设 `file=true` 却传了 `path` 时返回 400。成功返回 204；正常返回时书库快照已刷新。记录不存在返回 404。下列情况返回 409，什么都不删：

- 文件还在（删了记录，下次扫描会把它当作新书重新入库，元数据就丢了）。
- 扫描正在进行：扫描开始时读出的失踪记录可能正要被改了名的同一个文件认领。
- 内容目录是空的：网络盘没挂载时每本书都像是丢了。

`POST /api/admin/missing/delete`

一次删除多条，请求体 `{"ids": [42, 43]}`，最多 1000 个，在一个事务里删除。条件同上，文件还在的和已经没有的不删，分别列出。三个列表按请求里的顺序，重复给出的 ID 只删一次，但照样列出：

```json
{ "deleted": [42], "present": [43], "not_found": [] }
```

删掉的记录同时从问题页的失踪列表里拿掉。扫描进行中或内容目录为空时整批返回 409。

`DELETE /api/archives/{id}?file=true`（多路径归档带 `&path=<URL 编码的相对路径>`）

- 多路径归档必须传 `path`（其值来自详情的 `files`），漏传或传入不属于这本书的路径返回 409。只删除指定文件，其他路径和书库记录保留。删除前服务端会复核该文件仍是普通文件且完整 `content_hash` 与记录一致，否则返回 409。
- 单路径归档不能传 `path`（传入返回 409，提醒客户端先刷新详情确认是否删除整本）。先从磁盘上删除原文件，再删记录，记录的删除范围同上。散放图片的文件夹只删页面清单里的图片，文件夹里别的文件和子目录不动，删完是空文件夹时把文件夹也删掉；页面先全部挪进文件夹里的 `.shuku-deleting` 再一起删，中途挪不动时放回原处。页面清单里的图片都已经不在、文件夹因为还有别的文件留着时，只删记录。
- 文件已经不在时只删记录，但内容目录是空的（可能没挂载）时不删并返回 409。
- 未设 `file=true` 却传了 `path` 返回 400。成功返回 204，记录不存在返回 404。下列情况也返回 409，什么都不删：扫描正在进行；服务不能写原文件所在的目录（例如内容目录只读挂载）；单路径归档的文件大小、修改时间或快速指纹和上次扫描时不同（同一路径上可能换了另一个文件，扫描后再删）；上级目录被换成了指向内容目录以外的符号链接。删除后立即重建内存快照。

`POST /api/admin/tags/rename`

请求体 `{"from": "artist:alfa", "to": "artist:alpha"}`，写法同上。`to` 已经存在时两个标签合并，原来带 `from` 的归档和 Tankoubon 都改带 `to`；两个名字只差大小写时只改显示形式。返回 `{"archives": 12}`，即原来用到 `from` 的本数。`from` 不存在时返回 404。改名后立即重建内存快照，搜索和标签统计马上是新的。

## 批量修改

`POST /api/batch`

一次给很多本加减标签、加进或移出静态分类或改读完标记，对应 LRR 的批量操作。要改的书用 `ids` 列出，或者用 `search` 给出和搜索接口相同的条件（支持 `q`、`category`、`filter` 和精确匹配标签数组 `tags`），改全部结果，两者必须给且只给一个：

```json
{ "ids": [1, 2, 3], "add_tags": ["artist:某某"], "remove_tags": ["todo"],
  "add_to_category": 2, "remove_from_category": 5 }
{ "ids": [1, 2, 3], "finished": true }
{ "search": { "q": "artist:某某", "category": 2, "filter": "new", "tags": ["long hair"] }, "add_tags": ["已整理"] }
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
      "animated": false,
      "size": 482133,
      "url": "/api/archives/42/pages/0?v=<图片版本>",
      "thumbnail_url": "/api/archives/42/pages/0/thumbnail?v=<图片版本>"
    }
  ],
  "webtoon": false
}
```

`size` 是这一页图片文件的字节数，阅读器在工具栏上显示。`thumbnail_url` 是这一页的缩略图，详情页和阅读器详情面板里的页面缩略图用。

`webtoon` 在页面高宽比的中位数达到 2 时为 `true`，网页端据此把这本当条漫，用上下连续滚动阅读。控制台设置里关掉条漫判断时总是 `false`。阅读器里的手动开关存在浏览器里，优先于这个值。

`broken` 为 `true` 的是读不出尺寸的坏页（全是 0 的图、0 字节的文件、改了扩展名的别的文件），这时 `width` 和 `height` 是 1000×1414 的占位值，请求它的图片通常返回 422。和 LRR 一样，有坏页的书照样入库。

`animated` 为 `true` 表示已确认该页是动图，客户端据此直接跳过 `?upscale=1` 请求与超分状态提示。判定采用仅读文件头的启发式规则：所有 `GIF8*` 文件（出于保守启发式，单帧 GIF 也按动图处理）、在 `IDAT` 前含 `acTL` 块的 APNG，以及带 `VP8X` 动画标志（`0x02`）的动画 WebP。`true` 是权威结果；迁移 `023` 之前入库的旧归档中，`false` 也可能表示“尚未探测”，当 `?upscale=1` 命中该页时，服务端会在获取算力锁前探测文件头、直接返回原图并附带 `X-Shuku-Upscaled: skipped`，同时通过写队列异步自愈回写 `page_list.animated` 位图（不推进 `image_revision`），下次打开即可直接跳过。

## 图片

`GET /api/archives/{id}/pages/{n}?v=<图片版本>[&w=<宽度>][&upscale=1]`

返回第 `n` 页（从 0 开始）的图片。不带 `w` 和 `upscale` 时返回原始字节，`Content-Type` 按图片格式设置。带 `w` 时返回缩到该宽度的 JPEG，原图不比 `w` 宽或者是动图（GIF、APNG、动画 WebP）时返回原图；缩放结果缓存在数据目录。`w` 只接受 720、1080、1440、2160 这几档，其他值返回 400，避免同一页缓存过多变体。超过 6400 万像素的图片不缩放，请求 `w` 或缩略图时返回 422。认不出格式的坏页也返回 422。

可选参数 `upscale` 接受 `1`/`true` 或 `0`/`false`（不区分大小写，默认 `false`，其他值返回 400）。编码、色彩/黑白灰度与工作池内部设计见[服务端设计（英文）](../design.md#on-demand-local-2x-upscaling)，命令行配置见[服务端手册](server.md#按需本地-2x-超分)。当 `upscale` 开启时：

- 若服务端未启用超分（`--upscale-bin` 和 `--upscale-cpu-bin` 都未设置）、页面为动图（优先读取 `page_list.animated`，迁移 `023` 之前的旧归档在获取算力锁前探测文件头并异步自愈回写且不推进 `image_revision`），或源图 `max(width, height) > max_edge`（或 2x 后超过 6400 万像素），服务端不等待繁忙工作槽位，直接按普通页面返回并附带 `X-Shuku-Upscaled: skipped` 与 `Server-Timing: shuku-upscaled;desc=skipped`。不可读的 `0x0` 坏页仍返回 422。
- 其余页面由本地 2x 超分工作池处理（含 singleflight 去重及可选 `w` 缩放），校验通过后缓存为 JPEG 至 `<data_dir>/cache/upscale/`，响应带 `X-Shuku-Upscaled: 1`、`Server-Timing: shuku-upscaled;desc=1`、`ETag` 与 `Cache-Control: private, max-age=31536000, immutable`。
- 若超分遇到瞬时故障（超时、进程/Vulkan 错误、输出尺寸异常或纯色/全黑帧），服务端记录警告日志、不写入缓存，并回退为普通页面，带 `Cache-Control: no-store`、不带 `ETag` 且带 `X-Shuku-Upscaled: fallback` 与 `Server-Timing: shuku-upscaled;desc=fallback`。

`GET /api/archives/{id}/thumbnail?v=<图片版本>`

返回封面缩到 500 宽的 JPEG。封面是第一张不是坏页的页，通常就是第 0 页。

`GET /api/archives/{id}/pages/{n}/thumbnail?v=<图片版本>`

返回第 `n` 页缩到 500 宽的 JPEG，规则和封面相同，第 0 页与封面共用同一份缓存。

这三个图片接口都要求带 `v`（缺 `v` 返回 400，版本不符返回 404；文件变化未重扫时返回 409），响应带 `ETag` 和 `Cache-Control: public, max-age=31536000, immutable`，开启 `require_token` 时将 `public` 换成 `private`。验源通过后，匹配的 `If-None-Match` 返回 304。

服务端准备普通原图、缩放变体或缩略图响应耗时达到 1 秒时（不含走独立异步超分路径的 `?upscale=1` 请求），控制台日志会记录归档 ID、请求类型（页号从 0 开始）、排队时间 `queue_ms`、查库与验源时间 `lookup_verify_ms`、取图与转码时间 `image_ms`。这些时间不含网络传输和客户端解码。

## 下载原文件

`GET /api/archives/{id}/file`（同时支持 `HEAD`）

返回原始归档文件，带 `Content-Disposition: attachment`（`filename` 是 ASCII 回退名，`filename*` 是 UTF-8 原名）、`Content-Type: application/octet-stream`（免得浏览器按类型改扩展名）和 `Accept-Ranges: bytes`。不带内容版本号，因此不加永久缓存头。

- 强 `ETag` 与 `Last-Modified`：`200`、`206` 和 `304` 响应都带强 `ETag`（由 `quick_hash`、文件长度、文件时间戳标识及 Unix 下的 `dev`/`ino`/`mtime`/`mtime_nsec` 经 BLAKE3 生成）。文件修改时间不早于 1970-01-01T00:00:00Z 时同时输出精确到秒的 `Last-Modified`；修改时间早于 1970 年的文件省略 `Last-Modified`，但 `ETag` 以及携带强 `ETag` 的 `If-Range` 照常工作。
- 条件请求：支持 `If-Unmodified-Since`（文件更新过时返回 412）、`If-None-Match`（`GET`/`HEAD` 匹配返回 304，存在时优先于 `If-Modified-Since`）和 `If-Modified-Since`（未提供 `If-None-Match` 且未修改时返回 304）。
- 断点续传（`Range` 与 `If-Range`）：支持单段字节 `Range`（返回 206 与 `Content-Range`）。`If-Range` 同时支持强 `ETag` 精确匹配（按 RFC 9110 拒绝弱 `W/` 前缀）和精确到秒的 `Last-Modified` 匹配，不匹配时回退 200 返回完整文件。Range 越界、格式无效、多段 Range（含 `,`）或携带多个 `Range` 头均返回 416，带 `Content-Range: bytes */<长度>`。
- 错误：归档不存在或文件已经不在内容目录里时返回 404；散放图片的文件夹没有单个原文件，返回 422；文件或副本在磁盘上发生变化、无法确认或变成符号链接等非常规文件时返回 409。

## 阅读进度

`PUT /api/archives/{id}/progress` 和 `PUT /api/archives/{id}/finished` 不经过同源 CSRF 检查（开启 `require_token` 时仍需要令牌）。两个接口在写事务内都会把副本合并前的旧归档 ID 静默解析到保留的新 ID，不返回重定向。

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

客户端合并连续翻页时可带 `last_page_time`：本次翻页期间到达末页的 Unix 毫秒时间，不得晚于 `client_time`（晚于时返回 400）。只有它比之前已接受的进度更新时才补记读完，重试旧的末页记录不会撤销后来的手动取消。

服务端把一秒内到达的上报合并成一次提交。空闲后的第一条立即提交，后续请求可能为合批等待约 1 秒。提交失败不发布进度。收到成功响应时，本批接受的最终进度已写进数据库，并已更新可见书目的内存快照。

`PUT /api/archives/{id}/finished`

手动标记读完或取消，请求体是 `{"finished": true}` 或 `{"finished": false}`，返回 `{"progress": Progress}`。没有进度的书标记时记在最后一页，和读到最后一页一样；0 页归档标记 `{"finished": true}` 为静默无操作，返回 `{"progress": null}`。已有进度的只改 `finished`，页码和 `client_time` 不变，各设备之后的上报照常按时间比较。取消只清掉标记，没有进度时什么都不做，返回的 `progress` 是 `null`。归档不存在时返回 404。搜索结果和筛选随提交更新。

`GET /api/random?q=&category=&tag=&filter=`

在和 `GET /api/search` 相同的条件下随机挑一本，返回 `{"id": 42}`；没有符合条件的书时返回 404。参数的语法和错误处理与 `GET /api/search` 相同。

`GET /api/recent?limit=&group=&group_editions=`

最近读过的归档，按 `progress.client_time` 从新到旧，同一时刻按归档 ID 倒序。网页端书库首页的“最近阅读”一栏用它。`limit` 默认 20，范围 1 到 100。`group` 为 `series` 时按系列归并（先全量按系列取最新阅读项再截断，绝不先截断再去重），单本保留不变；若该系列最近读过的一本已读完且停在末页、且系列内存在下一本，该项附带 `"resume": { "id", "title", "page_count", "progress", "cover_url" }` 指向下一本续读目标。`group` 省略或为空时每本单独列出；其他值返回 400。`group_editions` 默认 `true`，同样先在全量进度上按版本组去重再截断到 `limit`（保留组内最近读过的版本并附带 `editions` 徽章）；传 `group_editions=false` 则逐本列出。从 LRR 导入的进度用 LRR 的 `lastreadtime` 作为翻页时间，所以导入后就有内容。和搜索一样读内存快照，随进度提交更新。

```json
{ "reading_revision": 1797000000000, "items": [ArchiveItem] }
```

### 订阅阅读进度

`GET /api/reading/changes?since=1797000000000`

`since` 必填，取自当前显示的搜索、分类和最近阅读结果的 `reading_revision`。这是版本号，只比较是否相等，不是翻页时间。并行请求版本不一致时传 `0` 要求重新同步。版本已变化立即返回；未变化最多等待 25 秒，超时返回 204，客户端沿用原版本继续等。服务端停机时在途的长轮询也会提前返回 204。响应带 `Cache-Control: no-store`。

```json
{ "reading_revision": 1797000000001, "patch": { "id": 42, "progress": { "page": 7, "client_time": 1797000000210, "finished": false } } }
```

- 只有一次提交、只改了一本书、最近阅读（含按系列与按版本组合并榜单）的顺序、系列及版本组续读目标和各项计数都没变，才返回单本补丁。若阅读状态筛选的归属有变化，补丁还带 `filters_changed: true`。应用补丁后用新版本继续等。
- `patch: null` 表示重取列表，包括漏过多个版本、重建快照和榜单换序。搜索语句含 `read:`，或筛选可能受 `filters_changed` 影响时，也应重取列表。重取后使用列表自身的版本，以免漏掉加载期间的变化。
- 纯分类修改（不包含 `POST /api/batch` 的 `finished` 变更）直接刷新快照里的分类，不推进 `reading_revision`，也不唤醒长轮询。

## 元数据功能

内置的元数据来源：本地的文件名解析和 ComicInfo.xml，以及在线的 Bangumi、AniList 等来源（另支持可选画廊来源与本地标签翻译词典）。和 LRR 的插件一样只加标签、不删已有的标签；标题按设置决定换不换（Bangumi 和 AniList 查的是系列，不给标题）；来源地址和简介只在书还没有时写入（历史占位按未填写来源处理）。标题、来源或标签有变化时安排一次延迟的快照刷新。这些接口的非安全方法都有和分类一样的同源检查。

扫描新加入的书（不是从 LRR 迁移来的，也不是移动了位置的旧书）时，打开了自动运行的文件名和 ComicInfo 在扫描的事务里直接写入；打开了自动运行的在线来源把这本书放进各自的后台队列。队列存在数据库里，服务重启后接着处理。每个来源各自限速与退避（例如 Bangumi 1 秒、限速时 30 秒，AniList 2 秒、限速时 60 秒；对严格限额来源还支持逐请求间隔与滑动时间窗口配额）。队列里的书不管自动运行开没开都会查，自动运行只决定新书放不放进来。只有 HTTP 服务处理队列，`shuku scan` 不联网。

导入 LRR 元数据或合并含 LRR 身份的副本时，会撤销该书的自动排队任务，保留通过 `POST /api/metadata/queue` 手动排队的任务。如果升级前的旧队列（未记录是否手动入队）里已有针对 LRR 归档的非手动任务，查到的结果即使在未开启 `review` 时也强制存为候选，不会直接覆写归档。

在线来源打开 `review`（先放候选）后，后台队列查到的结果不直接写入，存成候选，等人或 agent 读取、改写（例如把标签译成中文）后批准或拒绝。无可靠来源的推断匹配在置信度不足、需要人工复核时，即使关闭 `review` 也会存成候选而不会静默覆写。每本书每个来源最多一条候选，再查一次会替换它。

Bangumi 和 AniList 按系列查：搜索词是书的 `series:` 标签（ComicInfo 的 Series、文件名解析的原作），没有时用扫描按文件夹和卷号认出的系列名，再没有时是去掉括号内容和卷号（`第3卷`、`Vol.3`、`v03`、`#3`、末尾的数字）的标题。书已有这个站的来源地址时直接取那个条目。Bangumi 加 `series:`、`artist:`（作者、作画、原作、脚本、插图）、`publisher:`、`magazine:` 和按人数排的用户标签；AniList 加 `series:`、`artist:`（Story、Art 等职位）、`genre:` 和按相关度筛过的标签。AniList 以英文和罗马字为主，中文书名多半搜不到。

`POST /api/archives/{id}/metadata`

对一本书手动运行一个来源。请求体 `{"provider": "filename"}`，`provider` 可以是 `filename`、`comicinfo`、`bangumi`、`anilist` 或其他启用的来源；在线来源还可以带 `"url"`，直接用这个条目、不搜索（如 `https://bgm.tv/subject/305429`、`https://anilist.co/manga/118586`），对本地来源传 `"url"` 返回 400。`"apply": false` 时只预览将要写入的内容而不修改归档；对在线来源在 `"apply": false` 时同时传 `"save_candidate": true` 还会校验并将查到的结果（含 `needs_review` 与 `match_info`）存入待审核候选（`metadata_candidate`），并在响应中附带 `"saved_candidate": true`（将 `save_candidate: true` 与 `apply: true` 或本地来源混用返回 400）。默认的 `"apply": true` 忽略来源的 `review` 设置并直接写入归档，但低置信度推断匹配若被判为需要复核，`"apply": true` 会拒绝静默写入并返回 422（附带候选地址以便人工或外部 Agent 核对后手动指定 `url` 或走后台队列审阅），而 `"apply": false` 会在预览结果中附带 `"needs_review": true` 与可选 `"match_info"`（含 `confidence`、`candidate_url`、`candidate_title`、`candidate_title_jpn`、`candidate_pages`、可选 `reason`、各维度 `signals` 以及最多 12 条按匹配度排序的评估候选列表 `candidates`，每条含 `url`、`title`、`title_jpn`、`pages`、`qualified`、可选 `rejection_reason`、`tags` 与 `signals`）。返回实际写入（或将要写入）的内容，`title` 在不替换标题时为 `null`，`summary` 和 `source_url` 在书已有时为 `null`：

```json
{ "title": null, "summary": "简介", "tags": [{ "namespace": "artist", "value": "某作者" }],
  "source_url": "https://bgm.tv/subject/305429" }
```

如果 ComicInfo.xml 的 `Web` 字段指向已拒绝的来源或已确认的非当前版本，预览和写入都会跳过该地址（`source_url: null`），其他字段照常处理。

权威直达路径（显式 `url`、已确认的 `current_version`/`repacked_same_pages` 来源记录，或无冲突非占位的 `source_url`）优先于未核实的旧 `source:`/`gid:` 标签和推断多候选搜索。对于非显式指定 `url` 的在线查找，只要归档带有历史占位或未解决多来源冲突、查到的 `source_url` 命中了已拒绝（`rejected`）或已确认非当前版本（`other_translation`/`revision_or_historical`）来源，或推断候选证据不足，均会强制 `needs_review: true`（后台队列存为候选，手动 `apply: true` 返回 422 而不静默覆写）。当推断多候选查找因平局、卷号/页数/语言冲突或证据不足而拒绝自动选中时，`422` 响应体除 `"error"` 外还会附带 `"candidates"`（排序后的评估候选列表），便于调用方人工或交给 Agent 比对后指定 `"url"` 重试。错误：文件名和正则匹配不上、书里没有 ComicInfo.xml、XML 解析失败、在线来源没找到，或推断候选冲突/平局/证据不足及 `apply: true` 遇到需复核的候选返回 422；地址无效、对本地来源传 `url` 或 `save_candidate` 组合非法返回 400；来源达到滑动时间窗口配额上限返回 429；IP 被封或请求太快返回 503；上游返回空页面或未授权、对方出错或网络请求失败返回 502；在线 `ehentai` 查询打开标签翻译但本地词典读取或解析失败返回 500（本地 `filename`/`comicinfo` 来源遇词典错误时仅记录警告并降级返回 200 未翻译标签，`bangumi` 与 `anilist` 不使用本地翻译词典）。

`GET /api/metadata/queue?provider=&after=&after_provider=&limit=`

队列里的书，按归档 ID、来源排序。`provider` 只列一个来源；翻页时把上一页最后一条的 `id` 和 `provider` 作为 `after` 和 `after_provider` 传回来；`limit` 默认 50，范围 1 到 500。`counts` 是每个来源排着的本数，`title` 来自快照，快照还没刷新到时为 `null`：

```json
{ "counts": { "bangumi": 120 }, "more": true,
  "items": [{ "id": 42, "provider": "bangumi", "title": "葬送的芙莉莲 第01卷" }] }
```

`POST /api/metadata/queue` 把书放进一个在线来源的队列，请求体 `{"provider": "bangumi", "ids": [42, 43]}`，一次 1 到 1000 本。对已在队列里的书重复请求会将任务标为手动，不重复排队，也不使在途任务失效。返回 `{"queued": [42], "not_found": [43]}`。`DELETE /api/metadata/queue?provider=`（别名 `DELETE /api/admin/metadata/queue?provider=`）清空一个来源的队列（不带 `provider` 时清空全部），返回 `{"removed": 12}`。

`GET /api/metadata/candidates?provider=&after=&after_provider=&limit=`

待确认的候选，排序和翻页同队列。每条带 `needs_review`（区分低置信度推断候选与普通 `review: true` 队列候选）、可选 `match_info`（候选画廊地址、标题、页数、复核原因、各维度匹配信号与排序后的 `candidates`）、书当前的元数据与来源状态（`archive`，书已经删了时为 `null`；含 `title`、`summary`、`source_url`、`tags`、`path`、`page_count`、`file_size`、`image_revision`、`source_version`、`source_placeholder`、`source_conflict` 与 `conflict_reasons`），以及查到、将要写入的可编辑内容（`found`，格式同运行接口的返回）：

```json
{ "more": false,
  "items": [{ "id": 42, "provider": "anilist", "fetched_at": 1761800000000,
              "needs_review": false,
              "archive": { "title": "葬送的芙莉莲 第01卷", "summary": "", "source_url": null,
                           "tags": [{ "namespace": "artist", "value": "山田鐘人" }],
                           "path": "葬送的芙莉莲/葬送的芙莉莲 第01卷.cbz", "page_count": 180,
                           "file_size": 123456789, "image_revision": 0, "source_version": 0,
                           "source_placeholder": null, "source_conflict": false,
                           "conflict_reasons": [] },
              "found": { "title": null, "summary": "The adventure is over.",
                         "tags": [{ "namespace": "series", "value": "Sousou no Frieren" }],
                         "source_url": "https://anilist.co/manga/118586" } }] }
```

`GET /api/metadata/candidates/{id}/{provider}` 取一条，格式同列表里的一项。

`PUT /api/metadata/candidates/{id}/{provider}` 整个替换这条候选的 `found` 内容（字段都可省略，不认识的字段返回 400，按编辑接口规则校验标签），同时保留已存储的 `needs_review` 和 `match_info`，例如 agent 把标签和简介译好后写回。返回 204。

`POST /api/metadata/candidates/{id}/{provider}/approve` 批准并写入，删掉这条候选，在一个事务里完成。请求体可以省略，也可以是 `found` 那样的对象，这时写它、不管存着的内容。返回实际写入的内容。`DELETE /api/metadata/candidates/{id}/{provider}` 拒绝，删掉候选，不写入，返回 204。候选不存在时两者都返回 404。

`GET /api/admin/settings/metadata`、`PUT /api/admin/settings/metadata`

读写设置。`PUT` 的请求体是补丁，只写要改的字段，对象逐层合并；不认识的字段、正则编译不过、数值限制超范围（`anilist.min_tag_rank` 或 `bangumi.tag_limit` 超出 `0..=100`、`ehentai.request_interval_secs` 超出 `2..=300`、`ehentai.quota_window_minutes` 超出 `1..=10080`、`ehentai.quota_max_books` 超出 `0..=10000`），以及凭据或令牌包含非法请求头字符（控制字符、非 ASCII 字符或单个 cookie 值内含 `;`），都返回 400。两者都返回合并后的完整设置：

```json
{
  "replace_title": true,
  "filename": { "auto": false, "trailing_tags": false, "keep_all_captures": false, "regex": "" },
  "comicinfo": { "auto": false },
  "ehentai": {
    "auto": false, "review": false, "exhentai": false, "language": "",
    "use_thumbnail": true, "search_gid": false, "japanese_title": false,
    "extra_tags": false, "expunged": false,
    "request_interval_secs": 10, "quota_window_minutes": 60, "quota_max_books": 30,
    "cookies_set": { "ipb_member_id": false, "ipb_pass_hash": false, "star": false, "igneous": false }
  },
  "translation": {
    "enabled": false,
    "url": "https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json",
    "auto_update": true
  },
  "bangumi": { "auto": false, "review": false, "prefer_chinese": true, "tag_limit": 10, "token_set": false },
  "anilist": { "auto": false, "review": false, "title": "native", "native_names": true,
               "min_tag_rank": 60, "spoilers": false }
}
```

来源凭据和 Bangumi 的令牌只写不读：`GET` 隐藏 `bangumi.token` 与 `ehentai.cookies`，改为返回布尔值 `bangumi.token_set` 和 4 键布尔对象 `ehentai.cookies_set`（`ipb_member_id`、`ipb_pass_hash`、`star`、`igneous`）；`PUT` 通过 `{"bangumi": {"token": "…"}}` 或 `{"ehentai": {"cookies": {"ipb_member_id": "…", "ipb_pass_hash": "…"}}}` 等字段写入，写空字符串清除。没有 Bangumi 令牌也能查常规条目，配置令牌后可查受限条目。`filename.regex` 为空时用默认的同人志格式 `(活动) [作者] 标题 (原作) [语言]`，写法是 Rust 的 regex 语法（字符类里的 `[` 要转义），命名分组的名字就是标签的命名空间，`title` 分组是标题，`tag` 分组是不带命名空间的标签，`artist2` 这样带数字后缀的和 `artist` 是同一个命名空间。AniList 的 `title` 是 `series:` 用哪种标题（`native`、`romaji`、`english`）。保存设置会让暂停的来源继续（来源未暂停时不会清掉正在生效的限速退避）。

`GET /api/admin/metadata`

每个在线来源（`ehentai`、`bangumi`、`anilist`）的队列和运行状态，加上本地标签翻译词典状态以及顶层布尔值 `cookies`（当 `ehentai` 必需的 `ipb_member_id` 与 `ipb_pass_hash` 均已设置时为 `true`）。`queued` 和 `candidates` 是排着的本数和待确认的候选数；`done`、`failed` 和 `last_error` 只数这次启动以来的；`paused` 不为空时这个来源停着，原因是 IP 被封、连续多次触发限速、凭据或令牌无效、对方出错、网络不通或翻译词典读不了，那本书留在队列里，别的来源照常。`providers.ehentai` 还附带 `cooldown_until`（下一次允许发 HTTP 请求的 Unix 毫秒，不冷却时为 `null`）与 `quota`（`used`、`limit`、`window_minutes` 和窗口已满时后台队列预计自动恢复的 `reset_at`）。`translation.entries` 是载入的翻译条数。

```json
{
  "providers": {
    "ehentai": { "auto": false, "review": false, "queued": 0, "candidates": 0, "current": null,
                 "done": 0, "failed": 0, "last_error": null, "paused": null,
                 "cooldown_until": null,
                 "quota": { "used": 0, "limit": 30, "window_minutes": 60, "reset_at": null } },
    "bangumi": { "auto": false, "review": true, "queued": 0, "candidates": 5, "current": null,
                 "done": 5, "failed": 0, "last_error": null, "paused": null },
    "anilist": { "auto": false, "review": false, "queued": 0, "candidates": 0, "current": null,
                 "done": 0, "failed": 0, "last_error": null, "paused": null }
  },
  "translation": {
    "enabled": false,
    "url": "https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json",
    "auto_update": true,
    "path": "/var/lib/shuku/db.text.json",
    "entries": null,
    "updated_at": null,
    "error": null,
    "last_update_error": null
  },
  "cookies": false
}
```

`POST /api/admin/metadata/resume?provider=` 让暂停的来源继续（不带 `provider` 时全部），返回 204。

`POST /api/admin/metadata/translation/update` 从 `translation.url` 下载最新 `db.text.json`（仅允许公网 `https://` 地址并在每次重定向校验以防 SSRF），解析校验通过后原子替换本地文件并立即刷新内存缓存，返回 `{"updated": true, "entries": 45272, "size_bytes": 4298183, "updated_at": 1761800000000, "source_url": "..."}`。未配置地址返回 400，上游或解析失败返回 502 且不破坏现有 `db.text.json`。

`POST /api/admin/metadata/translation/apply` 在单个 SQLite 事务内批量翻译存量标签（同时处理英文命名空间及已是中文命名空间但值为英文的标签，目标已存在时无冲突合并），接收 `{"dry_run": true}` 预览（默认 `false`），返回 `{"dry_run": false, "tags_matched": 120, "archives_affected": 450, "tags_merged": 80, "sample": [{"from": "female:big breasts", "to": "女性:巨乳", "count": 210}]}`。严格幂等，实际写入后立即重建搜索快照。未启用翻译返回 400，词典不可用返回 503。

## 控制台

网页端的 `/admin` 页用下面这些接口。它们和其他接口一样默认不要令牌；删除失踪记录和标签改名见[编辑和删除](#编辑和删除)。为了不让别的网页借浏览器触发操作，服务端对所有受保护路由（控制台、认证、分类、收藏标签、归档编辑删除、版本组、来源审核、批量修改和元数据接口）上的非安全 HTTP 方法（`POST`、`PUT`、`PATCH`、`DELETE`）执行同源检查：`Sec-Fetch-Site` 不是 `same-origin` 或 `none`，或者 `Origin` 与 `Host` 不一致（忽略大小写及默认 80/443 端口）时返回 403；两个头都没有的请求（如 curl）照常处理。`PUT /api/archives/{id}/progress`、`PUT /api/archives/{id}/finished` 和只读查询/预览接口（`POST /api/archives/check-duplicate`、`POST /api/archives/lookup`、`POST /api/archives/sources/batch`、`POST /api/archives/version-preview`）不经过这项检查。

`GET /api/admin/status`

控制台每 5 秒请求一次。SQLite 的计数和内存快照各读一次，不逐本查询。

```json
{
  "server": { "version": "0.2.1", "started_at": 1761800000000, "content_dir": "/srv/comics",
              "data_dir": "/var/lib/shuku", "web_dir": "web/build", "listen": "0.0.0.0:3002" },
  "library": { "archives": 58756, "pages": 1912340, "bytes": 2001000000000, "hashed": 31020,
               "lrr_imported": 58548, "lrr_pending": 76403, "with_progress": 767,
               "read_last_week": 12, "categories": 3, "tankoubons": 0,
               "tags": 41207, "namespaces": 23 },
  "storage": { "database_bytes": 432013312, "wal_bytes": 3250000,
               "cache_bytes": 2576980378, "cache_files": 18302,
               "upscale_cache_bytes": 536870912, "upscale_cache_files": 410 },
  "upscale": { "enabled": true, "mode": "hybrid", "configured_mode": "hybrid",
               "concurrency": 2, "gpu_available": true, "cpu_available": true,
               "cpu_threads": 4, "model": "realesr-animevideov3", "max_edge": 1600 },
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
- `storage.cache_*` 统计 `数据目录/cache/images` 和 `数据目录/cache/upscale` 里的全部缓存图片，`storage.upscale_cache_*` 单独列出 `数据目录/cache/upscale` 的占用，每分钟最多统计一次。
- `scan` 是正在进行或服务启动以来最近一次的扫描，`report.skipped` 是不认得、只计数的其他文件。`total` 在遍历完内容目录后才有值；`issues` 是各类问题的数量，明细见 `GET /api/admin/issues`。`hash` 同理，`total` 是这轮开始时还没有完整指纹的本数。服务重启后两者都从空开始。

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

路径都相对内容目录。`unreadable` 是没有读权限的子目录和单个文件；`missing` 列出扫描确认缺失的归档及其当前标题；重启和扫描失败都保留上次确认的状态。`broken` 是有坏页的书和坏页的条目名，存在库里（`archive.broken_pages`），不随扫描清空；`GET /api/admin/status` 中的 `scan.issues.broken` 是它的本数。

`GET /api/admin/duplicates?limit=&cursor=`

完整指纹相同的归档，跨页固定按 `(pending DESC, hash ASC)` 排序、组内按 `(path ASC, id ASC)` 排列，仍存在多个独立归档 ID（`pending: true`）的组排在已合并单 ID 多路径组（`pending: false`）之前。`limit` 是单页最多返回的组数，默认 100，范围 1 到 500。还没算出完整指纹的归档不参与。翻页时把上一页的 `next_cursor` 传给 `cursor`，直到 `more` 为 `false`。游标绑定了所有重复分组头的确定性摘要 `version`：若翻页期间发生重扫、补算哈希、合并或附本变化，服务端返回 409 要求不带 `cursor` 从头重新分页，绝不默默漏组或重复；格式无效的 `cursor` 返回 400。

```json
{
  "total": 650,
  "version": "0123456789abcdef0123456789abcdef",
  "next_cursor": "0123456789abcdef0123456789abcdef:1:<完整 BLAKE3>",
  "more": true,
  "groups": [{ "hash": "<完整 BLAKE3>", "pending": true,
               "files": [{ "id": 7, "path": "a.zip", "title": "标题", "file_size": 43200000 }] }]
}
```

同一组内多个路径可以已经指向同一个 ID。要合并仍有独立 ID 的 ZIP，发送 `POST /api/admin/duplicates/merge`，请求体为 `{"keep":7,"others":[9],"hash":"<该组完整 BLAKE3>"}`。服务端复核指纹后在一个事务里合并，返回 `{"id":7}`；指纹变化返回 409。合并同时会在同一事务内把被合并归档的全部 `archive_source` 记录与证据迁移到 `keep`，附带 `copy_merge` 证据（`related_archive_id: <old_id>`、`ref_label: "redirect:<old_id>"`），仅在 `keep` 原先既无主来源又无任何已有 `source_url`（含历史占位）时才继承主来源。合并后旧 ID 的处理规则如下：

- 所有原本返回 404 的 `GET /api/archives/{old_id}*`（包括详情、`/sources`、`/sources/audit`、`/pages`、`/file`、`/similar` 等）返回 `307 Temporary Redirect` 指向保留的新 ID，保留路径后缀和查询参数。
- 图片请求（`GET /api/archives/{old_id}/thumbnail` 和 `/pages/*`）只在条件满足时重定向：目标归档当前的 `image_revision` 仍等于合并时记下的 `target_image_revision`（迁移 018 之前的旧重定向记录为 `NULL`，不匹配），并且请求的 `?v=` 等于旧归档合并前的图片版本。两者都匹配时，服务端把 `?v=` 改写为保留归档当前的图片版本并返回 `307 Temporary Redirect`；否则返回 404，让客户端重新拉取页面清单。
- `PUT /api/archives/{old_id}/progress` 和 `PUT /api/archives/{old_id}/finished` 在写事务内透明解析到保留的新 ID，不返回重定向。
- 对旧 ID 的删除请求和 `POST /api/archives/{old_id}/sources/review` 不会转到保留的新 ID（后者返回 `409 Conflict`）。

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
{ "watch": true, "scan_hidden": false, "scan_interval_hours": 0, "extra_skip": ["@eaDir", "*.part"], "series_from_top_dir": false }
{ "name": "本子", "detect_webtoons": true, "allowed_hosts": ["nas.example.ts.net"], "upscale_cache_max_mb": 2048, "upscale_mode": "hybrid" }
```

- `watch` 为 `true`（默认）时监视内容目录的文件变化并自动触发扫描，修改后立即更新监视状态。`scan_hidden` 为 `true` 时也扫描以 `.` 开头的目录和文件。`scan_interval_hours` 是定时扫描的间隔，从上一次扫描结束算起，0（默认）表示不定时，最大 720。`extra_skip` 是额外跳过的目录或文件名，`*` 通配、不分大小写，不能带路径分隔符；它不作用于文件夹书里的单张图片，要跳过整本就写文件夹的名字。`series_from_top_dir` 为 `true` 时内容目录下每个第一级文件夹是一部作品，见 [server.md](server.md#系列和卷)。
- `name` 是书库名，最多 100 个字、不能有换行或控制字符，空字符串表示用默认的“书库”；它显示在书库页左上角和 `/api/info` 里。`detect_webtoons` 见 `GET /api/archives/{id}/pages` 的 `webtoon`。`allowed_hosts` 是除 IP、`localhost`、`*.localhost`、不带点的主机名以外允许的 Host，不带端口和通配。`upscale_cache_max_mb` 是 `数据目录/cache/upscale` 的磁盘上限（MiB，默认 `2048`，最大 `1048576`，`0` 表示不限制）；超限时在后台按最近最少使用顺序淘汰 `.jpg` 缓存至上限的 90%，通过 `PUT` 调低该值也会立即触发一次后台清理。`upscale_mode` 是本地 2x 超分算力模式（`"gpu"`、`"cpu"` 或 `"hybrid"`，默认 `"gpu"`），修改后立即生效无需重启；若服务端启用了超分但未配置目标后端，返回 `400`。
- `PUT` 只需带要改的项，列表整体替换（去掉空白和重复项，最多 100 项）；未知字段或无效值返回 400，响应是改后的这一组设置。

`POST /api/admin/scan`、`POST /api/admin/hash`

在后台开始扫描（结束后接着补算指纹，和服务启动时一样）或补算指纹，立即返回 202 和 `{"started": true}`。同一种任务已经在运行时返回 409。进度从 `GET /api/admin/status` 查看。

`POST /api/admin/refresh`

立即按数据库重建内存快照，返回 `{"snapshot": {...}}`，格式同 `GET /api/admin/status` 的 `snapshot`。服务运行时用迁移工具导入后可以用它让搜索结果马上更新。

`DELETE /api/admin/cache`

删除 `数据目录/cache/images` 和 `数据目录/cache/upscale` 里的图片缓存文件，目录本身（以及临时文件与 `cache/mesa`）保留，返回 `{"removed_files": 18302, "removed_bytes": 2576980378}`。图片之后按需重新生成。

## 多来源与人工审核

每本归档可跨站点（`bangumi`、`anilist`、`url` 及其他目录站点键）记录 0 条、1 条或多条来源，将来源标识（`site`、`kind`、`key`、`url`、`external_id`）、关系角色 `role`（`current_version`、`repacked_same_pages`、`other_translation`、`revision_or_historical`、`unverified_lead`）、确认状态 `status`（`unverified`、`confirmed`、`rejected`）、单一主来源投影（`is_primary`）、关联文件版本（`linked_image_revision`、`stale_revision`）与脱敏来源证据 `evidence`（`legacy_source_url`、`tag_source`、`tag_gid`、`lrr_import`、`metadata_fetch`、`copy_merge`、`human_review`、`external_report` 等）彼此分离。每本归档最多只有一条 `is_primary: true` 的记录（且必须满足 `status != "rejected"` 与 `role` 为 `current_version` 或 `repacked_same_pages`），`archive.source_url` 严格由该记录投影（未指定主来源时保持 `null` 或历史占位）。本节接口沿用实例令牌认证与同源检查（跨站浏览器 `POST` 返回 403）。

冲突检测（`source_conflict` 与 `conflict_reasons`）感知角色与确认状态：当归档上所有有效（`status != "rejected"`）来源均已 `confirmed` 且关系自洽（例如一条已确认的 `current_version` 主来源加一条已确认的 `other_translation` 或 `revision_or_historical` 来源，或已确认的多站点来源）时，`source_conflict` 为 `false`、`conflict_reasons` 为空，不会永久显示为待解决冲突。全部 9 个精确机器可读冲突码如下：

- `multiple_eh_gids`：存在多个不同的有效画廊 ID（至少一条仍未确认，或存在多个已确认的 `current_version` 记录）；
- `conflicting_eh_tokens`：同一外部画廊 ID 存在冲突的 URL token；
- `multiple_urls`：存在多个不同来源 URL 且至少一条仍未确认；
- `mixed_url_and_eh_gid`：画廊 URL 与裸画廊 ID 并存且至少一条仍未确认；
- `multiple_current_same_site`：同一站点存在多个已确认的 `current_version` 来源；
- `placeholder_source_url`：`archive.source_url` 为历史占位且同时存在有效来源线索；
- `unparseable_source_url`：`archive.source_url` 非空、非占位且无法解析为有效 HTTP(S) URL，同时存在有效来源记录；
- `primary_revision_stale`：已确认的 `current_version` 或 `repacked_same_pages` 记录的 `linked_image_revision != archive.image_revision`（重扫或换文件后版本已变化）；
- `unverified_sources_pending`：多条有效来源中仍存在待核实记录（例如主来源尚未确认）。

### 单本多来源详情

`GET /api/archives/{id}/sources`

在单个 SQLite WAL 快照内返回该归档的 `ArchiveSourceSnapshot`。`sources` 按 `is_primary` 优先，其次 `confirmed` / `unverified` / `rejected`，再按 `site`、`key`、`id` 稳定排序。已合并旧 ID 返回 `307 Temporary Redirect` 指向保留归档；归档不存在返回 404。

```json
{
  "archive_id": 11,
  "title": "合成测试本",
  "path": "Doujin/Synthetic Book.cbz",
  "page_count": 36,
  "file_size": 32000000,
  "missing": false,
  "rescan_required": false,
  "image_revision": 0,
  "source_version": 3,
  "source_url": "https://bgm.tv/subject/305429",
  "source_placeholder": null,
  "primary_source_id": 1,
  "source_conflict": false,
  "conflict_reasons": [],
  "sources": [
    {
      "id": 1,
      "archive_id": 11,
      "site": "bangumi",
      "kind": "url",
      "key": "https://bgm.tv/subject/305429",
      "url": "https://bgm.tv/subject/305429",
      "external_id": "305429",
      "role": "current_version",
      "status": "confirmed",
      "is_primary": true,
      "linked_image_revision": 0,
      "stale_revision": false,
      "note": "36 pages / 32000000 bytes match",
      "created_at": 1761800000000,
      "updated_at": 1761800100000,
      "reviewed_at": 1761800100000,
      "evidence": [
        {
          "id": 1,
          "kind": "legacy_source_url",
          "created_at": 1761800000000,
          "image_revision": 0,
          "related_archive_id": null,
          "ref_label": "source_url",
          "summary": null
        },
        {
          "id": 3,
          "kind": "human_review",
          "created_at": 1761800100000,
          "image_revision": 0,
          "related_archive_id": null,
          "ref_label": "review:manual",
          "summary": "status unverified -> confirmed"
        }
      ]
    },
    {
      "id": 2,
      "archive_id": 11,
      "site": "anilist",
      "kind": "url",
      "key": "https://anilist.co/manga/118586",
      "url": "https://anilist.co/manga/118586",
      "external_id": "118586",
      "role": "other_translation",
      "status": "confirmed",
      "is_primary": false,
      "linked_image_revision": 0,
      "stale_revision": false,
      "note": "",
      "created_at": 1761800000000,
      "updated_at": 1761800100000,
      "reviewed_at": 1761800100000,
      "evidence": [
        {
          "id": 2,
          "kind": "tag_source",
          "created_at": 1761800000000,
          "image_revision": 0,
          "related_archive_id": null,
          "ref_label": "tag:source",
          "summary": null
        }
      ]
    }
  ]
}
```

### 单本来源审核上下文

`GET /api/archives/{id}/sources/audit?include_embedded=`

面向外部 Agent 与人工审核的单请求只读上下文接口。在单个 SQLite WAL 快照内返回完整来源与书目上下文：`read_only: true`、`data_version`、与 `GET /api/archives/{id}/sources` 一致的 `snapshot`、扩展书目信息 `archive`（`summary`、`date_added`、`is_new`、`broken_pages`、`copies`、`quick_hash`、`content_hash`、`has_page_fingerprint`、`image_version`、`cover_url`、`languages`、分组 `tags`、`categories` 与 `series`（含 `id`、`name`、`volume`、`previous`、`next`、`unit`））、待审 `metadata_candidates`，以及最多 24 本基于现有索引命中的关联书 `related_archives`（按 `same_content_hash`、`same_page_fingerprint`、`shared_source`、`evidence_related` 标注关联信号）。

当 `include_embedded` 为 `true`（默认；传 `false` 可跳过磁盘读取）时，额外返回只读本地内嵌线索 `embedded`（不修改磁盘或数据库，也不会因为归档已有 `source_url` 而隐藏内嵌来源）：

- `filename`：库内相对路径的 `stem`、`matched` 及解析出的 `title` 与 `tags`。
- `comicinfo`：`status`（`"found"`、`"not_found"`、`"invalid"` 或 `"file_unavailable"`）、解析出的 `title`/`summary`/`tags`、脱敏后的全部合法 `<Web>` 链接数组 `web_urls`（已剥离账密、查询参数与片段，`source_url` 为首项）、`has_placeholder_web`、`has_unparseable_web` 以及无效时的静态脱敏错误说明 `error`，绝不泄露服务端绝对路径或凭据。
- `comic18`：内嵌 `18comic_metadata.json` 的只读预览（与 `GET /api/archives/{id}/metadata/18comic-preview` 结构一致）。

已合并旧 ID 返回 `307 Temporary Redirect` 并保留 `?include_embedded=...`；不存在的 ID 返回 404。若磁盘文件缺失或已变化，接口仍返回 200 并在 `embedded.comicinfo.status` 中标注 `"file_unavailable"`。

### 批量获取归档来源快照

`POST /api/archives/sources/batch`

在单个 SQLite WAL 快照内按归档 ID 批量读取 `ArchiveSourceSnapshot`（沿用实例 API 认证，不经过同源 CSRF 检查）。请求体 `{"ids": [11, 12, 99]}` 接受 1 到 200 个归档 ID（空数组、超过 200 或含未知字段返回 400），自动去重并保持请求顺序，将结果分为 `items`（`ArchiveSourceSnapshot[]`）、`redirected`（`[{"id": 12, "target_id": 11}]`）与 `not_found`（`[99]`）：

```json
{
  "read_only": true,
  "data_version": 42,
  "items": [ "...ArchiveSourceSnapshot..." ],
  "redirected": [{ "id": 12, "target_id": 11 }],
  "not_found": [99]
}
```

### 事务性来源审核（预览与写入）

`POST /api/archives/{id}/sources/review`

执行只读差异预览（`"apply": false`，默认）或提交显式人工审核决定（`"apply": true`），必须传入 `expected_image_revision` 与 `expected_source_version` 双重乐观并发校验。请求体或 `action` 中出现未知字段返回 400。

```json
// 预览请求（网页端写入前必须先执行 apply: false 预览差异）
{
  "expected_image_revision": 0,
  "expected_source_version": 2,
  "apply": false,
  "action": {
    "type": "update_source",
    "source_id": 2,
    "role": "current_version",
    "status": "confirmed",
    "set_primary": true,
    "demote_existing_primary_role": "revision_or_historical",
    "demote_existing_primary_status": "confirmed",
    "note": "35 pages / 50000000 bytes match"
  }
}

// 响应（预览时 applied: false，提交后 applied: true）
{
  "applied": false,
  "archive_id": 12,
  "image_revision": 0,
  "before": { "...ArchiveSourceSnapshot (source_version: 2)..." },
  "after": { "...ArchiveSourceSnapshot (source_version: 3)..." },
  "diff": {
    "source_url_changed": true,
    "old_source_url": "https://example.org/works/800",
    "new_source_url": "https://example.org/works/801",
    "primary_source_changed": true,
    "old_primary_source_id": 1,
    "new_primary_source_id": 2,
    "changes": [
      "原主来源 #1 (https://example.org/works/800): primary true -> false, role current_version -> revision_or_historical, status unverified -> confirmed",
      "来源 #2 (https://example.org/works/801): role unverified_lead -> current_version, status unverified -> confirmed, primary false -> true"
    ],
    "untouched": ["title", "tags", "progress", "categories", "tankoubons", "files"]
  }
}
```

支持的 `action.type`：

- `add_source`：必填 `url_or_gid`（HTTP(S) URL 或正整数画廊 ID，如 `"12345"` 或 `"gid:12345"`；拒绝历史占位），可选 `role`（默认 `"unverified_lead"`）、`status`（默认 `"unverified"`）、`set_primary`（默认 `false`）、`demote_existing_primary_role`、`demote_existing_primary_status`、`note`、`evidence_kind`（仅允许 `"human_review"` 默认值或 `"external_report"`）、`evidence_summary`、`evidence_ref`（默认 `"review:manual"`）与 `related_archive_id`。预览阶段（`apply: false`）拟新增记录使用临时 ID `-1`，`apply: true` 提交后返回真实数据库 ID。
- `update_source`：必填 `source_id`，可选 `role`、`status`、`set_primary`、`demote_existing_primary_role`、`demote_existing_primary_status`、`note`、`evidence_summary`。将 `status` 设为 `"rejected"` 会清除 `is_primary`（若同时传 `set_primary: true` 返回 400）。撤销回 `"unverified"` 会清空 `reviewed_at` 与 `linked_image_revision`；只有明确传入 `status: "confirmed"` 才会把过期来源重新绑定到当前 `image_revision`。只改备注或证据时，原审核时间和关联版本不变。
- `clear_primary`：可选 `demote_role` 与 `note`。降级当前主来源（如有）并将 `archive.source_url` 置为 `null`。
- `clear_placeholder`：可选 `note`。当 `archive.source_url` 为历史占位时将其清空，绝不自动提升任何待核实线索。

当 `"apply": true` 时，所有写操作（先降级原主来源再提升新主来源、同步 `archive.source_url`、写入脱敏的 `human_review`/`external_report` 证据、递增 `archive.source_version`、重建 `archive_source_index`）在同一个 SQLite 写事务内完成，任何失败完整回滚，绝不影响标题、标签、阅读进度、分类、合辑和文件。若 `source_url` 发生变化，服务端会安排一次搜索快照刷新。

错误语义：

- `400 Bad Request`：无效或占位的 `url_or_gid`、未知字段、不允许的 `evidence_kind`、把 `rejected` 来源或非 `current_version`/`repacked_same_pages` 角色设为 `is_primary: true`、确认来源时仍保持 `role: "unverified_lead"`、同时确认同一 GID 下的两个冲突 token、无状态变化、归档下不存在该 `source_id`、无主来源可取消、`source_url` 非占位却调用 `clear_placeholder`，或 `note`/`evidence_summary`/`evidence_ref` 未通过脱敏校验（超过 500/500/256 字符，或含换行/控制字符、Cookie/令牌/认证头、`file://`、带账密 URL 或绝对文件路径）。
- `403 Forbidden`：跨站浏览器请求被同源 CSRF 检查拦截。
- `404 Not Found`：归档 ID 不存在（且无合并重定向）。
- `409 Conflict`：`expected_image_revision` 不匹配（审核期间文件或页清单已变化）、`expected_source_version` 不匹配（来源已被并发编辑）、归档标记为 `rescan_required`、目标归档已合并重定向到其他 ID，或 `add_source` 与当前归档已有的 `(kind, canonical_key)` 重复。

### 来源审核队列分页

`GET /api/admin/sources/review?filter=&site=&conflict_reason=&after=&limit=`

在单个 WAL 快照内按归档 ID 游标分页列出符合筛选条件的归档。

- `filter`：`needs_review`（默认，包含冲突、历史占位与未核实的非主/线索记录）、`conflicts`、`placeholders`、`multi_source`、`unverified`（任意含 `unverified` 来源记录的归档，包括仅有单条未核实主来源的归档）、`stale`（已确认的 `current_version`/`repacked_same_pages` 来源因重扫或换文件导致 `linked_image_revision != archive.image_revision`）、`confirmed` 或 `rejected`（其他值返回 400）。
- `site`：可选站点筛选（`ehentai`、`18comic`、`bangumi`、`anilist`、`nhentai` 或 `url`；传入时在响应中回显；非法值返回 400）。
- `conflict_reason`：可选冲突码精确筛选——仅接受 `multiple_eh_gids`、`conflicting_eh_tokens`、`multiple_urls`、`mixed_url_and_eh_gid`、`multiple_current_same_site`、`placeholder_source_url`、`unparseable_source_url`、`primary_revision_stale` 或 `unverified_sources_pending`（传入时在响应中回显；其他值返回 400）。
- `after`：归档 ID 游标（默认 `0`；负数返回 400）。
- `limit`：默认 `50`，范围 `1` 到 `200`（超范围返回 400）。

```json
{
  "data_version": 42,
  "filter": "needs_review",
  "next_after": 19,
  "more": true,
  "counts": {
    "with_sources": 412,
    "multi_source": 38,
    "unverified_leads": 24,
    "confirmed": 19,
    "rejected": 4,
    "placeholders": 8
  },
  "items": [ "...ArchiveSourceSnapshot..." ]
}
```

### 只读多来源迁移与冲突预览

`GET /api/admin/sources/migration-preview?limit=`

在单个 WAL 快照内只读汇总全库多来源覆盖率、冲突数、跳过原因与有界冲突样例，不修改数据库。`limit` 控制 `conflict_samples` 条数上限（默认 `50`，范围 `0` 到 `200`；超过 `200` 返回 400）。

```json
{
  "read_only": true,
  "data_version": 42,
  "total_archives": 500,
  "with_primary_source": 410,
  "with_multiple_sources": 38,
  "with_placeholder_source": 8,
  "with_unverified_leads": 24,
  "with_confirmed_sources": 19,
  "with_rejected_sources": 4,
  "with_conflicts": 12,
  "missing_primary_with_leads": 10,
  "would_create_sources": 0,
  "skipped_reasons": {
    "already_tracked": 456,
    "placeholder_source": 8,
    "preserved_reviewed_decision": 23
  },
  "conflict_samples": [
    {
      "archive_id": 12,
      "title": "证据交叉测试本",
      "source_placeholder": null,
      "source_count": 2,
      "conflict_reasons": ["multiple_urls"]
    }
  ]
}
```

## 只读维护与精确查询

本节所有接口严格只读：不修改数据库记录、阅读进度、源文件、ZIP 或副本重定向，不联网请求外站，也不返回图片原始字节、服务端绝对路径或登录凭据。

### 精确批量查来源与路径

`POST /api/archives/lookup`

在单个 SQLite WAL 快照内通过 B-tree 索引（`archive_source_index`、`archive.path`、`archive_copy.path`）批量精确反查本地归档，不扫描全库也不逐书回查。请求体可组合传入 `gids`（正整数或数字串）、`source_urls` 和库内相对 `paths`，三者总计 1 到 1000 条（超限、非法 ID、非 HTTP(S) URL 或路径穿越返回 400）。匹配来自 `archive_source` 同步的有效（`status != "rejected"`）来源记录（涵盖 `archive.source_url`、`source:`/`gid:` 标签及人工添加/审核来源）；已拒绝（`rejected`）来源不会命中。精确 ID 不做前缀匹配（`123` 不会匹配 `1234`）；伪域名（如 `example.org.evil.com`、`example.org@evil.com`）会被拒绝；URL 中的账密、查询参数和片段在索引与响应中均剥离不泄露。

响应版本 v2（`schema_version: 2`）新增 `ownership`、`related_matches`、逐条命中的匹配记录字段（`matched_source_id`、`matched_role`、`matched_status`、`matched_is_primary`、`matched_site`、`matched_linked_image_revision`、`matched_stale_revision`）、`source_version`、`source_placeholder` 与精简 `source_records`，同时严格向后兼容旧的 `status` 调用方：

```json
// 请求
{
  "gids": ["123", "1234", "999999"],
  "source_urls": ["https://bgm.tv/subject/305429?tab=info"],
  "paths": ["copies/book-copy.cbz"]
}

// 响应
{
  "schema_version": 2,
  "data_version": 42,
  "gids": [
    {
      "query": "123",
      "status": "matched",
      "ownership": "current_confirmed",
      "matches": [
        {
          "id": 11, "title": "合成测试本", "path": "dir/book.cbz",
          "copies": ["copies/book-copy.cbz"], "missing": false, "rescan_required": false,
          "page_count": 36, "file_size": 32000000, "image_revision": 0, "source_version": 3,
          "source_url": "https://bgm.tv/subject/305429",
          "source_placeholder": null,
          "match_kind": "source",
          "matched_source_id": 1, "matched_role": "current_version",
          "matched_status": "confirmed", "matched_is_primary": true,
          "matched_site": "bangumi", "matched_linked_image_revision": 0,
          "matched_stale_revision": false,
          "origins": ["source_url"],
          "source_conflict": false, "conflict_reasons": [],
          "sources": [
            { "kind": "url", "key": "https://bgm.tv/subject/305429", "origin": "source_url" },
            { "kind": "url", "key": "https://anilist.co/manga/118586", "origin": "tag:source" }
          ],
          "source_records": [
            {
              "id": 1, "site": "bangumi", "kind": "url",
              "key": "https://bgm.tv/subject/305429",
              "url": "https://bgm.tv/subject/305429", "external_id": "305429",
              "role": "current_version", "status": "confirmed", "is_primary": true,
              "linked_image_revision": 0, "stale_revision": false,
              "evidence_kinds": ["legacy_source_url", "human_review"]
            },
            {
              "id": 2, "site": "anilist", "kind": "url",
              "key": "https://anilist.co/manga/118586",
              "url": "https://anilist.co/manga/118586", "external_id": "118586",
              "role": "other_translation", "status": "confirmed", "is_primary": false,
              "linked_image_revision": 0, "stale_revision": false,
              "evidence_kinds": ["tag_source", "human_review"]
            }
          ]
        }
      ],
      "related_matches": []
    },
    {
      "query": "1234",
      "status": "not_found",
      "ownership": "non_current_only",
      "matches": [],
      "related_matches": [
        {
          "id": 11, "title": "合成测试本", "path": "dir/book.cbz",
          "matched_source_id": 2, "matched_role": "other_translation",
          "matched_status": "confirmed", "matched_is_primary": false,
          "matched_site": "anilist", "matched_linked_image_revision": 0,
          "matched_stale_revision": false,
          "source_conflict": false, "conflict_reasons": [],
          "...": "..."
        }
      ]
    },
    {
      "query": "999999",
      "status": "not_found",
      "ownership": "not_found",
      "matches": [],
      "related_matches": []
    }
  ],
  "source_urls": [ "..." ],
  "paths": [
    {
      "query": "copies/book-copy.cbz",
      "status": "matched",
      "ownership": "path_matched",
      "matches": [{ "id": 11, "match_kind": "copy", "matched_path": "copies/book-copy.cbz", "...": "..." }],
      "related_matches": []
    }
  ]
}
```

`matches` 与 `related_matches` 的向后兼容约定：

- 当某本归档上命中该查询键的全部有效来源记录都已显式 `confirmed` 为非当前版本角色（`other_translation` 或 `revision_or_historical`）时，该归档归入 `related_matches` 而非 `matches`。
- 旧字段 `status` 严格仅由 `matches` 与 `coverage` 决定：查询仅存在于历史/其他译本关联中的 GID 时返回 `status: "not_found"`（存在覆盖缺口时为 `"unknown"`）且 `matches: []`，确保旧调用方不会因为记录了历史来源而误跳过新版本。
- v2 调用方结合 `ownership`、`related_matches`、`matched_*` 与 `source_records` 区分已确认当前拥有、同页重打包、未确认线索、过期版本、冲突与仅历史/异译关联。路径查询（`paths`）省略 `matched_*` 来源字段并改填 `matched_path`。批量响应中的 `source_records` 仅附带 `evidence_kinds` 以控制体积；需要完整证据明细时调用 `GET /api/archives/{id}/sources`。

| 条件 | `status`（v1 兼容） | `ownership`（v2） | `matches` / `related_matches` |
| --- | --- | --- | --- |
| `matches` 为空且 `coverage != null`（`scan_not_started`、`scan_in_progress`、`scan_changed`、`scan_failed`、`archive_format_failures`） | `unknown` | `unknown` | `matches: []`；`related_matches` 可能含部分非当前命中 |
| `matches` 为空、`coverage == null`、`related_matches` 非空 | `not_found` | `non_current_only` | `matches: []`；`related_matches` 为已确认 `other_translation` / `revision_or_historical` 命中 |
| `matches` 为空、`coverage == null`、`related_matches` 为空 | `not_found` | `not_found` | 两者均为空 |
| `matches` 中所有归档均 `missing: true` | `missing` | `missing` | 所有命中归档均已缺失 |
| `matches.len() > 1`（且至少一本未缺失） | `multiple` | `multiple` | 同一标识命中多个归档（例如同一 GID 对应多本） |
| 唯一未缺失路径命中（`paths`） | `matched` | `path_matched` | 唯一命中（`match_kind` 为 `"primary"` 或 `"copy"`） |
| 唯一未缺失来源命中且 `source_conflict == true` 或 `matched_stale_revision == true` | `matched` | `conflict` | 唯一命中但存在未解决冲突或确认版本过期，需复核 |
| 唯一未缺失来源命中，`confirmed` + `current_version`（无冲突且未过期） | `matched` | `current_confirmed` | 唯一已确认当前版本命中 |
| 唯一未缺失来源命中，`confirmed` + `repacked_same_pages`（无冲突且未过期） | `matched` | `repacked_confirmed` | 唯一已确认同页重打包命中 |
| 唯一未缺失来源命中，`unverified` + `current_version`（无冲突） | `matched` | `current_unverified` | 唯一未核实主来源 `source_url` 命中 |
| 唯一未缺失来源命中，其他 `unverified` 角色（如 `unverified_lead`）或无对应来源记录 | `matched` | `unverified` | 唯一未核实线索命中 |

### 分页列出主文件与附本

`GET /api/archives/files?after=&limit=&include_missing=`

按归档主键游标分页（`after` 默认 0，`limit` 默认 100、范围 1 到 500，`include_missing` 默认 `false`），返回 `data_version`、可选 `coverage`、`total`、`next_after`、`more` 和每本的库内相对 `path`、`copies`、`file_size`、`mtime`、`page_count`、`quick_hash`、`content_hash`、`image_revision`、`missing`、`rescan_required`。

### 单页原始字节摘要（`SHA-256` 与 `SHA-1`）

`GET /api/archives/{id}/pages/{n}/sha256[?v=<图片版本>]`

按 0 起始页码 `n` 单遍流式计算该页原始解压图片字节的 `sha256`（64 位小写十六进制）与 `sha1`（40 位小写十六进制，便于外部封面/单页哈希检索；ZIP 路径同时核对中央目录定位与 CRC32，并在计算前后只读校验磁盘身份，不返回图片字节和绝对路径）。查询参数 `v` 在在库归档上可选（省略时返回 200）；传入 `?v=` 用于触发在库归档的版本过期校验（409）与已合并旧 ID 的 `307` 重定向：

```json
{ "id": 42, "page": 0, "page_count": 76, "version": "<图片版本>",
  "entry_name": "001.jpg", "size": 123456, "width": 1200, "height": 1700,
  "sha256": "<64 位十六进制>", "sha1": "<40 位十六进制>" }
```

错误语义：归档不存在、页码越界，或已合并旧 ID 缺少/传入错误 `?v=` 返回 404（已合并旧 ID 传入有效 `?v=` 且目标 `image_revision` 未变时返回 `307 Temporary Redirect`）；在库归档传入过期 `?v=` 或磁盘文件已变化返回 409；坏页或 CRC32 损坏返回 422。

### 内嵌 `18comic_metadata.json` 只读预览

`GET /api/archives/{id}/metadata/18comic-preview`

严格只读地预览 ZIP 归档内嵌的 `18comic_metadata.json`（上限 1 MiB，绝不修改 ZIP 或 SQLite）。返回 `read_only: true`、`trusted_download_receipt: false`、`user_title_preserved: true`、`archive_id`、`status`（`"preview_ready"`、`"conflict"`、`"invalid"`、`"not_found"`、`"not_zip"` 或 `"file_unavailable"`）、`members`、`declared_size`、`oversized`、解析出的 `album_id`、`embedded_title`、`embedded_url`、`existing`、`to_add`（保留用户标题和已有不同的 `source_url`）、`invalid_tags`、`conflicts` 与 `missing_evidence`。已合并旧 ID 返回 `307 Temporary Redirect`，不存在的 ID 返回 404。

### 安全版本关联与阅读进度迁移预览

`POST /api/archives/version-preview`

请求体：`{"source_id": 137167, "target_id": 137210, "source_image_revision": 0, "target_image_revision": 0}`（版本号可选；两侧相同返回 400，不存在返回 404，任一侧已合并重定向返回 409）。只读比对两侧有序逐页 SHA-256（LCS 对齐识别插页、删页与页序重排）、横向跨页数变化、语言/翻译线索、阅读进度与读完状态、分类、合辑（Tankoubon）及位置冲突、系列、标签、来源、附本和书签（`bookmarks.supported: false`）。页数相等不代表页序一致；当两侧都有阅读进度时，`progress_plan.status` 返回 `"conflict_both_have_progress"` 且 `proposed_target_page: null`、`requires_manual_decision: true`，绝不默认取最大页码或覆盖任一侧；不同版本返回 `exact_copy_merge_eligible: false`，仅输出可审核计划，由调用方决定后续操作。

### 本地近似版本只读报告与审核持久化

`GET /api/admin/near-versions?archive_id=&offset=&limit=&verify_pages=&include_reviewed=&classification=`

严格沿用既有索引（`content_hash`、`page_fingerprint`、`archive_source_index`）做有界本地候选分组，避免全库两两比对。`limit` 默认 20（1 到 100），`verify_pages=true` 时对返回的最多 20 组计算磁盘逐页 SHA-256 重合证据。可选参数 `classification`（`identical_file`、`repacked_same_pages`、`different_translation`、`suspected_revision` 或 `uncertain_same_source`，非法值返回 400）在不触碰磁盘的情况下按 SQLite/索引分类筛选后再计算分页（`total`、`offset`、`limit`、`next_offset`、`more`）。`include_reviewed` 默认 `false`，会隐藏已有生效（未过期）审核结论、或全部实时成员已归入同一[版本组](#版本组)的匹配分组，并在 `reviewed_hidden` 返回隐藏数量；传入 `include_reviewed=true` 时一并返回（此时 `reviewed_hidden` 为 `0`）。每组返回 `classification`、`signal`、`key`、`members`（含 `image_revision`）、`page_evidence`、`uncertainty_reasons`、`review`（`null` 或 `{"decision", "note", "updated_at", "stale"}`）与 `edition_group_id`（全部实时成员属于同一版本组时返回其 ID，否则为 `null`），并保持 `read_only: true` 与 `auto_action: "none"`。仅凭标题、体积或封面不视为重复，不触发合并或删除，也不联网。

`POST /api/admin/near-versions/review`

为当前存在的近似版本分组保存绑定修订版本的审核结论（要求同源写请求）。请求体：`{"signal": "source:eh_gid", "key": "8001", "decision": "keep_both", "expected_members": [{"id": 1, "image_revision": 0}, {"id": 2, "image_revision": 0}], "note": "..."}`。`decision` 必须是 `"keep_both"`、`"distinct_edition"` 或 `"ignored"`；`note` 可选（最多 500 字符，拒绝控制字符、凭据与绝对路径）。服务端在单个写事务内按索引重查实时分组（`content_hash`、`page_fingerprint` 或 `source:<kind>`）：分组不存在或成员不足 2 本时返回 404；若实时排序后的 `(id, image_revision)` 集合与 `expected_members` 不完全一致，则闭环拒绝并返回 `409 Conflict`（附带 `live_members` 与 `data_version` 供调用方刷新重试）。成功返回 `200 OK`，包含 `signal`、`key`、`decision`、`note`、`updated_at`、规范排序的 `members` 与 `data_version`。后续若任一成员替换文件导致 `image_revision` 递增，或分组成员增减，已存审核会自动变为 `stale: true` 且不再在 `include_reviewed=false` 下隐藏该组。

`DELETE /api/admin/near-versions/review`

按 `(signal, key)` 清除已保存的近似版本审核记录（要求同源写请求）。接受 JSON 请求体 `{"signal": "...", "key": "..."}`（请求体为空时也支持查询参数 `?signal=&key=`），幂等返回 `200 OK` 及 `{"signal", "key", "deleted": true|false, "data_version"}`，即使实时分组已不存在也可清理。

## 静态文件

`/api` 以外的路径由服务端从网页端的构建目录（`web/build`）提供。`/`、`/index.html` 以及未知非 API 路径的 SPA 回退响应固定带 `Cache-Control: no-store`（忽略 `If-Modified-Since`），避免升级后浏览器停在旧页面。`/_app/immutable` 下的静态资源直接从对应目录提供，不回退到 `index.html`。
