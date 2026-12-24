<script lang="ts">
	import Icon from './Icon.svelte';
	import { savedTagStore } from './savedTags.svelte';
	import { namespaceClass, type TagRow } from './tags';

	// LRR 的标签表：左列是命名空间，右列是可点的标签。compact 用在列表视图里。
	// saveable 时每个标签后面有书签图标，点一下收藏到书库的筛选行或取消。
	let {
		rows,
		compact = false,
		saveable = false
	}: { rows: TagRow[]; compact?: boolean; saveable?: boolean } = $props();

	const saved = savedTagStore();
	$effect(() => {
		if (saveable) saved.ensure();
	});
</script>

<dl class:compact>
	{#each rows as row (row.namespace)}
		<dt class={namespaceClass(row.namespace)}>{row.label}:</dt>
		<dd>
			{#each row.values as value, index (index)}
				<span class="item">
					{#if value.href === null}
						<span class="chip chip-pill trunc plain">{value.text}</span>
					{:else if value.external}
						<a class="chip chip-pill trunc" href={value.href} target="_blank" rel="noreferrer">{value.text}</a>
					{:else}
						<a class="chip chip-pill trunc" href={value.href}>{value.text}</a>
					{/if}
					{#if saveable && value.tag}
						{@const on = saved.has(value.tag)}
						<button
							class="save"
							class:on
							aria-pressed={on}
							aria-label={on ? `取消收藏标签 ${value.text}` : `收藏标签 ${value.text}`}
							title={saved.error ? `没有保存：${saved.error}` : on ? '已收藏，点一下取消' : '收藏这个标签'}
							disabled={saved.isPending(value.tag)}
							onclick={() => value.tag && saved.toggle(value.tag)}
						>
							<Icon name="bookmark" size={12} filled={on} />
						</button>
					{/if}
				</span>
			{/each}
		</dd>
	{/each}
</dl>

<style>
	dl {
		display: grid;
		grid-template-columns: max-content minmax(0, 1fr);
		gap: 0.35rem 0.6rem;
		margin: 0;
	}

	dt {
		padding-top: 0.2rem;
		font-size: var(--fs-xs);
		font-weight: 600;
		color: var(--muted);
	}

	dd {
		display: flex;
		flex-wrap: wrap;
		gap: 0.3rem;
		margin: 0;
		min-width: 0;
	}

	/* 标签和后面的收藏按钮一起换行，按钮不会单独掉到下一行开头。 */
	.item {
		display: inline-flex;
		align-items: center;
		max-width: 100%;
		min-width: 0;
	}

	/* LRR 的 div.gt：带边框的小块。 */
	.chip {
		min-width: 0;
		max-width: 100%;
		padding: 0.1rem 0.45rem;
		color: var(--fg);
		font-size: var(--fs-sm);
	}

	/* 收藏按钮紧跟在标签后面，平时淡一些，收藏了用强调色。 */
	.save {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		margin-left: 0.05rem;
		padding: 0.15rem;
		border: none;
		border-radius: var(--r-xs);
		background: transparent;
		color: var(--faint);
		cursor: pointer;
	}

	.save.on {
		color: var(--accent);
	}

	.save:disabled {
		color: var(--faint);
		cursor: default;
	}

	@media (hover: hover) {
		a.chip:hover {
			color: var(--link);
		}

		.save:hover:not(:disabled) {
			color: var(--accent);
		}
	}

	/* Desktop hover-capable devices keep unsaved bookmark toggles quiet until row hover/focus. */
	@media (hover: hover) and (pointer: fine) {
		.save:not(.on) {
			opacity: 0;
		}

		dt:hover + dd .save:not(.on),
		dd:hover .save:not(.on),
		dd:focus-within .save:not(.on),
		.item:hover .save:not(.on),
		.item:focus-within .save:not(.on) {
			opacity: 1;
		}
	}

	/* 手机上左边那列命名空间太占宽度：改成命名空间一行、标签在下面一行，用 --chip-border 分隔。 */
	@media (max-width: 599px) {
		dl:not(.compact) {
			grid-template-columns: minmax(0, 1fr);
			gap: 0.15rem;
		}

		dl:not(.compact) dt {
			margin-top: 0.35rem;
			padding-top: 0.45rem;
			border-top: 1px solid var(--chip-border);
			font-size: var(--fs-xs);
		}

		dl:not(.compact) dt:first-of-type {
			margin-top: 0;
			padding-top: 0;
			border-top: none;
		}
	}

	/* Coarse pointers get a >= 2.25rem tap target separated cleanly from the tag chip. */
	@media (pointer: coarse) {
		dd {
			gap: 0.35rem 0.45rem;
		}

		.item {
			gap: 0.25rem;
		}

		.save {
			min-width: 2.25rem;
			min-height: 2.25rem;
			margin-left: 0;
			padding: 0;
			border-radius: var(--r-sm);
		}
	}

	.chip.plain {
		border-color: transparent;
	}

	.compact {
		gap: 0.2rem 0.45rem;
	}

	.compact dt {
		padding-top: 0.1rem;
		font-size: var(--fs-2xs);
	}

	.compact .chip {
		padding: 0 0.35rem;
		font-size: var(--fs-xs);
	}
</style>
