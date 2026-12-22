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
	import { clearLibraryCache } from '#lib/libraryCache.ts';
	import { membersOf } from '#lib/membership.svelte.ts';
	import Icon from '#lib/Icon.svelte';
	import MetadataFetcher from '#lib/MetadataFetcher.svelte';
	import PageGrid from '#lib/PageGrid.svelte';
	import { relatedQueries } from '#lib/related.ts';
	import RelatedRow from '#lib/RelatedRow.svelte';
	import { nextSeriesEntryLabel } from '#lib/series.ts';
	import { snapshotFromDetail } from '#lib/sources.ts';
	import TagTable from '#lib/TagTable.svelte';
	import { tagRows } from '#lib/tags.ts';

	let { data } = $props();
	let book = $derived(data.archive);
	let offline = $derived(offlineBookHref(book.id, book.title));
	let resumePage = $derived(book.progress?.page ?? 0);
	// 页面加载时这本书所在的分类，换到另一本书时跟着数据重置。
	let members = $derived(book.categories);
	// 抽屉、阅读器里改过的分类以 membership.svelte.ts 里记下的为准。
	let currentMembers = $derived(membersOf(book.id, members));
	let categoryList = $derived(data.categories);
	let memberCategories = $derived(
		categoryList.filter((category) => currentMembers.includes(category.id))
	);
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
		// 换了书就结束这次编辑；不清掉的话，回到原书时编辑框会带着旧的保存回调重新出现。
		if (from?.params?.id !== to?.params?.id) editing = null;
		// 书库的详情抽屉和阅读器的详情面板用 `?edit` 直接打开编辑。
		if (to?.url.searchParams.has('edit')) editing = { id: book.id };
	});

	function formatSize(bytes: number) {
		if (bytes >= 1 << 30) return `${(bytes / (1 << 30)).toFixed(1)} GiB`;
		if (bytes >= 1 << 20) return `${(bytes / (1 << 20)).toFixed(1)} MiB`;
		return `${Math.ceil(bytes / 1024)} KiB`;
	}
</script>

<svelte:head>
	<title>{book.title} · Shuku</title>
</svelte:head>

<nav class="back-nav">
	<a class="icon-button" href="/" onclick={(event) => navigateBack(event, '/')} aria-label="返回"><Icon name="back" /></a>
</nav>

