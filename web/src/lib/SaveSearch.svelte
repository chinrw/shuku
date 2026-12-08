<script lang="ts">
	import { tick } from 'svelte';
	import { ApiError, createCategory } from '#lib/api.ts';
	import Icon from '#lib/Icon.svelte';

	let { expression, oncreated }: { expression: string; oncreated?: () => void } = $props();
	const titleId = $props.id();
	let dialog: HTMLDialogElement;
	let openShelf = $state<HTMLAnchorElement>();
	let query = $state('');
	let name = $state('');
	let pinned = $state(false);
	let saving = $state(false);
	let error = $state('');
	let created = $state<number | null>(null);

	function open() {
		query = expression;
		name = '';
		pinned = false;
		error = '';
		created = null;
		dialog.showModal();
	}

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (saving || !name.trim() || !query.trim() || query !== expression) return;
		saving = true;
		error = '';
		try {
			const { id } = await createCategory(name.trim(), query, pinned);
			created = id;
		} catch (cause) {
			error = cause instanceof ApiError ? cause.message : '网络错误';
			return;
		} finally {
			saving = false;
		}
		oncreated?.();
		await tick();
		openShelf?.focus();
	}
</script>

<button type="button" class="btn xs trigger" onclick={open} aria-haspopup="dialog">
	<Icon name="bookmark" size={15} />存为书架
</button>

<dialog class="modal-dialog" bind:this={dialog} aria-labelledby={titleId} oncancel={(event) => saving && event.preventDefault()}>
	{#if created !== null}
		<h2 id={titleId}>书架已保存</h2>
		<p class="wrap-any" role="status">{name.trim()}</p>
		<div class="actions">
			<button class="btn xs" type="button" onclick={() => dialog.close()}>关闭</button>
			<a bind:this={openShelf} class="btn xs primary" href={'/?c=' + created}>打开书架</a>
		</div>
	{:else}
		<form onsubmit={save}>
			<h2 id={titleId}>保存为动态书架</h2>
			<div>
				<div class="muted-sm">只保存以下搜索表达式，不含页面上的筛选和排序。</div>
				<code class="wrap-any">{query}</code>
			</div>
			<label class="name">
				书架名称
				<input class="input-box" bind:value={name} required maxlength="100" disabled={saving} />
			</label>
			<label class="pin">
				<input type="checkbox" bind:checked={pinned} disabled={saving} />置顶书架
			</label>
			{#if query !== expression}
				<p class="wrap-any" role="status">搜索已改变，请关闭后重新打开。</p>
			{:else if error}
				<p class="error tight wrap-any" role="alert">没有保存：{error}</p>
			{/if}
			<div class="actions">
				<button class="btn xs" type="button" disabled={saving} onclick={() => dialog.close()}>取消</button>
				<button class="btn xs primary" disabled={saving || !name.trim() || query !== expression}>
					{saving ? '正在保存…' : '保存'}
				</button>
			</div>
		</form>
	{/if}
</dialog>

<style>
	.trigger { white-space: nowrap; }
	dialog { width: min(24rem, calc(100% - 2rem)); padding: 1.25rem; }
	form, .name { display: grid; gap: 0.4rem; }
	form { gap: 0.9rem; }
	h2 { margin: 0; font-size: 1.15rem; }
	code { display: block; margin-top: 0.35rem; white-space: pre-wrap; }
	.name input { padding: 0.55rem; border-radius: 5px; background: var(--surface); }
	.pin { display: flex; align-items: center; gap: 0.4rem; }
	.actions { display: flex; justify-content: flex-end; gap: 0.5rem; }
</style>
