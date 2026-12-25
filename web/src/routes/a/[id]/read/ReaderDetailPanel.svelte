<script lang="ts">
	import { onMount, tick, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import {
		downloadUrl,
		series,
		type ArchiveDetail,
		type Category,
		type PageInfo,
		type Progress,
		type Series
	} from '#lib/api.ts';
	import BookmarkButton from '#lib/BookmarkButton.svelte';
	import CategoryPicker from '#lib/CategoryPicker.svelte';
	import ChapterPicker from '#lib/ChapterPicker.svelte';
	import EditionSwitcher from '#lib/EditionSwitcher.svelte';
	import FinishedButton from '#lib/FinishedButton.svelte';
	import { effectiveProgress } from '#lib/finished.svelte.ts';
	import Icon from '#lib/Icon.svelte';
	import { navHistory, plainClick } from '#lib/navHistory.ts';
	import PageGrid from '#lib/PageGrid.svelte';
	import RelatedRow from '#lib/RelatedRow.svelte';
	import {
		nextSeriesEntryLabel,
		previousSeriesEntryLabel,
		seriesUnitWord
	} from '#lib/series.ts';
	import TagTable from '#lib/TagTable.svelte';
	import { tagRows } from '#lib/tags.ts';

	export type DetailTab = 'pages' | 'chapters' | 'info' | 'similar';
	export type OverviewView = 'pages' | 'chapters';

	let {
		book,
		pages,
		current,
		pageLabel,
		turnRtl,
		phoneReader,
		latestProgress,
		offline,
		categoryList = $bindable(),
		members,
		detailTab = $bindable(),
		overviewView = $bindable(),
		similarOpen = $bindable(),
		seriesToc = $bindable(),
		onclosepanel,
		onjump,
		onmarkfinished,
		onswitchvolume,
		onswitchedition
	}: {
		book: ArchiveDetail;
		pages: PageInfo[];
		current: number;
		pageLabel: string;
		turnRtl: boolean;
		phoneReader: boolean;
		latestProgress: Progress | null;
		offline: string | null;
		categoryList: Category[];
		members: number[];
		detailTab: DetailTab;
		overviewView: OverviewView;
		similarOpen: boolean;
		seriesToc: Series | null;
		onclosepanel: (then?: () => void) => void;
		onjump: (page: number) => void;
		onmarkfinished: (id: number, finished: boolean) => Promise<Progress | null>;
		onswitchvolume: (event: Event, targetId: number) => void;
		onswitchedition: (event: MouseEvent, targetId: number) => void;
	} = $props();

	let bookTagRows = $derived(tagRows(book));
	let bookTagCount = $derived(bookTagRows.reduce((sum, row) => sum + row.values.length, 0));
	let previousVolume = $derived(book.series?.previous ?? null);
	let nextVolume = $derived(book.series?.next ?? null);

	let detailPages = $state<HTMLElement>();
	let DETAIL_TABS = $derived<readonly [DetailTab, string][]>(
		book.series
			? [
					['pages', '页面'],
					['chapters', '目录'],
					['info', '信息'],
					['similar', '相似']
				]
			: [
					['pages', '页面'],
					['info', '信息'],
					['similar', '相似']
				]
	);

	function selectDetailTab(tab: DetailTab) {
		detailTab = tab;
		if (tab === 'pages' || tab === 'chapters') overviewView = tab;
	}

	function selectOverviewView(view: OverviewView) {
		overviewView = view;
		if (detailTab === 'pages' || detailTab === 'chapters') detailTab = view;
	}

	let showChapters = $derived(
		book.series !== null && (phoneReader ? detailTab === 'chapters' : overviewView === 'chapters')
	);

	let seriesTocStatus = $state<'idle' | 'loading' | 'loaded' | 'error'>(
		untrack(() => (seriesToc ? 'loaded' : 'idle'))
	);
	let seriesTocError = $state<string | null>(null);
	let seriesTocEpoch = $state(0);

	function retrySeriesToc() {
		seriesTocStatus = 'idle';
		seriesTocError = null;
		seriesTocEpoch += 1;
	}

	onMount(() => {
		const onOnline = () => {
			if (seriesTocStatus === 'error') retrySeriesToc();
		};
		window.addEventListener('online', onOnline);
		return () => window.removeEventListener('online', onOnline);
	});

	// Lazily load the full series directory once per reader instance when the user opens 目录.
	$effect(() => {
		void seriesTocEpoch;
		const seriesId = book.series?.id;
		if (!seriesId || !showChapters) return;
		if (untrack(() => seriesToc !== null)) {
			seriesTocStatus = 'loaded';
			return;
		}
		if (untrack(() => seriesTocStatus) !== 'idle') return;
		seriesTocStatus = 'loading';
		seriesTocError = null;
		let cancelled = false;
		series(fetch, seriesId).then(
			(loaded) => {
				if (cancelled) return;
				seriesToc = loaded;
				seriesTocStatus = 'loaded';
			},
			(error) => {
				if (cancelled) return;
				seriesTocError = error instanceof Error ? error.message : String(error);
				seriesTocStatus = 'error';
			}
		);
		return () => {
			cancelled = true;
			if (untrack(() => seriesTocStatus) === 'loading') seriesTocStatus = 'idle';
		};
	});

	let seriesItems = $derived(
		(seriesToc?.items ?? []).map((item) => {
			const progress = effectiveProgress(item.id, item.progress, item.page_count);
			return progress === item.progress ? item : { ...item, progress };
		})
	);
	let seriesFinished = $derived(seriesItems.filter((item) => item.progress?.finished).length);
	let seriesUnit = $derived(seriesUnitWord(seriesToc?.unit ?? book.series?.unit));

	// Keep the active page thumbnail or current chapter tile centered when opening or switching views.
	$effect(() => {
		void detailTab;
		void overviewView;
		void seriesTocStatus;
		if (!detailPages) return;
		const box = detailPages;
		tick().then(() =>
			box
				.querySelector('[aria-current="page"]')
				?.scrollIntoView({ block: 'center', inline: 'nearest' })
		);
	});

	function openSeriesToc(event: MouseEvent, seriesId: number) {
		if (!plainClick(event)) return;
		event.preventDefault();
		const target = `/s/${seriesId}`;
		if (navHistory.previousPathname() === target) {
			onclosepanel(() => history.back());
		} else {
			onclosepanel(() => {
				void goto(target);
			});
		}
	}

	function openOffline(event: MouseEvent, href: string) {
		if (!plainClick(event)) return;
		event.preventDefault();
		onclosepanel(() => {
			location.assign(href);
		});
	}
</script>

{#snippet edgeJump(
	toEnd: boolean,
	cls: string,
	homeLabel: string,
	homeText?: string,
	endText?: string
)}
	{@const isLast = toEnd !== turnRtl}
	{@const label = isLast ? '最后一页' : homeLabel}
	{@const visibleText = isLast ? (endText ?? '最后一页') : (homeText ?? homeLabel)}
	{@const target = isLast ? pages.length - 1 : 0}
	<button
		class={cls}
		onclick={() => onclosepanel(() => onjump(target))}
		aria-label={label}
	>
		{#if !toEnd}<Icon name="chevrons-left" size={16} />{/if}
		<span>{visibleText}</span>
		{#if toEnd}<Icon name="chevrons-right" size={16} />{/if}
	</button>
{/snippet}

<!-- 上面是标签和操作，下面是相似作品，都固定不动；中间的页面缩略图单独滚动。 -->
<div class="detail-tabs" role="tablist" aria-label="详情的内容">
	{#each DETAIL_TABS as [key, label] (key)}
		<button role="tab" aria-selected={detailTab === key} onclick={() => selectDetailTab(key)}>
			{label}
		</button>
	{/each}
</div>
<div class="detail-top">
	<div class="actions">
		<div class="action-group">
			<BookmarkButton archive={book.id} {members} bind:categories={categoryList} />
			<FinishedButton
				class="btn sm"
				archive={book.id}
				progress={latestProgress}
				save={onmarkfinished}
			/>
		</div>
		{#if pages.length > 0}
			<!-- 和工具栏两端的按钮一样按阅读方向：从右往左读时左边是最后一页。 -->
			<div class="action-group">
				{@render edgeJump(false, 'btn sm jump', '回到第一页', '首页', '尾页')}
				{@render edgeJump(true, 'btn sm jump', '回到第一页', '首页', '尾页')}
			</div>
		{/if}
		{#if book.series}
			{@const seriesId = book.series.id}
			<div class="action-group">
				<a class="btn sm" href="/s/{seriesId}" onclick={(event) => openSeriesToc(event, seriesId)}>
					查看目录
				</a>
				{#if !showChapters && previousVolume !== null}
					<a
						class="btn sm"
						data-sveltekit-preload-data="off"
						href="/a/{previousVolume}/read"
						onclick={(event) => onswitchvolume(event, previousVolume)}
					>
						{previousSeriesEntryLabel(book.series?.unit)}
					</a>
				{/if}
				{#if !showChapters && nextVolume !== null}
					<a
						class="btn sm"
						data-sveltekit-preload-data="off"
						href="/a/{nextVolume}/read"
						onclick={(event) => onswitchvolume(event, nextVolume)}
					>
						{nextSeriesEntryLabel(book.series?.unit)}
					</a>
				{/if}
			</div>
		{/if}
		<div class="action-group">
			<a class="btn sm" href="/a/{book.id}">相关作品</a>
			<a class="btn sm" href={downloadUrl(book.id)} download>下载</a>
			{#if offline}
				<a class="btn sm" href={offline} onclick={(event) => openOffline(event, offline)}>
					保存到离线书架
				</a>
			{/if}
			<a class="btn sm" href="/a/{book.id}?edit">编辑</a>
		</div>
	</div>
	{#if book.editions && book.editions.members.length >= 2}
		<EditionSwitcher
			editions={book.editions}
			currentId={book.id}
			mode="reader"
			onselect={(member, event) => onswitchedition(event, member.id)}
		/>
	{/if}
	{#if phoneReader}
		<CategoryPicker archive={book.id} bind:categories={categoryList} {members} />
		<TagTable rows={bookTagRows} saveable />
		{#if book.summary}<p class="summary">{book.summary}</p>{/if}
	{:else}
		<div class="meta-bar">
			<details class="meta-disclosure">
				<summary>
					{book.summary ? '标签与简介' : '标签'}（<span class="tabular">{bookTagCount}</span>）
				</summary>
				<div class="meta-disclosure-body">
					<TagTable rows={bookTagRows} saveable />
					{#if book.summary}<p class="summary">{book.summary}</p>{/if}
				</div>
			</details>
			<CategoryPicker archive={book.id} bind:categories={categoryList} {members} />
		</div>
	{/if}
</div>
{#if pages.length > 0}
	<div class="page-jumps">
		{@render edgeJump(false, 'btn sm jump', '回到第一页')}
		<span class="counter tabular">{pageLabel} / {pages.length}</span>
		{@render edgeJump(true, 'btn sm jump', '回到第一页')}
	</div>
{/if}
{#if book.series}
	<div class="overview-switch">
		<div class="segmented compact" role="group" aria-label="视图切换">
			<button
				type="button"
				class:on={overviewView === 'pages'}
				aria-pressed={overviewView === 'pages'}
				onclick={() => selectOverviewView('pages')}>页面</button
			>
			<button
				type="button"
				class:on={overviewView === 'chapters'}
				aria-pressed={overviewView === 'chapters'}
				onclick={() => selectOverviewView('chapters')}>目录</button
			>
		</div>
		{#if overviewView === 'chapters' && seriesTocStatus === 'loaded'}
			<span class="muted-sm tabular">
				共 {seriesItems.length} {seriesUnit}{#if seriesFinished}，读完 {seriesFinished} {seriesUnit}{/if}
			</span>
		{/if}
	</div>
{/if}
<div
	class="overview-pages"
	class:has-chapters={showChapters && book.series !== null}
	bind:this={detailPages}
>
	{#if showChapters && book.series}
		{#if previousVolume !== null || nextVolume !== null}
			{@const navUnit = seriesToc?.unit ?? book.series.unit}
			<nav class="chapter-quick-nav" aria-label="相邻{seriesUnit}">
				{#if previousVolume !== null}
					<a
						class="btn sm quick-nav-btn"
						data-sveltekit-preload-data="off"
						href="/a/{previousVolume}/read"
						onclick={(event) => onswitchvolume(event, previousVolume)}
					>
						<Icon name="chevron-left" size={16} />
						<span>{previousSeriesEntryLabel(navUnit)}</span>
					</a>
				{:else}
					<button type="button" class="btn sm quick-nav-btn" disabled>
						<Icon name="chevron-left" size={16} />
						<span>{previousSeriesEntryLabel(navUnit)}</span>
					</button>
				{/if}
				{#if nextVolume !== null}
					<a
						class="btn sm quick-nav-btn"
						data-sveltekit-preload-data="off"
						href="/a/{nextVolume}/read"
						onclick={(event) => onswitchvolume(event, nextVolume)}
					>
						<span>{nextSeriesEntryLabel(navUnit)}</span>
						<Icon name="chevron-right" size={16} />
					</a>
				{:else}
					<button type="button" class="btn sm quick-nav-btn" disabled>
						<span>{nextSeriesEntryLabel(navUnit)}</span>
						<Icon name="chevron-right" size={16} />
					</button>
				{/if}
			</nav>
		{/if}
		{#if seriesTocStatus === 'loaded' && seriesToc}
			<ChapterPicker
				seriesId={seriesToc.id}
				seriesName={seriesToc.name}
				unit={seriesToc.unit ?? book.series.unit}
				items={seriesItems}
				activeId={book.id}
				contained
				onpick={(event, item) => onswitchvolume(event, item.id)}
			/>
		{:else if seriesTocStatus === 'error'}
			<div class="toc-status" role="alert">
				<p class="error">目录加载失败：{seriesTocError}</p>
				<button type="button" class="btn sm" onclick={retrySeriesToc}>重试</button>
			</div>
		{:else}
			<div class="toc-status">
				<p class="muted-sm">正在加载目录…</p>
			</div>
		{/if}
	{:else}
		<PageGrid
			archive={book.id}
			{pages}
			{current}
			onpick={(page) => onclosepanel(() => onjump(page))}
		/>
	{/if}
</div>
{#if !phoneReader}
	<details class="detail-bottom" bind:open={similarOpen}>
		<summary>相似作品</summary>
		{#if similarOpen}
			<div class="detail-bottom-body">
				<RelatedRow label="相似作品" archive={book.id} compact hideHeading />
			</div>
		{/if}
	</details>
{:else if detailTab === 'similar'}
	<!-- 手机上“相似”那一页：同样的推荐排成网格，占满整页。 -->
	<div class="detail-similar">
		<RelatedRow label="相似作品" archive={book.id} grid />
	</div>
{/if}

<style>
	.counter {
		flex: none;
		padding: 0.3rem 0.4rem;
		border: none;
		border-radius: var(--r-sm);
		background: transparent;
		font-size: var(--fs-sm);
		font-weight: 500;
		color: var(--fg);
	}

	/* 宽屏合并视图中把头部控制在 32% 内，把垂直空间让给 PageGrid。 */
	.detail-top {
		flex: none;
		max-height: 32%;
		overflow-y: auto;
	}

	.detail-top :global(.picker) {
		margin-bottom: 0.5rem;
	}

	.meta-bar {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-start;
		gap: 0.45rem 0.6rem;
	}

	.meta-bar > :global(.picker) {
		margin-bottom: 0;
	}

	.meta-bar :global(.picker .toggle) {
		padding: 0.35rem 0.7rem;
		background: var(--surface);
		color: var(--fg);
		font-size: var(--fs-xs);
	}

	.meta-disclosure {
		min-width: 0;
		max-width: 100%;
	}

	.meta-disclosure[open] {
		flex: 1 0 100%;
		order: 3;
	}

	.meta-disclosure > summary {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
		padding: 0.35rem 0.7rem;
		border: 1px solid var(--border);
		border-radius: var(--r-sm);
		background: var(--surface);
		color: var(--fg);
		font-size: var(--fs-xs);
		cursor: pointer;
		user-select: none;
		transition: border-color 120ms ease;
	}

	@media (hover: hover) {
		.meta-disclosure > summary:hover {
			border-color: var(--chip-border);
		}
	}

	.meta-disclosure[open] > summary {
		border-color: var(--accent);
	}

	.meta-disclosure-body {
		margin-top: 0.55rem;
		padding: 0.65rem 0.75rem;
		border: 1px solid var(--chip-border);
		border-radius: var(--r-md);
		background: var(--surface);
	}

	.detail-bottom {
		flex: none;
		margin-top: 0.55rem;
		padding-top: 0.55rem;
		border-top: 1px solid var(--chip-border);
	}

	.detail-bottom > summary {
		color: var(--muted);
		font-size: var(--fs-xs);
		font-weight: 600;
		cursor: pointer;
		user-select: none;
	}

	@media (hover: hover) {
		.detail-bottom > summary:hover {
			color: var(--fg);
		}
	}

	.detail-bottom-body {
		margin-top: 0.5rem;
	}

	/* 宽屏上三块同时显示，没有分页标签，也不用窄屏页面页的首尾页栏。 */
	.detail-tabs,
	.page-jumps {
		display: none;
	}

	.overview-switch {
		flex: none;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.4rem 0.75rem;
		margin-top: 0.75rem;
	}

	.overview-pages {
		flex: 1 1 0;
		min-height: 5rem;
		margin-top: 0.75rem;
		overflow-y: auto;
	}

	.overview-pages.has-chapters {
		display: flex;
		flex-direction: column;
		gap: 0.55rem;
		min-height: 11rem;
		overflow: hidden;
	}

	.overview-pages.has-chapters > :global(.chapter-picker.contained) {
		flex: 1 1 0;
		height: auto;
		min-height: 0;
	}

	.chapter-quick-nav {
		flex: none;
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 0.45rem;
		width: 100%;
		min-width: 0;
	}

	.btn.quick-nav-btn {
		justify-content: center;
		width: 100%;
		min-width: 0;
		min-height: 2.25rem;
		padding: 0.35rem 0.6rem;
		background: var(--surface);
		color: var(--fg);
		font-weight: 500;
		white-space: nowrap;
		transition:
			background-color 120ms ease,
			border-color 120ms ease,
			color 120ms ease;
	}

	.btn.quick-nav-btn:disabled {
		background: var(--chip);
		border-color: var(--border);
		color: var(--faint);
		opacity: 1;
		font-weight: 400;
	}

	@media (hover: hover) {
		.btn.quick-nav-btn:not(:disabled):hover {
			border-color: var(--chip-border);
			color: var(--link);
		}
	}

	@media (pointer: coarse) {
		.btn.quick-nav-btn {
			min-height: 2.6rem;
		}
	}

	.overview-switch + .overview-pages {
		margin-top: 0.6rem;
	}

	.toc-status {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 0.6rem;
		padding: 1.5rem 0.5rem;
		text-align: center;
	}

	.toc-status p {
		margin: 0;
	}

	/* 手机上三块挤在一屏里每块都太小：改成多页标签，一次只显示一块，占满面板。 */
	@container reader (max-width: 599px) {
		.detail-tabs {
			display: flex;
			flex: none;
			gap: 0.25rem;
			margin-bottom: 0.75rem;
			padding: 0.2rem;
			border-radius: 8px;
			background: var(--sunken);
		}

		.detail-tabs button {
			flex: 1;
			min-width: 0;
			min-height: 2.25rem;
			padding: 0.4rem 0.2rem;
			border: none;
			border-radius: 6px;
			background: transparent;
			color: color-mix(in srgb, var(--fg) 78%, var(--muted));
			font: inherit;
			font-size: 0.85rem;
			white-space: nowrap;
			cursor: pointer;
			transition:
				background-color 120ms ease,
				color 120ms ease;
		}

		.detail-tabs button[aria-selected='true'] {
			background: var(--accent);
			color: var(--on-accent);
			font-weight: 600;
		}

		.overview-switch {
			display: none;
		}

		.page-jumps {
			display: flex;
			flex: none;
			align-items: center;
			justify-content: space-between;
			gap: 0.5rem;
			margin-bottom: 0.75rem;
		}

		:global(.panel[data-tab='pages']) .detail-top,
		:global(.panel[data-tab='chapters']) .detail-top,
		:global(.panel[data-tab='chapters']) .page-jumps,
		:global(.panel[data-tab='info']) .page-jumps,
		:global(.panel[data-tab='info']) .overview-pages,
		:global(.panel[data-tab='similar']) .page-jumps,
		:global(.panel[data-tab='similar']) .detail-top,
		:global(.panel[data-tab='similar']) .overview-pages {
			display: none;
		}

		:global(.panel[data-tab='info']) .detail-top,
		.detail-similar {
			display: block;
			flex: 1 1 0;
			max-height: none;
			min-height: 0;
			overflow-y: auto;
		}

		.overview-pages,
		.overview-switch + .overview-pages {
			margin-top: 0;
		}

		.overview-pages.has-chapters {
			min-height: 0;
		}
	}

	.actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.45rem 0.5rem;
		margin-bottom: 0.75rem;
	}

	.action-group {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
	}

	.action-group + .action-group {
		padding-left: 0.5rem;
		border-left: 1px solid var(--chip-border);
	}

	@container reader (max-width: 420px) {
		.action-group + .action-group {
			padding-left: 0;
			border-left: none;
		}
	}

	.actions .jump {
		padding: 0.4rem 0.6rem;
	}

	.page-jumps .jump {
		padding: 0.4rem 0.65rem;
	}

	.summary {
		margin: 0.75rem 0 0;
		line-height: 1.7;
		white-space: pre-wrap;
	}
</style>
