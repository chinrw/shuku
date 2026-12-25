<script lang="ts">
	import {
		deleteMissing,
		duplicates,
		mergeDuplicates,
		issues,
		type DuplicateFile,
		type DuplicateGroup,
		type DuplicatesPage,
		type Issues
	} from '#lib/admin.ts';
	import { categories, search, type ArchiveItem } from '#lib/api.ts';
	import { bytes, clock, count } from '#lib/format.ts';
	import Icon from '#lib/Icon.svelte';
	import { titleLang } from '#lib/tags.ts';
	import { scrollCue } from '../scrollCue.ts';

	type Tab = 'failed' | 'broken' | 'unreadable' | 'missing' | 'duplicates';

	let data = $state<Issues | null>(null);
	let groups = $state<DuplicatesPage | null>(null);
	let dupLoading = $state(false);
	let dupLoadingMore = $state(false);
	let dupError = $state<string | null>(null);
	let tab = $state<Tab>('failed');
	let error = $state<string | null>(null);
	let loading = $state(false);
	let loadSeq = 0;
	let dupSeq = 0;
	let lrrSeq = 0;

	const DUP_PAGE = 100;
	// LRR 查重插件放进 DuplicateArchives 分类的书。分类里只有书没有分组，按标题排，
	// 同一部作品的几个版本挨在一起。几千本，分页取。
	const LRR_PAGE = 200;
	let lrrDuplicates = $state<{
		category: number | null;
		total: number;
		items: ArchiveItem[];
		next: number | null;
	} | null>(null);
	let lrrLoading = $state(false);
	let lrrError = $state<string | null>(null);

	async function loadDuplicates(append = false) {
		if (append && (dupLoading || dupLoadingMore || !groups?.more || !groups.next_cursor)) return;
		const seq = ++dupSeq;
		if (append) dupLoadingMore = true;
		else dupLoading = true;
		dupError = null;
		try {
			const cursor = append ? (groups?.next_cursor ?? undefined) : undefined;
			const page = await duplicates(DUP_PAGE, cursor);
			if (seq !== dupSeq) return;
			if (append && groups) {
				const seen = new Set(groups.groups.map((group) => group.hash));
				const added = page.groups.filter((group) => !seen.has(group.hash));
				groups = {
					...page,
					groups: [...groups.groups, ...added]
				};
			} else {
				groups = page;
			}
		} catch (cause) {
			if (seq !== dupSeq) return;
			dupError = cause instanceof Error ? cause.message : String(cause);
		} finally {
			if (seq === dupSeq) {
				dupLoading = false;
				dupLoadingMore = false;
			}
		}
	}

	async function loadLrrDuplicates(more = false) {
		if (more && lrrLoading) return;
		const seq = ++lrrSeq;
		lrrLoading = true;
		lrrError = null;
		try {
			let current = more ? lrrDuplicates : null;
			if (!current) {
				const category = (await categories(fetch)).find((shelf) => shelf.duplicates);
				if (seq !== lrrSeq) return;
				current = { category: category?.id ?? null, total: 0, items: [], next: null };
			}
			if (current.category !== null) {
				const result = await search(fetch, {
					q: '',
					sort: 'title',
					category: current.category,
					limit: LRR_PAGE,
					after: current.next ?? undefined
				});
				if (seq !== lrrSeq) return;
				current = {
					...current,
					total: result.total,
					items: [...current.items, ...result.items],
					next: result.next_after
				};
			}
			lrrDuplicates = current;
		} catch (cause) {
			if (seq !== lrrSeq) return;
			lrrError = cause instanceof Error ? cause.message : String(cause);
		} finally {
			if (seq === lrrSeq) lrrLoading = false;
		}
	}

	let deleting = $state(false);
	let deleteNote = $state('');

	async function remove(ids: number[]) {
		const what = ids.length === 1 ? '这条记录' : `这 ${count(ids.length)} 条记录`;
		if (deleting || !confirm(`删除${what}？阅读进度和分类也一起删除，不能恢复。`)) return;
		deleting = true;
		deleteNote = '';
		try {
			const result = await deleteMissing(ids);
			const kept = result.present.length;
			deleteNote = `删除了 ${count(result.deleted.length)} 条${kept ? `，${count(kept)} 条的文件又出现了，没有删` : ''}。`;
			await load();
		} catch (cause) {
			deleteNote = `没有删除：${cause instanceof Error ? cause.message : String(cause)}`;
		} finally {
			deleting = false;
		}
	}

	let merging = $state(false);
	let mergeNote = $state('');

	async function merge(keep: DuplicateFile, group: DuplicateGroup) {
		const others = [...new Set(group.files.map((f) => f.id))].filter((id) => id !== keep.id);
		if (merging || !confirm(`保留《${keep.title}》(#${keep.id})，将 ${others.map(id => '#'+id).join('、')} 并入？所有文件留在原处；标签和分类合并，进度取最近一次，旧链接转到保留的书。`)) return;
		merging = true;
		mergeNote = '';
		try {
			await mergeDuplicates(keep.id, others, group.hash);
			mergeNote = `已并入 #${keep.id}。`;
			await load();
		} catch (cause) {
			mergeNote = `没有合并：${cause instanceof Error ? cause.message : String(cause)}`;
		} finally {
			merging = false;
		}
	}

	async function load() {
		const seq = ++loadSeq;
		loading = true;
		error = null;
		try {
			const next = await issues();
			if (seq !== loadSeq) return;
			data = next;
			// 重复文件要全表分组，切到这一栏时才查。
			if (tab === 'duplicates') {
				await Promise.all([loadDuplicates(false), loadLrrDuplicates(false)]);
			}
		} catch (cause) {
			if (seq !== loadSeq) return;
			error = cause instanceof Error ? cause.message : String(cause);
		} finally {
			if (seq === loadSeq) loading = false;
		}
	}

	$effect(() => {
		void load();
		return () => {
			loadSeq += 1;
			dupSeq += 1;
			lrrSeq += 1;
		};
	});

	function pick(next: Tab) {
		tab = next;
		if (next === 'duplicates' && groups === null && !dupLoading) {
			void loadDuplicates(false);
			if (lrrDuplicates === null && !lrrLoading) void loadLrrDuplicates(false);
		}
	}

	const hints: Record<Tab, string> = {
		failed: '最近一次扫描读不了的文件和原因。修好文件后在任务页点“立即扫描”重试。',
		broken: '和 LRR 一样照样入库、但有几页读不出来的书（全是 0 的图、0 字节的文件、改了扩展名的别的文件）。坏页在阅读器里显示不出来。',
		unreadable: '没有读权限的子目录。里面已入库的记录不当作丢失。',
		missing:
			'库里有记录、内容目录里已经找不到的文件。改名或移动的文件扫描时会自动认回；确实删掉了的，可以在这里删除记录。',
		duplicates:
			'完整指纹相同的文件，每组列出全部路径，只统计已经算好指纹的书。下面另列 LRR 查重插件标记的疑似重复（迁移来的 DuplicateArchives 分类），它们不一定完全相同。'
	};

	let tabs = $derived<{ key: Tab; label: string; total: number | null }[]>([
		{ key: 'failed', label: '扫描失败', total: data?.failed.total ?? null },
		{ key: 'broken', label: '有坏页的书', total: data?.broken.total ?? null },
		{ key: 'unreadable', label: '读不了的目录', total: data?.unreadable.total ?? null },
		{ key: 'missing', label: '文件丢失', total: data?.missing.total ?? null },
		{ key: 'duplicates', label: '重复文件', total: groups?.total ?? null }
	]);

	function shown(listed: { total: number; items: unknown[] }) {
		return listed.total > listed.items.length
			? `只列出前 ${count(listed.items.length)} 条，共 ${count(listed.total)} 条`
			: '';
	}