<main class:has-editions={hasEditions}>
	{#if book.missing}
		<div class="cover"><img src="/missing-cover.webp" alt="文件缺失" width="512" height="768" /></div>
	{:else}
		<a class="cover" data-sveltekit-preload-data="off" href="/a/{book.id}/read" aria-label="阅读 {book.title}">
			<img src={book.cover_url} alt="" />
		</a>
	{/if}

	<section class="head">
		<h1 class="wrap-any">{book.title}</h1>
		<p class="meta">
			{book.page_count} 页 · {formatSize(book.file_size)}
			{#if book.series}<br />系列：<a href="/s/{book.series.id}">{book.series.name}</a>{/if}
			{#if book.progress}<br />读到第 {resumePage + 1} 页{/if}
			{#if memberCategories.length}
				<br />分类：{#each memberCategories as category, index (category.id)}{#if index}、{/if}<a
						href="/?c={category.id}">{category.name}</a
					>{/each}
			{/if}
		</p>
		{#if book.files && book.files.length > 1}
			<details class="locations wrap-any">
				<summary>文件位置（{book.files.length}）</summary>
				<ul>{#each book.files as file (file.path)}<li>{file.path}{file.missing ? '（路径已缺失）' : ''}</li>{/each}</ul>
			</details>
		{/if}
		<div class="actions">
			{#if !book.missing}
				{#if book.progress}
					<a class="btn primary" data-sveltekit-preload-data="off" href="/a/{book.id}/read">继续阅读</a>
					<a class="btn" href="/a/{book.id}/read?page=0">从头</a>
				{:else}
					<a class="btn primary" data-sveltekit-preload-data="off" href="/a/{book.id}/read">开始阅读</a>
				{/if}
				{#if book.series?.next != null}
					<a class="btn" data-sveltekit-preload-data="off" href="/a/{book.series.next}/read">{nextSeriesEntryLabel(book.series.unit)}</a>
				{/if}
				<a class="btn" href={downloadUrl(book.id)} download>下载</a>
				{#if offline}<a class="btn" href={offline}>保存到离线书架</a>{/if}
			{/if}
			{#if editing?.id !== book.id}
				<button class="btn" onclick={() => (editing = { id: book.id })}>编辑</button>
			{/if}
			<!-- 换书时重建，上一本的确认框和勾选不会带到这一本。 -->
			{#if !book.missing}
				{#key book.id}
					{@const target = book.id}
					<DeleteBook {book} ondeleted={() => deleted(target)} />
				{/key}
			{/if}
		</div>
	</section>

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

	{#if editing?.id === book.id}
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
			<PageGrid archive={book.id} pages={data.pages} current={book.progress ? resumePage : null} />
		</div>
	{/if}

	<div class="related">
		{#each relatedQueries(book.tags) as query (book.id + query.term)}
			<RelatedRow label={query.label} term={query.term} archive={book.id} />
		{/each}
		{#key book.id}<RelatedRow label="相似作品" archive={book.id} />{/key}
	</div>
</main>

<style>
	/* 手机上封面和标题并排，标签和摘要占满宽度；宽屏上封面固定在左列。 */
	main {
		display: grid;
		grid-template-columns: minmax(0, 38%) minmax(0, 1fr);
		grid-template-areas:
			'cover head'
			'missing missing'
			'categories categories'
			'tags tags'
			'summary summary'
			'sources sources'
			'pages pages'
			'related related';
		gap: 1rem;
		max-width: 64rem;
		margin: 0 auto;
		padding: 0.75rem 1rem 2rem;
	}

	main.has-editions {
		grid-template-areas:
			'cover head'
			'missing missing'
			'editions editions'
			'categories categories'
			'tags tags'
			'summary summary'
			'sources sources'
			'pages pages'
			'related related';
	}

	@media (min-width: 720px) {
		main {
			grid-template-columns: 280px minmax(0, 1fr);
			grid-template-rows: auto auto auto auto 1fr auto auto auto;
			grid-template-areas:
				'cover head'
				'cover missing'
				'cover categories'
				'cover tags'
				'cover summary'
				'sources sources'
				'pages pages'
				'related related';
			column-gap: 1.75rem;
		}

		main.has-editions {
			grid-template-rows: auto auto auto auto auto 1fr auto auto auto;
			grid-template-areas:
				'cover head'
				'cover missing'
				'cover editions'
				'cover categories'
				'cover tags'
				'cover summary'
				'sources sources'
				'pages pages'
				'related related';
		}
	}

	.cover {
		grid-area: cover;
	}

	.cover img {
		height: auto;
		width: 100%;
		border-radius: 8px;
		background: var(--chip);
	}

	.head {
		grid-area: head;
		min-width: 0;
	}

	h1 {
		margin: 0 0 0.5rem;
		font-size: 1.15rem;
		line-height: 1.4;
	}

	@media (min-width: 720px) {
		h1 {
			font-size: 1.4rem;
		}
	}

	.meta {
		margin: 0;
		color: var(--muted);
		font-size: 0.85rem;
		line-height: 1.6;
	}

	.locations {
		margin-bottom: 0.6rem;
	}

	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem;
		margin-top: 0.9rem;
	}

	.missing {
		grid-area: missing;
		display: grid;
		justify-items: start;
		gap: 0.5rem;
		padding: 0.75rem;
		border: 1px solid var(--danger);
		border-radius: 9px;
		font-size: 0.85rem;
		line-height: 1.6;
	}

	.missing p {
		margin: 0;
	}

	.missing .path {
		font-family: ui-monospace, monospace;
		overflow-wrap: anywhere;
	}

	.editions {
		grid-area: editions;
		min-width: 0;
	}

	.categories {
		grid-area: categories;
		min-width: 0;
	}

	.tags {
		grid-area: tags;
		min-width: 0;
	}

	.summary {
		grid-area: summary;
		line-height: 1.7;
	}

	.sources {
		grid-area: sources;
		min-width: 0;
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
