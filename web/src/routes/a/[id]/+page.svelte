<script lang="ts">
	import { offlineBookHref } from '#lib/nativeApp.ts';
	import { navigateBack } from '#lib/navHistory.ts';
	import { afterNavigate, goto, refreshAll } from '$app/navigation';
	import { onDestroy } from 'svelte';
	import { ApiError, deleteArchive, downloadUrl } from '#lib/api.ts';
	import ArchiveEditor from '#lib/ArchiveEditor.svelte';
	import ArchiveSources from '#lib/ArchiveSources.svelte';
	import CategoryPicker from '#lib/CategoryPicker.svelte';
	import DeleteBook from '#lib/DeleteBook.svelte';
	import EditionSwitcher from '#lib/EditionSwitcher.svelte';
	import type { EditionMutationEvent } from '#lib/editions.ts';
	import FinishedButton from '#lib/FinishedButton.svelte';
	import { effectiveProgress } from '#lib/finished.svelte.ts';
	import { bytes } from '#lib/format.ts';
	import { clearLibraryCache } from '#lib/libraryCache.ts';
	import Icon from '#lib/Icon.svelte';
	import MetadataFetcher from '#lib/MetadataFetcher.svelte';
	import PageGrid from '#lib/PageGrid.svelte';
	import { relatedQueries } from '#lib/related.ts';
	import RelatedRow from '#lib/RelatedRow.svelte';
	import { nextSeriesEntryLabel } from '#lib/series.ts';
	import { snapshotFromDetail } from '#lib/sources.ts';
	import TagTable from '#lib/TagTable.svelte';
	import { tagRows, titleLang } from '#lib/tags.ts';

	let { data } = $props();
	let book = $derived(data.archive);
	let offline = $derived(offlineBookHref(book.id, book.title));
	let latestProgress = $derived(effectiveProgress(book.id, book.progress, book.page_count));
	let resumePage = $derived(latestProgress?.page ?? 0);
	// 页面加载时这本书所在的分类，换到另一本书时跟着数据重置。
	let members = $derived(book.categories);
	let categoryList = $derived(data.categories);
	let sourceSnapshot = $derived(snapshotFromDetail(book));
	let sourcesExpandedByDefault = $derived(
		Boolean(
			book.source_conflict ||
				book.source_placeholder ||
				(book.source_records && book.source_records.length > 0)
		)
	);

	// 每次点开编辑是一个新对象，换到另一本书时编辑框自动收起。保存返回前可能已经
	// 换了书或重新点开过编辑，只收起发起保存的那一次。
	let editing = $state.raw<{ id: number } | null>(null);
	let isEditing = $derived(editing?.id === book.id);
	let deleting = $state(false);
	let deleteError = $state('');
	let mounted = true;
	onDestroy(() => (mounted = false));

	async function saved(session: { id: number }) {
		await refreshAll();
		if (editing === session) editing = null;
	}

	async function remove() {
		if (deleting || !confirm(`删除《${book.title}》的记录？阅读进度和分类也一起删除，不能恢复。`)) return;
		const target = book.id;
		deleting = true;
		deleteError = '';
		try {
			await deleteArchive(target);
			// 删除返回前已经去了别的页面时，不把人拽回书库。
			if (mounted && book.id === target) await goto('/', { replace: true, refreshAll: true });
		} catch (cause) {
			if (book.id === target) deleteError = cause instanceof ApiError ? cause.message : '网络错误';
		} finally {
			deleting = false;
		}
	}

	// 只删副本时留在详情页；整本删除后再回书库。
	async function deleted(target: number) {
		if (!mounted || book.id !== target) return;
		clearLibraryCache();
		if (book.files && book.files.length > 1) await refreshAll();
		else await goto('/', { replace: true, refreshAll: true });
	}

	async function handleEditionMutated(event: EditionMutationEvent) {
		const target = book.id;
		clearLibraryCache();
		if (!mounted || book.id !== target) return;
		if (event.kind === 'deleted' && event.deletedCurrent) {
			if (event.nextId !== null) {
				await goto(`/a/${event.nextId}`, { replace: true, refreshAll: true });
			} else {
				await goto('/', { replace: true, refreshAll: true });
			}
			return;
		}
		await refreshAll();
	}

	let hasEditions = $derived(Boolean(book.editions && book.editions.members.length >= 2));

	afterNavigate(({ from, to }) => {
		// 换了书就结束这次编辑并清掉上本书的删除报错；不清掉的话，回到原书或切换后状态会串页。
		if (from?.params?.id !== to?.params?.id) {
			editing = null;
			deleteError = '';
		}
		// 书库的详情抽屉和阅读器的详情面板用 `?edit` 直接打开编辑。
		if (to?.url.searchParams.has('edit')) editing = { id: book.id };
	});
