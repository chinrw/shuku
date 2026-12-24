<script lang="ts" module>
	import { SvelteMap } from 'svelte/reactivity';

	interface RowEntry {
		uid: number;
		order: number;
		hasTerm: boolean;
		idsKey: string;
	}

	let nextUid = 0;
	const rowGroups = new SvelteMap<string, RowEntry[]>();

	function upsertRow(scope: string, entry: RowEntry) {
		const list = rowGroups.get(scope) ?? [];
		const idx = list.findIndex((item) => item.uid === entry.uid);
		if (idx >= 0) {
			const existing = list[idx];
			if (
				existing.order === entry.order &&
				existing.hasTerm === entry.hasTerm &&
				existing.idsKey === entry.idsKey
			) {
				return;
			}
			const updated = list.slice();
			updated[idx] = entry;
			rowGroups.set(scope, updated);
		} else {
			rowGroups.set(scope, [...list, entry]);
		}
	}

	function removeRow(scope: string, uid: number) {
		const list = rowGroups.get(scope);
		if (!list) return;
		const next = list.filter((item) => item.uid !== uid);
		if (next.length === list.length) return;
		if (next.length === 0) rowGroups.delete(scope);
		else rowGroups.set(scope, next);
	}
</script>

<script lang="ts">
	import { untrack } from 'svelte';
	import { search, similar, type ArchiveItem } from './api';
	import { titleLang } from './tags';

	// 详情页底部给 archive 这本书的一排推荐，不含它自己。给 term 时是同一个标签下的
	// 其他本子，最新加入的在前，带“全部”链接；不给时是按标签相似度排的相似作品。
	const LIMIT = 13;

	// compact 用在阅读器详情面板底部：封面更小，给中间的页面缩略图多留地方。
	let {
		label,
		term,
		archive,
		compact = false,
		grid = false,
		hideHeading = false
	}: {
		label: string;
		term?: string;
		archive: number;
		compact?: boolean;
		/** 排成换行的网格而不是横向滑动的一排，阅读器详情面板在手机上的“相似”页用。 */
		grid?: boolean;
		/** 外层已经提供折叠标题（如阅读器面板底部）时隐藏自身 h2，并在空结果时展示简短提示。 */
		hideHeading?: boolean;
	} = $props();

	const uid = ++nextUid;
	let items = $state<ArchiveItem[] | null>(null);
	let total = $state(0);
	let failed = $state<string | null>(null);
	let stripEl = $state<HTMLElement>();
	let canScrollRight = $state(false);

	let scopeKey = $derived(`${archive}:${compact ? 'c' : grid ? 'g' : 's'}`);
	let idsKey = $derived(items && items.length > 0 ? items.map((item) => item.id).join(',') : '');
	let hasTerm = $derived(term !== undefined);

	$effect(() => {
		let cancelled = false;
		items = null;
		failed = null;
		const load =
			term === undefined
				? similar(fetch, archive, LIMIT).then((resultItems) => ({ items: resultItems, total: 0 }))
				: search(fetch, { q: term, sort: 'date', limit: LIMIT });
		load
			.then((result) => {
				if (cancelled) return;
				items = result.items.filter((item) => item.id !== archive).slice(0, LIMIT - 1);
				total = result.total;
			})
			.catch((error) => {
				if (!cancelled) failed = error instanceof Error ? error.message : String(error);
			});
		return () => {
			cancelled = true;
		};
	});

	$effect(() => {
		const scope = scopeKey;
		return () => {
			untrack(() => removeRow(scope, uid));
		};
	});

	$effect(() => {
		const scope = scopeKey;
		const key = idsKey;
		const termed = hasTerm;
		untrack(() => upsertRow(scope, { uid, order: uid, hasTerm: termed, idsKey: key }));
	});

	// Collapse duplicate rows (for example identical 1-book results across 作者 / 社团 rows).
	let isDuplicateRow = $derived.by(() => {
		if (!idsKey) return false;
		const siblings = rowGroups.get(scopeKey);
		if (!siblings) return false;
		const termed = hasTerm;
		const count = items?.length ?? 0;
		return siblings.some(
			(other) =>
				other.uid !== uid &&
				other.idsKey === idsKey &&
				(other.hasTerm === termed ? other.order < uid : other.hasTerm && count <= 2)
		);
	});

	function updateFade() {
		const el = stripEl;
		if (!el || grid) {
			canScrollRight = false;
			return;
		}
		canScrollRight = el.scrollWidth - el.clientWidth - el.scrollLeft > 2;
	}

	$effect(() => {
		const el = stripEl;
		void items;
		void grid;
		if (!el || grid) {
			canScrollRight = false;
			return;
		}
		updateFade();
		const observer = new ResizeObserver(updateFade);
		observer.observe(el);
		return () => observer.disconnect();
	});
