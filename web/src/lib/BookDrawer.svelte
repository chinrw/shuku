<script lang="ts">
	import { offlineBookHref } from '#lib/nativeApp.ts';
	import { untrack } from 'svelte';
	import { archive as loadArchive, downloadUrl, type ArchiveDetail, type ArchiveItem, type Category } from '#lib/api.ts';
	import BookmarkButton from '#lib/BookmarkButton.svelte';
	import CategoryPicker from '#lib/CategoryPicker.svelte';
	import FinishedButton from '#lib/FinishedButton.svelte';
	import { effectiveProgress } from '#lib/finished.svelte.ts';
	import Icon from '#lib/Icon.svelte';
	import { fade, slide } from '#lib/motion.ts';
	import { artistQueries } from '#lib/related.ts';
	import RelatedRow from '#lib/RelatedRow.svelte';
	import TagTable from '#lib/TagTable.svelte';
	import { tagRows } from '#lib/tags.ts';

	// 书库里点标题，从右侧滑出这本书的详情。电脑上不加遮罩，
	// 抽屉开着也能点别的书换一本；手机上抽屉占满屏幕宽，点遮罩关闭。
	let {
		item,
		fetchedAt,
		categories = $bindable(),
		onclose
	}: { item: ArchiveItem; fetchedAt: number; categories: Category[]; onclose: () => void } = $props();

	// 关掉抽屉时父页面先把 item 置空再销毁这个组件，分类勾选的回调晚到时还会读归档 ID，
	// 所以下面都用最后显示的那一本。
	let lastItem = untrack(() => item);
	$effect.pre(() => {
		if (item) lastItem = item;
	});
	let book = $derived(item ?? lastItem);
	let bookId = $derived(book.id);

	// 文件是否缺失、当前分类和简介从详情接口读取。
	let detail = $state.raw<ArchiveDetail | null>(null);
	let detailError = $state('');
	// 换书或关掉抽屉后，晚到的回复丢掉；关掉后 item 已经不可用，回调里不能再读它。
	$effect(() => {
		const id = bookId;
		// 另一台设备开始阅读后，这本书可能已从“未读”列表消失，仍打开的抽屉也要重新取详情。
		void fetchedAt;
		let current = true;
		if (untrack(() => detail?.id) !== id) detail = null;
		detailError = '';
		loadArchive(fetch, id).then(
			(book) => {
				if (current) detail = book;
			},
			(error) => {
				if (current) detailError = error instanceof Error ? error.message : String(error);
			}
		);
		return () => {
			current = false;
		};
	});

	let missing = $derived(detail?.id === book.id && detail.missing);
	// 列表项的进度来自快照，可能比服务端旧，所以继续阅读的链接不带页码，由阅读器取最新进度。
	let latest = $derived(detail?.id === book.id ? detail : book);
	let progress = $derived(effectiveProgress(book.id, latest.progress, latest.page_count));

	// 窄屏用浏览器的模态焦点管理；宽屏直接展开，不抢焦点，也不挡书库。
	function present(dialog: HTMLDialogElement) {
		const wide = window.matchMedia('(min-width: 600px)');
		let opener: HTMLElement | null = null;
		function sync() {
			dialog.close();
			if (wide.matches) {
				opener = null;
				dialog.open = true;
			} else {
				opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
				dialog.showModal();
			}
		}
		sync();
		wide.addEventListener('change', sync);
		return {
			destroy() {
				wide.removeEventListener('change', sync);
				dialog.close();
				// Svelte 先让退场的元素失焦，浏览器这时可能已把焦点放回 body。
				if (document.activeElement === document.body) opener?.focus({ preventScroll: true });
			}
		};
	}

	function backdropClick(event: MouseEvent) {
		const dialog = event.currentTarget as HTMLDialogElement;
		if (event.target !== dialog) return;
		// 原生模态遮罩的点击由 dialog 接收，抽屉内侧的留白不能当成遮罩。
		if (event.clientX < dialog.getBoundingClientRect().left) onclose();
	}
</script>

<div class="scrim-layer scrim" aria-hidden="true" in:fade out:fade></div>
<dialog
	class="drawer"
	use:present
	aria-label="{book.title} 的详情"
	onclick={backdropClick}
	oncancel={(event) => { event.preventDefault(); onclose(); }}
	in:slide={{ from: 'right' }}
	out:slide={{ from: 'right' }}
