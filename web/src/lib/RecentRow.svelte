<script lang="ts">
	import type { ArchiveItem } from './api';
	import { editionBadgeOf, editionReadTarget } from './editions';
	import FinishedBadge from './FinishedBadge.svelte';
	import { effectiveProgress } from './finished.svelte';
	import Icon from './Icon.svelte';
	import { seriesEntryLabel } from './series';
	import { titleLang } from './tags';
	import { ago } from './time';

	// 点封面直接继续读。链接不带页码，阅读器自己读详情接口，避免在途的上报被旧链接盖过。
	// 单本和书库卡片一样：点封面接着读，点标题打开详情抽屉（ondetail）。
	// 按系列合并时：以作品名为主入口，点封面按系列续读规则接着读，点标题进入系列页。
	let {
		items,
		grouped = false,
		editionsGrouped = false,
		ondetail
	}: {
		items: ArchiveItem[];
		grouped?: boolean;
		editionsGrouped?: boolean;
		ondetail: (item: ArchiveItem) => void;
	} = $props();
	const now = Date.now();

	// 和 LRR 一样是横向轮播：触屏直接滑，电脑上两侧有按钮，每次翻过大半屏。
	let strip = $state<HTMLElement>();
	let atStart = $state(true);
	let atEnd = $state(true);

	function measure() {
		if (!strip) return;
		atStart = strip.scrollLeft <= 1;
		atEnd = strip.scrollLeft + strip.clientWidth >= strip.scrollWidth - 1;
	}

	function page(direction: 1 | -1) {
		strip?.scrollBy({ left: direction * strip.clientWidth * 0.8, behavior: 'smooth' });
	}

	// 宽度和本数变了，能不能往两边翻也跟着变。
	$effect(() => {
		void items.length;
		if (!strip) return;
		const observer = new ResizeObserver(measure);
		observer.observe(strip);
		return () => observer.disconnect();
	});
</script>