</script>

<svelte:head>
	<title>{book.title} · Shuku</title>
</svelte:head>

<nav class="back-nav">
	<a class="icon-button" href="/" onclick={(event) => navigateBack(event, '/')} aria-label="返回"><Icon name="back" /></a>
</nav>

<main class:has-editions={hasEditions}>
	<div class="cover-col">
		{#if book.missing}
			<div class="cover"><img src="/missing-cover.webp" alt="文件缺失" width="512" height="768" /></div>
		{:else}
			<a class="cover" data-sveltekit-preload-data="off" href="/a/{book.id}/read" aria-label="阅读 {book.title}">
				<span class="cover-frame">
					<img src={book.cover_url} alt="" />
					{#if latestProgress && book.page_count > 0}
						<span
							class="cover-progress"
							style:width="{Math.min(100, ((resumePage + 1) / book.page_count) * 100)}%"
						></span>
					{/if}
				</span>
			</a>
		{/if}
	</div>

	<section class="head">
		<h1 class="wrap-any" lang={titleLang(book.title)}>{book.title}</h1>
		<p class="meta">
			<span class="tabular">{book.page_count} 页</span><wbr /><span class="meta-item tabular"><span class="sep" aria-hidden="true">·</span>{bytes(book.file_size)}</span>{#if latestProgress && book.page_count > 0}<wbr /><span class="meta-item tabular"><span class="sep" aria-hidden="true">·</span>{resumePage + 1} / {book.page_count} 页</span>{/if}
			{#if book.series}<br />系列：<a href="/s/{book.series.id}">{book.series.name}</a>{/if}
		</p>
		{#if book.files && book.files.length > 1}
			<details class="locations wrap-any">
				<summary>文件位置（{book.files.length}）</summary>
				<ul>{#each book.files as file (file.path)}<li>{file.path}{file.missing ? '（路径已缺失）' : ''}</li>{/each}</ul>
			</details>
		{/if}
	</section>

	<div class="actions">
		{#if !book.missing}
			{#if latestProgress}
				<a class="btn primary" data-sveltekit-preload-data="off" href="/a/{book.id}/read">继续阅读</a>
				<a class="btn" href="/a/{book.id}/read?page=0">从头</a>
			{:else}
				<a class="btn primary" data-sveltekit-preload-data="off" href="/a/{book.id}/read">开始阅读</a>
			{/if}
			{#if book.series?.next != null}
				<a class="btn" data-sveltekit-preload-data="off" href="/a/{book.series.next}/read">{nextSeriesEntryLabel(book.series.unit)}</a>
			{/if}
			{#key book.id}
				<FinishedButton class="btn" archive={book.id} progress={latestProgress} />
			{/key}
			<a class="btn" href={downloadUrl(book.id)} download>下载</a>
			{#if offline}<a class="btn" href={offline}>保存到离线书架</a>{/if}
		{/if}
		<button
			type="button"
			class="btn edit-toggle"
			class:on={isEditing}
			aria-pressed={isEditing}
			onclick={() => (editing = isEditing ? null : { id: book.id })}
		>
			{isEditing ? '编辑中' : '编辑'}
		</button>
	</div>

	{#if book.missing}
		<section class="missing" role="status">
			<p>文件已经不在内容目录里了：<span class="path">{book.path}</span></p>
			<p>文件改名或移动后，下次扫描会认出它并保留这条记录。确实删掉了的话，可以删除记录。</p>
			<button class="btn danger" disabled={deleting} onclick={remove}>删除这条记录</button>
			{#if deleteError}<p class="error" role="alert">没有删除：{deleteError}</p>{/if}
		</section>
	{/if}

	{#if book.editions && book.editions.members.length >= 2}
		<div class="editions">
			<EditionSwitcher
				editions={book.editions}
				currentId={book.id}
				mode="detail"
				onmutated={handleEditionMutated}
			/>
		</div>
	{/if}

	<div class="categories">
		<CategoryPicker archive={book.id} bind:categories={categoryList} {members} />
		<!-- 换书时重建，上一本填的画廊地址不会带到这一本。 -->
		{#key book.id}<MetadataFetcher archive={book.id} />{/key}
	</div>

	{#if isEditing && editing}
		{@const session = editing}
		<section class="tags">
			<ArchiveEditor {book} onsaved={() => saved(session)} oncancel={() => (editing = null)} />
		</section>
	{:else}
		<section class="tags surface-box">
			<TagTable rows={tagRows(book)} />
		</section>

		{#if book.summary}
			<section class="summary wrap-any"><p>{book.summary}</p></section>
		{/if}
	{/if}

	<div class="sources">
		{#key book.id}
			<ArchiveSources
				archiveId={book.id}
				initialSnapshot={sourceSnapshot}
				collapsible
				defaultOpen={sourcesExpandedByDefault}
				onApplied={async () => {
					await refreshAll();
				}}
			/>
		{/key}
	</div>

	{#if !book.missing && data.pages.length}
		<div class="pages">
			<PageGrid archive={book.id} pages={data.pages} current={latestProgress ? resumePage : null} />
		</div>
	{/if}

	<div class="related">
		{#each relatedQueries(book.tags) as query (book.id + query.term)}
			<RelatedRow label={query.label} term={query.term} archive={book.id} />
		{/each}
		{#key book.id}<RelatedRow label="相似作品" archive={book.id} />{/key}
	</div>

	{#if !book.missing}
		<section class="danger-zone surface-box" aria-label="文件操作">
			<div class="danger-copy">
				<h2>文件操作</h2>
				<p class="muted-sm tight">从书库移除此条目，并可选择同时删除磁盘上的源文件（不可撤销）。</p>
			</div>
			<!-- 换书时重建，上一本的确认框和勾选不会带到这一本。 -->
			{#key book.id}
				{@const target = book.id}
				<DeleteBook {book} ondeleted={() => deleted(target)} />
			{/key}
		</section>
	{/if}
</main>

<style>
	/* 手机上封面和标题并排，操作条占满两列；宽屏上封面吸顶固定在左列。 */
	main {
		display: grid;
		grid-template-columns: minmax(0, 38%) minmax(0, 1fr);
		grid-template-areas:
			'cover head'
			'actions actions'
			'missing missing'
			'categories categories'
			'tags tags'
			'summary summary'
			'sources sources'
			'pages pages'
			'related related'
			'danger danger';
		gap: 1rem;
		max-width: var(--w-page);
		margin: 0 auto;
		padding: 0.75rem 1rem 2rem;
	}

	main.has-editions {
		grid-template-areas:
			'cover head'
			'actions actions'
			'missing missing'
			'editions editions'
			'categories categories'
			'tags tags'
			'summary summary'
			'sources sources'
			'pages pages'
			'related related'
			'danger danger';
	}

	@media (min-width: 720px) {
		main {
			grid-template-columns: 280px minmax(0, 1fr);
			grid-template-rows: auto auto auto auto auto 1fr auto auto auto auto;
			grid-template-areas:
				'cover head'
				'cover actions'
				'cover missing'
				'cover categories'
				'cover tags'
				'cover summary'
				'sources sources'
				'pages pages'
				'related related'
				'danger danger';
			column-gap: 1.75rem;
		}

		main.has-editions {
			grid-template-rows: auto auto auto auto auto auto 1fr auto auto auto auto;
			grid-template-areas:
				'cover head'
				'cover actions'
				'cover missing'
				'cover editions'
				'cover categories'
				'cover tags'
				'cover summary'
				'sources sources'
				'pages pages'
				'related related'
				'danger danger';
		}
	}

	/* Wrap .cover so sticky positioning is bounded by the cover grid area instead of <main>. */
	.cover-col {
		grid-area: cover;
		align-self: stretch;
		min-width: 0;
	}

	.cover {
		display: block;
	}

	@media (min-width: 720px) {
		.cover {
			position: sticky;
			top: 1rem;
		}
	}

	.cover-frame {
		position: relative;
		display: block;
		overflow: hidden;
		border: 1px solid transparent;
		border-radius: var(--r-md);
		background: var(--chip);
		transition: border-color 120ms ease;
	}

	.cover img {
		display: block;
		height: auto;
		width: 100%;
		border-radius: var(--r-md);
		background: var(--chip);
	}

	.cover-frame img {
		border-radius: 0;
	}

	@media (hover: hover) {
		a.cover:hover .cover-frame {
			border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
		}

		a.cover:hover .cover-frame img {
			filter: brightness(1.06);
		}
	}

	.head {
		grid-area: head;
		min-width: 0;
	}

	h1 {
		margin: 0 0 0.5rem;
		font-size: var(--fs-lg);
		line-height: 1.4;
	}

	@media (min-width: 720px) {
		h1 {
			font-size: var(--fs-xl);
		}
	}

	.meta {
		margin: 0;
		color: var(--muted);
		font-size: var(--fs-sm);
		line-height: 1.65;
	}

	.meta-item {
		white-space: nowrap;
	}

	.meta a {
		color: var(--link);
		text-decoration: none;
	}

	.meta a:hover {
		text-decoration: underline;
	}

	.locations {
		margin-top: 0.45rem;
		font-size: var(--fs-xs);
		color: var(--muted);
	}

	.actions {
		grid-area: actions;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem;
		min-width: 0;
	}

	@media (max-width: 719px) {
		.actions {
			display: grid;
			grid-template-columns: repeat(3, minmax(0, 1fr));
		}

		.actions > :global(.btn) {
			justify-content: center;
			min-width: 0;
			padding-inline: 0.5rem;
		}

		.actions > .btn.primary {
			grid-column: 1 / -1;
		}

		.actions > .btn.primary:nth-last-child(5) {
			grid-column: span 2;
		}
	}

	.edit-toggle[aria-pressed='true'] {
		border-color: var(--accent);
		background: color-mix(in srgb, var(--accent) 12%, var(--surface));
		color: var(--fg);
		font-weight: 600;
	}

	@media (hover: hover) {
		.edit-toggle[aria-pressed='true']:hover:not(:disabled) {
			border-color: var(--accent);
			background: color-mix(in srgb, var(--accent) 18%, var(--surface));
			color: var(--fg);
		}
	}

	.missing {
		grid-area: missing;
		display: grid;
		justify-items: start;
		gap: 0.5rem;
		padding: 0.75rem;
		border: 1px solid var(--danger);
		border-radius: var(--r-md);
		font-size: var(--fs-sm);
		line-height: 1.6;
	}

	.missing p {
		margin: 0;
	}

	.missing .path {
		font-family: var(--font-mono);
		overflow-wrap: anywhere;
	}

	.editions {
		grid-area: editions;
		min-width: 0;
	}

	/* Keep CategoryPicker and MetadataFetcher triggers aligned on one row; expanded panels span full width below. */
	.categories {
		grid-area: categories;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem;
		min-width: 0;
	}

	.categories > :global(.picker),
	.categories > :global(.picker > .trigger-row),
	.categories > :global(.fetcher) {
		display: contents;
	}

	.categories > :global(.picker > .trigger-row > .toggle) {
		order: 1;
	}

	.categories > :global(.fetcher > .fetcher-toggle) {
		order: 2;
	}

	.categories > :global(.picker > .trigger-row > .selected-chips) {
		order: 3;
	}

	.categories > :global(.picker > .choices) {
		order: 4;
		flex: 1 0 100%;
		max-width: 100%;
	}

	.categories > :global(.fetcher > .panel) {
		order: 5;
		flex: 1 0 100%;
		margin-top: 0;
	}

	.categories :global(.picker .toggle) {
		padding: 0.4rem 0.8rem;
		background: var(--surface);
		color: var(--fg);
		font-size: var(--fs-sm);
	}

	.tags {
		grid-area: tags;
		min-width: 0;
	}

	.summary {
		grid-area: summary;
		line-height: 1.7;
		font-size: var(--fs-md);
	}

	.sources {
		grid-area: sources;
		min-width: 0;
	}

	.danger-zone {
		grid-area: danger;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem 1rem;
		min-width: 0;
		border: 1px solid color-mix(in srgb, var(--danger) 35%, var(--border));
	}

	.danger-copy {
		display: grid;
		gap: 0.2rem;
		min-width: 0;
		flex: 1 1 16rem;
	}

	.danger-copy h2 {
		margin: 0;
		font-size: var(--fs-sm);
		font-weight: 600;
		color: var(--fg);
	}

	.pages {
		grid-area: pages;
		min-width: 0;
		margin-top: 0.5rem;
	}

	.related {
		grid-area: related;
		display: grid;
		gap: 1.25rem;
		min-width: 0;
		margin-top: 0.5rem;
	}

	.summary p {
		margin: 0 0 0.5rem;
		white-space: pre-wrap;
	}
</style>