</script>

<div class="adm-head">
	<h1>问题</h1>
	<span class="adm-sub">
		{#if data?.scanning}来自正在进行的扫描{:else if data?.finished_at}来自 {clock(data.finished_at)} 结束的扫描{:else}服务启动以来还没有扫描过{/if}
	</span>
	<button class="adm-button sm refresh" disabled={loading} onclick={load}>刷新</button>
</div>

<div class="adm-stack">
	<div class="adm-subtabs" role="tablist" aria-label="问题类型" use:scrollCue={tab}>
		{#each tabs as item (item.key)}
			<button
				class="adm-subtab"
				role="tab"
				aria-selected={tab === item.key}
				onclick={() => pick(item.key)}
			>
				{item.label}{#if item.total !== null}<span class="count">{count(item.total)}</span>{/if}
			</button>
		{/each}
	</div>
	<p class="adm-note">{hints[tab]}</p>
	{#if error}<p class="error">加载失败：{error}</p>{/if}

	{#if tab === 'missing' && deleteNote}
		<p class="adm-note" role="status">{deleteNote}</p>
	{:else if tab === 'duplicates' && mergeNote}
		<p class="adm-note" role="status">{mergeNote}</p>
	{/if}

	{#if data}
		{#snippet footer(listed: { total: number; items: unknown[] }, empty = '没有。')}
			{#if listed.items.length === 0}
				<p class="adm-empty empty-ok"><Icon name="check" size={15} /><span>{empty}</span></p>
			{/if}
			{#if shown(listed)}<p class="adm-empty">{shown(listed)}</p>{/if}
		{/snippet}
		<div class="adm-scroll" role="tabpanel">
			{#if tab === 'failed' || tab === 'unreadable'}
				{@const listed = data[tab]}
				<table class="adm-table">
					<thead><tr><th>{tab === 'failed' ? '路径' : '目录'}</th><th>原因</th></tr></thead>
					<tbody>
						{#each listed.items as item (item.path)}
							<tr><td class="adm-mono path-cell">{item.path}</td><td class="error">{item.error}</td></tr>
						{/each}
					</tbody>
				</table>
				{@render footer(listed)}
			{:else if tab === 'broken'}
				<table class="adm-table">
					<thead><tr><th>书</th><th>坏页</th></tr></thead>
					<tbody>
						{#each data.broken.items as item (item.id)}
							<tr>
								<td>
									<a href="/a/{item.id}" lang={titleLang(item.title)}>{item.title}</a>
									<div class="adm-mono path-cell">{item.path}</div>
								</td>
								<td class="adm-mono pages-cell">{item.pages.join('、')}</td>
							</tr>
						{/each}
					</tbody>
				</table>
				{@render footer(data.broken)}
			{:else if tab === 'missing'}
				{#if data.missing.items.length > 1 && !data.scanning}
					<div class="table-toolbar">
						<span class="adm-sub">共 {count(data.missing.total)} 条缺失记录</span>
						<button
							class="adm-button danger sm"
							disabled={deleting}
							onclick={() => remove(data!.missing.items.map((item) => item.id))}
						>
							删除列出的 {count(data.missing.items.length)} 条记录
						</button>
					</div>
				{/if}
				<table class="adm-table">
					<thead><tr><th>标题</th><th>原路径</th><th></th></tr></thead>
					<tbody>
						{#each data.missing.items as item (item.id)}
							<tr>
								<td>
									<a href="/a/{item.id}" lang={item.title ? titleLang(item.title) : undefined}>
										{item.title ?? `#${item.id}`}
									</a>
								</td>
								<td class="adm-mono path-cell">{item.path}</td>
								<td class="num">
									<button
										class="adm-button danger sm"
										disabled={deleting || data.scanning}
										onclick={() => remove([item.id])}>删除</button
									>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
				{@render footer(data.missing, '没有丢失的文件。')}

			{:else if groups}
				{#if dupError}<p class="error">重复文件加载失败：{dupError}</p>{/if}
				<table class="adm-table">
					<thead><tr><th>组</th><th>路径</th><th class="num">大小</th><th>书库记录</th></tr></thead>
					<tbody class="dups">
						{#each groups.groups as group, index (group.hash)}
							{@const firstId = group.files[0]?.id}
							{@const merged =
								group.files.length > 0 && group.files.every((file) => file.id === firstId)}
							{#each group.files as file, position (file.path)}
								<tr class:first={position === 0}>
									<td class="group-col">{position === 0 ? `第 ${index + 1} 组` : ''}</td>
									<td><a class="adm-mono path-cell" href="/a/{file.id}">{file.path}</a></td>
									<td class="num">{bytes(file.file_size)}</td>
									<td>{#if merged}同一本 #{file.id}{:else}<button class="adm-button sm" disabled={merging} onclick={() => merge(file, group)}>并入 #{file.id}</button>{/if}</td>
								</tr>
							{/each}
						{/each}
					</tbody>
				</table>
				{#if groups.groups.length === 0}
					<p class="adm-empty empty-ok"><Icon name="check" size={15} /><span>没有重复文件。</span></p>
				{/if}
				{#if groups.more && groups.next_cursor}
					<div class="more-wrap">
						<button
							class="adm-button sm"
							disabled={dupLoading || dupLoadingMore}
							onclick={() => loadDuplicates(true)}
						>
							{dupLoadingMore ? '加载中…' : '加载更多'}
						</button>
						<span class="adm-note">已列出 {count(groups.groups.length)} 组，共 {count(groups.total)} 组</span>
					</div>
				{:else if groups.total > groups.groups.length}
					<p class="adm-empty">只列出前 {count(groups.groups.length)} 组，共 {count(groups.total)} 组</p>
				{/if}

				<h2 class="lrr-head">
					LRR 标记的疑似重复{#if lrrDuplicates?.category != null}（{count(lrrDuplicates.total)} 本）{/if}
				</h2>
				{#if lrrError}
					<p class="adm-empty">没有加载出来：{lrrError}</p>
				{:else if lrrDuplicates === null}
					<p class="adm-empty">加载中…</p>
				{:else if lrrDuplicates.category === null}
					<p class="adm-empty">没有从 LRR 导入 DuplicateArchives 分类。</p>
				{:else}
					<table class="adm-table">
						<thead><tr><th>标题</th><th class="num">页数</th></tr></thead>
						<tbody>
							{#each lrrDuplicates.items as item (item.id)}
								<tr>
									<td><a href="/a/{item.id}" lang={titleLang(item.title)}>{item.title}</a></td>
									<td class="num">{item.page_count}</td>
								</tr>
							{/each}
						</tbody>
					</table>
					{#if lrrDuplicates.items.length === 0}
						<p class="adm-empty empty-ok"><Icon name="check" size={15} /><span>分类是空的。</span></p>
					{/if}
					{#if lrrDuplicates.next !== null}
						<div class="more-wrap">
							<button
								class="adm-button sm"
								disabled={lrrLoading}
								onclick={() => loadLrrDuplicates(true)}
							>
								{lrrLoading ? '加载中…' : `再列 ${LRR_PAGE} 本`}
							</button>
						</div>
					{/if}
				{/if}
			{:else if dupError}
				<p class="error">重复文件加载失败：{dupError}</p>
			{:else}
				<p class="adm-empty">加载中…</p>
			{/if}
		</div>
	{/if}
</div>

<style>
	.lrr-head {
		margin: 1.5rem 0 0.5rem;
		padding: 0 0.9rem;
		font-size: var(--fs-md);
	}

	.more-wrap {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
		padding: 0.75rem 0.9rem;
	}

	.table-toolbar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem 0.75rem;
		padding: 0.6rem 0.9rem;
		border-bottom: 1px solid var(--border);
	}

	.refresh {
		margin-left: auto;
	}

	.empty-ok {
		display: flex;
		align-items: center;
		gap: 0.4rem;
		margin: 0;
	}

	.empty-ok :global(svg) {
		flex: none;
		color: var(--group);
	}

	.pages-cell {
		overflow-wrap: break-word;
		word-break: normal;
		min-width: 7rem;
	}

	.path-cell {
		overflow-wrap: break-word;
	}

	.group-col {
		white-space: nowrap;
	}

	tbody.dups tr:not(.first) td {
		border-top-color: transparent;
	}

	a {
		text-decoration: none;
	}

	@media (hover: hover) {
		a:hover {
			color: var(--link);
		}
	}
</style>
