# Shuku 形式化不变量审计文档

本文档汇总对 Shuku 全仓（后端存储、内存索引、归档解析、HTTP/MCP 服务、元数据管线、LRR 迁移、网页端与 Service Worker、桌面与 Android 客户端）的隐含不变量与文档契约形式化审计及 Phase 3 独立代码级验收结果。所有证明链、边界注记与行号均基于 Phase 3 最终源码逐行核验，不依赖推测。

## 零、总览统计与方法约定

### 1. 子系统验收统计（Phase 1 基线 → Phase 3 最终验收）

| 子系统 | 编号范围 | 审计总数 | 基线已证（无回归） | 已修复转证 | 部分修复 / 契约边界 | 未修反例 / 回归 | 原 P0 项复核 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| 1. 存储层 (`crates/shuku-store`) | `INV-S1`–`INV-S8` | 8 | 4 | 4 | 0 | 0 | — |
| 2. 内存索引 (`crates/shuku-index`) | `INV-I1`–`INV-I7` | 7 | 2 | 5 | 0 | 0 | `I6` 转证 |
| 3. 归档解析 (`crates/shuku-archive`) | `INV-A1`–`INV-A6` | 6 | 3 | 2 | 1 (`A5`) | 0 | `A5` 契约权衡 |
| 4. 服务端核心 (`crates/shuku-server`) | `INV-V1`–`INV-V15` | 15 | 2 | 11 | 2 (`V10,V11`) | 0 | `V3,V4,V5` 转证；`V10` 主反例清零 |
| 5. 元数据管线 (`shuku-metadata` + `server/metadata`) | `INV-M1`–`M5`, `Q1`–`Q6`, `P1`–`P5` | 16 | 4 | 8 | 4 (`Q4,Q5,Q6,P2`) | 0 | `Q1,P5` 转证；`Q5` 主反例清零 |
| 6. LRR 迁移 (`crates/shuku-migrate-lrr`) | `INV-L1`–`INV-L6` | 6 | 0 | 3 | 3 (`L1,L4,L6`) | 0 | `L3,L5` 转证；`L1` 主反例清零 |
| 7. 网页端与客户端 (`web/` + `app/`) | `INV-SW-1`–`6`, `OFF-1`–`4`, `WEB-1`–`6`, `UPD-1`–`3` | 19 | 7 | 5 | 7 (`SW-2,SW-3,OFF-2..4,WEB-6,UPD-3`) | 0 | `WEB-1` 转证；`SW-2,SW-3` 主反例清零留边界 |
| **全仓合计** | **77 项** | **77** | **22** | **38** | **17** | **0** | **15 项 P0：9 转证 + 5 主反例清零留边界 + 1 契约权衡** |

> **严格已证合计**：**60 / 77**（22 项基线无回归 + 38 项无残留边界修复转证）；**17 / 77** 项主反例已清零并明确标注其范围限定、上游库、架构分层、既有测试兼容、威胁模型（`AGENTS.md`）或外部 API 边界；**0 项**存在未修复的回归或可修复反例。

### 2. Phase 3 独立复核与 Round 1–3 审阅闭环清单

Phase 3 源码级复核与三轮代码审阅期间共闭环修复以下关键回归与残留反例，并校准全部边界声明（均已完成源码逐行复验）：

1. **`INV-V1`（P0 回归）**：`metadata/routes.rs:52,60` 曾持 `database.store` 写锁内调 `self.metadata_settings()` 构成 AB-BA 死锁 → 改为写事务内直读 `writer.setting::<Settings>(SETTING_KEY)` 消除逆向边；`DbStamp` 新增常驻只读 `observer: Mutex<Reader>` 叶锁，不引入环路。
2. **`INV-V10`（P0 回归）**：`images.rs` 曾新增目录书 `folders` 缓存误将 BLAKE3 哈希 `mtime` 当 Unix 秒比较致绕过 409 → 已移除目录缓存；移除 `thread_local! RESIZER` 消除线程常驻大内存，并补齐冷缓存单飞同步精确计数测试。
3. **`INV-I2` / `INV-V12`（P1 回归）**：`ngram.rs`、`natural.rs`、`shuku-store/src/models.rs` 与 `saved_tags.rs` 非 ASCII 路径曾逐字符/分段小写化破坏希腊词尾 `Σ -> ς` → 全部统一对完整串调 `str::to_lowercase()`；`TitleIndex` 构建改为分片内直写内联 `ChunkPosting`（`<=16` 内联，超阈值升级压缩 `RoaringBitmap`）压低峰值内存与稀疏分配；`saved_tags.rs` 按规范化键匹配增删与去重旧格式标签。
4. **`INV-V12`（SQLite POSIX 锁安全）**：`db.rs` 曾以裸 `File::open/read/close` 读主库/`-shm`（Unix 关闭同 inode 任一 fd 会释放进程 POSIX 锁）→ 已改为常驻只读 `observer: Mutex<Reader>` 查 `PRAGMA data_version` + `write_gen`，文件大小仅用 `stat(2)`，并补充跨连接写锁保持单测。
5. **`INV-V5`（P0/P1 残留）**：`files::path_missing` 与 `scan::classify` 补齐点文件及 `has_zip_magic` 排除，且不再把权限/I/O 错误（如 `chmod 000` 或 `WalkDir` 子项报错）误判为失踪，同步将不可读子项父目录记入 `unreadable_folders` 防止误标 `missing=1` 或误删在场书记录。
6. **`INV-V8` / `INV-Q3` / `INV-S6`**：`HashTask::claim()` 原子置 `pending = 1`；`metadata_queue` 引入单调 `version` 列（`017_perf_indexes.sql`），`merge_copy` 经 `queue_metadata` 分配新版本不再复用 `version=0`，`queue.rs` 在同一写事务内读 `review` 并按 `(id, provider, version)` 条件出队；迁移 `017` 同步清理旧库越界进度并移除重复索引。
7. **`INV-A3` / `A4` / `A5` / `A6` / `INV-V11`**：`shuku-archive` 将 `DeflateHeaderReader` 前缀缓存封顶 `PREFIX_CAP = 16 KiB` 并以定长 4 KiB 滑窗/重扫实现 $O(1)$ 内存 JPEG 回退，循环补足跨块短读（同步为 `probe_seekable` 接入 `FullBufReader`）修复 JXL 偏移 4095 误判；恢复单遍并行 `flate2::Crc` 校验并引入 `TrackIo` 将 Deflate 流损坏映为 `Error::CorruptEntry`，新增 `verified_page_set_serial` 供 `preflight.rs` 避免 `rayon` 嵌套派发线程，修正 `pick_named` 双 ASCII 判定；`copies.rs` `open_download_file` + `download.rs` 统一单一 FD 打开校验、签发强 `ETag`（支持 `If-Range` 精确匹配）、异步流式传输、统一多段 Range 返回 `416` 并安全支持 1970 年前文件。
8. **`INV-L2` / `INV-L5` / `INV-P1` / `INV-P4`**：`shuku-migrate-lrr` 按 `lrr_id` 排序并以 `Coalesced` 统一归并同路径多记录，结合 `LrrPending.max_page` + `Writer::write_lrr_progress`（支持同时间戳重跑补齐 `finished=1`）实现双序等价；补齐 `parse_tag` 控制符/限长与 `source_url` 空白/超长校验；`shuku-metadata::unescape_html` 限定 11 字节前瞻且 `series::strip_brackets` 用分类型索引栈保证严格 $O(N)$。
9. **`INV-SW-1` / `SW-2` / `SW-3` / `WEB-3` / `WEB-6`**：`bounded.ts` 对 `content-encoding` 一律走 `blob()` 并剥离头，且 `QuotaExceededError` 对含首项在内的每条待删项严格限额 `maxEvictBytes`；`auth.ts` 确立活跃 SW 为唯一清理者且发 `DELETE` 前捕获 `hadController` 防 `clients.claim()` 漏清；`service-worker/index.ts` 增加持久化 `shuku-purge-pending` 标记跨 SW 空闲重启并保留 `204`/`401`，在 `api.update` 写队列内对慢 `PUT /finished` 响应体做 `latestReadSeq` 与 0 页/清空进度拦截；`libraryCache.ts` + `routes/+page.ts` + `+page.svelte` 移除非法导出、先调 `getLibraryShell`（跨路由/30s TTL 均递增代次）再取 `gen` 并关闭首页内部导航/分页 `data-sveltekit-preload-data="off"`；`routes/s/[id]/+page.svelte` 同步 `finishedOf` 给 `nextVolume`；`progress.ts` 严格递增时间戳并检 `result?.accepted`；`membership.svelte.ts` 新增 `confirmMember`。
10. **`INV-OFF-2` / `OFF-4` / `UPD-3`**：`OfflineLibrary.kt` 改为先联网解析 `canonicalId`（仅详情允许 2 跳同源 `^/api/archives/[1-9][0-9]*$` 307/308），复用规范卷时严格先 `checkCancelled()` 与 `readBook(target)` 再 `trashAlias` 清理旧别名目录（修复重复 `companion object` 并将 Android CI 任务修正为 `:app:testArm64DebugUnitTest`）；`servers.js`/`app.js`/`src-tauri/src/lib.rs` 绑定页面级服务器上下文且显式绑定失效时 `strict=true` 拒回退同源兄弟记录；`release.py` 拒绝重复 `version:` 签名注释字段。

### 3. 符号、判定与证明方法约定

- **验收状态分级**：
  - `已证明（基线成立，无回归）`：Phase 1 基线已严格证明，Phase 3 在全部优化与精简后的源码上复验 100% 成立。
  - `已修复转证（严格已证）`：基线反例已完全修复，在当前源码全部可达路径下严格满足不变量公式，附更新后的证明链与精确 `file:line`。
  - `部分修复（留存契约/架构边界）` / `契约权衡（已验证设计边界）`：主路径与可修复反例已全部关闭，客观记录受限于上游依赖、既有测试契约、架构分层或公开 API 边界的显式残余。
- **严重度**：`P0`（数据覆盖/安全绕过/永久卡死/全库功能失效/运行时崩溃）、`P1`（一致性漂移/并发误报/契约违背）、`P2`（理论极值边界/死代码/轻量契约偏差）。
- **证明方法**：结构归纳、SQLite WAL 事务与快照隔离分析、锁序有向无环图（DAG）、内存模型分析、序论与代数等价。

---

## 一、`crates/shuku-store`（SQLite WAL、迁移、事务、副本与连接池）

### `INV-S1` 跨表路径互斥
- **形式化陈述**：设 $P_{\text{pri}} = \{\text{path} \mid \text{archive}\}$，$P_{\text{copy}} = \{\text{path} \mid \text{archive\_copy}\}$。任意已提交事务后恒满足 $P_{\text{pri}} \cap P_{\text{copy}} = \emptyset$。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：
  1. `crates/shuku-store/src/migrations/014_archive_copies.sql:19-30` 建立三条 `BEFORE` 触发器：`archive_copy_path_insert`、`archive_primary_path_insert`、`archive_primary_path_update`，分别拦截向 `archive_copy` 插入主路径以及向 `archive` 插入/更新为副本路径。
  2. 两表路径转移均按“先释后占”排序：`Writer::set_primary_file`（`crates/shuku-store/src/copies.rs:94-108`）先 `remove_copy(id, path)?` 再 `UPDATE archive SET path=?2`；`Writer::merge_copy`（`copies.rs:175-182`）先 `delete_archive(other)?` 再 `record_copy(keep, &source.metadata.path, ...)`；`UPDATE archive_copy SET archive_id=?1`（`copies.rs:151`）不改 `path` 列。全仓无 `UPDATE archive_copy SET path=...`。由归纳法，$P_{\text{pri}} \cap P_{\text{copy}} = \emptyset$ 恒成立。

### `INV-S2` SQLite 自回滚时的批量保存点原子性
- **形式化陈述**：设外层处于 `Store::write` 事务 $T$ 中，执行序列 $\text{savepoint}(w_1), \dots, \text{savepoint}(w_k)$。若 SQLite 因 I/O 错误或磁盘满自行回滚 $T$（即 $\text{is\_autocommit}() = \text{true}$），则后续任意步骤必立即返回 `Err(Error::TransactionAborted)`，且不存在事务外自动提交的残留写入。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`Store::write`（`crates/shuku-store/src/store.rs:42-61`）以 `TransactionBehavior::Immediate` 开启事务；`Writer::savepoint`（`store.rs:147-170`）在执行 `SAVEPOINT step` 前（151 行）及 `work(self)` 返回后（154 行）均调用 `require_transaction()` 检测 `self.connection.is_autocommit()`。一旦隐式回滚即返 `Err(Error::TransactionAborted)` 阻止 autocommit 写入；外层 `?` 触发 `rusqlite::Transaction` Drop 回滚整批。Phase 2 新增的事务内 `tag_cache` 在 `savepoint` 回滚（160 行）、`rename_tag`（362 行）及 `prune_tags` 删行后（757-759 行）均清空，不引入陈旧 ID 映射。

### `INV-S3` 标签表无孤立引用
- **形式化陈述**：契约（`docs/design.md:24`）要求 $\forall t \in \text{tag}.\ (\exists a.(t,a) \in \text{archive\_tag}) \lor (\exists k.(k,t) \in \text{tankoubon\_tag})$。
- **基线判定**：`反例违背`（`P2`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：
  1. `Writer::import_lrr_tankoubon`（`crates/shuku-store/src/store.rs:474-497`）改由公共 `replace_entity_tags`（`store.rs:670-700`）替换 `tankoubon_tag`，先查旧标签 ID 集，替换后计算差集 `removed` 并调用 `prune_tags`（697 行）。
  2. 归纳检验全部删改标签引用的写入入口：`set_archive_tags`（660-668 行 → `replace_entity_tags` → `prune_tags`）、`import_lrr_tankoubon`（479-485 行 → `replace_entity_tags` → `prune_tags`）、`remove_tags`（310-326 行 → `prune_tags`）、`delete_archive`（366-373 行 → 预查后 `prune_tags`）、`rename_tag`（329-364 行合并时迁移 `archive_tag` 与 `tankoubon_tag` 并删旧 `tag`）、`merge_copy`（`copies.rs:133-167` 迁移后 `delete_archive`）。全 crate 无直接 `DELETE FROM tankoubon`。`prune_tags`（`store.rs:744-761`）在两引用表均 `NOT EXISTS` 时删 `tag` 行，故无孤立标签。

### `INV-S4` 多语句只读方法的单 WAL 快照一致性
- **形式化陈述**：任意公开 `Reader` 方法内执行的所有 SQL 语句应共享同一个已提交 WAL 读快照 $\sigma$，不出现跨语句读写交错偏移（read skew）。
- **基线判定**：`部分成立 + 边界违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：
  1. `crates/shuku-store/src/reader.rs:28-50` 引入 `ReadTx::run`，执行 `BEGIN` 并配 `Drop` 守卫在错误/展开时 `ROLLBACK`，正常路径 `COMMIT`。
  2. 逐一核查全部公开 `Reader` 方法：所有多语句方法——`archive`（`reader.rs:133-135`）、`archive_with_pages`（141-146 行）、`library`（176-266 行）、`archive_series`（273-292 行，已修复）、`categories`（294-296 行，已修复）、`missing_archives`（333-351 行）、`broken_archives`（353-386 行，已修复）、`duplicates`（389-437 行，已修复）、`lookup_page_fingerprint`（`page_fingerprint.rs:19-39`）——均包裹在 `ReadTx::run` 内；`stats`（`reader.rs:309-331`）收拢为单条 SQL 聚合查询；其余 `Reader` 方法（含 `data_version` 102-106 行、`copies.rs`、`metadata.rs`、`page_fingerprint.rs`）均为单条 SQL 语句。所有方法均执行于单一 WAL 读快照。

### `INV-S5` `duplicates` 排除空指纹与计数一致
- **形式化陈述**：设 `(total, groups) = reader.duplicates(limit)`。所有参与分组的文件必满足 `content_hash IS NOT NULL`，且 `total <= limit` 时 `groups.len() == total`。
- **基线判定**：`部分成立 + 边界违背`（`P2`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-store/src/reader.rs:389-437` 中公共 `CTE` 的 `hashes` 两支（`archive` 391 行与 `archive_copy JOIN archive` 395 行）均显式附带 `WHERE ... content_hash IS NOT NULL`；且计数查询（401-404 行）与明细查询（408-434 行）同处单个 `ReadTx::run` 快照。因 `groups` 中所有 `content_hash` 非 `NULL`，SQL `IN (SELECT content_hash FROM top)` 永不触发 `NULL IN (NULL) ≡ UNKNOWN` 过滤，恒有 `groups.len() == min(total, limit)`。

