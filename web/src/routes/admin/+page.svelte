<script lang="ts">
	import { startScan } from '#lib/admin.ts';
	import { adminStatus } from '#lib/adminStatus.svelte.ts';
	import { bytes, clock, count, duration, percent } from '#lib/format.ts';
	import ScanProgress from '#lib/ScanProgress.svelte';

	let status = $derived(adminStatus.current);
	let startingScan = $state(false);
	let scanStartError = $state('');

	let problems = $derived(
		status
			? status.scan.issues.failed +
					status.scan.issues.unreadable +
					status.scan.issues.missing +
					status.scan.issues.broken
			: 0
	);

	const upscaleModeLabel = (mode: string) =>
		mode === 'hybrid' ? 'GPU + CPU 混合' : mode === 'cpu' ? '仅 CPU' : '仅 GPU';

	async function triggerScan() {
		if (startingScan || status?.scan.running) return;
		startingScan = true;
		scanStartError = '';
		try {
			await startScan();
			await adminStatus.refresh();
		} catch (cause) {
			scanStartError = cause instanceof Error ? cause.message : String(cause);
		} finally {
			startingScan = false;
		}
	}
</script>

<div class="adm-head">
	<h1>概览</h1>
	{#if adminStatus.updated}<span class="adm-sub">每 5 秒刷新 · {clock(adminStatus.updated)}</span>{/if}
</div>

{#if !status}
	<p class="adm-note">加载中…</p>
{:else}
	{@const library = status.library}
	{@const scan = status.scan}
	{@const hasLrr = library.lrr_imported > 0 || library.lrr_pending > 0}
	<div class="adm-stack">
		<section class="adm-card status-strip" class:running={scan.running} aria-label="快捷状态">
			<div class="adm-row">
				<div class="strip-meta">
					<span class="adm-state" class:running={scan.running} class:failed={!!scan.error}>
						{scan.running ? '扫描中' : scan.error ? '扫描出错' : '扫描空闲'}
					</span>
					<span class="strip-sep" aria-hidden="true">·</span>
					{#if problems > 0}
						<a class="adm-link strip-problems" href="/admin/issues">
							<span class="badge-inline warn">{count(problems)}</span> 个问题 →
						</a>
					{:else}
						<a class="adm-link strip-ok" href="/admin/issues">0 个问题</a>
					{/if}
					{#if status.hash.running}
						<span class="strip-sep" aria-hidden="true">·</span>
						<span class="adm-note">正在补算指纹</span>
					{/if}
				</div>
				{#if scan.running}
					<a class="adm-button sm" href="/admin/tasks">查看任务</a>
				{:else}
					<button
						type="button"
						class="adm-button primary sm"
						disabled={startingScan}
						onclick={triggerScan}
					>
						{startingScan ? '启动中…' : '立即扫描'}
					</button>
				{/if}
			</div>
			{#if scan.running}
				<ScanProgress {scan} />
			{/if}
			{#if scanStartError}
				<p class="error tight" role="alert">启动扫描失败：{scanStartError}</p>
			{/if}
		</section>

		<div class="adm-grid stats" style:--min="9rem">
			<div class="adm-card">
				<span class="adm-label">归档</span>
				<span class="adm-figure">{count(library.archives)}<small>本</small></span>
				<p class="adm-note">平均每本 {library.archives ? (library.pages / library.archives).toFixed(1) : 0} 页</p>
			</div>
			<div class="adm-card">
				<span class="adm-label">总页数</span>
				<span class="adm-figure">{count(library.pages)}</span>
			</div>
			<div class="adm-card">
				<span class="adm-label">总大小</span>
				<span class="adm-figure">{bytes(library.bytes)}</span>
			</div>
			<div class="adm-card">
				<span class="adm-label">标签</span>
				<span class="adm-figure">{count(library.tags)}</span>
				<p class="adm-note">{library.namespaces} 个命名空间</p>
			</div>
			<div class="adm-card">
				<span class="adm-label">读过</span>
				<span class="adm-figure">{count(library.with_progress)}<small>本</small></span>
				<p class="adm-note">最近 7 天 {count(library.read_last_week)} 本</p>
			</div>
		</div>

		<div class="adm-grid" style:--min="16rem">
			<section class="adm-card">
				<h2>完整指纹</h2>
				<div class="adm-row">
					<span class="adm-figure">{count(library.hashed)}</span>
					<span class="adm-label">/ {count(library.archives)} 本</span>
				</div>
				<div class="adm-meter done"><span style:width="{percent(library.hashed, library.archives)}%"></span></div>
				<p class="adm-note">
					{status.hash.running ? '正在补算，逐本顺序读整个文件' : '扫描结束后自动补算，用来认出重复文件'}
				</p>
			</section>
			{#if hasLrr}
				<section class="adm-card">
					<h2>LRR 导入</h2>
					<dl class="adm-kv">
						<dt>已导入</dt>
						<dd>{count(library.lrr_imported)} 本</dd>
						<dt>暂存待扫描</dt>
						<dd>{count(library.lrr_pending)} 本</dd>
						<dt>分类 / Tankoubon</dt>
						<dd>{library.categories} / {library.tankoubons}</dd>
					</dl>
					{#if library.lrr_pending > 0}
						<div class="adm-meter pending">
							<span style:width="{percent(library.lrr_imported, library.lrr_imported + library.lrr_pending)}%"></span>
						</div>
						<p class="adm-note">暂存的书扫描到时自动套用 LRR 的元数据</p>
					{/if}
				</section>
			{/if}
			<section class="adm-card">
				<h2>存储</h2>
				<dl class="adm-kv">
					<dt>数据库</dt>
					<dd>{bytes(status.storage.database_bytes)}</dd>
					<dt>WAL</dt>
					<dd>{bytes(status.storage.wal_bytes)}</dd>
					<dt>图片缓存</dt>
					<dd>{bytes(status.storage.cache_bytes)} · {count(status.storage.cache_files)} 个文件</dd>
					<dt>超分缓存</dt>
					<dd>
						{bytes(status.storage.upscale_cache_bytes ?? 0)} · {count(
							status.storage.upscale_cache_files ?? 0
						)} 个文件{#if status.upscale?.enabled}{' · '}{upscaleModeLabel(status.upscale.mode)}（{status.upscale.concurrency} 并发）{/if}
					</dd>
					<dt>快照</dt>
					<dd>
						{clock(status.snapshot.built_at)} 构建，{status.snapshot.read_ms + status.snapshot.build_ms} ms
					</dd>
				</dl>
			</section>
		</div>

		{#if !hasLrr}
			<details class="adm-card lrr-collapsed">
				<summary>
					<span class="lrr-title">LRR 导入</span>
					<span class="adm-sub"
						>未迁移 · 分类 {count(library.categories)} · Tankoubon {count(library.tankoubons)}</span
					>
				</summary>
				<dl class="adm-kv lrr-kv">
					<dt>已导入</dt>
					<dd>0 本</dd>
					<dt>暂存待扫描</dt>
					<dd>0 本</dd>
					<dt>分类 / Tankoubon</dt>
					<dd>{library.categories} / {library.tankoubons}</dd>
				</dl>
			</details>
		{/if}

		{#if scan.finished_at}
			<section class="adm-card">
				<div class="adm-row">
					<div class="scan-head">
						<h2>上一次扫描</h2>
						<span class="adm-sub">
							{clock(scan.finished_at)} 结束{#if scan.started_at}，用时 {duration(scan.finished_at - scan.started_at)}{/if}
						</span>
					</div>
					<a href="/admin/issues" class="adm-link">查看问题</a>
				</div>
				{#if scan.error}<p class="error">扫描出错：{scan.error}</p>{/if}
				<div class="counts">
					{#each [['新增', scan.report.added], ['更新', scan.report.updated], ['移动', scan.report.moved], ['未变', scan.report.unchanged], ['其他文件', scan.report.skipped], ['失败', scan.report.failed]] as [label, value] (label)}
						<div class:bad={label === '失败' && Number(value) > 0}>
							<span class="adm-label">{label}</span>
							<strong>{count(Number(value))}</strong>
						</div>
					{/each}
				</div>
			</section>
		{/if}
	</div>
{/if}

<style>
	.status-strip {
		padding: 0.75rem 1.1rem;
		gap: 0.65rem;
	}

	.strip-meta {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.45rem;
	}

	.strip-sep {
		color: var(--faint);
	}

	.strip-problems {
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		font-weight: 500;
	}

	.strip-ok {
		color: var(--muted);
	}

	@media (hover: hover) {
		.strip-ok:hover {
			color: var(--link);
		}
	}

	@media (min-width: 960px) {
		.stats {
			grid-template-columns: repeat(5, 1fr);
		}
	}

	.lrr-collapsed {
		padding: 0.65rem 1.1rem;
	}

	.lrr-collapsed > summary {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.25rem 0.65rem;
		cursor: pointer;
		list-style: none;
	}

	.lrr-collapsed > summary::-webkit-details-marker {
		display: none;
	}

	.lrr-collapsed > summary::before {
		content: '';
		flex: none;
		width: 0.45rem;
		height: 0.45rem;
		border-right: 2px solid var(--muted);
		border-bottom: 2px solid var(--muted);
		transform: rotate(-45deg);
		transition: transform 120ms ease;
	}

	.lrr-collapsed[open] > summary::before {
		transform: rotate(45deg);
	}

	.lrr-title {
		font-size: var(--fs-sm);
		font-weight: 600;
	}

	.lrr-kv {
		max-width: var(--w-kv);
		padding-top: 0.5rem;
		border-top: 1px solid var(--border);
	}

	.scan-head {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0.3rem 0.75rem;
	}

	.counts {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(6.5rem, 1fr));
		gap: 0.6rem;
	}

	.counts div {
		display: flex;
		flex-direction: column;
		gap: 0.2rem;
		padding: 0.6rem 0.75rem;
		border-radius: var(--r-sm);
		background: var(--bg);
	}

	.counts strong {
		font-size: var(--fs-lg);
		font-variant-numeric: tabular-nums;
	}

	.counts .bad strong {
		color: var(--danger);
	}
</style>
