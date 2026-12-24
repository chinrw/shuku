<script lang="ts">
	import Icon from './Icon.svelte';

	// 封面左上角“读完”的角标，书库的卡片和最近阅读用。看的是读到过最后一页
	// （进度的 finished），重读到前面也还在。父元素要是定位元素。
	let { compact = false }: { compact?: boolean } = $props();
</script>

<span
	class="badge-cover finished"
	class:compact
	title={compact ? '已读完' : '读到过最后一页'}
	aria-label={compact ? '已读完' : undefined}
>
	<Icon name="check" size={12} />{#if !compact}读完{/if}
</span>

<style>
	.finished {
		top: 0.3rem;
		left: 0.3rem;
		padding: 0.06rem 0.36rem 0.06rem 0.25rem;
	}

	.finished.compact {
		justify-content: center;
		width: 1.25rem;
		height: 1.25rem;
		padding: 0;
		border-radius: var(--r-pill);
		box-shadow: 0 0 0 1.5px rgb(255 255 255 / 0.85);
	}
</style>