### `INV-S6` 进度页码有效范围
- **形式化陈述**：$\forall (a, p) \in \text{progress}.\ 0 \le p.\text{page} < a.\text{page\_count}$，且读取端计算 `p.page + 1` 永不溢出 `u32`。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：遍历全部写入 `progress` 的路径及旧库迁移：
  1. `Writer::write_progress` / `write_lrr_progress` / `write_progress_inner`（`crates/shuku-store/src/store.rs:621-679`）：先查 `page_count`，若 `page_count == 0` 直接返回 `Ok(false)` 不插行；否则钳制 `page = page.min(page_count - 1)`，故 $0 \le \text{page} < \text{page\_count} \le \text{u32::MAX}$ 且 `page + 1` 永不溢出。`apply_lrr_pending`（554 行）与 `shuku-migrate-lrr`（`lib.rs:217`）均经此入口。
  2. `Writer::set_finished`（`store.rs:682-700`）：`finished == true` 且 `page_count == 0` 直接返回 `Ok(())` 不插行；否则写 `page_count - 1`；`finished == false` 仅更新已有合法行。
  3. `Writer::save_archive`（`store.rs:259-267`）：更新已有归档时，若 `pages.is_empty()` 删除其 `progress` 行，否则将 `page > pages.len() - 1` 的进度钳制到末页并标 `finished = 1`。
  4. `Writer::merge_copy`（`copies.rs:144-150`）：仅合并整文件 `content_hash` 相同的归档（页数一致）。
  5. 旧库升级修复与读取端保护：`crates/shuku-store/src/migrations/017_perf_indexes.sql:8-19` 在迁移至 v17 时删除 `page_count = 0` 归档的旧进度行，并将 `page >= page_count` 的旧进度钳制至 `page_count - 1` 且置 `finished = 1`；`crates/shuku-server/src/snapshot.rs:108,146` 全部使用 `progress.page.saturating_add(1)` 永不溢出。

### `INV-S7` `ReaderPool` 与全局 `LIFECYCLE` 锁无死锁
- **形式化陈述**：`ReaderPool` 槽锁与 `crate::LIFECYCLE` 互斥锁不存在循环等待。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：Phase 2 将 `ReaderPool` 重构为 16 个 64 字节对齐分片槽 `slots: [Slot; 16]`（`crates/shuku-store/src/pool.rs:18-35`）：
  1. `ReaderPool::get`（`pool.rs:46-66`）：仅用非阻塞 `Slot::try_lock()` 轮询单槽，每次取走 `Option<Reader>` 后守卫在 `if` 块尾即刻释放（绝不嵌套持两把槽锁，也不在锁内析构 `Reader`）；全部未命中后在**零槽锁**状态下调 `Reader::open` 获取 `LIFECYCLE`（`reader.rs:78`）。
  2. `PooledReader::drop`（`pool.rs:82-98`）：先 `self.reader.take()` 移出至 `leftover`，仅用非阻塞 `try_lock()` 寻找空槽放入（覆写 `None` 绝不触发 `Reader::drop`），全部槽锁释放后第 97 行 `drop(leftover)` 才触发 `Reader::drop` 获取 `LIFECYCLE`（`reader.rs:21`）。
  3. 任意线程永不同时持有两把槽锁，亦永不同时持有槽锁与 `LIFECYCLE`，死锁不可达。

### `INV-S8` 页面指纹自动失效与条件写保护
- **形式化陈述**：归档 `content_hash` 或 `page_count` 变更后旧 `page_fingerprint` 自动置 `NULL`；并发后台补算无法把旧文件版本的指纹写入已更新的归档行。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`migrations/015_page_fingerprint.sql:4-9` 触发器未改动；`Writer::record_page_fingerprint`（`crates/shuku-store/src/page_fingerprint.rs:43-65`）维持 7 条件原子 CAS（`id, path, mtime, content_hash, page_count, missing=0, page_fingerprint IS NULL`）。

---

## 二、`crates/shuku-index`（内存位图索引、自然序、查询解析与推荐）

### `INV-I1` 自然序排序键数值单调性
- **形式化陈述**：对任意只在一处连续 ASCII 数字串上不同的两字符串 $s_1, s_2$（对应任意非负整数 $n_1, n_2 \in \mathbb{N}$），必满足 $n_1 < n_2 \implies \text{natural\_key}(s_1) < \text{natural\_key}(s_2)$ 且 $n_1 = n_2 \implies \text{natural\_key}(s_1) = \text{natural\_key}(s_2)$。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-index/src/natural.rs:14-69`（`push_natural_key` + `push_digits`）：
  1. 非 ASCII 路径整串调 `title.to_lowercase()`（20 行），与 `scan_text()` 保持上下文大小写折叠一致（含希腊词尾 `Σ -> ς`）。
  2. 对每段连续 ASCII 数字，先剥离全部前导 `'0'` 得有效串 `sig`（全零映为 `"0"`，61-64 行），先输出哨兵 `'0'`（65 行）使所有数字段相对非数字字符统一按 `'0'` 比较。
  3. 当 `sig.len() <= 20` 时左补 `'0'` 至 20 位（字节 ∈ `'0'..='9'`，66-68 行）；当 `sig.len() > 20` 时输出 `':'`（`0x3A > 0x39 = '9'`）+ 20 位补零长度 + `sig`（70-83 行）。
  4. 由此：小于 $10^{20}$ 者恒排在 $\ge 10^{20}$ 之前；同属 $\le 20$ 位按固定宽度字典序等价于数值序；同属 $> 20$ 位先按位数长短再按同长无前导零字典序，对任意长度整数（`< 10^20` 位数）严格单调保序且无前导零歧义。

### `INV-I2` 连续标题缓冲与 n-gram 标题倒排精确等价（无跨界误匹配与无下标越界）
- **形式化陈述**：对任意非空查询词 `needle`，`Index::title_index.search(&scan_text(needle), ...)` 返回的文档集合严格等于 $\{d \mid \text{scan\_text}(\text{title}_d)\text{.contains}(\text{scan\_text}(\text{needle}))\}$，且绝不下溢 panic。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：Phase 2 将标题搜索升级为 `TitleIndex`（`crates/shuku-index/src/ngram.rs:272-310,730-764,768-1127`）；Phase 3 修复非 ASCII 逐字小写回归（`ngram.rs:828-830` 改用整串 `raw.to_lowercase()`），Round 2–3 改为分片内直写内联 `ChunkPosting::{One, Small, Bitmap}` 降低构建峰值内存与稀疏分配并保持位图完全等价：
  1. **归一化一致与哨兵隔离**：每条标题经与 `scan_text()` 完全相同的 `to_lowercase()` + `\n -> ' '` 写入 `titles` 并追加 `b'\n'` 哨兵（`ngram.rs:818-836`），`title_start` 严格递增且 `title_start[0] = 0`。
  2. **1/2/3-gram 与 `linear_scan` 精确性**：单字符非 ASCII 查 `gram_char1`、双字符含非 ASCII 查 `gram_char2`、三字符纯 ASCII 查 `gram_ascii3`（因 UTF-8 多字节均 $\ge \text{0x80}$，三连续 ASCII 字节必为三连续 ASCII 字符）；1–2 字符纯 ASCII 走 `linear_scan`（`ngram.rs:1097-1127`），其指数搜索满足不变式 `title_start[doc] <= hit < title_start[hi]`，`partition_point >= 1` 永不下溢，且 `\n` 哨兵阻止跨标题匹配。
  3. **唯一枢轴定理（$\ge 3$ 字符长串，`ngram.rs:1033-1087`）**：
     - 若 `all_non_ascii_pivots == true`：所有内部枢轴 $c_1, \dots, c_{m-2}$ 均为非 ASCII 且所有相邻 2-gram $(c_k, c_{k+1})$ 均在交集 `candidates` 中。对任意 $T \in \text{candidates} \setminus \text{suspect}$，每个内部枢轴 $c_j$ 在 $T$ 中至多出现一次（因重复出现者已记入 `dup_non_ascii`）。由 $(c_0, c_1)$ 命中位置 $i$ 对 $j = 1 \dots m-2$ 归纳：$T[i+j] = c_j$ 且 $c_j$ 在 $T$ 中唯一，故 $(c_j, c_{j+1})$ 必落在 $i+j$ 处从而 $T[i+j+1] = c_{j+1}$，证得 $T$ 必含 `needle`；凡 `suspect` 均经 `verify_subset`（`ngram.rs:1089-1095`, `memmem`）精确复核。
     - 若 `needle.is_ascii()`（$m \ge 4$）：所有相邻 3-gram 交叠的内部 2 字节枢轴 `bytes[1..m-1].windows(2)` 若在 $T$ 中唯一（不在 `dup_ascii2`），同理归纳必含 `needle`；其余混合串全部经 `verify_subset`（`memmem`）精确校验。
  4. **掩码下推一致性**：`lib.rs:628-654,688-691` 与 `ngram.rs:994-1127` 所有分支均对 `mask` 取交，结果与暴力扫描 100% 代数等价。

### `INV-I3` `facets` 稀疏与稠密双路径代数等价性
- **形式化陈述**：对任意合法索引、`matches: &RoaringBitmap` 与 `limit`，`top_tags_per_doc(matches, limit).into_sorted() == top_tags_by_size(matches, limit).into_sorted()`，且输出严格按 `(count DESC, tag_name ASC)` 排列。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`crates/shuku-index/src/lib.rs:459-480,524-557,1024-1032,1176-1234`。`TagIndex` 按 `sorted_names` 严格升序编号，`tags_by_size` 稳定排序按 `Reverse(tag_docs[t].len())` 非增排列；结合 `INV-I4` 已强制 `ids.len() <= u32::MAX`，`top_tags_per_doc` 中 `counts: Vec<u32>` 永不溢出；`top_tags_by_size` 在严格不等式 `docs.len() < weakest` 处剪枝安全无损。两路径严格等价（并验证 `build_from_dense` 过滤 0 归档标签与 `Index::build` 100% 同构，`lib.rs:315-359`）。

### `INV-I4` 索引容量上界 `u32::MAX` 防回绕
- **形式化陈述**：若 `Index::build` 或 `Index::build_from_dense` 返回 `Ok(index)`，则内部 `doc` 编号、排序表长度、哨兵与位图区间均不发生 `usize as u32` 截断回绕。
- **基线判定**：`反例违背`（`P2`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-index/src/lib.rs:26,280,317,333,926,1157-1159` 定义 `MAX_ENTRIES = u32::MAX as usize`（$2^{32}-1$），`check_capacity` 拒绝任何 `len > MAX_ENTRIES` 的归档集与标签集。由此：① `n as u32` 不回绕，`0..n as u32` 含精确 `n` 项（最大编号 `u32::MAX - 1`）；② `all_docs.insert_range(0..n as u32)` 无回绕；③ `counts[tag]: u32` 最大为 `u32::MAX` 不溢出；④ `TagIndex::suggest` 中 `last_rank = u32::MAX`、`MinRmq` 哨兵 `u32::MAX` 及 `namespace_order` 缺失哨兵 `u32::MAX` 均严格大于全部有效编号/名次（$\le \text{u32::MAX} - 1$），永不冲突。

### `INV-I5` 系列折叠与相似作品的同卷号破平局规则一致
- **形式化陈述**：同一系列中两卷具有相同卷号（`volume`）时，系列折叠与相似推荐均保留标题自然序靠前的卷（`by_title.rank` 更小者）。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：
  1. `crates/shuku-store/src/models.rs:139-160`（`Library::series_ranks`）沿按 `(series, volume.total_cmp, id)` 排好序的 `series.volumes` 扫描，仅当 `v.total_cmp(&p).is_ne()` 时递增 `rank`，确保相同卷号获得完全相同的 `u32` 名次，且 `index_records()`（164 行）与 `build_index()`（182 行）共用该方法。
  2. `Index::collapse_series`（`shuku-index/src/lib.rs:506-522`）以 `(volume, by_title.rank[doc], doc)` 取最小；`Index::similar`（`similar.rs:255-263`）以 `bs.total_cmp(&score).then(volume.cmp(&bv)).then(title_rank(other).cmp(&title_rank(b))).is_lt()` 择优。同卷号下严格按标题自然序破平局。
  3. 同时核验 `similar.rs:64-285` 新增的 3 层 `RoaringBitmap` 重合级联、`SCORE_EPS = 1e-9` 上界早停与有界 `BTreeSet` 维护 `has_limit_above`（271 行，$O(1)$ 阈值判定消除原 $O(k^2)$ 扫描）：所有得分累加保持 `tags_of(doc)` 原序，剪枝上界严格大于未计分候选最大可能得分，输出与暴力全量计算位级等价。

### `INV-I6` 合法标签在搜索解析器中的可搜索性
- **形式化陈述**：对任意经 `edit::parse_tag` 合法写入且不含逗号/控制字符的带命名空间标签 $t = \text{ns}:\text{val}$，必存在搜索字符串 $q$ 使 `parse_query(q)` 成功产出 `Term::Tag(t)`。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-index/src/parser.rs:148-208,212-310`。`numeric_condition(pieces, quoted)` 直接接收带 `escaped` 标记的 `Piece` 切片：
  1. 第 161-163 行若 `namespace` 或 `value` 任一字符带 `escaped == true`，立即返回 `Numeric::No`。
  2. 第 174-180 行对非 `pages`/`read` 命名空间，仅在 `!quoted && operator.is_some() && integer` 时返 `Numeric::Unsupported`（`artist:=LOVE`、`"other:<3"`、`"artist:=LOVE"`、`other:\<3$`、`pages:\>20$`、`pages:\20$`、`read:\0$` 均返回 `Numeric::No`）。
  3. **构造性证明**：对任意合法 $t = \text{ns}:\text{val}$，构造 $q = \text{concat}(\{\text{'\\'} + c \mid c \in t\}) + \text{"\$"}$。`parse_query` 不在转义字符处切分/开引号，`decode` 赋予 $t$ 全部字符 `escaped = true`、`$` 为 `escaped = false`；`numeric_condition` 命中 161 行返 `Numeric::No`；通配符检测均要求 `!escaped` 故全假；270 行按 `piece.ch == ':'` 认出 `namespaced = true`，299-300 行产出精确 `Term::Tag(t)`。

### `INV-I7` `Query::limit == 0` 的游标契约
- **形式化陈述**：按 `shuku-index/src/lib.rs:104-105` 显式文档契约，`Query::limit == 0` 表示仅统计 `total`，在校验非法 `after` 游标后返回 `ids: []`、精确 `total` 与 `next_after: None`。
- **基线判定**：`反例违背`（`P2`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-index/src/lib.rs:410-426` 先校验 `query.after`（非法游标仍返 `Err(UnknownCursor)`），计算 `matches` 与可选 `collapse_series` 得精确 `total`，随后第 420 行对 `query.limit == 0 || total == 0` 直接短路返回空 `ids`、精确 `total` 与 `next_after: None`，跳过排序与命名空间索引构建，与公开文档契约完全一致。

