<script lang="ts">
	import { untrack } from 'svelte';
	import { sourceMigrationPreview, sourceReviews } from '#lib/admin.ts';
	import type {
		ArchiveSourceSnapshot,
		SourceMigrationPreview,
		SourceReviewCounts,
		SourceReviewFilter,
		SourceReviewResult
	} from '#lib/api.ts';
	import ArchiveSources from '#lib/ArchiveSources.svelte';
	import { bytes, count } from '#lib/format.ts';
	import { titleLang } from '#lib/tags.ts';
	import { scrollCue } from '../scrollCue.ts';
	import {
		SOURCE_REVIEW_FILTERS,
		conflictReasonLabel,
		safeSourceHref,
		skipReasonLabel
	} from '#lib/sources.ts';

	const PAGE_SIZE = 50;

	let filter = $state<SourceReviewFilter>('needs_review');
	let preview = $state<SourceMigrationPreview | null>(null);
	let previewError = $state('');
	let previewLoading = $state(false);

	let counts = $state<SourceReviewCounts | null>(null);
	let needsReviewMeta = $state<{ count: number; more: boolean } | null>(null);
	let items = $state<ArchiveSourceSnapshot[]>([]);
	let nextAfter = $state<number | null>(null);
	let more = $state(false);
	let loading = $state(false);
	let loadingMore = $state(false);
	let listError = $state('');
	let expanded = $state<Set<number>>(new Set());

	let previewSeq = 0;
	let listSeq = 0;

	function message(cause: unknown): string {
		return cause instanceof Error ? cause.message : String(cause);
	}

	async function loadPreview() {
		const seq = ++previewSeq;
		previewLoading = true;
		previewError = '';
		try {
			const data = await sourceMigrationPreview(50);
			if (seq !== previewSeq) return;
			preview = data;
			if (counts) {
				counts = {
					...counts,
					multi_source: data.with_multiple_sources,
					unverified_leads: data.with_unverified_leads,
					confirmed: data.with_confirmed_sources,
					rejected: data.with_rejected_sources,
					placeholders: data.with_placeholder_source
				};
			}
		} catch (cause) {
			if (seq !== previewSeq) return;
			previewError = message(cause);
		} finally {
			if (seq === previewSeq) previewLoading = false;
		}
	}

	async function loadList(activeFilter: SourceReviewFilter, append: boolean) {
		const seq = ++listSeq;
		if (append) loadingMore = true;
		else loading = true;
		listError = '';
		try {
			const cursor = append ? (nextAfter ?? 0) : 0;
			const page = await sourceReviews(activeFilter, cursor, PAGE_SIZE);
			if (seq !== listSeq) return;
			counts = page.counts;
			if (append) {
				const seen = new Set(items.map((item) => item.archive_id));
				const added = page.items.filter((item) => !seen.has(item.archive_id));
				items = [...items, ...added];
			} else {
				items = page.items;
			}
			nextAfter = page.next_after;
			more = page.more;
			if (activeFilter === 'needs_review') {
				needsReviewMeta = { count: items.length, more: page.more };
			}
		} catch (cause) {
			if (seq !== listSeq) return;
			listError = message(cause);
		} finally {
			if (seq === listSeq) {
				loading = false;
				loadingMore = false;
			}
		}
	}

	async function refreshAllData() {
		await Promise.all([loadPreview(), loadList(filter, false)]);
	}

	$effect(() => {
		const initial = untrack(() => filter);
		void loadPreview();
		void loadList(initial, false);
	});

	function selectFilter(next: SourceReviewFilter) {
		if (next === filter && items.length > 0 && !listError) return;
		filter = next;
		expanded = new Set();
		nextAfter = null;
		more = false;
		void loadList(next, false);
	}

	function loadMore() {
		if (loadingMore || loading || !more || nextAfter === null) return;
		void loadList(filter, true);
	}

	function toggleExpand(archiveId: number) {
		const next = new Set(expanded);
		if (next.has(archiveId)) next.delete(archiveId);
		else next.add(archiveId);
		expanded = next;
	}

	function handleApplied(result: SourceReviewResult) {
		items = items.map((item) => (item.archive_id === result.archive_id ? result.after : item));
		needsReviewMeta = null;
		void loadPreview();
	}

	function tabCount(key: SourceReviewFilter): string | null {
		switch (key) {
			case 'needs_review':
				if (!needsReviewMeta) return null;
				return `${count(needsReviewMeta.count)}${needsReviewMeta.more ? '+' : ''}`;
			case 'conflicts':
				return preview ? count(preview.with_conflicts) : null;
			case 'placeholders':
				if (counts) return count(counts.placeholders);
				return preview ? count(preview.with_placeholder_source) : null;
			case 'multi_source':
				if (counts) return count(counts.multi_source);
				return preview ? count(preview.with_multiple_sources) : null;
			case 'unverified':
				if (counts) return count(counts.unverified_leads);
				return preview ? count(preview.with_unverified_leads) : null;
			case 'stale':
				return null;
			case 'confirmed':
				if (counts) return count(counts.confirmed);
				return preview ? count(preview.with_confirmed_sources) : null;
			case 'rejected':
				if (counts) return count(counts.rejected);
				return preview ? count(preview.with_rejected_sources) : null;
		}
	}

	let activeHint = $derived(
		SOURCE_REVIEW_FILTERS.find((item) => item.value === filter)?.hint ?? ''
	);
	let skippedEntries = $derived(
		preview ? Object.entries(preview.skipped_reasons).sort((a, b) => b[1] - a[1]) : []
	);