>
	<div class="head">
		<button class="icon-button" onclick={onclose} aria-label="关闭详情"><Icon name="close" /></button>
	</div>
	<div class="book" data-sveltekit-preload-data="off">
		{#if missing}
			<div class="cover"><img class="cover-img" src="/missing-cover.webp" alt="文件缺失" /></div>
		{:else}
			<a class="cover" href="/a/{book.id}/read" aria-label="阅读 {book.title}">
				<img class="cover-img" src={book.cover_url} alt="" />
			</a>
		{/if}
		<div class="info">
			<h2 class="wrap-any">{book.title}</h2>
			<p class="meta">{latest.page_count} 页</p>
			{#if missing}
				<a href="/a/{book.id}">查看缺失记录</a>
			{:else}
				<a class="btn primary" href="/a/{book.id}/read">{progress ? '继续阅读' : '开始阅读'}</a>
				<div class="reading-links">
					{#if progress}<a href="/a/{book.id}/read?page=0">从头</a>{/if}
					<a href="/a/{book.id}/read?panel=detail">详情</a>
				</div>
			{/if}
		</div>
	</div>
	<div class="reading-state">
		<span class="meta">{progress ? `读到第 ${progress.page + 1} 页` : '还没开始阅读'}</span>
		{#key book.id}<FinishedButton class="btn-reset" archive={book.id} {progress} />{/key}
	</div>
	{#if detail?.id === book.id}
		<section class="section" aria-label="分类">
			<div class="section-head">
				<h3>分类</h3>
				<BookmarkButton archive={book.id} members={detail.categories} bind:categories />
			</div>
			<CategoryPicker archive={book.id} bind:categories members={detail.categories} />
		</section>
	{:else if detailError}
		<p class="error tight">分类和简介没有加载出来：{detailError}</p>
	{/if}
	<section class="section" aria-label="标签">
		<h3>标签</h3>
		<TagTable rows={tagRows(book)} saveable />
	</section>
	{#if detail?.id === book.id && detail.summary}<p class="summary wrap-any tight">{detail.summary}</p>{/if}
	<div class="secondary-actions">
		{#if !missing}
			<a href={downloadUrl(book.id)} download>下载</a>
			{@const offline = offlineBookHref(book.id, book.title)}
			{#if offline}<a href={offline}>保存到离线书架</a>{/if}
		{/if}
		<a href="/a/{book.id}?edit">编辑资料</a>
	</div>
	{#key book.id}
		{#each artistQueries(book.tags) as query (query.term)}
			<RelatedRow label={query.label} term={query.term} archive={book.id} />
		{/each}
		<RelatedRow label="相似作品" archive={book.id} />
	{/key}
</dialog>

<style>
	dialog::backdrop {
		background: transparent;
	}

	.drawer {
		position: fixed;
		top: 0;
		right: 0;
		bottom: 0;
		left: auto;
		margin: 0;
		height: 100%;
		max-height: none;
		max-width: none;
		border: 0;
		color: inherit;
		z-index: 20;
		display: flex;
		flex-direction: column;
		gap: 1rem;
		width: min(400px, 100%);
		overflow-y: auto;
		padding: 0 1.25rem 1.75rem;
		background: var(--raised);
		box-shadow: -16px 0 40px rgb(0 0 0 / 0.35);
	}

	@media (min-width: 600px) {
		.scrim {
			display: none;
		}
	}

	.head {
		position: sticky;
		top: 0;
		z-index: 2;
		flex: none;
		display: flex;
		justify-content: flex-end;
		margin: 0 -1.25rem;
		padding: max(0.75rem, env(safe-area-inset-top)) 1.25rem 0.35rem;
		background: var(--raised);
	}

	.book {
		display: flex;
		gap: 0.9rem;
	}

	.cover {
		flex: none;
		width: 100px;
	}

	.info {
		min-width: 0;
		flex: 1;
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}

	h2 {
		margin: 0;
		font-size: 1rem;
		line-height: 1.4;
	}

	.meta {
		margin: 0;
		color: var(--muted);
		font-size: 0.8rem;
		line-height: 1.6;
	}

	.reading-links,
	.secondary-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem 1rem;
	}

	.primary {
		justify-content: center;
		padding: 0.55rem 0.9rem;
		border-radius: 8px;
		white-space: nowrap;
		font-weight: 600;
	}

	.reading-links a,
	.secondary-actions a {
		display: inline-flex;
		align-items: center;
		min-height: 2rem;
		padding: 0.2rem 0;
		color: var(--muted);
		font-size: 0.85rem;
		text-decoration: none;
	}

	@media (pointer: coarse) {
		.reading-links a,
		.secondary-actions a {
			min-height: 2.25rem;
		}
	}

	.reading-links a:hover,
	.secondary-actions a:hover {
		color: var(--link);
	}

	.reading-state,
	.section-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
	}

	.reading-state :global(.finished-button) {
		padding: 0.35rem 0;
		color: var(--muted);
		font-size: 0.85rem;
	}

	.reading-state :global(.finished-button.on) {
		color: var(--accent);
	}

	.section {
		display: grid;
		gap: 0.75rem;
	}

	.section,
	.secondary-actions {
		padding-top: 1rem;
		border-top: 1px solid var(--border);
	}

	h3 {
		margin: 0;
		font-size: 0.85rem;
		font-weight: 600;
	}

	.summary {
		line-height: 1.7;
		white-space: pre-wrap;
	}

	.error {
		font-size: 0.85rem;
	}
</style>