---

## 三、`crates/shuku-archive`（ZIP、目录书、自然序、指纹与只读保证）

### `INV-A1` 页面排序 `page_order` 构成严格全序且与枚举顺序无关
- **形式化陈述**：`page_order` 满足非自反性、反对称性、传递性与完全性；对任意页面集合 $S$，排序结果唯一，不依赖文件系统 `readdir` 或 ZIP 中央目录次序。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`crates/shuku-archive/src/lib.rs:346-387`。Phase 2 增加 ASCII 快速路径 `natural_cmp(..., fold: true)`：对全 ASCII 串逐字节 `to_ascii_lowercase()` 与 `to_lowercase()` 完全等价（且数字 `'0'..='9'` 不受影响）；非 ASCII 路径回退 `to_lowercase()`。令牌全序 $\Sigma_{<'0'} < \mathbb{N} < \Sigma_{>'9'}$ 加原串字节序 `a.cmp(b)` 破平局构成严格全序。

### `INV-A2` 归档解析只读保证与目录书路径遍历/符号链接防护
- **形式化陈述**：`shuku-archive` 不修改内容目录内任何文件；`read_folder_page(dir, page)` 绝不读取 `dir` 之外的文件或跟随符号链接。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：全 crate 无写/删系统调用；`folder.rs:32-46`（`candidate_entries`）用 `e.file_type()?.is_file()`（不跟随符号链接）；`folder.rs:48-58`（`open_image`）以 Unix `O_NOFOLLOW` 打开并检 `file.metadata()?.is_file()`；`folder.rs:248-268`（`read_folder_page`）校验单段 `Component::Normal(p)` 且 `p == name.as_str()`。（注记不变：`identity(path)` 第 94 行 `fs::metadata` 会跟随归档根目录自身符号链接。）

### `INV-A3` 单页读取与尺寸探测内存受 `MAX_PAGE_SIZE` 上界约束（探测恒 $O(1)$）
- **形式化陈述**：任意恶意构造的 ZIP 中央目录声明大小或压缩炸弹，单页解压分配不超过 `MAX_PAGE_SIZE = 256 MiB`（`+1` 哨兵字节），且扫描尺寸探测与 Deflate JPEG 杂字节回退保持 $O(1)$ 有界内存。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`validate_zip_entry`（`lib.rs:165`）、`pick_named`（`lib.rs:189-202`，仅当 `wanted.is_ascii() && base.is_ascii()` 走 ASCII 快路径，否则回退 `to_lowercase()` 兼容 `Key.xml`）、`read_named_by_index`（204-215 行）、`read_zip_page`（300-317 行）、`scan_folder`（`folder.rs:144`）、`hash_folder_full`（`folder.rs:223`）、`read_folder_page`（`folder.rs:252-266`）均拒收 `size > MAX_PAGE_SIZE` 或以 `.take(size.saturating_add(1))` 截断；`DeflateHeaderReader`（`crates/shuku-archive/src/header.rs:5,56-130`）将前缀缓存封顶于 `PREFIX_CAP = 16 KiB` 并以定长 4 KiB 滑窗 `win` 推进，遇 JPEG 回退时若 `stream_pos <= prefix.len()` 关闭缓存回放前缀后定长流式扫描，若已超 `16 KiB` 返回 `NeedJpegRescan` 由 `inspect_zip_file`（`lib.rs:262-266`）调用 `probe_deflate_jpeg`（`header.rs:109-113`）走定长 4 KiB 流式扫描，对 256 MiB 坏 JPEG 亦恒为 $O(1)$ 内存；`hash_stream`（`fingerprint.rs:90-120`）以 64 KiB 复用缓冲流式计算（单本至多 8 线程；外层已并发的批量补算通过 `verified_page_set_serial` 顺序计算，避免线程嵌套爆炸）。

### `INV-A4` 坏页宽高 `0` 判定一致性（含跨块边界防短读）
- **形式化陈述**：任意扫描产出的 `Page` 应满足 `width == 0 ⇔ height == 0 ⇔ 在 broken 列表中`，且合法图片头跨越 4 KiB 解压/缓冲边界时不得因短读被误判为坏页。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-archive/src/lib.rs:117-142` 的 `valid_size` 强制 `(Ok(w), Ok(h)) if w > 0 && h > 0`，`jpeg::size`（`jpeg.rs:48`）同样强制 `w > 0 && h > 0`。`DeflateHeaderReader::read`（`header.rs:115-130`）与 `FullBufReader::read`（`header.rs:8-34`，接入 `lib.rs:132` `probe_seekable` 覆盖 Stored ZIP 与文件夹书 `folder.rs:157`）均循环调用 `fill_buf()` 补足调用方缓冲直至填满或 EOF，彻底消除偏移 4095 处 JXL `jxlc` 盒头短读误判；`inspect_zip_file`（`lib.rs:262-275`）与 `scan_folder`（`folder.rs:157-176`）在 `Ok((w, h))` 时写入双正宽高、在 `Err(reason)` 时保留 `(0, 0)` 并加入 `broken`，故 `width == 0 ⇔ height == 0 ⇔ ∈ broken` 严格成立。

### `INV-A5` 页面指纹 CRC32 完整性校验与查重覆盖率契约权衡
- **形式化陈述**：`verified_page_set` / `fingerprint_zip_file` 对 ZIP 每页实施完整性校验（拒绝 Stored 位翻转与 CRC32 损坏条目），防止损坏字节写入 `page_fingerprint` 导致 `check-duplicate` 误报 `no_duplicate`。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`契约权衡（已验证设计边界）`
- **契约核验与证明**：
  - 经 Phase 3 核对原仓库 `commit cc43caeb`（对应集成测试现位于 `crates/shuku-server/tests/suite/copies_preflight.rs:321-337`）与协调者裁定（#44/#45），`verified_page_set` 强制校验 ZIP CRC32 属于**有意设计的安全契约**：Stored 条目无 Deflate 校验和，CRC32 是拦截静默位翻转的唯一屏障；若忽略 CRC32 登记坏字节的 `page_fingerprint`，入库前查重将对磁盘损坏书误报 `no_duplicate`（漏重）。
  - **实现验证**：`crates/shuku-archive/src/fingerprint.rs:90-165,196-317` 在 `hash_zip_verified` 中提取每页 `e.crc32()`（217 行），在单遍并行流（`SliceAt` + `std::thread::scope` / `verified_page_set_serial` 顺序路径，供 `crates/shuku-server/src/preflight.rs:195` 避免 `rayon` 嵌套派发线程）中通过 `flate2::Crc` 同步校验 `crc.sum() != expected_crc`（161-163 行），并用 `TrackIo<R>`（122-159 行）区分底层真实磁盘 `Error::Io` 与纯 Deflate 压缩流损坏（`!d.get_ref().io_err` 明确映为 `Error::CorruptEntry`，满足 `is_format_error() == true`，使 `hash.rs` 退回保留整文件 BLAKE3 指纹而不登记坏页指纹）。
  - **显式设计边界**：书库中若存在单本 CRC32 或 Deflate 流损坏（哪怕图片头完整、扫描可入库）的 ZIP，该书 `page_fingerprint` 将保持 `NULL`（`pending_archives >= 1`），`POST /api/archives/check-duplicate` 会保守返回 `status: "unknown", coverage.reason: "pending_fingerprints"` 直至用户修复或移除该损坏文件。

### `INV-A6` 跨 crate 时间戳与并发截断哈希一致性
- **形式化陈述**：① 凡 `shuku_archive::identity` 成功读取的文件时间戳，服务端扫描/哈希/副本核对与下载均应接受且无 panic；② `folder_content_hash` 不得在文件并发截断或增长时返回无效摘要。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：
  1. `crates/shuku-archive/src/folder.rs:74-85` 导出 `unix_seconds(SystemTime) -> i64`，经 `i128::div_euclid(1_000_000_000)` 向下取整并支持 1970 年前负时间戳；`shuku-server` 已删除旧 `scan::unix_seconds`，`scan.rs:505,529,544,574,615`、`hash.rs:132`、`copies.rs:462`、`images.rs:147` 全线统一调用 `shuku_archive::unix_seconds`（仅 `copies.rs:406` `#[cfg(not(unix))]` 非 Unix 回退仍用 `duration_since(UNIX_EPOCH)`）；`copies.rs:22-115` + `download.rs:18-124` 统一单一 FD 打开并异步流式传输，仅当 `mtime >= UNIX_EPOCH` 时格式化 `Last-Modified`（避免 `httpdate 1.0.3` 负时间戳 panic）并完整支持 1970 年前文件 GET/HEAD/Range/强 ETag `If-Range`。
  2. `folder.rs:60-72,211-246`（`open_non_zip` + `hash_folder_full`，被 `folder_content_hash`/`verified_page_set`/`verified_page_set_serial`/`fingerprint_folder` 共用）与 `fingerprint.rs:90-120`（`hash_stream`）使用 `.take(size.saturating_add(1))` 并严格校验 `len == size`，并发截断与并发增长均返回 `Err(Error::CorruptEntry)`。

---

## 四、`crates/shuku-server` 核心（写队列、快照、扫描、副本、认证、缓存、MCP）

### `INV-V1` 服务端全局同步锁层次无死锁
- **形式化陈述**：服务端所有同步/异步互斥锁的嵌套获取关系图无有向环。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：Phase 3 全量扫描 `crates/shuku-server/src/` 所有 `.lock(` / `lock(` / `.write(` 调用，捕获并修复了 `approve_candidate` 曾引入的 `database.store → metadata.settings` 逆向边（`metadata/mod.rs:363-379` 改为写事务内直读 `writer.setting` 零锁查询）。当前全仓完整锁边集为：
  - `hash_lock → {scan_lock, tasks, database.store}`（`hash.rs:39-60`, `copies.rs:282`, `preflight.rs:165`）；
  - `scan_lock → {refresh_lock, tasks, settings, metadata.settings, database.store, database.observer}`（`scan.rs`, `copies.rs`, `edit.rs`）；
  - `watcher → settings → database.store`（`watch.rs:62-84`, `settings.rs:265-270`）；
  - `auth.settings → database.store`（`auth.rs:179-180`）；`metadata.settings → database.store`（`metadata/mod.rs:310-355`）；
  - `database.store → {database.wal, ReaderPool.slots, LIFECYCLE}`（`db.rs:105-127`, `auth.rs:180-183`）；`refresh_lock → {database.observer, ReaderPool.slots, LIFECYCLE}`（`snapshot.rs:349-377`）；
  - 全部叶锁（锁内不获取其他锁）：`database.observer`（`db.rs:49,81-92` 仅执行 `PRAGMA data_version`）、`tasks`、`cache_usage`、`stats_cache`、`auth.touched`、`logs::BUFFER`、`metadata.network.status`、`metadata.network.translations`、`image_cache.flights`、`Flight.done`（`images.rs:47-77` 中与 `flights` 分离持有）、`watch.new_dirs`、`watch.watcher_inner`、`HashQueue.state`、`Index.by_namespace`、`ReaderPool.slots`、`LIFECYCLE`；
  - 异步锁 `metadata.network.next`（`metadata/network.rs:156-209`）仅在锁内读取 `metadata.settings`，而 `save_metadata_settings` 永不获取 `next`。
  - 拓扑序严格无环（DAG），全局无死锁。

### `INV-V2` 写队列内存容量有界（通道 `1024` + 在途提交批 `1024` = 上限 `2048`）
- **形式化陈述**：写队列已接纳、尚未提交的请求总数有严格内存上界 `2 * QUEUE_CAPACITY = 2048`（其中有界通道 `sync_channel(1024)` 最多 1024 条 + 写线程当前正在 `pending`/`commit` 批次最多 1024 条；不含阻塞在 `SyncSender::send` 上的调用者），绝不无界积压。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/db.rs:17,167,178-212`（`spawn_writer` + `run_writer`）。通道容量固定为 `QUEUE_CAPACITY = 1024`；写线程 `while pending.len() < QUEUE_CAPACITY`（195-200 行）最多汲取 1024 条进入单批，且第 202 行一旦 `pending.len() >= QUEUE_CAPACITY` 立即触发 `commit` 清空 `pending`。因此任意时刻写线程内待提交批次 $\le 1024$、通道缓冲内 $\le 1024$，已接纳未提交请求总量恒 $\le 2048$，通道满时 `SyncSender::send` 触发背压阻塞。

### `INV-V3` `HashQueue` 无锁双检不丢失唤醒
- **形式化陈述**：任意时刻调用 `HashQueue::request(&app)`，必存在一次在该调用之后启动并完成扫描待算列表的 `app.hash_contents()`。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/watch.rs:238-271` 将 `(running, again)` 合并至单把 `Mutex<(bool, bool)>`。任意 `request()` 持锁置 `again = true`：若 `running == false` 则置 `true` 并 spawn worker 消费；若 `running == true`，正在运行的 worker 退出前必须重新获锁并观测 `again == false`，在互斥锁总序下必先见 `again == true` 并启动新一轮 `app.hash_contents().await`（`app.blocking` 将阻塞线程 panic 转为 `Err(Error::Join)` 不终止 tokio 任务）。彻底杜绝 Dekker StoreLoad 重排。

### `INV-V4` 移动已有归档不触发 `lrr_pending` 覆盖人工元数据
- **形式化陈述**：按指纹认回的已存在归档保留原 ID 与人工元数据，仅真正新入库的归档套用 `lrr_pending`。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/scan.rs:235-236,305-307`。移动旧书命中 `moved = Some(A)` 时 `previous = prior.or(moved) = Some(A)`、`id = Some(A.id)`；第 306 行改为 `let from_lrr = id.is_none() && writer.apply_lrr_pending(saved, &path)?;`，仅真正新归档（`id.is_none()`）认领 `lrr_pending`。

### `INV-V5` 失踪状态在扫描、详情与删除记录三处一致（含权限错误防误删）
- **形式化陈述**：$\forall a.\ \text{scan 标 } a.\text{missing}=1 \implies \text{detail\_json}(a).\text{missing}=\text{true} \land \text{delete\_missing}([a]) = [\text{Deleted}]$（内容目录非空且无扫描进行时）；且目录/文件权限不可读或 `WalkDir` 读取子项失败等非 `NotFound` I/O 错误绝不将仍在磁盘上的归档标为 `missing=1` 或允许删除记录。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：
  1. 空/无有效图目录书与权限保护：`crates/shuku-server/src/files.rs:156-192` 的 `path_missing` 对目录逐项校验 `is_file() && !name.starts_with('.') && is_image(name)`，仅当 `has_zip_magic(entry.path())` 返回 `Ok(true)` 或 `Err(NotFound)` 时跳过，`Ok(false)` 判在场，**其余 I/O 错误（如 `chmod 000` 权限拒绝）一律返回 `Err(e)`**；`edit::delete_missing`（`edit.rs:135-141`）仅在 `matches!(files::path_missing(...), Ok(true))` 时允许删除，遇 `Err` 返回 `Deletion::FilePresent`（409）。对应地，`scan::classify`（`scan.rs:440-465`）返回 `Result<Kind>`，`scan_locked`（`scan.rs:86-127,137-139`）在单文件读错（94-109 行）以及 `WalkDir` 子项报错（112-124 行，如不可搜索目录/`DT_UNKNOWN`）时均将条目自身与非根目录父目录同步记入 `unreadable`/`unreadable_folders` 跳过失踪标记，确保在场不可读归档既不被标 `missing=1` 也不被误删。
  2. 多副本详情判定：`api.rs:643-657` 将 `missing` 改为 `(archive.missing && (archive.copies.is_empty() || resolved.is_err())) || matches!(files::path_missing(&path), Ok(true))`，主路径被覆盖致 `source_file` 返回冲突错误时准确报 `"missing": true`。

### `INV-V6` 系列自动识别产出非空合法系列名
- **形式化陈述**：`series::detect` 返回 `Some(v)` 时必满足 `!v.series.trim().is_empty()`（目录名自身非纯空白前提下）。
- **基线判定**：`反例违背`（`P2`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/series.rs:122-125,197`。`detect` 先 `let name = name.trim()` 保证首字符非空白；`number()` 对 `NAMED` 第 1 组执行 `trim_end_matches([' ', '.', '_', '-'])` 后用 `(!series.is_empty()).then_some(...)` 过滤。若非空则首字符必仍在且非空白，故 `!series.trim().is_empty()` 恒成立。

