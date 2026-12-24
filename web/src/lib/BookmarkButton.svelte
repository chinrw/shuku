<script lang="ts">
	// LRR 的书签：一点把这本书加进或移出书签分类（服务端认出的“收藏”）。没有书签分类时不显示。
	import { ApiError, type Category } from '#lib/api.ts';
	import { toggleMember } from '#lib/categoryActions.ts';
	import Icon from '#lib/Icon.svelte';
	import { isMember, pending, pendingKey } from '#lib/membership.svelte.ts';

	let {
		archive,
		members,
		categories = $bindable(),
		bar = false
	}: {
		archive: number;
		/** 页面加载时这本书所在的静态分类，改过以后以 membership.svelte.ts 里的为准。 */
		members: number[];
		categories: Category[];
		/** 阅读器工具栏上不要边框，和旁边的图标按钮一样。 */
		bar?: boolean;
	} = $props();

	let bookmark = $derived(categories.find((category) => category.bookmark));
	let marked = $derived(bookmark !== undefined && isMember(archive, bookmark.id, members));
	let error = $state('');

	async function toggle() {
		if (!bookmark) return;
		const target = archive;
		error = '';
		try {
			const list = await toggleMember(target, bookmark.id, members);
			if (list) categories = list;
		} catch (cause) {
			if (archive === target) error = cause instanceof ApiError ? cause.message : '网络错误';
		}
	}
</script>

{#if bookmark}
	<button
		class="bookmark"
		class:bar
		class:on={marked}
		aria-pressed={marked}
		aria-label={marked ? '已收藏，点一下取消' : '收藏'}
		title={error ? `没有保存：${error}` : marked ? '已收藏，点一下取消' : '收藏'}
		disabled={pending.has(pendingKey(archive, bookmark.id))}
		onclick={toggle}
	>
		<Icon name="bookmark" filled={marked} />
	</button>
{/if}

<style>
	.bookmark {
		display: inline-flex;
		flex: none;
		align-items: center;
		justify-content: center;
		width: 2.6rem;
		min-height: 2.25rem;
		padding: 0;
		border: 1px solid var(--chip-border, #6d7179);
		border-radius: var(--r-sm);
		background: transparent;
		color: inherit;
		cursor: pointer;
		transition:
			background-color 120ms ease,
			border-color 120ms ease,
			color 120ms ease;
	}

	@media (hover: hover) {
		.bookmark:hover:not(:disabled) {
			border-color: var(--link);
			color: var(--link);
		}

		.bookmark.bar:hover:not(:disabled) {
			border-color: transparent;
			background: var(--chip);
			color: var(--link);
		}
	}

	.bookmark.on {
		border-color: var(--accent, #3b97ea);
		color: var(--accent, #3b97ea);
	}

	.bookmark.bar {
		width: 2.25rem;
		border-color: transparent;
	}

	.bookmark.bar.on {
		border-color: transparent;
	}

	@media (hover: hover) {
		.bookmark.on:hover:not(:disabled) {
			border-color: var(--accent, #3b97ea);
			color: var(--accent, #3b97ea);
		}

		.bookmark.bar.on:hover:not(:disabled) {
			border-color: transparent;
			background: var(--chip);
			color: var(--accent, #3b97ea);
		}
	}

	.bookmark:disabled {
		border-color: var(--border);
		background: var(--chip);
		color: var(--faint);
		cursor: progress;
	}

	.bookmark.bar:disabled {
		border-color: transparent;
		background: transparent;
	}
</style>
