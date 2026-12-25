<script lang="ts">
	// 书库页的批量操作栏：给选中的书或整个搜索结果加减标签、加进或移出静态分类、标记读完。
	import { onDestroy } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { ApiError, batch, type BatchSelection, type Category } from '#lib/api.ts';
	import { forgetFinished, noteFinished } from '#lib/finished.svelte.ts';
	import Icon from '#lib/Icon.svelte';
	import { fade, slide } from '#lib/motion.ts';

	let {
		selection,
		count,
		total,
		all = $bindable(),
		height = $bindable(0),
		categories,
		ondone,
		oncancel
	}: {
		selection: BatchSelection;
		/** 选中的本数；`all` 时是搜索结果的总数。 */
		count: number;
		total: number;
		all: boolean;
		height?: number;
		categories: Category[];
		/** 只有标签改动需要等待索引重建。 */
		ondone: (message: string, delayed: boolean) => void;
		oncancel: () => void;
	} = $props();

	const mobile = new MediaQuery('(max-width: 640px)');
	let sheetOpen = $state(false);
	$effect(() => {
		if (!mobile.current) sheetOpen = false;
	});

	let addTags = $state('');
	let removeTags = $state('');
	let addTo = $state('');
	let removeFrom = $state('');
	let finished = $state('');
	let busy = $state(false);
	let error = $state('');
	let active = true;
	onDestroy(() => {
		active = false;
	});
	let choices = $derived(categories.filter((category) => !category.dynamic && !category.duplicates));

	const split = (text: string) =>
		text
			.split(',')
			.map((tag) => tag.trim())
			.filter(Boolean);

	let pendingOps = $derived(
		(split(addTags).length > 0 ? 1 : 0) +
			(split(removeTags).length > 0 ? 1 : 0) +
			(addTo ? 1 : 0) +
			(removeFrom ? 1 : 0) +
			(finished ? 1 : 0)
	);

	let ready = $derived(count > 0 && pendingOps > 0);

	async function run(event: SubmitEvent) {
		event.preventDefault();
		if (!ready || busy) return;
		busy = true;
		error = '';
		// 请求期间输入框还能改，提交的内容和“改了标签没有”都在发出前定下来。
		const change = {
			add_tags: split(addTags),
			remove_tags: split(removeTags),
			add_to_category: addTo ? Number(addTo) : undefined,
			remove_from_category: removeFrom ? Number(removeFrom) : undefined,
			finished: finished ? finished === 'true' : undefined
		};
		const tags = change.add_tags.length > 0 || change.remove_tags.length > 0;
		// 请求期间还能改选，本地记的读完标记要按这次发出去的选择。
		const target = selection;
		try {
			const changed = await batch(target, change);
			// 按条件选的不知道具体是哪几本，以紧接着加载的列表为准。
			if (change.finished !== undefined) {
				if ('ids' in target) noteFinished(target.ids, change.finished);
				else forgetFinished();
			}
			if (active) {
				ondone(`改了 ${changed} 本${tags ? '，标签约 10 秒后出现在搜索结果里' : ''}`, tags);
			}
		} catch (cause) {
			if (active) error = cause instanceof ApiError ? cause.message : '网络错误';
		} finally {
			if (active) busy = false;
		}
	}
</script>

<svelte:window
	onkeydown={(event) => {
		if (event.key === 'Escape' && sheetOpen) {
			event.stopPropagation();
			sheetOpen = false;
		}
	}}
/>