### `INV-V7` 0 页空 ZIP 与文件夹书分类无歧义
- **形式化陈述**：合法入库的 0 页 ZIP（`PK\x05\x06`）在副本合并与跳过路径判断中仍被识别为 ZIP 文件而非文件夹书。
- **基线判定**：`反例违背`（`P2`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`scan.rs:577` 对所有 ZIP（含 0 页 ZIP）写入 `copy_stamp = Some(...)`；`copies.rs:333-342` 在 `pages.first()` 为 `None` 时仅当 `book.copy_stamp.is_none() && path.is_dir()` 才判为目录书；`scan.rs:140-151` 的 `record_excluded` 优先检 `symlink_metadata().is_file()`、次检 `entry.copy_stamp.is_some()`、末按 `first().is_none_or(|p| p.data_offset > 0)` 判 ZIP，均正确归类 0 页空 ZIP。

### `INV-V8` 扫描/哈希后台任务互斥与 `tasks.*.running` 状态机一致
- **形式化陈述**：任意时刻 `tasks.hash.running == false` 蕴含既无正在运行也无排队等待 `hash_lock` 的哈希任务；`tasks.scan.running == true` 时任务面板不暴露上次旧结果。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：
  1. `crates/shuku-server/src/admin.rs:41-51,180-188`：`TaskRun::claim()` 与 `ScanTask::claim()` 重置 `started_at`/`finished_at`/`report`/`error`/`total`/`processed`/`issues`，等待 `scan_lock` 期间绝不暴露旧扫描结果。
  2. `admin.rs:86-111,539-549` + `hash.rs:29-62`：所有哈希入口统一经 `hash_contents_blocking(claimed)` 维护 `HashTask.pending` 计数；`HashTask::claim()` 原子将 `pending` 置为 `1` 且 `running = true`，`start_hash` 调用 `hash_contents_claimed()`（`claimed = true` 不双增）；后台/启动/`HashQueue` 调用 `hash_contents()`（`claimed = false`）进入即 `pending += 1; running = true`；所有退出路径（正常、失败、`FailOnUnwind` panic）均通过 `finish`/`fail` 递减 `pending` 并设 `running = self.pending > 0`。锁间与 spawn 窗口均彻底关闭。

### `INV-V9` `same_origin` CSRF 与 `Host` 防 DNS Rebinding 契约
- **形式化陈述**：① `Sec-Fetch-Site ∉ {same-origin, none}` **或** `Origin` 主机与 `Host` 不一致（忽略大小写与默认端口）均返回 403，合法同源不误拒；② `host_allowed` 拒绝带点公网域名与畸形方括号，`allowed_hosts` 校验与匹配口径一致；③ 启用 `require_token` 在并发吊销时不会锁死无令牌状态。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：
  1. `admin.rs:329-363`：`same_origin` 使用逻辑或 `||` 同时校验 `Sec-Fetch-Site` 与 `origin_matches_host`；后者仅放行 `http`/`https`，剥离对应默认端口 `:80`/`:443` 并忽略 ASCII 大小写比对。
  2. `hosts.rs:34-78`：`strip_port` 要求 `[...]` 必须为合法 `Ipv6Addr` 且尾部为空或 `:<digits>`，拒绝 `[notdot].evil.com` 等畸形格式；`settings.rs:156-198` 对 `allowed_hosts` 拒绝控制符/空白/`/`/`:`/`*`/`[`/`]` 并按 `trim_end_matches('.').eq_ignore_ascii_case` 去重。
  3. `auth.rs:178-197`：`set_auth_settings` 在 `self.write(...)`（SQLite `BEGIN IMMEDIATE` 串行写事务）内通过 `self.reader()?.device_token_by_hash(hash)?` 复核当前令牌存在性（即使跨进程 `shuku token revoke` 亦受 `BEGIN IMMEDIATE` 串行隔离），失败回滚不置 `require_token = true`。

### `INV-V10` 图片缩放上限、JPEG 尺寸边界与磁盘缓存无竞态
- **形式化陈述**：① 磁盘缓存读写与 `DELETE /api/admin/cache` 无竞态；② 任意通过 `MAX_PIXELS` 的有效图片缩略图/缩放返回 200（不得 500），超限返回 422；③ 坏页与变更文件不因前置短路误返 304。
- **基线判定**：`部分成立 + 边界违背`（`P0`） ｜ **验收状态**：`部分修复（留存上游解码边界）`
- **证明与留存边界**：
  - **全部基线 P0 与 Phase 3 回归已证修复**：
    1. 磁盘缓存原子性：`images.rs:321-325` 同目录 `NamedTempFile` + `persist` 与 `admin.rs:365-384,556-573` 并发无竞态；`ImageCache::enter_flight` + `FlightGuard`（`images.rs:27-77,282-327`）去重并发转码且无死锁/活锁（并经同步单测 `concurrent_cold_resize_transcodes_exactly_once` 精确验证冷并发只转码 1 次）；`resize` 改为按需构造 `Resizer::new()`（346 行）消除线程常驻大内存。
    2. 长条漫 JPEG 500 根除：`images.rs:336-355`（`resize`）当缩放高度 `h > u16::MAX` 时等比钳制 `h = 65535` 并重算 `w = (sw * h / sh).max(1)`（`sw * sh <= 64M` 保证无 `u32` 溢出），`JpegEncoder` 恒成功返 200。
    3. 304 排序与目录/副本变更检测：`images.rs:215-256` 先验源（目录书经移除不安全缓存后每次完整核对 `shuku_archive::identity`，`images.rs:134-142`；单/多副本 ZIP 复用句柄并读前后复验 `file_stamp`，`144-191`）、再检 `page.width == 0`（422）与 `MAX_PIXELS`（422），最后才处理 `If-None-Match`（304）。（按 `AGENTS.md:7-11` 私网威胁模型，受保护图片经 `auth.rs:270-279` 保留 `private, max-age=31536000, immutable`。）
    4. JXL 与常见格式预解码像素检查：`decode.rs:16-35` 在 `from_decoder` 前先查 `decoder.dimensions()` 并执行 `check_pixels(..., MAX_PIXELS)`。
  - **留存上游库边界**：`decode.rs:37-57` 因 `avif_decode::Decoder` 仅提供 `to_image()` 无预解码尺寸查询接口，对伪造小容器头的恶意 AVIF 只能在解码后由 `check_pixels`（40 行）返回 422（前置内存上限依赖扫描期 `imagesize` 与 `MAX_PAGE_SIZE`）。

### `INV-V11` 原文件下载单 FD 校验、强 `ETag` 与 `Range`/`If-Range` 流式语义
- **形式化陈述**：在副本校验阶段即以单一 FD 完成打开与验证，并基于同一 FD 流式传输（无二次按路径打开 TOCTOU、不整文件读内存）；支持强 `ETag` 与 `If-Range` 精确匹配（防同秒替换拼接，拒弱 `W/`）；带合法 `If-Range` 命中且 `Range` 越界或为多段 `Range` 时统一返回 `416`；`If-Range` 不匹配时返回完整 `200`；1970 年前文件安全下载不 panic；RFC 9110 §8.8.2.2 弱 `Last-Modified` 兼容边界明确。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`部分修复（留存既有测试兼容边界）`
- **证明与留存边界**：
  - **已证修复**：`crates/shuku-server/src/copies.rs:14-115`（`App::open_download_file`）以 `O_NOFOLLOW` 打开并在单一 FD 上完成文件类型、大小、`file_stamp` 与多副本 `content_hash_file` 复验（回 `seek(0)` 移交同一 `File` 句柄，校验不符试下一副本或返 `409`）；`crates/shuku-server/src/download.rs:15-248` 复用该 FD 的 `metadata()` 签发强 `ETag`（127-143 行，BLAKE3 绑定 `quick_hash` + `len` + `file_stamp` + Unix `dev/ino/mtime/mtime_nsec`），在 `200`/`206`/`304` 上返回 `ETag`，支持 `If-None-Match` 与 `If-Range` 强 `ETag` 精确匹配（287-300 行 `same_version` 按 RFC 9110 §13.1.5 拒弱 `W/`），通过 `tokio::fs::File::from_std` + `seek` + `take(len)` + `AsyncReadBody::with_capacity(..., 64 KiB)` 异步流式响应；仅当 `mtime >= UNIX_EPOCH` 时输出 `Last-Modified`（1970 年前文件跳过日期头且仍支持强 `ETag` 续传）；`evaluate_range` + `parse_byte_range`（180-248 行）对越界、多 `Range` 头或含 `,` 多段统一返回 `416`。
  - **留存兼容边界**：`download.rs:298-299`（`same_version` 的 HTTP-date 分支）仍对客户端未用 `ETag` 而显式发 `If-Range: <Last-Modified>` 的请求按 1 秒精度判等，以兼容既有测试 `crates/shuku-server/tests/suite/images.rs:266-271`（同秒建文件后立即发 `If-Range: <Last-Modified>` 断言返 `206`）；现代客户端使用返回的强 `ETag` 续传则完全无同秒拼接风险。

### `INV-V12` `ArcSwap` 快照刷新线性化、SQLite 锁安全与列表/详情契约一致
- **形式化陈述**：① 任意 SQLite 提交（含外部 `Store` 写入后触发扫描）的快照刷新单调不倒退、不丢变更且绝不裸 `open/close` 数据库文件破坏 POSIX 锁；② 缺失归档不出现在搜索、分类计数、最近阅读、近 7 日阅读统计、系列与推荐；③ `ArchiveItem` 与 `Archive` 详情的 `categories` 顺序、非 ASCII 标签大小写与收藏标签标准化一致（含旧格式标签删除与去重）。
- **基线判定**：`部分成立 + 边界违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：
  1. 线性化、外部写入感知与 SQLite 锁安全：`snapshot.rs:348-384` 以 `refresh_lock` 串行化刷新；`db.rs:22-99` 的 `DbStamp` 结合 `write_gen` 与常驻只读 `observer: Mutex<Reader>` 的 `PRAGMA data_version`（`shuku-store/src/reader.rs:101-106`），彻底消除对主库/`-shm` 的裸 `File::open/close`（已由 `db.rs` 跨连接 `BEGIN IMMEDIATE` 写锁保持单测实证），`storage_bytes()` 仅调用 `stat(2)`（`db.rs:37-43,94-99`）；`scan.rs:385-390` 在无磁盘变更时若 `snapshot.db_stamp() != database.stamp()` 仍强制 `refresh_blocking()`，保证外部 `Store` 写入立即可见。
  2. 缺失排除与标签/分类一致：`Snapshot::read_since`（`snapshot.rs:283-289`）已过滤 `self.listing.archive(**id).is_some()`；`list_item`（`api.rs:520-526`）对 `categories` 升序排列与 `detail_json` 对齐；`shuku-store/src/models.rs:282-304`（`Tag::write_full_name`）与 `saved_tags.rs:66-121` 对非 ASCII 完整 `"ns:val"` 一次性 `.to_lowercase()` 保持希腊词尾 `Σ` 折叠一致，`apply_change`（66-86 行）按规范化键匹配增删与去重旧格式标签并保留顺序，且 `valid_tag` 按 `split_tag` 判值非空（不再误拒 `"title:Re:"`）。

### `INV-V13` MCP 工具路由、安全边界与 JSON-RPC 参数契约
- **形式化陈述**：① 所有工具带调用方凭据走进程内 HTTP 路由且不暴露删文件工具；② 输出截断不破坏 UTF-8；③ 非法工具参数（含空 `provider`）返回 JSON-RPC `-32602`，批量数组受上限约束。
- **基线判定**：`部分成立 + 边界违背`（`P2`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/mcp.rs:19,143-166,261-270,351-380,402-406,510-517`。声明式 `tools!` 表 22 个工具无任何删文件工具，全部经 `call_api` 携带原凭据转发至缓存 `api_router()`；`cand()` 第 266 行显式拒空 `p.is_empty()` 返 `-32602`；批量 JSON-RPC 上限 `MAX_BATCH = 64`（超限返 `-32600`）；截断按 `is_char_boundary` 向前对齐保证有效 UTF-8。

### `INV-V14` 监视器对 `scan_hidden` 变更立即生效
- **形式化陈述**：控制台切换 `scan_hidden` 后，隐藏子目录立即纳入或移出文件监视（`docs/api.md:585`）。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/watch.rs:48-51,61-84` 与 `admin.rs:519-529`。`ContentWatcher` 记录建表时的 `scan_hidden`，`write_scan_settings` 更新设置后即调 `sync_watcher()`；当 `(true, Some(hidden)) if hidden != scan.scan_hidden` 时立即丢弃旧监视器并重建执行 `watch_tree(..., scan_hidden)`，无需等待其他目录事件。

### `INV-V15` `delete_with_file` 删书防越界与文件夹原子暂存
- **形式化陈述**：`remove_book` 永不删除规范化 `content_dir` 之外的文件；文件夹书仅删页面清单中的图片，中途挪动失败时恢复全部已移页面，且持 `scan_lock` 执行。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`edit.rs:188-251` 以 `try_lock` 持有 `scan_lock`；`files.rs:22-135` 规范化 `parent` 并检 `parent.starts_with(content.canonicalize()?)`，文件夹书校验单层 `page_name` 后移入 `.shuku-deleting`，失败调用 `restore` 逐一复原，全部移完后才删暂存目录。

---

## 五、`crates/shuku-metadata` 与 `crates/shuku-server/src/metadata`

### 1. 合并优先级、TOCTOU 与候选批准（`INV-M1`–`INV-M5`）

#### `INV-M1` 元数据标签只增不删
- **形式化陈述**：对任意元数据写入路径，产出的 `ArchiveEdit` 恒满足 `tags = TagEdit::Merge { add, remove: [] }`。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：全部路径唯一经 `edit_from`（`crates/shuku-server/src/metadata/mod.rs:478-488`）构造 `ArchiveEdit`，`remove` 硬编码 `Vec::new()`。

#### `INV-M2` `summary` / `source_url` 仅在缺失时写入与事务内 TOCTOU 保护
- **形式化陈述**：设写事务提交时刻 DB 中归档状态为 $A$，则本次写入编辑 $e$ 满足 $(\text{trim}(A.\text{source\_url}) \neq \text{""} \Rightarrow e.\text{source\_url} = \text{None}) \land (\text{trim}(A.\text{summary}) \neq \text{""} \Rightarrow e.\text{summary} = \text{None})$，且 `add` 先去重再校验。
- **基线判定**：`部分成立 + 边界违背`（`P2`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/metadata/mod.rs:363-398`（`apply_in` + `changes_for`）。写事务内重读 `writer.archive(id)?`；`has_source` 判 `is_some_and(|u| !u.trim().is_empty())` 使空白来源视作缺失；第 390-396 行先按 `full_name()` 去重 `add`，第 397 行再调用 `edit.validate()?`。

