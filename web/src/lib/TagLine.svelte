<script module lang="ts">
	// 一页共用一个观察器。每张卡只在第一次接近视口时补上着色，滚出后不反复拆建。
	const waiting = new WeakMap<Element, () => void>();
	let observer: IntersectionObserver | undefined;
</script>

<script lang="ts">
	import { untrack } from 'svelte';
	import type { TagGroup } from './api';
	import { namespaceClass, tagLine } from './tags';

	// LRR 卡片底部那一行：只显示标签值，按命名空间着色。
	let { groups, eager }: { groups: TagGroup[]; eager: boolean } = $props();
	let tags = $derived(tagLine(groups));
	let colored = $state(untrack(() => eager || typeof IntersectionObserver === 'undefined'));

	function observe(node: HTMLElement) {
		if (colored) return;
		observer ??= new IntersectionObserver((entries, observer) => {
			for (const { target, isIntersecting } of entries) {
				if (!isIntersecting) continue;
				waiting.get(target)?.();
				waiting.delete(target);
				observer.unobserve(target);
			}
		}, { rootMargin: '500px' });
		waiting.set(node, () => (colored = true));
		observer.observe(node);
		return {
			destroy() {
				if (waiting.delete(node)) observer?.unobserve(node);
			}
		};
	}
</script>

<span class="tagline clamp-2" use:observe>
	{#if colored || eager}
		{#each tags as tag, index (index)}<span class={namespaceClass(tag.namespace)}>{tag.text}</span
			>{#if index < tags.length - 1}<span class="comma">{', '}</span>{/if}{/each}
	{:else}
		{tags.map((tag) => tag.text).join(', ')}
	{/if}
</span>

<style>
	.tagline {
		font-size: 0.78rem;
		line-height: 1.35;
		color: var(--muted);
	}

	.comma {
		color: var(--faint);
	}
</style>
