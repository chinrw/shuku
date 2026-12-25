<script lang="ts">
	import { onDestroy } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { goto, refreshAll } from '$app/navigation';
	import { ApiError, deleteCategory, suggestTags, type Category, type TagCount } from '#lib/api.ts';
	import { refreshCategories } from '#lib/categoryActions.ts';
	import Icon from '#lib/Icon.svelte';
	import { clearLibraryCache } from '#lib/libraryCache.ts';
	import type { UrlFilter } from '#lib/libraryUrl.ts';
	import { savedTagStore } from '#lib/savedTags.svelte.ts';
	import { namespaceClass } from '#lib/tags.ts';

	let {
		categories,
		selectedCategory,
		selectedFilter,
		selectedTags,
		newCount,
		hideFinished,
		facetsExpanded = $bindable(false),
		editError = $bindable<string | null>(null),
		categoryHref,
		filterHref,
		tagHref,
		oncategorieschange,
		ontogglehidefinished
	}: {
		categories: Category[];
		selectedCategory: number | null;
		selectedFilter: UrlFilter | null;
		selectedTags: string[];
		newCount: number | null;
		hideFinished: boolean;
		facetsExpanded: boolean;
		editError: string | null;
		categoryHref: (id: number) => string;
		filterHref: (filter: UrlFilter) => string;
		tagHref: (tag: string) => string;
		oncategorieschange: (next: Category[]) => void;
		ontogglehidefinished: () => void;
	} = $props();

	const pinnedTags = savedTagStore();
	const PIN_SUGGEST_DELAY = 120;

	// 筛选行的编辑状态：分类和收藏的标签旁边出现 ×，还能输入标签直接收藏。
	let editing = $state(false);
	let newTag = $state('');
	let pinChoices = $state<TagCount[]>([]);
	let pinTimer: ReturnType<typeof setTimeout> | undefined;
	let pinRequest: AbortController | undefined;

	function clearPinSuggest() {
		clearTimeout(pinTimer);
		pinRequest?.abort();
		pinChoices = [];
	}

	function toggleEditing() {
		editing = !editing;
		if (!editing) {
			clearPinSuggest();
			newTag = '';
		}
	}

	onDestroy(clearPinSuggest);

	function splitTag(tag: string) {
		const colon = tag.indexOf(':');
		return colon < 0
			? { namespace: '', value: tag }
			: { namespace: tag.slice(0, colon), value: tag.slice(colon + 1) };
	}

	async function removeCategory(category: Category) {
		const ok = confirm(
			`删除分类“${category.name}”？分类里的 ${category.count} 本书不会删除，只是不再属于这个分类。`
		);
		if (!ok) return;
		editError = null;
		try {
			await deleteCategory(category.id);
			oncategorieschange(
				await refreshCategories().catch(() =>
					categories.filter((other) => other.id !== category.id)
				)
			);
			// 正在按这个分类筛选时回到不筛选。悬停时可能已经预加载了删除前的数据，
			// 换完地址再让 load 重新跑一遍，分类列表和结果都以删除后的为准。
			if (selectedCategory === category.id) await goto(categoryHref(category.id));
			clearLibraryCache();
			await refreshAll();
		} catch (cause) {
			editError = `没有删除：${cause instanceof ApiError ? cause.message : String(cause)}`;
		}
	}

	function suggestPinned() {
		clearPinSuggest();
		const prefix = newTag.trim();
		if (!prefix) return;
		const abort = new AbortController();
		pinRequest = abort;
		pinTimer = setTimeout(async () => {
			try {
				pinChoices = await suggestTags(prefix, abort.signal, 8);
			} catch (cause) {
				if (!(cause instanceof DOMException && cause.name === 'AbortError')) pinChoices = [];
			}
		}, PIN_SUGGEST_DELAY);
	}

	function pinTag(tag: string) {
		if (!pinnedTags.has(tag)) pinnedTags.toggle(tag);
		newTag = '';
		clearPinSuggest();
	}

	// 选中后又取消收藏的标签也照样显示，免得筛选着却看不到、取消不了。
	let tagButtons = $derived([
		...pinnedTags.tags,
		...selectedTags.filter((tag) => !pinnedTags.has(tag))
	]);

	// LRR 查重插件标记的疑似重复是待处理的问题，放在控制台里，不当书架显示。
	let shelves = $derived(categories.filter((category) => !category.duplicates));

	// 手机只在选项多时收起：当前条件和最前两个置顶分类不用展开就能点。
	const phone = new MediaQuery('(max-width: 599px)');
	let compactFacets = $derived(phone.current && shelves.length + tagButtons.length > 3);
	let mainShelves = $derived(
		compactFacets
			? shelves.filter((category, i) => category.id === selectedCategory || (category.pinned && i < 2))
			: shelves
	);
	let moreShelves = $derived(
		compactFacets ? shelves.filter((category) => !mainShelves.includes(category)) : []
	);
	let mainTags = $derived(
		compactFacets ? tagButtons.filter((tag) => selectedTags.includes(tag)) : tagButtons
	);
	let moreTags = $derived(compactFacets ? tagButtons.filter((tag) => !selectedTags.includes(tag)) : []);