#### `INV-M3` `replace_title` 与 `review` 设置的并发一致性
- **形式化陈述**：当写入发生时刻系统设置 $S.\text{replace\_title} = \text{false}$ 时，自动或候选批准流程不得覆盖归档标题；在冷却/联网期间打开 `review = true` 不得绕过候选直接写入归档。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：
  1. `metadata/network.rs:165,211` 在限速等待后重读 `settings`、联网完成后重读 `replace_title`。
  2. `metadata/queue.rs:80-99` 与 `metadata/mod.rs:363-379`（`apply_in`，被 `apply_found`、`process_queued`、`approve_candidate` 三条落盘路径共用）均在 SQLite `BEGIN IMMEDIATE` 写事务内直接通过 `writer.setting::<Settings>(SETTING_KEY)?` 读取当前已提交的 `review(provider)` 与 `replace_title`——既彻底消除与 `save_metadata_settings` 的 TOCTOU（开启审核后已联网在途任务必走候选、关闭 `replace_title` 时强制 `metadata.title = None`），又避免持写锁再拿 `metadata.settings` 锁（维持 `INV-V1`）。

#### `INV-M4` 候选单次原子批准与唯一性
- **形式化陈述**：对任意 `(id, p)`，`metadata_candidate` 最多存 1 行；并发两次 `approve(id, p)` 至多一次成功，且 `apply_in` 失败时候选不丢失。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`shuku-store/src/metadata.rs:148-192` 主键 + `ON CONFLICT DO UPDATE` + `DELETE ... RETURNING`；`metadata/routes.rs:46-65` 在单次 `self.write` 事务内原子取出并调 `apply_in`。

#### `INV-M5` `proposal` 清洗保证产物可通过 `ArchiveEdit::validate`
- **形式化陈述**：$\forall m, r.\ \text{edit\_from}(\text{proposal}(m, r), \text{hs}, \text{hsu}).\text{validate}() = \text{Ok}(())$，不因单字段脏数据整本丢弃有效元数据，也不存入无法批准的候选。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/metadata/mod.rs:435-488`（`proposal`）逐项对齐 `edit.rs:41-77`（`ArchiveEdit::validate`）：① `title` 去首尾空白、拒空与控制字符、按 `TITLE_LIMIT` 截断后再 trim 判非空；② `source_url` 去首尾空白、拒空/空白/控制字符且 $\le \text{SOURCE\_LIMIT}$；③ `summary` 截断至 `SUMMARY_LIMIT = 10_000 <= 20_000`；④ `tags` 逐条 trim 后经 `valid_tags` 过滤、按 `full_name()` 去重并截断至 $\le \text{BATCH\_LIMIT} = 1000$。同时 `queue.rs:81` 落盘候选前再次显式 `validate()?`。

### 2. 在线队列、暂停/恢复、限速与分页状态机（`INV-Q1`–`INV-Q6`）

#### `INV-Q1` 暂停后调用 `resume_metadata` 或保存设置必唤醒 Worker
- **形式化陈述**：设来源 $p$ 运行状态为 $(\text{paused}_p, \text{generation}_p)$。若在 $t_0$ 调用 `resume_metadata(p)` 或 `save_metadata_settings`，且 $t_0$ 之后未启动新失败请求，则队列非空时 $p$ 最终进入 $\text{paused}_p = \text{None}$ 并继续消费。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/metadata/network.rs:70-78` 与 `queue.rs:23-33,47-73,120-136`。`resume_metadata` 在 `status` 锁内单调递增 `s.generation`、置 `s.paused = None` 并随后 `wake.notify_one()`；`process_queued` 在发起联网前捕获 `generation`（70-73 行），出错时仅在 `s.generation == generation` 时才写入 `s.paused`（127-129 行）。旧在途请求失败永不覆盖新代次恢复；`tokio::sync::Notify` 留存 1 permit 确保 `metadata_worker:51-53` 必醒并见 `paused == None`。

#### `INV-Q2` 入队提交后不丢失唤醒
- **形式化陈述**：对任意 `add_to_queue` 或扫描提交 `INSERT INTO metadata_queue` 后队列非空且 `paused == None` 的来源，Worker 不会永久阻塞在 `queue.rs:60`。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`metadata/routes.rs:274-292` 与 `scan.rs:350-352` 均在 SQLite 写事务提交后调用 `metadata_queued()` → `wake.notify_one()`。

#### `INV-Q3` 写入/存候选与出队的原子性、版本隔离及队列唯一性
- **形式化陈述**：① `(archive_id, provider)` 在 `metadata_queue` 中唯一；② 单次处理结果写入与出队原子提交，`DELETE /api/metadata/queue` 清空（即使随后立即重新入队或经副本合并转移同一归档）后旧在途任务绝不消费新条目或写入旧结果。
- **基线判定**：`部分成立 + 边界违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-store/src/migrations/017_perf_indexes.sql:21-27` 为 `metadata_queue` 增加 `version` 列与单调序列表 `metadata_queue_seq`；`shuku-store/src/metadata.rs:18-25,90-136` 在 `queue_metadata` 仅对新入队行分配严格递增 `version`，`shuku-store/src/copies.rs:156-165` 的 `merge_copy` 亦改由 `queue_metadata` 逐条转移来源队列（绝不再裸插默认 `version = 0`）；`metadata/queue.rs:55-60,80-103,123-124,137-148` 在单一 `app.write` 事务内以 `dequeue_metadata_version(id, name, version)` 按精确版本号条件出队后再写候选或 `apply_in`（失败出队亦按版本号条件执行），若已被清空或重入队/合并转移（新 `version` 更大）则直接放弃落盘且不递增 `done`；`App::stop()`（`lib.rs:280-283`）置 `stopping = true` 并唤醒所有 worker 在 `queue.rs:48-50` 退出。

#### `INV-Q4` 上游限速冷却时间下界
- **形式化陈述**：同一在线来源 $p$ 连续两次对外查找间隔 $\ge \text{cooldown}(p, \text{throttled})$，且手动请求中途取消不得绕过冷却。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`部分修复（留存架构边界）`
- **证明与留存边界**：
  - **已证修复（Future 取消防绕过）**：`crates/shuku-server/src/metadata/network.rs:33-43,156-209` 引入 `CooldownGuard<'a>` RAII 守卫，在 `sleep_until` 结束后、发起网络请求前持有 `MutexGuard`；无论正常返回、报错还是 Axum 取消 drop Future，析构均写入 `*self.next = Some(Instant::now() + cooldown(...))` 后才释放互斥锁。
  - **留存架构边界**：因 `shuku-metadata` 零异步运行时依赖（`Cargo.toml` 无非测试 `tokio`），限速粒度在 `shuku-server` 的单次 `lookup` 层级：`ehentai.rs:137-156` 单次查找内部仍连续发最多 3 次搜索 GET + 1 次 `api.php` POST，且当搜索页设 `slow_down = true` 后 `api.php` 报非 `Throttled` 错误时，错误早返会丢失 `slow_down` 致下轮冷却取 4s 而非 40s。

#### `INV-Q5` 致命上游错误暂停队列而非清空队列
- **形式化陈述**：IP 封禁、cookie/令牌失效、上游 5xx/空页、网络故障或翻译库不可读时，必触发 `stops_queue == true` 暂停该来源并保留当前书在队列中。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`部分修复（主 P0 已修复 + 留存上游 HTML 启发式边界）`
- **证明与留存边界**：
  - **基线 P0 主反例已彻底关闭**：
    1. `crates/shuku-metadata/src/ehentai.rs:238-247,270-297`（`gallery_metadata`）：空响应返 `Error::EmptyPage`；非 JSON 文本走 `ban_or_throttle` 识别 `Banned`/`Throttled`；合法 JSON 仅对顶层 `value["error"]` 与条目 `entry["error"]` 调 `check_api_error`，合法画廊标题含相关字样零误报。
    2. `crates/shuku-server/src/metadata/network.rs:232-283`（`translations`）：全部文件系统与解析错误（含 `modified()`、`file_stamp()`）统一经 `.map_err(|e| unavailable(&e))` 映为 `Error::Config`，由 `queue.rs:156` 触发 `stops_queue == true`。
  - **留存上游启发式边界**：`ehentai.rs:249-268`（`parse_search`）按上游 HTML 约定对整页原始 HTML 匹配封禁/限速字样（受既有单测 `ehentai.rs:522` 约束），若归档标题本身恰含 `"Your IP address has been..."` 或 `"You are opening..."` 且被搜索页回显，仍可能误报暂停或每 40s 重试；另 `anilist`/`bangumi` 遇 HTTP 200 空体返 `Error::Api` 不暂停。

#### `INV-Q6` 队列与候选键集分页全序、无重无漏与 `more` 精确性
- **形式化陈述**：固定表状态下，按 `(after, after_provider)` 迭代满足严格递增序 `(archive_id, provider)`，无重复遗漏且 `more ⇔ 存在剩余行`。
- **基线判定**：`部分成立 + 边界违背`（`P1`） ｜ **验收状态**：`部分修复（分页主反例已修复 + 留存跨请求计数边界）`
- **证明与留存边界**：
  - **分页主反例已证修复**：`crates/shuku-server/src/metadata/routes.rs:219-228` 将空 `after_provider=""` 经 `.filter(|p| !p.is_empty()).unwrap_or("\u{10ffff}")` 归一为哨兵上界，彻底消除 `?after=42&after_provider=` 死循环，单页内键集顺序与 `more` 严格精确。
  - **留存次要边界**：因 `shuku-store::ReadTx` 为 crate 私有，`routes.rs:135-138,238-243,329-339` 中 `counts` 与 `items` / 逐条 `reader.archive` 分属相邻只读查询，高并发写入期间总数与当前页条目可有短暂快照偏移。

### 3. 解析安全、URL/SSRF/凭据与翻译库重载（`INV-P1`–`INV-P5`）

#### `INV-P1` UTF-8 切片无 Panic、XML 防实体膨胀与 SSRF 隔离
- **形式化陈述**：所有字符串字节切片必位于有效 UTF-8 边界；XML 解析拒绝 DTD 且受 1 MiB 限制；用户输入 URL 绝不触发任意主机请求或凭据外泄；响应体与凭据头受限。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：重构后无回归，且基线 4 项次要注记已全部补齐：
  - 全 crate 5 处切片均位于 ASCII 字节或单调字符边界（`lib.rs:185-221` 单遍 `unescape_html` 限定前 11 字节窗口定位 ASCII `b';'`，消除无分号大串 `&` 的 $O(N^2)$ 退化且零 UTF-8 边界风险、`anilist.rs:191-206`、`filename.rs:128-131,159-164`、`series.rs:30-66` 归纳单调不相交区间）。
  - `lib.rs:164-182` 统一白名单 `parse_host_url`；`ehentai.rs:169-176` 用 `url.host_str() == Some(EX)` 判站点（修复 `?ref=exhentai.org`）；`ehentai.rs:70-72` `Cookies::is_set` 已 `.trim()`；`metadata/mod.rs:331-353` 拒绝 cookie/token 含控制字符；`http.rs:9,50-63` 流式强限 `MAX_BODY_BYTES = 8 MiB`；`comicinfo.rs:27` 默认拒绝 DTD，`metadata/mod.rs:33,405-421` 限 1 MiB 且不跟随符号链接。

#### `INV-P2` ComicInfo `<Web>` 与 `filename` 解析产出合法字段
- **形式化陈述**：符合 ComicInfo v2.0 规范的多链接 `<Web>` 与常见同人志文件名解析结果应满足 `ArchiveEdit::validate` 且不将编号辅助分组错当标签。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`部分修复（基线反例已修 + 独立调用边界）`
- **证明与留存边界**：
  - **全部基线反例已证修复**：`comicinfo.rs:15,56-120` 按逗号与空白拆分 `<Web>` 并校验控制字符与 2000 字上限，合并 `LanguageISO` 逗号拆分，全标签校验控制符/逗号/冒号/500 字与 1000 条上限；`filename.rs:58-108,131` 按逗号拆 `event`/`group`、剥末尾数字正确归位 `title2`/`tail2`、支持 `trailing_tags=true` 下纯 `{...}` 并排序去重；且服务端全路径经 `proposal()`（`INV-M5`）保证最终 `ArchiveEdit::validate` 必过。
  - **留存独立库调用边界**：不经 `proposal()` 直接调用 `FilenameParser::parse` 时，对含 `\n`/`\t` 的 Linux 文件名未自滤控制字符与长度上限，且默认正则对纯空白输入返回 `Some(Metadata::default())`。

#### `INV-P3` E-Hentai HTML 反转义与 AniList/Bangumi 空串和 JSON `null` 容错
- **形式化陈述**：上游合法响应中带空白实体、空字符串回退字段或可选 JSON `null` 字段不得导致 400 校验失败、作者丢失或整条解析中断。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`ehentai.rs:314-322` 先单遍 `unescape_html`（`lib.rs:199` 将 `&nbsp;` 映为空格）再 `.trim()`，空白 `title_jpn` 回退 `title`；`ehentai.rs`、`anilist.rs:89-185`、`bangumi.rs:82-174` 全部改为基于 `serde_json::Value` 辅助函数（`lib.rs:113-134`）解析，完整容忍任意可选字段为 JSON `null`；`anilist.rs:120-132,147-156,174-177` 与 `bangumi.rs` 均用 `non_empty` 跳过空白串回退（`siteUrl` 亦拒含空白并回退默认链接）；`translate.rs:41-95` 对加载与查询键统一 `.trim()`。

#### `INV-P4` `series::series_query` 正确剥离括号与末尾卷号（且严格 $O(N)$）
- **形式化陈述**：对含嵌套括号或括号在末尾数字卷号之后的书名，`series_query` 应以线性时间正确提取干净的系列名。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-metadata/src/series.rs:10-83`。第 10-18 行用 `.filter(...).map(trim)...find(|s| !s.is_empty())` 跳过空白 `series:` 标签；第 31-72 行 `strip_brackets` 用分类型索引栈 `by_kind: [Vec<usize>; 4]` $O(1)$ 定位最近同类左括号并 `stack.drain(pos..)` 同步弹出，每个括号至多入栈/出栈各 1 次（严格 $O(N)$，消除不配对括号 $O(N^2)$ 退化，处理任意嵌套与错配 `[Circle (Artist)]`/`【组（译）】` 零残留）；第 24-26,74-83 行在去卷号前后均执行 `clean_separators`，准确剥离 `"Frieren 01 (Digital)"` 等末尾数字卷号。

#### `INV-P5` 翻译数据库 `db.text.json` 替换后下次查找自动重载
- **形式化陈述**：替换 `data_dir/db.text.json`（包括 NixOS 符号链接切代与同秒覆盖）后，下一次查找必须加载新文件。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-server/src/metadata/network.rs:52-67,232-283`。先 `std::fs::canonicalize(&path)` 解析符号链接最终目标，并以 `TranslationKey { canonical, len, modified, stamp (ctime_ns), dev, ino }` 键控缓存；NixOS 切代变更 `canonical`/`ino`、原地覆写或 `cp -p` 变更 `stamp`/`len`/`ino`，下次查找必不命中旧缓存而立即重载。