<section aria-labelledby="recent-heading">
	<h2 id="recent-heading">最近阅读</h2>
	<div class="carousel">
	<button class="nav prev" onclick={() => page(-1)} disabled={atStart} aria-label="往前">
		<Icon name="chevron-left" />
	</button>
	<div class="strip-row strip" bind:this={strip} onscroll={measure}>
		{#each items as item (grouped && item.series ? `s:${item.series.id}` : editionsGrouped && item.editions ? `e:${item.editions.group_id}` : item.id)}
			{@const series = grouped ? item.series : null}
			{@const editions = series ? null : editionBadgeOf(item, editionsGrouped)}
			{@const latestProgress = effectiveProgress(item.id, item.progress, item.page_count)}
			{@const target = editionReadTarget(item, series, editions)}
			{@const advancing = series !== null && item.resume !== undefined && item.resume.id !== item.id}
			{@const targetProgress =
				target.id === item.id
					? latestProgress
					: effectiveProgress(target.id, target.progress, target.page_count)}
			{@const readTime =
				latestProgress && targetProgress
					? Math.max(latestProgress.client_time, targetProgress.client_time)
					: (latestProgress?.client_time ?? targetProgress?.client_time)}
			{@const page = targetProgress?.page ?? 0}
			{@const targetLabel = series ? seriesEntryLabel(series.name, target.title) : null}
			{@const subLabel = series && targetLabel && targetLabel !== series.name ? targetLabel : null}
			{@const showFinished = series
				? !advancing &&
					Boolean(
						targetProgress?.finished &&
							target.page_count > 0 &&
							targetProgress.page + 1 >= target.page_count
					)
				: Boolean(targetProgress?.finished)}
			<div class="book">
				<a
					class="cover-box"
					data-sveltekit-preload-data="off"
					href="/a/{target.id}/read"
					aria-label="接着读 {series ? (subLabel ? `${series.name} ${subLabel}` : series.name) : item.title}"
				>
					<img src={target.cover_url} alt="" loading="lazy" />
					{#if showFinished}<FinishedBadge compact />{/if}
					{#if editions}<span class="badge-cover badge editions">{editions.count} 版</span>{/if}
					{#if target.page_count > 0 && (!series || targetProgress)}
						<span class="cover-progress" style:width="{((page + 1) / target.page_count) * 100}%"></span>
					{/if}
				</a>
				{#if series}
					<a class="title clamp-2" href="/s/{series.id}" title={series.name} lang={titleLang(series.name)}>{series.name}</a>
					{#if advancing && !targetProgress}
						<span class="meta trunc" title={target.title} lang={subLabel ? titleLang(subLabel) : undefined}>{subLabel ? `接着 ${subLabel}` : '接着读'}</span>
						{#if readTime !== undefined}
							<span class="meta">{ago(readTime, now)}</span>
						{/if}
					{:else}
						{#if subLabel}
							<span class="meta trunc" title={target.title} lang={titleLang(subLabel)}>{subLabel}</span>
						{/if}
						<span class="meta tabular">
							{page + 1}/{target.page_count}
							{#if readTime !== undefined}· {ago(readTime, now)}{/if}
						</span>
					{/if}
				{:else}
					<button class="btn-reset title clamp-2" title={item.title} lang={titleLang(item.title)} onclick={() => ondetail(item)}>{item.title}</button>
					<span class="meta tabular">
						{page + 1}/{target.page_count}
						{#if readTime !== undefined}· {ago(readTime, now)}{/if}
					</span>
				{/if}
			</div>
		{/each}
	</div>
	<button class="nav next" onclick={() => page(1)} disabled={atEnd} aria-label="往后">
		<Icon name="chevron-right" />
	</button>
	</div>
</section>

<style>
	section {
		--recent-w: 6.25rem;
		padding: 0.4rem 1rem 0.2rem;
	}

	@media (min-width: 600px) {
		section {
			--recent-w: 7.5rem;
		}
	}

	@media (min-width: 1024px) {
		section {
			--recent-w: 8.5rem;
			padding: 0.4rem 1.25rem 0.2rem;
		}
	}

	h2 {
		margin: 0 0 0.5rem;
		font-size: var(--fs-md);
	}

	.carousel {
		position: relative;
	}

	/* 按钮压在两端封面上，只给有鼠标的设备；到头的一侧隐藏。 */
	.nav {
		position: absolute;
		top: 0;
		z-index: 1;
		display: none;
		align-items: center;
		justify-content: center;
		width: 2.25rem;
		height: calc(var(--recent-w) * 7 / 5);
		border: none;
		background: color-mix(in srgb, var(--bg) 75%, transparent);
		color: var(--fg);
		cursor: pointer;
	}

	.nav.prev {
		left: 0;
		border-radius: var(--r-sm) 0 0 var(--r-sm);
	}

	.nav.next {
		right: 0;
		border-radius: 0 var(--r-sm) var(--r-sm) 0;
	}

	@media (hover: hover) {
		.nav {
			display: flex;
		}

		.nav:disabled {
			display: none;
		}
	}

	.strip {
		grid-auto-columns: var(--recent-w);
		gap: 0.65rem;
		padding-bottom: 0.5rem;
	}

	@media (min-width: 600px) {
		.strip {
			gap: 0.75rem;
		}
	}

	.book {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		min-width: 0;
		scroll-snap-align: start;
		text-decoration: none;
		font-size: var(--fs-xs);
		line-height: 1.3;
	}

	.book .cover-box {
		border: 1px solid transparent;
		transition: border-color 120ms ease;
	}

	@media (hover: hover) {
		.book .cover-box:hover {
			border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
		}

		.book .cover-box:hover img {
			filter: brightness(1.06);
		}
	}

	.title {
		text-align: left;
		text-decoration: none;
	}

	.meta {
		color: var(--muted);
		font-size: var(--fs-2xs);
	}

	@media (hover: hover) {
		.title:hover {
			color: var(--link);
		}
	}

	.badge.editions {
		top: 0.3rem;
		right: 0.3rem;
	}
</style>