</script>

{#snippet facetOptions(items: Category[], tags: string[])}
	{#each items as category (category.id)}
		<span class="item">
			<a
				href={categoryHref(category.id)}
				aria-current={selectedCategory === category.id ? 'true' : undefined}
				title={category.dynamic ? '动态分类' : undefined}
			>
				{#if category.bookmark}<Icon name="bookmark" size={13} filled />{/if}
				<span>{category.name}</span>
				<span class="count tabular">{category.count}</span>
			</a>
			{#if editing}
				<button class="remove" aria-label="删除分类 {category.name}" onclick={() => removeCategory(category)}
					><Icon name="close" size={14} /></button
				>
			{/if}
		</span>
	{/each}
	{#each tags as tag (tag)}
		<span class="item">
			<a
				class={namespaceClass(splitTag(tag).namespace)}
				href={tagHref(tag)}
				aria-current={selectedTags.includes(tag) ? 'true' : undefined}
				title="收藏的标签，可以同时选几个"
			>
				<Icon name="tag" size={13} />
				<span>{tag}</span>
			</a>
			{#if editing && pinnedTags.has(tag)}
				<button
					class="remove"
					aria-label="取消收藏标签 {tag}"
					disabled={pinnedTags.isPending(tag)}
					onclick={() => pinnedTags.toggle(tag)}><Icon name="close" size={14} /></button
				>
			{/if}
		</span>
	{/each}
{/snippet}

<nav class="facets" data-sveltekit-preload-data="off" aria-label="筛选和分类">
	<div class="facet-flow">
		<a href={filterHref('new')} aria-current={selectedFilter === 'new' ? 'true' : undefined}>
			<span class="dot" aria-hidden="true"></span>
			<span>新书</span>
			{#if newCount !== null}<span class="count tabular">{newCount}</span>{/if}
		</a>
		{@render facetOptions(mainShelves, mainTags)}
	</div>
	<span class="end">
		<button
			class="icon-facet"
			aria-pressed={editing}
			aria-label="编辑"
			title="删除分类、管理收藏的标签"
			onclick={toggleEditing}
		>
			<Icon name="edit" size={14} />
		</button>
		<button aria-pressed={hideFinished} onclick={ontogglehidefinished}>隐藏读完的</button>
	</span>
	{#if moreShelves.length || moreTags.length}
		<button
			class="facet-toggle"
			aria-expanded={facetsExpanded}
			aria-controls="more-facets"
			onclick={() => (facetsExpanded = !facetsExpanded)}
		>
			{facetsExpanded ? '收起筛选' : '全部筛选'}
			<span class="count tabular">{shelves.length + tagButtons.length}</span>
			<Icon name="chevron-right" size={13} />
		</button>
		<div class="more-facets" id="more-facets" hidden={!facetsExpanded}>
			{#if facetsExpanded}{@render facetOptions(moreShelves, moreTags)}{/if}
		</div>
	{/if}
</nav>
{#if editing}
	<!-- 输入时提示书库里已有的标签，选中就收藏，不用先打开一本书。 -->
	<form class="add-tag" onsubmit={(event) => event.preventDefault()}>
		<input
			class="input-box"
			bind:value={newTag}
			oninput={suggestPinned}
			onkeydown={(event) => {
				if (event.key === 'Escape') clearPinSuggest();
			}}
			onblur={() => clearPinSuggest()}
			placeholder="收藏标签…"
			aria-label="收藏标签"
			autocapitalize="off"
			autocomplete="off"
			spellcheck="false"
		/>
		{#if pinChoices.length > 0}
			<ul class="suggestions popover-box">
				{#each pinChoices as choice (choice.tag)}
					<li>
						<button
							class="btn-reset"
							type="button"
							onpointerdown={(event) => event.preventDefault()}
							onmousedown={(event) => event.preventDefault()}
							onclick={() => pinTag(choice.tag)}
						>
							<span class={namespaceClass(splitTag(choice.tag).namespace)}>{choice.tag}</span>
							<span class="count tabular">{choice.count}</span>
						</button>
					</li>
				{/each}
			</ul>
		{/if}
	</form>
{/if}

<style>
	.count {
		flex: none;
		color: var(--muted);
		font-size: var(--fs-xs);
	}

	/* 放不下时换行。手机上原来是一排横向滑动，最右边的“编辑”和“隐藏读完的”要滑到头才看得见。 */
	.facets {
		display: flex;
		flex-wrap: wrap;
		gap: 0.4rem 0.35rem;
		margin: 0.5rem 0 0;
		padding: 0 1rem 0.2rem;
	}

	.facets a,
	.facets button {
		flex: none;
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		padding: 0.15rem 0.55rem;
		border: 1px solid var(--chip-border);
		border-radius: var(--r-sm);
		background: var(--chip);
		color: inherit;
		font: inherit;
		font-size: var(--fs-xs);
		text-decoration: none;
		cursor: pointer;
		transition:
			background-color 120ms ease,
			border-color 120ms ease,
			color 120ms ease;
	}

	.facets .icon-facet {
		justify-content: center;
		min-width: 2rem;
		padding: 0.15rem 0.45rem;
	}

	@media (hover: hover) {
		.facets a:hover,
		.facets button:hover {
			color: var(--link);
		}
	}

	.facets a[aria-current='true'] {
		background: var(--fg);
		border-color: var(--fg);
		color: var(--bg);
	}

	.facets button[aria-pressed='true'] {
		background: var(--accent);
		border-color: var(--accent);
		color: var(--on-accent);
		font-weight: 600;
	}

	@media (hover: hover) {
		.facets button[aria-pressed='true']:hover {
			background: color-mix(in srgb, var(--accent) 88%, var(--fg));
			border-color: color-mix(in srgb, var(--accent) 88%, var(--fg));
			color: var(--on-accent);
		}
	}

	.facets a[aria-current='true'] .count {
		color: inherit;
		opacity: 0.8;
	}

	/* 编辑时分类和收藏的标签后面跟一个关闭图标。 */
	.facets .item {
		display: inline-flex;
		flex: 0 1 auto;
		align-items: center;
		gap: 0.15rem;
		min-width: 0;
		max-width: 100%;
	}

	/* 很长的分类名或标签不撑出屏幕：按钮最宽到一行，名字截断成省略号。 */
	.facets .item a {
		flex: 0 1 auto;
		min-width: 0;
	}

	.facets .item a > span:not(.count) {
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}

	.facets .remove {
		justify-content: center;
		min-width: 1.75rem;
		min-height: 1.75rem;
		padding: 0 0.35rem;
		border-color: transparent;
		background: transparent;
		color: var(--muted);
		line-height: 1;
	}

	@media (pointer: coarse) {
		.facets .remove {
			min-width: 2rem;
			min-height: 2rem;
		}
	}

	@media (hover: hover) {
		.facets .remove:hover {
			color: var(--danger);
		}
	}

	.add-tag {
		position: relative;
		width: min(20rem, calc(100% - 2rem));
		margin: 0.4rem 1rem 0;
	}

	.add-tag input {
		height: 2rem;
		padding: 0 0.6rem;
		background: var(--surface);
		color: var(--fg);
	}

	.suggestions {
		position: absolute;
		top: calc(100% + 4px);
		left: 0;
		right: 0;
		z-index: 3;
		margin: 0;
		padding: 0.25rem 0;
		list-style: none;
		color: var(--fg);
	}

	.add-tag .suggestions button {
		display: flex;
		justify-content: space-between;
		gap: 0.75rem;
		width: 100%;
		padding: 0.35rem 0.7rem;
		text-align: left;
	}

	.add-tag .suggestions button:hover {
		background: var(--surface);
	}

	@media (pointer: coarse) {
		.add-tag .suggestions button {
			min-height: 2.5rem;
			align-items: center;
			padding: 0.5rem 0.75rem;
		}
	}

	@media (min-width: 1024px) {
		.add-tag {
			margin: 0.4rem 1.25rem 0;
		}
	}

	/* “新书”的图标，和卡片上“新”角标同色。 */
	.facets .dot {
		width: 0.5rem;
		height: 0.5rem;
		border-radius: var(--r-pill);
		background: var(--new);
	}

	.facets .end {
		display: inline-flex;
		flex: none;
		align-items: center;
		gap: 0.4rem;
		margin-left: auto;
		padding-left: 0.4rem;
	}

	.more-facets:not([hidden]) {
		display: flex;
		flex: 1 1 100%;
		flex-wrap: wrap;
		gap: inherit;
		padding-top: 0.4rem;
		border-top: 1px solid var(--border);
	}

	.facet-toggle :global(svg) {
		transform: rotate(90deg);
	}

	.facet-toggle[aria-expanded='true'] :global(svg) {
		transform: rotate(-90deg);
	}

	@media (min-width: 600px) {
		.facets {
			display: grid;
			grid-template-columns: minmax(0, 1fr) auto;
			align-items: start;
			column-gap: 0.75rem;
		}

		.facet-flow {
			display: flex;
			flex-wrap: wrap;
			align-items: center;
			gap: 0.4rem 0.35rem;
			min-width: 0;
		}

		.facets .end {
			margin-left: 0;
			padding-left: 0;
		}
	}

	@media (max-width: 599px) {
		.facet-flow,
		.facets .end {
			display: contents;
		}

		.facets a,
		.facets button {
			min-height: 2rem;
		}

		.facets a[aria-current='true']::before {
			content: '✓';
		}
	}

	@media (min-width: 1024px) {
		.facets {
			margin: 0.5rem 0 0;
			padding: 0 1.25rem 0.2rem;
		}
	}
</style>