{#snippet shelfOptions(placeholder: string)}
	<option value="">{placeholder}</option>
	{#each choices as category (category.id)}
		<option value={String(category.id)}>{category.name}</option>
	{/each}
{/snippet}

<form class="batch-form" onsubmit={run} aria-label="批量操作">
	{#if mobile.current}
		<div class="bar compact" bind:clientHeight={height}>
			<div class="compact-row">
				<strong class="selected-count tabular">已选 {count} 本</strong>
				<label class="all" title="全部 {total} 本搜索结果">
					<input type="checkbox" bind:checked={all} aria-label="全部 {total} 本搜索结果" />
					<span>全部结果</span>
				</label>
				<div class="actions">
					<button
						type="button"
						class="btn sm ops-trigger"
						class:has-ops={pendingOps > 0}
						aria-expanded={sheetOpen}
						onclick={() => (sheetOpen = true)}
					>
						操作{#if pendingOps}<span class="ops-count tabular">{pendingOps}</span>{/if}
					</button>
					<button type="button" class="btn-reset plain" disabled={busy} onclick={oncancel}>取消</button>
					<button type="submit" class="btn sm primary" disabled={!ready || busy}>
						{busy ? '正在改…' : '应用'}
					</button>
				</div>
			</div>
			{#if error && !sheetOpen}<p class="error tight" role="alert">{error}</p>{/if}
		</div>

		{#if sheetOpen}
			<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
			<div class="scrim-layer batch-scrim" onclick={() => (sheetOpen = false)} in:fade out:fade></div>
			<div
				class="sheet-box batch-sheet"
				role="dialog"
				aria-label="批量操作选项"
				in:slide={{ from: 'bottom' }}
				out:slide={{ from: 'bottom' }}
			>
				<div class="sheet-head">
					<h3 class="sheet-title tabular">批量操作 · 已选 {count} 本</h3>
					<button
						type="button"
						class="close"
						onclick={() => (sheetOpen = false)}
						aria-label="关闭操作面板"
					>
						<Icon name="close" size={18} />
					</button>
				</div>
				<div class="sheet-body">
					<label class="all sheet-all">
						<input type="checkbox" bind:checked={all} />
						<span>全部 {total} 本搜索结果</span>
					</label>
					<fieldset>
						<legend>标签调整</legend>
						<div class="pair">
							<label>
								添加
								<input class="input-box" bind:value={addTags} placeholder="逗号分隔" aria-label="加的标签" />
							</label>
							<label>
								移除
								<input class="input-box" bind:value={removeTags} placeholder="逗号分隔" aria-label="去掉的标签" />
							</label>
						</div>
					</fieldset>
					<fieldset>
						<legend>分类调整</legend>
						<div class="pair">
							<label>
								加入
								<select class="select-field" bind:value={addTo} aria-label="加入分类">
									{@render shelfOptions('不修改')}
								</select>
							</label>
							<label>
								移出
								<select class="select-field" bind:value={removeFrom} aria-label="移出分类">
									{@render shelfOptions('不修改')}
								</select>
							</label>
						</div>
					</fieldset>
					<fieldset>
						<legend>阅读状态</legend>
						<label>
							读完标记
							<select class="select-field" bind:value={finished} aria-label="读完标记">
								<option value="">不修改</option>
								<option value="true">标记读完</option>
								<option value="false">取消读完</option>
							</select>
						</label>
					</fieldset>
					{#if error}<p class="error tight" role="alert">{error}</p>{/if}
				</div>
				<div class="sheet-foot">
					<button type="button" class="btn-reset plain" disabled={busy} onclick={oncancel}>取消批量</button>
					<button type="submit" class="btn primary" disabled={!ready || busy}>
						{busy ? '正在改…' : `应用到 ${count} 本`}
					</button>
				</div>
			</div>
		{/if}
	{:else}
		<div class="bar desktop" bind:clientHeight={height}>
			<div class="fields">
				<input
					class="input-box"
					bind:value={addTags}
					placeholder="添加标签（逗号分隔）"
					aria-label="加的标签"
				/>
				<input
					class="input-box"
					bind:value={removeTags}
					placeholder="移除标签（逗号分隔）"
					aria-label="去掉的标签"
				/>
				<select class="select-field" bind:value={addTo} aria-label="加入分类">
					{@render shelfOptions('加入分类…')}
				</select>
				<select class="select-field" bind:value={removeFrom} aria-label="移出分类">
					{@render shelfOptions('移出分类…')}
				</select>
				<select class="select-field" bind:value={finished} aria-label="读完标记">
					<option value="">读完标记…</option>
					<option value="true">标记读完</option>
					<option value="false">取消读完</option>
				</select>
			</div>
			<div class="line scope">
				<strong class="tabular">已选 {count} 本</strong>
				<label class="all">
					<input type="checkbox" bind:checked={all} />
					<span>全部 {total} 本搜索结果</span>
				</label>
				<div class="actions">
					<button type="button" class="btn-reset plain" disabled={busy} onclick={oncancel}>取消</button>
					<button type="submit" class="btn primary" disabled={!ready || busy}>
						{busy ? '正在改…' : `应用到 ${count} 本`}
					</button>
				</div>
			</div>
			{#if error}<p class="error tight" role="alert">{error}</p>{/if}
		</div>
	{/if}
</form>

<style>
	.batch-form {
		display: contents;
	}

	.bar {
		position: fixed;
		inset: auto 0 0;
		z-index: 20;
		display: grid;
		gap: 0.5rem;
		max-height: 70dvh;
		overflow-y: auto;
		padding: 0.55rem 1rem;
		padding-bottom: max(0.55rem, env(safe-area-inset-bottom));
		border-top: 1px solid var(--chip-border);
		background: var(--raised);
		box-shadow: var(--shadow-pop);
	}

	/* 电脑上和书库内容（窗口的 90%）对齐。 */
	@media (min-width: 1024px) {
		.bar {
			padding-inline: calc(5% + 1.25rem);
		}
	}

	.bar.compact {
		gap: 0.35rem;
		padding: 0.5rem 0.75rem;
		padding-bottom: max(0.5rem, env(safe-area-inset-bottom));
	}

	.compact-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem 0.55rem;
		min-height: 2.35rem;
	}

	.selected-count {
		font-size: var(--fs-sm);
		white-space: nowrap;
	}

	.line {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem 0.75rem;
	}

	.all {
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		color: var(--muted);
		font-size: var(--fs-sm);
		white-space: nowrap;
		cursor: pointer;
	}

	.plain {
		padding: 0.35rem 0.4rem;
		color: var(--link);
		font-size: var(--fs-sm);
		white-space: nowrap;
	}

	.fields {
		display: grid;
		grid-template-columns: repeat(5, minmax(0, 1fr));
		gap: 0.5rem;
	}

	@media (max-width: 960px) {
		.fields {
			grid-template-columns: repeat(auto-fit, minmax(10.5rem, 1fr));
		}
	}

	.fields .input-box,
	.fields .select-field {
		width: 100%;
		min-width: 0;
		height: 2.25rem;
		font-size: var(--fs-sm);
	}

	.fields .input-box {
		padding: 0 0.6rem;
		background-color: var(--bg);
	}

	.fields .select-field {
		background-color: var(--bg);
	}

	.scope {
		border-top: 1px solid var(--chip-border);
		padding-top: 0.5rem;
	}

	.actions {
		display: flex;
		align-items: center;
		gap: 0.45rem;
		margin-left: auto;
	}

	.desktop .actions {
		gap: 0.75rem;
	}

	.ops-trigger {
		height: 2.25rem;
		padding: 0 0.65rem;
		background: var(--surface);
		border-color: var(--chip-border);
		white-space: nowrap;
	}

	.ops-trigger.has-ops {
		border-color: var(--accent);
	}

	.ops-count {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-width: 1.15rem;
		height: 1.15rem;
		padding: 0 0.25rem;
		border-radius: var(--r-pill);
		background: var(--accent);
		color: var(--on-accent);
		font-size: var(--fs-2xs);
		font-weight: 600;
	}

	.compact .primary {
		height: 2.25rem;
		padding: 0 0.75rem;
		white-space: nowrap;
	}

	.desktop .primary {
		height: 2.25rem;
		padding: 0 1rem;
		white-space: nowrap;
	}

	.batch-scrim {
		z-index: 21;
	}

	.batch-sheet {
		z-index: 22;
		max-height: 70dvh;
		padding-bottom: 0;
	}

	.sheet-title {
		margin: 0;
		font-size: var(--fs-md);
		font-weight: 600;
	}

	.sheet-body {
		display: grid;
		gap: 0.85rem;
		padding-bottom: 0.75rem;
	}

	.sheet-all {
		color: var(--fg);
	}

	fieldset {
		min-width: 0;
		margin: 0;
		padding: 0;
		border: none;
	}

	legend {
		margin-bottom: 0.4rem;
		font-size: var(--fs-sm);
		font-weight: 600;
	}

	.pair {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 0.5rem;
	}

	.sheet-body label:not(.all) {
		display: grid;
		gap: 0.25rem;
		color: var(--muted);
		font-size: var(--fs-xs);
	}

	.sheet-body .input-box,
	.sheet-body .select-field {
		width: 100%;
		height: 2.25rem;
		background-color: var(--bg);
		font-size: var(--fs-sm);
	}

	.sheet-body .input-box {
		padding: 0 0.6rem;
	}

	.batch-sheet .sheet-foot {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem;
		padding: 0.75rem 1rem max(0.75rem, env(safe-area-inset-bottom));
	}

	.batch-sheet .sheet-foot .primary {
		height: 2.4rem;
		padding: 0 1.1rem;
	}

	.error {
		font-size: var(--fs-sm);
		text-align: center;
	}
</style>