---

## 六、`crates/shuku-migrate-lrr`（LRR 迁移幂等性、映射与并发安全）

### `INV-L1` 在线并发迁移不违背“LRR 书不跑自动元数据、不自动合并”
- **形式化陈述**：服务运行时可安全重跑迁移，且所有 LRR 书不进入自动元数据队列、不自动并入他书。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`部分修复（在线迁移竞态 P0 已修复 + 留存首次先扫后迁边界）`
- **证明与留存边界**：
  - **基线 P0 在线竞态与崩溃原子性已彻底关闭**：`crates/shuku-migrate-lrr/src/lib.rs:151-238` 将 `find_by_path`、导入分类/Tankoubon、`clear_lrr_pending`（181 行）、按 `Coalesced` 归并后的已扫归档写入、`dequeue_metadata` 清理全部 3 个在线来源（219-221 行，配合 `queue.rs:80-83` 取消已在途任务落盘）与 `stage_lrr_pending` 全部合入单一 `Store::write`（`BEGIN IMMEDIATE`）事务，彻底消除清空至重建的扫描抢跑窗口及半途崩溃丢失暂存；已匹配归档写入非空 `lrr_id`（`store.rs:385-387`），使 `copies.rs:31,124` 的 `lrr_id IS NULL` 阻止后续自动合并。
  - **留存首次先扫后迁边界**：若在**首次**执行 `migrate` 之前，运行中服务已先扫描并经 `group_hashed_copies` 将重复文件 `X` 自动并入他书 `Y`，`find_by_path(X)` 会查回 `Y` 覆盖其元数据；另此前已落盘的 `metadata_candidate` 不会被自动删去（但需人工批准，不会自动写入）。

### `INV-L2` 路径剥离归一化、防穿越与 `lrr_pending`/直写等价性
- **形式化陈述**：合法前缀下路径应产出规范化相对路径（无前导 `/`、`.`、`..`、`//`）；目录外路径归入 `unmatched`；先迁移后扫描与先扫描后迁移在分类/Tankoubon 归属、位置及进度（含历史曾到达末页的 `finished = true`）上等价。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-migrate-lrr/src/lib.rs:73-81,95-106,183-280` 与 `crates/shuku-store/src/store.rs:547-557,626-679`。
  1. 第 95-101 行拒绝空/空白 `--lrr-content-dir`；`normalize_path`（263-280 行）按 `/` 分段归并空段与 `.`，遇 `..` 弹出父段（越根 `pop()?` 返 `None` 归 `unmatched`），拒绝空结果（面向 POSIX `/` 路径格式）。
  2. 第 106 行按 `lrr_id` 排序，第 183-209 行在单一 `Coalesced` 归并阶段对同路径多 LRR 记录统一合并 `cats` 去重并集、`tanks` 每合集最小 `position`（与 `store.rs:491` `ON CONFLICT DO NOTHING` 一致）、最新 `(client_time, page)` 的 `progress`，并跨全部同路径记录累计最高页 `max_page = max(page)`（207 行）。
  3. 直写路径（`lib.rs:217`）调用 `writer.write_lrr_progress(id, item.progress, item.max_page)?`；暂存路径（224-233 行）写入带 `#[serde(default)] max_page` 的 `LrrPending`，扫描认领时 `apply_lrr_pending`（`store.rs:552-555`）调用同一 `write_lrr_progress`（`store.rs:626-657`：当 `max_page + 1 >= page_count` 时传 `force_finished = true` 写入 `write_progress_inner`，并在 640-648 行追加 `UPDATE progress SET finished = 1 WHERE archive_id = ?1 AND client_time <= ?2 AND finished = 0`，确保同时间戳重跑也能补齐 `finished = 1` 且不覆写更新的 Shuku 进度）。由此两条路径在分组、位置、页码、已读完标记及重跑幂等性上 100% 等价（且 `decode_lrr_pending` 向后兼容旧 4 字段 postcard 数据）。

### `INV-L3` 进度与时间戳解析无算术溢出 / Panic
- **形式化陈述**：对 Redis 中任意 `progress`、`lastreadtime` 字节串，`progress()` 仅返回 `Ok` 或 `Err(InvalidField)`，绝不 panic 或整数回绕。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-migrate-lrr/src/lib.rs:421-435`。`page == 0` 返 `Ok(None)`；非零时以 `page.checked_sub(1).and_then(|z| u32::try_from(z).ok())` 覆盖 `i64::MIN`、负数及 $> 2^{32}$；时间戳以 `seconds.checked_mul(1000)` 检查溢出，全部非法值返回 `Err(Error::InvalidField)`，零 panic 零回绕。

### `INV-L4` Redis 键扫描去重、类型安全与 Tankoubon 保序
- **形式化陈述**：扫描容忍 Redis rehash 重复键、非目标类型键与在线并发删除，并保持 Tankoubon 成员相对次序。
- **基线判定**：`部分成立 + 边界违背`（`P1`） ｜ **验收状态**：`部分修复（基线可修反例已修 + 留存解码兼容边界）`
- **证明与留存边界**：
  - **基线可修缺陷已全部修复**：`redis_source.rs:37-64` 对 `SCAN` 排序去重，并经 `ignore_wrongtype` 捕获 `WRONGTYPE` 返回空集合；`lib.rs:297,319,352` 跳过空结果（同时容忍 `SCAN` 后并发删键不污染 `unmatched`）；`lib.rs:316,350` 改用 `SET_*`/`TANK_*` 任意长度后缀；`lib.rs:324-333` 将空/缺失静态 `archives` 视作空数组；`lib.rs:121,172,381` 按 `f64::total_cmp` 与 1-based 全局位置严格保序。
  - **留存设计边界**：`decode()`（`lib.rs:485-495`）有意复刻 LRR `redis_decode`，在纯 Latin-1 且字节恰合法 UTF-8 串（如 `"Ã©" -> "é"`）上非单射；另同库若混有非 UTF-8 字段名的外部 hash 键，反序列化 `HashMap<String, Vec<u8>>` 仍报 `RedisError`。

### `INV-L5` 标签、`date_added` 与 `source` 解析符合 Shuku 契约
- **形式化陈述**：按 `docs/api.md:274-275`，标签冒号两侧去空白、值非空、不含控制字符且 $\le 500$ 字，`source_url` 不含空白、非空且 $\le 2000$ 字，合法 `date_added` 不误报错。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`crates/shuku-migrate-lrr/src/lib.rs:375-378,402-416,450-466`。`parse_tag` 对冒号两侧 `.trim()` 并过滤空值及含 `char::is_control` 的命名空间/值；`within_tag_limit` 限制写入归档与 Tankoubon 的标签 $\le 500$ 字；`date_added` 解析已 trim 值；`source` 仅在 `!tag.value.chars().any(char::is_whitespace) && tag.value.chars().count() <= 2000` 时写入 `source_url`，无效或空 `source:` 既不写 `Some("")`/含空白 URL 也不遮蔽后续合法 `source:`。

### `INV-L6` 反复运行迁移的幂等收敛与数据不丢失边界
- **形式化陈述**：以 LRR 当前快照重跑 `migrate`，Shuku 中 LRR 源分类/Tankoubon 与归档元数据应幂等收敛至 LRR 现状且不丢 Shuku 进度。
- **基线判定**：`部分成立 + 边界违背`（`P1`） ｜ **验收状态**：`部分修复（受限外部 shuku-store 公开 API 边界）`
- **证明与客观 API 边界**：
  - **已证部分**：归档路径未变时反复运行严格幂等，单事务提交失败全量回滚，保留 Shuku 已有更新进度与 `finished`，多副本经 `import_lrr_archive_from(id, archive, Some(item.path))`（`lib.rs:216`）精确取匹配路径 mtime。
  - **客观外部 API 边界（已于 `lib.rs:7-8` 显式说明）**：因 `shuku-store` 公开接口中 `Category` 不暴露 `lrr_id`、`Reader`/`Writer` 不暴露 `tankoubon` 查询/删除接口且无 `find_by_lrr_id`（`ScanEntry`/`LibraryArchive` 均不含 `lrr_id`），① LRR 删除某分类/Tankoubon 后重跑不会自动删废弃项；② 归档在 Shuku 内移动路径后重跑仍仅按 `find_by_path` 匹配，不会按 `lrr_id` 跨路径认回。

---

## 七、`web/src/service-worker`、`web/src/lib` 与 `app/`

### 1. Service Worker 缓存与离线一致性（`INV-SW-1`–`INV-SW-6`）

#### `INV-SW-1` 有界缓存单条 $\le 0.25B$、稳态总量 $\le B$ 与新项保留
- **形式化陈述**：令 $B = \min(\text{max}, \text{quota}\cdot f) \ge 0$。任意成功 `#write` 后稳态缓存 $C$ 满足 $\forall e \in C.\ \text{size}(e) \le 0.25B$ 且 $\sum_{e\in C} \text{size}(e) \le B$，缓存头与解码正文长度一致、内存索引与 Cache Storage 严格同步，且磁盘配额耗尽时受限淘汰严格不超过 `maxEvictBytes` 以保护已有离线缓存。
- **基线判定**：`部分成立 + 边界违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`web/src/service-worker/bounded.ts:14-236`。
  1. 全部 `put`/`update`/`remove`/`clear` 经 `#queue`（105-109 行）严格串行；内存 `#sizes: Map<string, number>` + `#total` 按插入顺序与 Cache Storage `keys()` 同构，冷启动 `#index`（111-124 行）仅成功后赋值，删改清空均同步维护 `#total`。
  2. `#write`（61-88 行）与 `entrySize`（228-236 行）：只要响应含 `content-encoding`（即便同时带 `content-length`）或 `content-length` 缺失/非法/$\le 0$，一律走 `response.blob()` 按解压后真实字节计账、覆写 `content-length` 并删除 `content-encoding`（63-78 行）；`budget <= 0 || size > 0.25B` 调 `#removeNow(url)` 删同址陈旧缓存（79-83 行）。
  3. `#store` + `#putWithEviction`（147-216 行）：写入前先按 FIFO 驱逐非 `url` 项至 `#total - replaced + size <= 0.9B` 消除瞬态超限；遇 `QuotaExceededError` 将单次累计淘汰严格限制在 `maxEvictBytes = Math.max(size * 2, budget * 0.25)` 与至多 `MAX_QUOTA_RETRIES = 4` 轮，**对含每轮首项在内的每一条待删项均先检查 `evictedBytes + entryBytes > maxEvictBytes`（201 行）**，剩余预算装不下最旧项立即停止淘汰并抛错放弃本次写入，保住其余离线缓存并同步维护 `#sizes`/`#total`、取消 `backup.body` 流。

#### `INV-SW-2` 登出 / 401 离线缓存清理完备性（限定 SW 缓存范围，跨 SW 空闲重启）
- **形式化陈述**：`DELETE /api/auth/session` 返回 2xx 或任意 API 返回 401 向页面返回后，服务端原始 `204`/`401` 响应不被本地清理异常吞掉，且即使清理失败并经历 SW 空闲重启，任意后续请求均不得命中旧会话的 Service Worker 离线 Cache Storage（`pages-v1` / `thumbnails-v1` / `api-v1`）与页面内存 `libraryCache`。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`部分修复（SW 离线缓存已证 + 留存私网 HTTP 缓存契约边界）`
- **证明与威胁模型边界**：
  - **SW 离线缓存与内存壳层清理已证**：`web/src/service-worker/index.ts:32-34,85-185,200-222,303-395`、`bounded.ts:29-32,91-103`、`web/src/lib/auth.ts:24-84,115-125`、`web/src/lib/libraryCache.ts:43-47`。
    1. `logout`（`index.ts:217-222`）与 `forgetOnDenied`（211-215 行）均调用 `safeForget()`（165-171 行），捕获本地 Cache Storage 删除异常，**始终保留并返回服务端原始 `204`/`401`**；`forget()`（155-162 行）同步递增 `generation`、清空 `reads`/`manualWrites`/`manualDone`/`latestReadSeq` 并启动串行化 `runPurge(target)`（137-153 行）。
    2. **持久化待清理标记跨 SW 空闲重启**：`runPurge` 在清理三份 `OFFLINE_CACHES` 前先写入持久化标记缓存 `PURGE_PENDING = 'shuku-purge-pending'`（33-34 行已加入 `KEPT` 防止 `activate` 误删，103-110,141 行），仅当三份缓存全部清理成功且 `target === generation` 时才删除该标记并更新 `cleanedGeneration = target`（142-145 行）；冷启动及每次 `ensureClean()` 前先调 `checkBootPurge()`（117-135,174-185 行，读取失败 fail-closed 返 `false`），命中标记立即推进 `generation` 屏蔽旧缓存并自动重试清盘直至彻底删除标记，覆盖 `cacheFirst`/`networkFirst`/`store`/`saveApiRead`/`sendProgress` 全路径。
    3. **活跃 Worker 独占清理与 `hadController` 防竞态**：`auth.ts:115-125` 在发出 `DELETE /api/auth/session` **之前**捕获 `hadController = Boolean(navigator.serviceWorker?.controller)`，只要发出时未受控（即便在途被 `clients.claim()` 接管）返回后必调 `await forgetOfflineData()`；`forgetOfflineData`（67-84 行）同步清 `libraryCache`，存在活跃 SW（`controller` 或 `reg.active`）时经 `notifyWorker(worker, 1500)` 委托其独占清理绝不页面侧越权 `caches.delete` 破坏 `#sizes`，仅无活跃 SW 时直删并返回 `'direct'`。
  - **显式威胁模型契约边界（见 `AGENTS.md:7-11`）**：Shuku 面向个人自用设备与受控私网，非公网多租户共用浏览器；为保障局域网 HTTP 与移动端零往返读图体验，服务端对带 `?v=` 的受保护图片与缩略图有意保留 `Cache-Control: private, max-age=31536000, immutable`（`images.rs:235-238`, `auth.rs:270-279`），SW `cacheFirst`（`index.ts:325`）亦保留 `fetch(event.request)` 不强制 `no-cache` 回源重验。因此本不变量的清理保证**严格限定于 Service Worker 离线 Cache Storage 与内存壳层缓存，不覆盖同一个人浏览器中未清空的 HTTP 磁盘缓存**。

#### `INV-SW-3` `sendProgress` 与 `saveApiRead` 并发交错单调性（单客户端范围）
- **形式化陈述**：在单客户端并发交错中，同一归档提交 `PUT /progress` 与 `PUT /finished` 时，无论响应头或响应体抵达 SW 的先后顺序，离线详情缓存不得被旧在途 `GET`、慢到响应体的旧 `PUT /finished` 或同时间戳普通翻页回滚，且不得向 0 页归档或已被新鲜 `GET` 清空进度的归档写回旧页码；本地 `PUT /finished` 完成后新发起的鲜活 `GET` 须能刷新缓存为服务端最新状态。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`部分修复（单客户端交错与鲜活刷新已证 + 留存跨设备同毫秒边界）`
- **证明与协议边界**：
  - **单客户端并发交错与鲜活 GET 刷新已证**：`web/src/service-worker/index.ts:87-96,191-197,225-284,331-385`。引入单调 `opSeq`、`manualDone`、`latestReadSeq` 与 `supersedes()`：① `reportProgress` 按归档串行化 `PUT /finished` 并等待 `updated`；② `sendProgress`（251-279 行）记 `completedSeq = ++opSeq`，仅对 `read.startedSeq < completedSeq` 的在途并发 `GET` 附加覆盖，且在 `response.clone().json()` 解析完毕进入 `api.update` 写队列后先拦截 `archive.page_count === 0` 或 `lastRead > completedSeq && archive.progress == null`（262-266 行，彻底杜绝迟到旧 `PUT` 复活 0 页或已清空进度），再以 `effectiveManual = manual && lastRead <= completedSeq`（267 行）剥夺旧手动标记对更新详情的同戳覆写权；③ `saveApiRead`（344-370 行）先以 `read.startedSeq < latestReadSeq` 拒收晚到旧 `GET` 回滚较新 `GET`，对 `archive.page_count === 0` 强制写入 `progress: null`（351-354 行），对 `read.startedSeq > manualDone` 的鲜活 `GET` 清理旧 `manualDone` 并以服务端状态刷新。
  - **显式跨设备协议边界**：`Progress` 协议未携带服务端单调修订号，仅含 `client_time` 与 `finished`；若两台不同设备在相同毫秒 `client_time`（或存在时钟偏移）并发切换同一归档的读完状态，客户端无法仅凭时间戳区分跨设备先后顺序。