</script>

<div class="adm-head">
	<h1>来源</h1>
	<span class="adm-sub">多来源审计与人工审核（每次变更先只读预览再确认写入）</span>
	<button
		type="button"
		class="adm-button sm refresh"
		disabled={loading || previewLoading}
		onclick={refreshAllData}
	>
		{loading || previewLoading ? '刷新中…' : '刷新'}
	</button>
</div>

<div class="adm-stack">
	{#if previewError}
		<p class="error tight" role="alert">加载迁移审计预览失败：{previewError}</p>
	{/if}

	{#if preview}
		<div class="adm-grid" style:--min="10.5rem">
			<div class="adm-card">
				<span class="adm-label">归档总数</span>
				<span class="adm-figure">{count(preview.total_archives)}</span>
				<p class="adm-note">有主来源 {count(preview.with_primary_source)} 本</p>
			</div>
			<div class="adm-card" class:highlight-danger={preview.with_conflicts > 0}>
				<span class="adm-label">存在冲突</span>
				<span class="adm-figure">{count(preview.with_conflicts)}</span>
				<p class="adm-note">缺主来源但有线索 {count(preview.missing_primary_with_leads)} 本</p>
			</div>
			<div class="adm-card" class:highlight-warn={preview.with_placeholder_source > 0}>
				<span class="adm-label">历史占位</span>
				<span class="adm-figure">{count(preview.with_placeholder_source)}</span>
				<p class="adm-note" title="nogalleryinehentai">历史无画廊占位记录</p>
			</div>
			<div class="adm-card">
				<span class="adm-label">待核实线索</span>
				<span class="adm-figure">{count(preview.with_unverified_leads)}</span>
				<p class="adm-note">待补入来源表 {count(preview.would_create_sources)} 条</p>
			</div>
			<div class="adm-card">
				<span class="adm-label">多来源归档</span>
				<span class="adm-figure">{count(preview.with_multiple_sources)}</span>
				<p class="adm-note">含多条未拒绝来源</p>
			</div>
			<div class="adm-card">
				<span class="adm-label">已确认 / 已拒绝</span>
				<span class="adm-figure">
					{count(preview.with_confirmed_sources)} / {count(preview.with_rejected_sources)}
				</span>
				<p class="adm-note">人工审核记录（只读预览）</p>
			</div>
		</div>

		<section class="adm-card" aria-label="迁移与审计跳过原因">
			<div class="adm-row">
				<h2>迁移与审计跳过原因</h2>
				<span class="adm-note" title="data_version={preview.data_version}">只读审计结果</span>
			</div>
			{#if skippedEntries.length === 0}
				<p class="adm-note">当前没有跳过记录。</p>
			{:else}
				<dl class="adm-kv skipped-kv">
					{#each skippedEntries as [reason, total] (reason)}
						<dt>{skipReasonLabel(reason)}</dt>
						<dd>{count(total)}</dd>
					{/each}
				</dl>
			{/if}

			{#if preview.conflict_samples.length > 0}
				<details class="adm-advanced">
					<summary>冲突抽样（前 {preview.conflict_samples.length} 条）</summary>
					<ul class="sample-list">
						{#each preview.conflict_samples as sample (sample.archive_id)}
							<li>
								<a class="adm-link sample-title" href="/a/{sample.archive_id}" lang={titleLang(sample.title)}>
									#{sample.archive_id} {sample.title}
								</a>
								<span class="adm-note">
									（{sample.source_count} 条来源 · {sample.conflict_reasons.map(conflictReasonLabel).join('；')}）
								</span>
							</li>
						{/each}
					</ul>
				</details>
			{/if}
		</section>
	{:else if previewLoading}
		<p class="adm-note">正在加载来源审计摘要…</p>
	{/if}

	<div class="adm-subtabs" role="tablist" aria-label="来源审核筛选" use:scrollCue={filter}>
		{#each SOURCE_REVIEW_FILTERS as tabItem (tabItem.value)}
			{@const badge = tabCount(tabItem.value)}
			<button
				type="button"
				class="adm-subtab"
				role="tab"
				aria-selected={filter === tabItem.value}
				onclick={() => selectFilter(tabItem.value)}
			>
				{tabItem.label}{#if badge !== null}<span class="count">{badge}</span>{/if}
			</button>
		{/each}
	</div>
	<p class="adm-note">{activeHint}</p>

	{#if listError}
		<p class="error tight" role="alert">加载来源审核列表失败：{listError}</p>
	{/if}

	{#if loading && items.length === 0}
		<p class="adm-note">加载中…</p>
	{:else if items.length === 0}
		<div class="adm-card">
			<p class="adm-empty tight">当前筛选下没有需要显示的归档。</p>
		</div>
	{:else}
		<div class="review-list" role="tabpanel">
			{#each items as item (item.archive_id)}
				{@const isExpanded = expanded.has(item.archive_id)}
				{@const hasStale = item.sources.some((record) => record.stale_revision)}
				{@const projectedHref = item.source_placeholder ? null : safeSourceHref(item.source_url)}
				<article class="adm-card review-item" class:conflict-item={item.source_conflict}>
					<div class="item-head">
						<div class="item-title-block">
							<div class="title-line">
								<a class="book-title" href="/a/{item.archive_id}" lang={titleLang(item.title)}>{item.title}</a>
								<span class="adm-label tabular">#{item.archive_id}</span>
							</div>
							<div class="meta-line adm-note">
								<span class="adm-mono path-text">{item.path}</span>
								<span
									class="stats-inline"
									title="图像版本 rev {item.image_revision} · 来源版本 v{item.source_version}"
									>· {item.page_count} 页 · {bytes(item.file_size)}</span
								>
							</div>
						</div>
						<button
							type="button"
							class="adm-button sm"
							aria-expanded={isExpanded}
							onclick={() => toggleExpand(item.archive_id)}
						>
							{isExpanded ? '收起' : '审核来源'}
						</button>
					</div>

					<div class="summary-strip">
						<span class="badge-inline tabular">{item.sources.length} 条来源</span>
						{#if item.source_conflict}
							<span class="badge-inline danger">冲突 {item.conflict_reasons.length}</span>
						{/if}
						{#if item.source_placeholder}
							<span class="badge-inline warn" title={item.source_placeholder}>历史占位</span>
						{:else if projectedHref}
							<a class="adm-link wrap-any" href={projectedHref} target="_blank" rel="noreferrer">
								{item.source_url}
							</a>
						{:else if item.source_url}
							<span class="adm-mono wrap-any">{item.source_url}</span>
						{:else}
							<span class="adm-note">无主来源</span>
						{/if}
						{#if hasStale}
							<span class="badge-inline warn">文件版本已变化</span>
						{/if}
						{#if item.rescan_required}
							<span class="badge-inline warn">待重扫</span>
						{/if}
						{#if item.missing}
							<span class="badge-inline danger">文件缺失</span>
						{/if}
					</div>

					{#if item.conflict_reasons.length > 0 && !isExpanded}
						<p class="conflict-summary tight">
							冲突原因：{item.conflict_reasons.map(conflictReasonLabel).join('；')}
						</p>
					{/if}

					{#if isExpanded}
						<div class="inline-editor">
							<ArchiveSources
								archiveId={item.archive_id}
								initialSnapshot={item}
								onApplied={handleApplied}
							/>
						</div>
					{/if}
				</article>
			{/each}
		</div>

		{#if more && nextAfter !== null}
			<div class="pager-row">
				<button
					type="button"
					class="adm-button"
					disabled={loadingMore || loading}
					onclick={loadMore}
				>
					{loadingMore ? '加载中…' : '加载更多'}
				</button>
				<span class="adm-note">已显示 {count(items.length)} 本</span>
			</div>
		{/if}
	{/if}
</div>

<style>
	.refresh {
		margin-left: auto;
	}

	.highlight-danger .adm-figure {
		color: var(--danger);
	}

	.highlight-warn .adm-figure {
		color: var(--new);
	}

	.skipped-kv {
		max-width: var(--w-kv);
	}

	.sample-list {
		margin: 0.4rem 0 0;
		padding-left: 1.15rem;
		display: grid;
		gap: 0.3rem;
		font-size: var(--fs-xs);
	}

	.sample-title {
		overflow-wrap: break-word;
	}

	.review-list {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
	}

	.review-item {
		gap: 0.55rem;
	}

	.review-item.conflict-item {
		border-color: color-mix(in srgb, var(--danger) 45%, var(--border));
	}

	.item-head {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-start;
		justify-content: space-between;
		gap: 0.5rem 0.75rem;
	}

	.item-title-block {
		display: grid;
		gap: 0.2rem;
		min-width: 0;
		flex: 1 1 16rem;
	}

	.title-line {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0.45rem;
	}

	.book-title {
		font-weight: 600;
		font-size: var(--fs-md);
		text-decoration: none;
		overflow-wrap: break-word;
	}

	@media (hover: hover) {
		.book-title:hover {
			color: var(--link);
		}
	}

	.meta-line {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0.2rem 0.4rem;
	}

	.path-text {
		overflow-wrap: break-word;
	}

	.stats-inline {
		white-space: nowrap;
	}

	.summary-strip {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
		font-size: var(--fs-xs);
	}

	.conflict-summary {
		color: var(--danger);
		font-size: var(--fs-xs);
		line-height: 1.5;
	}

	.inline-editor {
		padding-top: 0.3rem;
	}

	.pager-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
	}
</style>
