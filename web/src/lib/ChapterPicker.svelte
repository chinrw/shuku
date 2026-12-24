<script lang="ts">
	import type { Snippet } from 'svelte';
	import { tick, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import type { ArchiveItem, SeriesUnit } from '#lib/api.ts';
	import {
		buildChapterChunks,
		buildChapterEntries,
		CHAPTER_CHUNK_SIZE,
		CHAPTER_TOOLS_THRESHOLD,
		filterChapterEntries,
		findActiveChunkIndex,
		orderChapterEntries,
		sliceChapterChunk,
		type ChapterEntry,
		type ChapterSort
	} from '#lib/chapters.ts';
	import Icon from '#lib/Icon.svelte';
	import { seriesUnitWord } from '#lib/series.ts';

	let {
		seriesId,
		seriesName,
		unit = null,
		items,
		activeId = null,
		contained = false,
		onpick,
		toolbarExtra,
		renderItems
	}: {
		seriesId?: number;
		seriesName: string;
		unit?: SeriesUnit | null;
		items: ArchiveItem[];
		activeId?: number | null;
		contained?: boolean;
		onpick?: (event: Event, item: ArchiveItem) => void;
		toolbarExtra?: Snippet;
		renderItems?: Snippet<[ChapterEntry[]]>;
	} = $props();

	let lastScope = $state(untrack(() => seriesId));
	let query = $state('');
	let sort = $state<ChapterSort>('asc');
	let userChunk = $state<number | null>(null);
	let rangePillsEl = $state<HTMLElement>();
	let rootEl = $state<HTMLElement>();

	$effect.pre(() => {
		if (seriesId === lastScope) return;
		lastScope = seriesId;
		query = '';
		sort = 'asc';
		userChunk = null;
	});

	let unitWord = $derived(seriesUnitWord(unit));
	let showTools = $derived(items.length > CHAPTER_TOOLS_THRESHOLD);
	let entries = $derived(buildChapterEntries(seriesName, items));
	let ordered = $derived(orderChapterEntries(entries, sort));
	let filtering = $derived(query.trim().length > 0);
	let filtered = $derived(filtering ? filterChapterEntries(ordered, query) : ordered);
	let chunks = $derived(
		items.length > CHAPTER_CHUNK_SIZE ? buildChapterChunks(ordered, CHAPTER_CHUNK_SIZE) : []
	);
	let showRanges = $derived(chunks.length > 1 && !filtering);
	let activeChunkIndex = $derived(findActiveChunkIndex(ordered, activeId, CHAPTER_CHUNK_SIZE));
	let selectedChunk = $derived.by(() => {
		if (chunks.length === 0) return 0;
		const target = userChunk ?? (activeChunkIndex >= 0 ? activeChunkIndex : 0);
		return Math.min(Math.max(target, 0), chunks.length - 1);
	});
	let visibleEntries = $derived(
		filtering ? filtered : chunks.length > 1 ? sliceChapterChunk(ordered, chunks, selectedChunk) : ordered
	);
	let showLocateCurrent = $derived(
		showRanges && activeChunkIndex >= 0 && selectedChunk !== activeChunkIndex
	);

	function centerActivePill() {
		const box = rangePillsEl;
		if (!box) return;
		const pill = box.querySelector<HTMLElement>('.range-pill.active');
		if (!pill) return;
		const target = pill.offsetLeft - (box.clientWidth - pill.offsetWidth) / 2;
		box.scrollLeft = Math.max(0, target);
	}

	$effect(() => {
		if (!showRanges) return;
		void selectedChunk;
		void sort;
		tick().then(centerActivePill);
	});

	function setSort(next: ChapterSort) {
		if (next === sort) return;
		sort = next;
		userChunk = 0;
	}

	function locateCurrent() {
		userChunk = null;
		tick().then(() => {
			centerActivePill();
			rootEl?.querySelector<HTMLElement>('[aria-current="page"], .is-active')?.scrollIntoView({
				block: 'nearest',
				inline: 'nearest'
			});
		});
	}

	function submitJump(event: SubmitEvent) {
		event.preventDefault();
		const target = filtering ? (filtered[0] ?? null) : null;
		if (!target) return;
		if (onpick) {
			onpick(event, target.item);
		} else {
			void goto(`/a/${target.item.id}/read`);
		}
	}

	function handleInputKeydown(event: KeyboardEvent) {
		if (event.key === 'Escape' && query.length > 0) {
			event.preventDefault();
			event.stopPropagation();
			query = '';
		}
	}
</script>

<div class="chapter-picker" class:contained bind:this={rootEl}>
	{#if showTools}
		<div class="chapter-tools">
			<form class="chapter-search" onsubmit={submitJump}>
				<span class="search-icon" aria-hidden="true"><Icon name="search" size={15} /></span>
				<input
					type="text"
					class="input-box"
					class:has-clear={query.length > 0}
					bind:value={query}
					placeholder="跳到{unitWord}数或搜标题…"
					aria-label="跳到{unitWord}数或搜标题"
					inputmode="search"
					enterkeyhint="go"
					autocomplete="off"
					spellcheck="false"
					onkeydown={handleInputKeydown}
				/>
				{#if query.length > 0}
					<button
						type="button"
						class="clear-btn"
						onclick={() => (query = '')}
						aria-label="清除搜索"
					>
						<Icon name="close" size={14} />
					</button>
				{/if}
			</form>
			<div class="chapter-actions">
				<div class="segmented compact" role="group" aria-label="排序方式">
					<button
						type="button"
						class:on={sort === 'asc'}
						aria-pressed={sort === 'asc'}
						onclick={() => setSort('asc')}>正序</button
					>
					<button
						type="button"
						class:on={sort === 'desc'}
						aria-pressed={sort === 'desc'}
						onclick={() => setSort('desc')}>倒序</button
					>
				</div>
				{#if toolbarExtra}
					<span class="actions-divider" aria-hidden="true"></span>
					{@render toolbarExtra()}
				{/if}
			</div>
		</div>
	{/if}

	{#if showRanges}
		<div class="range-row">
			<div class="range-pills" role="group" aria-label="区间选择" bind:this={rangePillsEl}>
				{#each chunks as chunk (chunk.index)}
					{@const isSelected = chunk.index === selectedChunk}
					{@const hasCurrent = chunk.index === activeChunkIndex}
					<button
						type="button"
						class="range-pill tabular"
						class:active={isSelected}
						class:has-current={hasCurrent}
						aria-pressed={isSelected}
						title="{chunk.firstLabel} ～ {chunk.lastLabel}{hasCurrent ? '（包含当前）' : ''}"
						onclick={() => (userChunk = chunk.index)}
					>
						{#if hasCurrent}<span class="range-dot" aria-hidden="true"></span>{/if}
						<span>{chunk.label}</span>
					</button>
				{/each}
			</div>
			{#if showLocateCurrent}
				<button type="button" class="locate-btn" onclick={locateCurrent}>定位当前</button>
			{/if}
		</div>
	{/if}

	<div class="chapter-body">
		{#if filtering && visibleEntries.length === 0}
			<p class="empty-hint muted-sm">没有找到匹配的{unitWord}。</p>
		{:else if renderItems}
			{@render renderItems(visibleEntries)}
		{:else}
			<ol class="chapter-grid">
				{#each visibleEntries as entry (entry.item.id)}
					{@const item = entry.item}
					{@const isActive = item.id === activeId}
					{@const isFinished = Boolean(item.progress?.finished)}
					{@const inProgress = Boolean(
						item.progress && item.page_count > 0 && (!isFinished || item.progress.page + 1 < item.page_count)
					)}
					{@const progressPct =
						inProgress && item.progress
							? Math.min(100, Math.max(0, ((item.progress.page + 1) / item.page_count) * 100))
							: 0}
					<li>
						<a
							class="chapter-tile"
							class:active={isActive}
							class:finished={isFinished && !isActive && !inProgress}
							data-sveltekit-preload-data="off"
							href="/a/{item.id}/read"
							title={item.title}
							aria-current={isActive ? 'page' : undefined}
							onclick={onpick ? (event) => onpick(event, item) : undefined}
						>
							<span class="tile-label trunc tabular">{entry.label}</span>
							{#if isFinished && !isActive && !inProgress}
								<span class="tile-check" aria-hidden="true"><Icon name="check" size={11} /></span>
							{/if}
							{#if inProgress}
								<span class="tile-progress" style:width="{progressPct}%"></span>
							{/if}
						</a>
					</li>
				{/each}
			</ol>
		{/if}
	</div>
</div>

<style>
	.chapter-picker {
		display: flex;
		flex-direction: column;
		gap: 0.65rem;
		width: 100%;
		min-width: 0;
		container-type: inline-size;
	}

	.chapter-picker.contained {
		height: 100%;
		min-height: 0;
		gap: 0.55rem;
	}

	.chapter-body {
		min-width: 0;
	}

	.chapter-picker.contained .chapter-body {
		flex: 1 1 0;
		min-height: 0;
		overflow-y: auto;
	}

	.chapter-tools {
		flex: none;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem;
		min-width: 0;
	}

	.chapter-search {
		position: relative;
		flex: 1 1 11rem;
		min-width: 0;
		display: flex;
		align-items: center;
	}

	.search-icon {
		position: absolute;
		left: 0.55rem;
		display: inline-flex;
		color: var(--muted);
		pointer-events: none;
	}

	.chapter-search input {
		min-height: 2.25rem;
		padding: 0.35rem 0.6rem 0.35rem 2rem;
		font-size: 0.85rem;
	}

	.chapter-search input.has-clear {
		padding-right: 2.1rem;
	}

	.clear-btn {
		position: absolute;
		right: 0.25rem;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 1.75rem;
		height: 1.75rem;
		padding: 0;
		border: none;
		border-radius: 5px;
		background: transparent;
		color: var(--muted);
		cursor: pointer;
	}

	@media (hover: hover) {
		.clear-btn:hover {
			color: var(--fg);
			background: color-mix(in srgb, var(--fg) 10%, transparent);
		}
	}

	.chapter-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem 0.65rem;
		max-width: 100%;
	}

	.actions-divider {
		width: 1px;
		height: 1.25rem;
		background: var(--border);
		flex: none;
	}

	@container (max-width: 340px) {
		.actions-divider {
			display: none;
		}
	}

	.range-row {
		flex: none;
		display: flex;
		align-items: center;
		gap: 0.45rem;
		min-width: 0;
		max-width: 100%;
	}

	.range-pills {
		position: relative;
		display: flex;
		align-items: center;
		gap: 0.35rem;
		flex: 1 1 0;
		min-width: 0;
		overflow-x: auto;
		padding: 0.15rem 0.05rem 0.25rem;
		scrollbar-width: thin;
		-webkit-overflow-scrolling: touch;
	}

	.range-pill {
		flex: none;
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
		min-height: 2rem;
		padding: 0.25rem 0.65rem;
		border: 1px solid var(--border);
		border-radius: 999px;
		background: var(--surface);
		color: var(--fg);
		font-size: 0.8rem;
		line-height: 1.2;
		white-space: nowrap;
		cursor: pointer;
		transition:
			background-color 120ms ease,
			border-color 120ms ease,
			color 120ms ease;
	}

	.range-pill.has-current:not(.active) {
		border-color: color-mix(in srgb, var(--accent) 65%, var(--border));
	}

	.range-pill.active {
		border-color: var(--accent);
		background: var(--accent);
		color: var(--on-accent);
		font-weight: 600;
	}

	.range-dot {
		width: 0.38rem;
		height: 0.38rem;
		border-radius: 50%;
		background: var(--accent);
		flex: none;
	}

	.range-pill.active .range-dot {
		background: var(--on-accent);
	}

	.locate-btn {
		flex: none;
		min-height: 2rem;
		padding: 0.25rem 0.65rem;
		border: 1px solid var(--accent);
		border-radius: 999px;
		background: var(--surface);
		color: var(--fg);
		font-size: 0.78rem;
		font-weight: 500;
		line-height: 1.2;
		white-space: nowrap;
		cursor: pointer;
		transition:
			background-color 120ms ease,
			border-color 120ms ease;
	}

	@media (hover: hover) {
		.range-pill:not(.active):hover {
			border-color: var(--chip-border);
			color: var(--link);
		}

		.locate-btn:hover {
			background: color-mix(in srgb, var(--accent) 14%, var(--surface));
		}
	}

	@media (pointer: coarse) {
		.range-pill,
		.locate-btn {
			min-height: 2.25rem;
		}
	}

	.chapter-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(4.6rem, 100%), 1fr));
		gap: 0.4rem;
		margin: 0;
		padding: 0;
		list-style: none;
	}

	@container (min-width: 560px) {
		.chapter-grid {
			grid-template-columns: repeat(auto-fill, minmax(5.3rem, 1fr));
			gap: 0.45rem;
		}
	}

	.chapter-grid li {
		min-width: 0;
	}

	.chapter-tile {
		position: relative;
		display: flex;
		align-items: center;
		justify-content: center;
		width: 100%;
		min-width: 0;
		min-height: 2.5rem;
		padding: 0.35rem 0.4rem;
		border: 1px solid var(--border);
		border-radius: var(--r-sm);
		background: var(--surface);
		color: var(--fg);
		font-size: var(--fs-sm);
		font-weight: 500;
		line-height: 1.25;
		text-decoration: none;
		overflow: hidden;
		transition:
			background-color 120ms ease,
			border-color 120ms ease,
			color 120ms ease;
	}

	@media (pointer: coarse) {
		.chapter-tile {
			min-height: 2.75rem;
		}
	}

	.tile-label {
		min-width: 0;
		max-width: 100%;
	}

	.tile-check {
		position: absolute;
		top: 2px;
		right: 3px;
		display: inline-flex;
		color: var(--muted);
		pointer-events: none;
	}

	.chapter-tile.finished {
		background: color-mix(in srgb, var(--sunken) 55%, var(--surface));
		color: color-mix(in srgb, var(--fg) 75%, var(--muted));
		border-color: var(--border);
		font-weight: 400;
	}

	.chapter-tile.active {
		border-color: var(--accent);
		background: var(--accent);
		color: var(--on-accent);
		font-weight: 600;
	}

	@media (hover: hover) {
		.chapter-tile:not(.active):hover {
			border-color: var(--chip-border);
			color: var(--link);
		}

		.chapter-tile.finished:hover {
			color: var(--fg);
		}

		.chapter-tile.active:hover {
			border-color: color-mix(in srgb, var(--accent) 88%, var(--fg));
			background: color-mix(in srgb, var(--accent) 88%, var(--fg));
			color: var(--on-accent);
		}
	}

	.tile-progress {
		position: absolute;
		left: 0;
		bottom: 0;
		height: 3px;
		background: var(--accent);
		pointer-events: none;
	}

	.chapter-tile.active .tile-progress {
		background: color-mix(in srgb, var(--on-accent) 45%, transparent);
	}

	.empty-hint {
		margin: 0.5rem 0;
		text-align: center;
	}
</style>