#### `INV-SW-4` Service Worker 路由分类安全白名单
- **形式化陈述**：跨域、写接口（除登出/进度拦截）、`/api/admin/*`、`/api/auth*`、`/api/info`、`/api/archives/*/file`、`/mcp*` 永不被缓存；不同 `v`/`w` 参数图片键互不冲突。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`web/src/service-worker/routes.ts:35-56` 正向白名单与 `index.ts:301-329` 完整 URL 键均无回归。

#### `INV-SW-5` 404/410 删除不复活与 `manualWrites` 代次隔离
- **形式化陈述**：某 URL 的 `GET` 返回 404/410 后，早先在途 `GET` 不得将其写回缓存；`forget()` 后旧会话排队的手动标记写请求不得发送到新会话。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`web/src/service-worker/index.ts:233-244,331-340` 均无回归（404/410 时同步清理 `manualDone` 与 `latestReadSeq`）。

#### `INV-SW-6` `warmUp` 路由过滤与观察器生命周期
- **形式化陈述**：`warmUp` 仅补取接管前且属 `'api'` 路由的请求，且不无限泄漏观察器或集合内存。
- **基线判定**：`部分成立 + 边界违背`（`P2`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`web/src/lib/warmup.ts:9-48` 与 `web/src/routes/+layout.svelte:31-35` 保持 `fetch` + `startTime < before` + `route === 'api'` 过滤，默认 `windowMs = 30_000` 到期或调用返回的 `stop()` 均幂等执行 `clearTimeout`、`observer?.disconnect()` 并清空 `fetched` Set。

### 2. Android 离线书架与客户端路由（`INV-OFF-1`–`INV-OFF-4`）

#### `INV-OFF-1` 原子暂存发布与半成品不可见性
- **形式化陈述**：$\forall d \in \text{OfflineLibrary.books}()$，$d$ 必含全部 `0..pageCount-1` 已校验字节数的页面与完整 `book.json`；并发双下载、取消或进程强杀绝不暴露半成品。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`OfflineLibrary.kt:32-39,63-66,118-158,176-237` 隐藏 `.download-<UUID>` 暂存、MIME/精确字节校验、`synchronized(publication)` 锁内原子 `renameTo` 与启动清理均无回归。

#### `INV-OFF-2` 跨服务器归档 ID 隔离、路径遍历防护与令牌隔离
- **形式化陈述**：不同 `(serverId, origin)` 的同号归档互不冲突；任意输入或服务端响应不得造成路径遍历或令牌外泄；经旧 ID 重定向下载或对同一规范 ID 并发下载收敛至唯一规范目录。
- **基线判定**：`部分成立 + 边界违背`（`P2`） ｜ **验收状态**：`部分修复（安全重定向与旧 ID 清理已证 + 留存新 ID 直下并存及进度未迁移边界）`
- **证明与留存边界**：
  - **已证部分**：`OfflineLibrary.kt:25-30,90-166,246-290`（`.github/workflows/clients.yml:229` 已接入 `./gradlew :app:testArm64DebugUnitTest`，需由 GitHub Actions `android` 任务实跑验证）。① 仅 `GET /api/archives/{id}` 详情请求允许跟随最多 2 跳 307/308（271-279 行），`isSafeArchiveRedirect`（246-253 行）严格校验同源（协议/主机/端口）、无 `userInfo`/`query`/`fragment` 且路径匹配 `^/api/archives/[1-9][0-9]*$`，页面清单与图片下载仍严格禁重定向（`archiveBase = null`）；② `download()` 先联网解析 `canonicalId > 0`（108-110 行），不再在联网前提前返回本地旧目录，而是在 `synchronized(publication)` 锁内检查 `target = directory(key, canonicalId)`：复用已有 `target` 时严格按序先 `checkCancelled()`、再 `val existing = readBook(target)` 验证规范清单完好可读、最后才在 `canonicalId != archiveId` 时调用 `trashAlias(destination)`（112-119 行，避免规范卷损坏或取消时误删旧副本），新卷发布完成同理（144-155 行）；③ `serverKey`/`directory`/`pageUrl`/`app/src-tauri/src/lib.rs:118-160` ACL 无回归。
  - **显式留存边界**：① 上述去重仅覆盖**经旧 ID 重定向下载**与**对同一规范 ID 的并发下载**；若此前已按旧 ID（如 `5`）下载至本机，服务端合并至 `99` 后用户直接从新 ID `99` 的详情页发起下载，因服务端 `GET /api/archives/99` 不返回历史旧别名 ID 列表，本机可能同时保留 `5` 与 `99` 两份目录；② `trashAlias(destination)` 清理旧别名目录时，不会将 `OfflineActivity.kt:216,287-296` 保存在 `SharedPreferences` 中旧键 `"$key:$archiveId:*"` 的本地阅读进度自动迁移或清除。

#### `INV-OFF-3` 离线阅读器页界、采样终止、防除零与移除清理（进程存活路径）
- **形式化陈述**：$0 \le \text{pageIndex} < \text{book.pageCount}$；`sample(w,h)` 必终止无溢出；`onDraw` 永不除零；在进程存活路径下，移除离线卷后本地阅读进度随之清除。
- **基线判定**：`部分成立 + 边界违背`（`P2`） ｜ **验收状态**：`部分修复（进程存活路径已证 + 留存强杀非跨崩溃原子边界）`
- **证明与留存边界**：
  - **进程存活路径已证**：`OfflineLibrary.kt:75-88` 的 `remove(book, onRemoved)` 在 `synchronized(publication)` 内完成 `renameTo(trash)`（或目录已不存在）后立即、先于 `deleteRecursively()` 回调 `onRemoved()`；`OfflineActivity.kt:293-296,338-342` 先同步重置 `atShelf = true; currentBook = null` 并在回调中调用 `clearPosition(book)`（同步更新 `SharedPreferences` 内存视图并异步提交落盘），绕过 UI `generation` 取消门控与递归删盘异常；页界、采样终止与防除零（`OfflinePageView.kt:27-36,117-130`）无回归。
  - **留存崩溃边界**：`dir.renameTo(trash)` 与 `SharedPreferences.Editor.apply()`（异步磁盘刷写）之间无跨崩溃原子事务；若进程在两者之间被系统 `SIGKILL` 强杀，重启后 `.remove-*` 会被 `init` 清理而磁盘 `SharedPreferences` 仍可能残留旧阅读键。

#### `INV-OFF-4` 客户端多服务器同源记录页面级精确归属
- **形式化陈述**：允许保存多台同源服务器时，从当前打开或经历史后退回到的服务器 $S$ 返回列表或发起离线下载应绑定回 $S$（`S.id` 与 `S.token`）；当显式绑定的服务器已删除或改址时必须拒绝归属，绝不回退使用同源兄弟记录的 `lastUrl` 或令牌。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`部分修复（页面上下文与严格绑定已证 + 留存同源 sessionStorage/Cookie 边界）`
- **证明与留存边界**：
  - **页面级上下文与严格绑定已证**：`app/ui/servers.js:26-123`、`app/ui/app.js:54-60,243-254,300-325`、`app/src-tauri/src/lib.rs:20-40`、`web/src/lib/nativeApp.ts:5-22`。`open(server)` 通过 `bindServerContext` 将 `_shuku_server=<id>` 附于 `#fragment`（不进 query 不泄露令牌）；Tauri 初始化脚本提取 `sid` 并写入 `history.state.__shukuServer`（包裹 `pushState`/`replaceState` 透传 SPA 路由）与 `sessionStorage` 兜底，剥离 `#_shuku_server` 后将 `window.shukuApp.home` 冻结为 `HOME?server=<id>`；`nativeApp.ts` 以 `new URL(home)` 拼入 `?from=`；启动器 `start()`（`app.js:249`）与 `setupOffline()`（`app.js:300`）在存在显式 `serverHint` 时向 `rememberPage`/`findServerByOrigin` 传入 `strict = true`（`servers.js:86-89,113-116`），一旦该 `serverId` 缺失或 `server.url !== origin` 立即返回 `null` 拒绝归属，绝不回退到同源另一条服务器记录。
  - **留存同源边界**：无 `history.state` 的非 SPA 硬刷新回退读取同源共享的 `sessionStorage['shuku.serverId']`（正常单窗口仅 `/login` 跳转后立即使用）；此外同源多令牌记录在单 WebView 下本质共享源级会话 Cookie。

### 3. Web 客户端路由、认证、进度与状态一致性（`INV-WEB-1`–`INV-WEB-6`）

#### `INV-WEB-1` 登录页 `next` 重定向同源安全
- **形式化陈述**：$\forall u.\ \text{new URL}(\text{target}(u), u.\text{origin}).\text{origin} = u.\text{origin}$。
- **基线判定**：`反例违背`（`P0`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`web/src/lib/url.ts:15-30`（`safeNext`）+ `web/src/routes/login/+page.svelte:20-22,42` + `web/src/app.html`（无 `<base>`）。先拒空、非 `/` 开头、C0/DEL 控制符（`\t/\n/\r/\x00-\x1f/\x7f`）及 `//`/`/\`（16-17 行）；校 `base` 为非 `null` 源 `http:`/`https:`；经 WHATWG `new URL(next, base)` 验同源，拼规范化 `clean = pathname + search + hash` 复检前缀（拦 `/..//evil.com`）并二次 `new URL(clean, base).origin === base.origin` 复验，任一不符回退 `'/'`。

#### `INV-WEB-2` 令牌 `#fragment` 交接与外链协议白名单
- **形式化陈述**：令牌仅置 `#token=...` 片段不发往服务端/Referrer；登录页挂载即擦除历史片段；普通浏览器忽略 `#token=...`；外链仅允许 `http:`/`https:`。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`app/ui/servers.js:132-144`、`web/src/lib/nativeApp.ts:28-30`、`routes/login/+page.svelte:27-30`、`url.ts:5-9`、`tags.ts:29-32` 均无回归。（原 Android 单 WebView 边界注记不变。）

#### `INV-WEB-3` `ProgressReporter` 严格单调时间戳、末页确认与不毒化重试
- **形式化陈述**：每次发出上报必满足 `last_page_time === undefined || last_page_time <= client_time`，同毫秒连续翻页满足服务端严格 `client_time > existing` 契约，且仅在服务端 `accepted` 时清除待补报末页，单次失败不毒化后续上报。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`web/src/lib/progress.ts:13-67`。维护 `#lastTime = -Infinity`，`turn()`（30-37 行）以 `Math.max(now, this.#lastTime + 1)` 严格单调递增，归纳恒有 `#lastPageTime <= #lastTime === #pending.client_time` 且同毫秒连翻不被服务端 `store.rs:667` 拒收；`flush()`（40-57 行）仅在 `result?.accepted && this.#lastPageTime === visit` 时清除 `#lastPageTime`（49 行），被拒或失败后自动保留待补报末页。

#### `INV-WEB-4` 前端纯算法与参数安全不变量
- **形式化陈述**：`spreads`、`pages`、`zoom`、`wheelTurn`、`libraryUrl`、`logBuffer`、`parseId` 与 `settings` 持久化均满足各自数学与边界安全不变量。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：全部纯算法无回归，且基线 2 处小边界已修：`web/src/lib/load.ts:4-8` `parseId` 严校 `/^\d+$/` 且 `Number.isSafeInteger(id) && id > 0`；`web/src/lib/settings.svelte.ts:50-105,147-155` `save()` 包裹 `try/catch` 防 `QuotaExceededError` 并通过 `parseSettings` 清洗全字段。

#### `INV-WEB-5` 搜索补全引号识别与标签排序严格弱序
- **形式化陈述**：① `lastWord` 仅在词条不含未转义引号时按空格切分；② `tagLine` 排序比较器满足严格弱序（相等键返回 `0`）。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`已修复转证（严格已证）`
- **证明**：`web/src/lib/query.ts:51-59` 用逐字符追踪 `escaped` 奇偶态的 `hasUnescapedQuote` 替换正则，正确处理 `'\\\\"foo bar'`；第 89 行 `completeWord` 补写孤立尾反斜杠为 `\\` 防转义新逗号；`web/src/lib/tags.ts:85-89` 比较器返回 `ka < kb ? -1 : ka > kb ? 1 : 0`，满足严格弱序并保持无命名空间与 `"other"` 组稳定顺序。

#### `INV-WEB-6` 乐观读完、分类成员、收藏标签、壳层缓存与系列续读一致性
- **形式化陈述**：① 连续切换读完标记后 UI 最终与服务端一致；② 新鲜详情不被过时本地成员覆写遮蔽，且离线旧缓存或写前在途旧详情不得撤销已确认改动；③ `savedTags.ensure()` 不因并发写失败永久锁死空列表；④ 首页壳层缓存不缓存降级值、跨路由/超短 TTL/登出均递增代次阻断旧响应回填；⑤ `nextVolume` 兼顾读完状态与“重读前页留在当前卷”契约。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`部分修复（4/5 严格已证 + 留存 series.ts 契约张力边界）`
- **证明与留存边界**：
  - **已证修复**：
    1. `web/src/lib/finished.svelte.ts:9-68` 每书独立串行 `queues` + `versions` + `epoch` 消除连点乱序。
    2. `membership.svelte.ts:14-84` + `api.ts:223-228,341-351,385-390` + `service-worker/{routes.ts:20,index.ts:389-397}`：两级 `SvelteMap` + `reconcileMembers` 清理过时覆盖；`setCategoryMember` 成功后调用 `confirmMember` 推进对账版本防止写前在途旧详情撤销已提交修改；SW 离线回退附加 `x-shuku-offline: 1`（`OFFLINE_HEADER`），`api.ts:archive` 见该头跳过 `reconcileMembers`。
    3. `savedTags.svelte.ts:32-94` 分离 `loaded` 与在途 `loading` Promise，双失败保持 `loaded = false` 可重试。
    4. `web/src/lib/libraryCache.ts:1-51` + `web/src/routes/+page.ts:12-17,61-170` + `web/src/routes/+page.svelte:572,634,693,817,956,973` + `web/src/lib/auth.ts:68,121`：`+page.ts` 仅保留标准 `load` 导出，先调用 `getLibraryShell(fromPathname)`（当 `fromPathname !== '/'` 或超出 `LIBRARY_SHELL_TTL_MS = 30_000` 时立即调用 `clearLibraryCache()` 递增 `currentGen` 清缓存隔离跨路由前在途旧加载），**随后**才记录 `const gen = currentLibraryShellGeneration()`（63-64 行）；仅主 `search()` 与 4 项壳层请求**全部成功**且代次未变时写入缓存（失败降级值永不缓存），登出/401 或非 400 错误立即 `clearLibraryCache()` 阻断晚到回填；`+page.svelte` 对首页内部复用壳层导航/筛选/分类/分页链接统一关闭 `data-sveltekit-preload-data="off"` 堵住过期前沿边悬停预加载绕过 30 秒 TTL。（另已修复 `routes/a/[id]/read/+page.svelte:1647-1661` 面板 `z-index: 20` 高于 `.scrim-layer` `19`，以及 `routes/+page.svelte` 系列卡片标题补齐 `clamp-2`。）
    5. `series.ts:16` 改为 `progress.finished && page + 1 >= page_count`，修复末页手动取消读完误跳下一卷并保留 `docs/api.md:102` / `series.test.ts:40-43`（读完后重读前页应留在当前卷）语义；`web/src/routes/s/[id]/+page.svelte:11-20` 传给 `nextVolume` 前按 `finishedOf(item.id, item.progress)` 同步每卷 `progress.finished`，统一系列页读完计数与“继续阅读”入口状态。
  - **留存契约边界**：因 `Progress` 无字段区分“已读完卷重读前页”与“非末页手动标读完（`docs/web.md:12` 保留原页码）”，第 50/100 页手动标读完时 `nextVolume` 仍返回当前卷。