</script>

{#if failed}
	<section>
		{#if !hideHeading}<h2>{label}</h2>{/if}
		<p class="error tight">加载失败：{failed}</p>
	</section>
{:else if items && items.length > 0 && !isDuplicateRow}
	<section class:compact class:grid>
		{#if !hideHeading}
			<h2>
				{label}
				{#if term !== undefined}
					<a class="all" href="/?q={encodeURIComponent(term)}&sort=date">全部 {total}</a>
				{/if}
			</h2>
		{/if}
		<div
			class="strip-row strip"
			class:fade-right={canScrollRight}
			bind:this={stripEl}
			onscroll={updateFade}
		>
			{#each items as item (item.id)}
				<div class="book">
					<a
						class="book-cover cover-box"
						data-sveltekit-preload-data="off"
						href="/a/{item.id}/read"
						aria-label="阅读 {item.title}"
					>
						<img src={item.cover_url} alt="" loading="lazy" decoding="async" />
					</a>
					<a
						class="book-title clamp-2"
						href="/a/{item.id}"
						lang={titleLang(item.title)}
						title={item.title}
					>
						{item.title}
					</a>
				</div>
			{/each}
		</div>
	</section>
{:else if hideHeading && items && items.length === 0}
	<p class="muted-sm tight">暂无相似作品。</p>
{/if}

<style>
	section {
		min-width: 0;
	}

	h2 {
		display: flex;
		align-items: baseline;
		gap: 0.75rem;
		margin: 0 0 0.6rem;
		font-size: var(--fs-md);
	}

	.all {
		margin-left: auto;
		font-size: var(--fs-xs);
		font-weight: normal;
		color: var(--link);
		text-decoration: none;
	}

	.all:hover {
		text-decoration: underline;
	}

	.strip.fade-right {
		mask-image: linear-gradient(to right, #000 92%, transparent);
		-webkit-mask-image: linear-gradient(to right, #000 92%, transparent);
	}

	.book {
		display: flex;
		flex-direction: column;
		min-width: 0;
		scroll-snap-align: start;
		font-size: var(--fs-xs);
		line-height: 1.3;
	}

	.book-cover {
		border: 1px solid transparent;
		border-radius: var(--r-sm);
		transition: border-color 120ms ease;
	}

	.book-cover img {
		border-radius: 0;
		background: var(--chip);
	}

	@media (hover: hover) {
		.book-cover:hover {
			border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
		}

		.book-cover:hover img {
			filter: brightness(1.06);
		}
	}

	.book-title {
		margin-top: 0.3rem;
		color: var(--fg);
		text-decoration: none;
	}

	@media (hover: hover) {
		.book-title:hover {
			color: var(--link);
		}
	}

	.compact .strip {
		grid-auto-columns: 4.25rem;
	}

	.grid .strip {
		grid-auto-flow: row;
		grid-template-columns: repeat(auto-fill, minmax(6.5rem, 1fr));
		overflow-x: visible;
	}

	.compact .book-title {
		-webkit-line-clamp: 1;
		line-clamp: 1;
		font-size: var(--fs-2xs);
	}

	/* 手机上封面小一些、标题一行，一屏能看到四本左右，整行也不会太高。 */
	@media (max-width: 599px) {
		h2 {
			margin-bottom: 0.4rem;
			font-size: var(--fs-sm);
		}

		.strip {
			grid-auto-columns: 5.25rem;
			gap: 0.5rem;
		}

		.compact .strip {
			grid-auto-columns: 4.25rem;
		}

		.book {
			font-size: var(--fs-2xs);
		}

		.book-title {
			-webkit-line-clamp: 1;
			line-clamp: 1;
			margin-top: 0.2rem;
		}
	}
</style>
