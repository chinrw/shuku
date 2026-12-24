<script lang="ts">
	import Icon from './Icon.svelte';
	import { pageNumbers } from './pages';

	// 书库的页码条，和 LRR 一样在列表上下各一条。
	let {
		page,
		pages,
		href
	}: { page: number; pages: number; href: (page: number) => string } = $props();
</script>

{#if pages > 1}
	<nav class="pager tabular" aria-label="翻页">
		{#if page > 1}
			<a class="chip-pill arrow" href={href(page - 1)} aria-label="上一页" title="上一页"
				><Icon name="chevron-left" size={16} /></a
			>
		{:else}
			<span class="chip-pill arrow off" aria-hidden="true"><Icon name="chevron-left" size={16} /></span>
		{/if}
		<span class="mobile-status" aria-current="page">第 {page} / {pages} 页</span>
		{#each pageNumbers(page, pages) as number, index (index)}
			{#if number === null}
				<span class="gap">…</span>
			{:else}
				<a
					class="chip-pill num"
					href={href(number)}
					aria-current={number === page ? 'page' : undefined}>{number}</a
				>
			{/if}
		{/each}
		{#if page < pages}
			<a class="chip-pill arrow" href={href(page + 1)} aria-label="下一页" title="下一页"
				><Icon name="chevron-right" size={16} /></a
			>
		{:else}
			<span class="chip-pill arrow off" aria-hidden="true"><Icon name="chevron-right" size={16} /></span>
		{/if}
	</nav>
{/if}

<style>
	.pager {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: center;
		gap: 0.3rem;
		margin: 0.75rem 1rem;
	}

	a,
	.gap,
	.off {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-width: 2rem;
		height: 2rem;
		padding: 0 0.4rem;
		border-radius: var(--r-sm);
		font-size: var(--fs-sm);
	}

	.mobile-status,
	.off {
		display: none;
	}

	@media (pointer: coarse) {
		a,
		.gap,
		.off {
			min-width: 2.5rem;
			height: 2.5rem;
		}
	}

	@media (max-width: 599px) {
		.num,
		.gap {
			display: none;
		}

		.mobile-status {
			display: inline-flex;
			align-items: center;
			padding: 0 0.5rem;
			color: var(--muted);
			font-size: var(--fs-sm);
		}

		.off {
			display: inline-flex;
			border-color: var(--border);
			background: var(--chip);
			color: var(--faint);
		}
	}

	@media (hover: hover) {
		a:hover {
			color: var(--link);
		}
	}

	a[aria-current='page'] {
		border-color: var(--fg);
		background: var(--fg);
		color: var(--bg);
	}

	.gap {
		color: var(--muted);
	}
</style>