### 4. 客户端更新验证与发布管线（`INV-UPD-1`–`INV-UPD-3`）

#### `INV-UPD-1` 版本号到 Android `versionCode` 的无溢出保序单射
- **形式化陈述**：对三段版本 $(M, m, p)$，$\text{build}(M,m,p) = 10^6 M + 10^3 m + p + 1 \in [1, 2.1\times 10^9]$，且 $v_1 <_{\text{semver}} v_2 \iff \text{build}(v_1) < \text{build}(v_2)$。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`app/release.py:17-28,35-46` 抽出严格 ASCII 无前导零 `SEMVER_CORE`，保序单射与 `check_version` 无回归且更严格（`app/src-tauri/tauri.conf.json` 已随改动升版至 `0.1.5`，产出 `0.1.5+1006`）。

#### `INV-UPD-2` 渠道切换防降级与桌面无 TOCTOU 验签
- **形式化陈述**：任意渠道切换不提示或安装非严格更新版本；桌面安装仅对同一份已校验清单经内置公钥验签。
- **基线判定**：`已证明` ｜ **验收状态**：`已证明（基线成立，无回归）`
- **证明**：`app/src-tauri/src/updates.rs:96-98,225-268` 与 `app/ui/updates.js:31-79` 均无回归。

#### `INV-UPD-3` 发布脚本与客户端更新器的清单/URL 校验契约一致
- **形式化陈述**：`release.py` 产出的合法 Stable 清单必被 `updates.rs` 接受，签名版本绑定解析无前缀失配且拒绝重复字段，且 `Channel::asset` 拒绝异常 URL 组件。
- **基线判定**：`反例违背`（`P1`） ｜ **验收状态**：`部分修复（基线 3 处 P1 全修 + 留存 P2 极值理论边界）`
- **证明与留存边界**：
  - **基线 3 处 P1 全部关闭**：① `app/release.py:17,53` 用 `SEMVER_CORE` 拒绝前导零与非 ASCII 数字；② `release.py:61-65` 剥离 `'trusted comment: '` 前缀后收集全部 `version:` 前缀字段并要求 `versions == [f'version:{version}']`（拒绝缺失、不匹配及重复 `version:` 字段）；③ `app/src-tauri/src/updates.rs:36-44,74-94,181-186` `Channel::asset` 拒绝 `username`/`password`/`query`/`fragment`，`expected_build` 强制无 pre-release、`minor/patch < 1000` 且 `build == M*10^6 + m*10^3 + p + 1`。
  - **留存 P2 理论极值边界**：`release.py:53` 未限制 Stable `tag` 各段 $\le 2^{64}-1$（人工传入 $> u64::\text{MAX}$ tag 会被 `semver::Version::parse` 拒收）；`updates.rs:68` `.parse::<u32>()` 接受前导零构建号 `+001004`（`release.py` 本身不产出）。

---

## 八、Phase 3 验收追踪总表（全部 77 项）

| 编号 | 简述 | 基线判定 | 原严重度 | Phase 3 验收状态 |
| --- | --- | --- | --- | --- |
| `INV-S1` | `archive.path ∩ archive_copy.path = ∅` | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-S2` | SQLite 自回滚时保存点批次原子性 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-S3` | `import_lrr_tankoubon` 删除旧标签清理孤立标签 | 反例违背 | P2 | 已修复转证（严格已证） |
| `INV-S4` | 全部多语句公开 `Reader` 方法单 WAL 快照一致 | 部分成立 + 边界违背 | P1 | 已修复转证（严格已证） |
| `INV-S5` | `duplicates` 两支均排除 `content_hash IS NULL` | 部分成立 + 边界违背 | P2 | 已修复转证（严格已证） |
| `INV-S6` | 0 页空归档拒绝进度、全路径钳制与 017 旧库越界进度修复 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-S7` | 16 槽分片 `ReaderPool` 与 `LIFECYCLE` 锁无死锁 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-S8` | 页面指纹自动失效触发器与条件写保护 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-I1` | `natural_key` 去前导零与任意精度数值单调 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-I2` | 标题 `\n` 缓冲与 n-gram 倒排/唯一枢轴等价（含希腊词尾 `Σ`） | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-I3` | `facets` 稀疏/稠密双路径代数等价 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-I4` | 索引容量上界 `u32::MAX` 防回绕 | 反例违背 | P2 | 已修复转证（严格已证） |
| `INV-I5` | `series_ranks` 保平局名次恢复同卷号标题破平局 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-I6` | 合法命名空间标签在搜索解析器中的可搜索性 | 反例违背 | P0 | 已修复转证（严格已证） |
| `INV-I7` | `Query::limit == 0` 仅统计 `total` 契约 | 反例违背 | P2 | 已修复转证（严格已证） |
| `INV-A1` | `page_order` 构成与枚举序无关的严格全序 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-A2` | 归档只读保证与目录书路径遍历/符号链接防护 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-A3` | 单页读取受 `MAX_PAGE_SIZE` 约束，`DeflateHeaderReader` $O(1)$ 内存有界回退 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-A4` | `valid_size` 与 `FullBufReader` 防短读保证 `width == 0 ⇔ height == 0 ⇔ broken` | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-A5` | `verified_page_set` 单遍并行 CRC32 + `TrackIo` Deflate 损坏映射 | 反例违背 | P0 | 契约权衡（已验证设计边界） |
| `INV-A6` | 跨 crate 负时间戳 `unix_seconds`、1970 前安全下载与流式长度校验 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-V1` | 服务端全局锁层次构成无环 DAG（含 `database.observer` 叶锁） | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-V2` | `run_writer` 通道 1024 + 在途批 1024 = 上限 2048 有界背压 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-V3` | `HashQueue` 单锁状态机杜绝 Dekker 丢唤醒 | 反例违背 | P0 | 已修复转证（严格已证） |
| `INV-V4` | 仅 `id.is_none()` 新书认领 `lrr_pending` | 反例违背 | P0 | 已修复转证（严格已证） |
| `INV-V5` | 失踪状态三处一致（含点文件/伪装 ZIP/多副本/权限不可读防误删） | 反例违背 | P0 | 已修复转证（严格已证） |
| `INV-V6` | `series::detect` 拒绝剥标点后为空的系列名 | 反例违背 | P2 | 已修复转证（严格已证） |
| `INV-V7` | 0 页空 ZIP 与文件夹书分类无歧义 | 反例违背 | P2 | 已修复转证（严格已证） |
| `INV-V8` | 扫描/哈希统一 `claim` + `pending` 计数防竞态 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-V9` | `same_origin`、`hosts::strip_port`、`allowed_hosts` 与令牌事务复核 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-V10` | 长条漫 `u16::MAX` 钳制、304 顺序、目录书复核（留 `avif_decode` 上游边界） | 部分成立 + 边界违背 | P0 | 部分修复（留存上游解码边界） |
| `INV-V11` | `copies`/`download` 单 FD 校验、强 `ETag` `If-Range` 与流式多段 416（留日期兼容边界） | 反例违背 | P1 | 部分修复（留存既有测试兼容边界） |
| `INV-V12` | 快照线性化、`PRAGMA data_version` 锁安全、`categories` 排序与希腊词尾小写 | 部分成立 + 边界违背 | P1 | 已修复转证（严格已证） |
| `INV-V13` | MCP 路由安全、空 `provider` 返 `-32602` 与 `MAX_BATCH = 64` | 部分成立 + 边界违背 | P2 | 已修复转证（严格已证） |
| `INV-V14` | `scan_hidden` 切换后 `sync_watcher` 立即重建监视器 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-V15` | `delete_with_file` 规范化防越界与文件夹原子暂存 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-M1` | 元数据标签只增不删 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-M2` | `summary`/`source_url` 空白视为缺失与先去重后校验 | 部分成立 + 边界违背 | P2 | 已修复转证（严格已证） |
| `INV-M3` | `replace_title` 写事务直读与联网后重读 `review` | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-M4` | 候选唯一性与同事务单次原子批准 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-M5` | `proposal` 全字段清洗保证产物恒过 `ArchiveEdit::validate` | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-Q1` | `QueueStatus.generation` 阻止陈旧失败覆写恢复状态 | 反例违背 | P0 | 已修复转证（严格已证） |
| `INV-Q2` | `add_to_queue` 事务提交后通知不丢唤醒 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-Q3` | 写入/存候选与 `version` 条件出队原子提交及停机唤醒 | 部分成立 + 边界违背 | P1 | 已修复转证（严格已证） |
| `INV-Q4` | `CooldownGuard` 防取消绕过（留 E-Hentai 单次查找多发边界） | 反例违背 | P1 | 部分修复（留存架构边界） |
| `INV-Q5` | E-Hentai `api.php` 封禁/空页/限速与翻译库读错暂停（留 HTML 启发式边界） | 反例违背 | P0 | 部分修复（主 P0 已修复 + 留存上游 HTML 启发式边界） |
| `INV-Q6` | 空 `after_provider=""` 归一防死循环（留跨查询计数偏移边界） | 部分成立 + 边界违背 | P1 | 部分修复（分页主反例已修复 + 留存跨请求计数边界） |
| `INV-P1` | UTF-8 切片、XML 防 XXE、SSRF、8 MiB 响应体上限与凭据校验 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-P2` | ComicInfo `<Web>` 与 `filename` 基线全修（留独立调用控制字符边界） | 反例违背 | P1 | 部分修复（基线反例已修 + 独立调用边界） |
| `INV-P3` | E-Hentai 先反转义后 trim、AniList/Bangumi 空串回退与 `null` 容错 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-P4` | `series_query` 同类型括号栈与末尾卷号前后分隔符清洗 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-P5` | `db.text.json` 规范路径 + `(dev, ino, len, mtime, stamp)` 支持 NixOS 重载 | 反例违背 | P0 | 已修复转证（严格已证） |
| `INV-L1` | 单事务原子迁移 + `dequeue_metadata`（留首次先扫已合并边界） | 反例违背 | P0 | 部分修复（在线迁移竞态 P0 已修复 + 留存首次先扫后迁边界） |
| `INV-L2` | 路径归一化防穿越、双序 `Coalesced` + `LrrPending.max_page` 保留 `finished` | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-L3` | `progress` 与 `lastreadtime` 溢出检查零 panic 零回绕 | 反例违背 | P0 | 已修复转证（严格已证） |
| `INV-L4` | `SCAN` 去重、`WRONGTYPE`/删键/`SET_*`/`TANK_*`（留 `redis_decode` 边界） | 部分成立 + 边界违背 | P1 | 部分修复（基线可修反例已修 + 留存解码兼容边界） |
| `INV-L5` | `parse_tag` trim/拒空/拒控制符/限长与 `source_url` 拒空白 | 反例违背 | P0 | 已修复转证（严格已证） |
| `INV-L6` | 同路径重复迁移幂等（受限外部 `shuku-store` 公开 API 边界） | 部分成立 + 边界违背 | P1 | 部分修复（受限外部 `shuku-store` 公开 API 边界） |
| `INV-SW-1` | 先驱逐后写、配额受限淘汰、去 `Content-Encoding` 与内存索引同步 | 部分成立 + 边界违背 | P1 | 已修复转证（严格已证） |
| `INV-SW-2` | SW 持久化待清理标记跨重启 + `hadController` 独占清盘（不含私网 HTTP 缓存） | 反例违背 | P0 | 部分修复（SW 离线缓存已证 + 留存私网 HTTP 缓存契约边界） |
| `INV-SW-3` | `opSeq`/`latestReadSeq`/0 页拦截单客户端交错与鲜活刷新（留跨设备同毫秒边界） | 反例违背 | P0 | 部分修复（单客户端交错与鲜活刷新已证 + 留存跨设备同毫秒边界） |
| `INV-SW-4` | Service Worker 路由分类严格白名单 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-SW-5` | 404/410 不复活与 `manualWrites` 代次隔离 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-SW-6` | `warmUp` 路由过滤与 30s 窗口/`stop()` 自动断开观察器 | 部分成立 + 边界违背 | P2 | 已修复转证（严格已证） |
| `INV-OFF-1` | Android 离线书架原子暂存发布与半成品不可见性 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-OFF-2` | 路径/令牌隔离、2 跳安全重定向与旧 ID `trashAlias`（留新 ID 直下并存与进度边界） | 部分成立 + 边界违背 | P2 | 部分修复（安全重定向与旧 ID 清理已证 + 留存新 ID 直下并存及进度未迁移边界） |
| `INV-OFF-3` | 页界/采样/防除零与存活路径同步清理进度（留强杀非跨崩溃原子边界） | 部分成立 + 边界违背 | P2 | 部分修复（进程存活路径已证 + 留存强杀非跨崩溃原子边界） |
| `INV-OFF-4` | `#_shuku_server`/`history.state`/严格绑定拒回退（留同源兜底边界） | 反例违背 | P1 | 部分修复（页面上下文与严格绑定已证 + 留存同源 `sessionStorage`/Cookie 边界） |
| `INV-WEB-1` | `safeNext` 经 WHATWG URL 双重校验防开放重定向 | 反例违背 | P0 | 已修复转证（严格已证） |
| `INV-WEB-2` | 令牌 `#fragment` 交接与外链 `http/https` 白名单 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-WEB-3` | `ProgressReporter` 严格递增时间戳与 `accepted` 门控防毒化 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-WEB-4` | 前端纯算法与 `parseId`/`settings.save` 边界安全 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-WEB-5` | 逐字符 `hasUnescapedQuote`、尾反斜杠补齐与 `tagLine` 严格弱序 | 反例违背 | P1 | 已修复转证（严格已证） |
| `INV-WEB-6` | `finished`/`membership`/`savedTags`/`libraryCache` 全修（留 `series.ts` 边界） | 反例违背 | P1 | 部分修复（4/5 严格已证 + 留存 `series.ts` 契约张力边界） |
| `INV-UPD-1` | `release.py` SemVer 到 Android `versionCode` 保序单射 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-UPD-2` | 渠道切换防降级与桌面无 TOCTOU 验签 | 已证明 | — | 已证明（基线成立，无回归） |
| `INV-UPD-3` | Stable tag 前导零/签名注释防重/`Channel::asset`/`expected_build`（留 P2 极值） | 反例违背 | P1 | 部分修复（基线 3 处 P1 全修 + 留存 P2 极值理论边界） |
