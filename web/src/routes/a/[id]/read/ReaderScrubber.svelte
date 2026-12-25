<script lang="ts">
	import { onDestroy } from 'svelte';
	import type { PageInfo } from '#lib/api.ts';
	import {
		scrubKeyTarget,
		scrubPageFromPoint,
		scrubProgressPercent,
		scrubVisualPercent
	} from '#lib/readerScrub.ts';

	let {
		variant,
		pages,
		current,
		pageLabel,
		turnRtl,
		rotated,
		scrubPage = $bindable<number | null>(null),
		onjump
	}: {
		variant: 'top' | 'bar';
		pages: readonly PageInfo[];
		current: number;
		pageLabel: string;
		turnRtl: boolean;
		rotated: boolean;
		scrubPage: number | null;
		onjump: (page: number) => void;
	} = $props();

	let scrubThumbPage = $state<number | null>(null);
	let pointerId = $state<number | null>(null);
	let active = $derived(pointerId !== null);

	$effect(() => {
		const target = scrubPage;
		if (target === null) {
			scrubThumbPage = null;
			return;
		}
		// Wait for a brief pause before fetching the preview thumbnail so scrubbing never bursts LAN HTTP requests.
		const timer = setTimeout(() => {
			scrubThumbPage = target;
		}, 150);
		return () => clearTimeout(timer);
	});

	$effect(() => {
		void current;
		void rotated;
		void variant;
		pointerId = null;
		scrubPage = null;
	});

	onDestroy(() => {
		pointerId = null;
		scrubPage = null;
	});

	let activePage = $derived(scrubPage ?? current);
	let scrubberPct = $derived(scrubProgressPercent(activePage, pages.length));
	let thumbPercent = $derived(scrubVisualPercent(activePage, pages.length, turnRtl));
	let scrubPercent = $derived(scrubPage === null ? 50 : thumbPercent);

	function pointerTargetPage(event: PointerEvent, el: HTMLElement): number {
		return scrubPageFromPoint(event.clientX, event.clientY, el.getBoundingClientRect(), {
			rotated,
			rtl: turnRtl,
			pageCount: pages.length
		});
	}

	function capturePointer(el: HTMLElement, id: number) {
		try {
			el.setPointerCapture(id);
		} catch {
			// Synthetic PointerEvents without an active browser pointer cannot be captured.
		}
	}

	function releasePointer(el: HTMLElement, id: number) {
		try {
			if (el.hasPointerCapture(id)) el.releasePointerCapture(id);
		} catch {
			// Ignore if capture was already released.
		}
	}

	function topDown(event: PointerEvent) {
		if (pages.length <= 1) return;
		if (event.pointerType === 'mouse' && event.button !== 0) return;
		if (pointerId !== null) return;
		event.preventDefault();
		event.stopPropagation();
		const el = event.currentTarget as HTMLElement;
		pointerId = event.pointerId;
		capturePointer(el, event.pointerId);
		scrubPage = pointerTargetPage(event, el);
	}

	function topMove(event: PointerEvent) {
		if (pointerId === null || event.pointerId !== pointerId) return;
		event.preventDefault();
		scrubPage = pointerTargetPage(event, event.currentTarget as HTMLElement);
	}

	function topUp(event: PointerEvent) {
		if (pointerId === null || event.pointerId !== pointerId) return;
		event.preventDefault();
		event.stopPropagation();
		const el = event.currentTarget as HTMLElement;
		const target = scrubPage ?? pointerTargetPage(event, el);
		pointerId = null;
		scrubPage = null;
		releasePointer(el, event.pointerId);
		if (target !== current) onjump(target);
	}

	function topCancel(event: PointerEvent) {
		if (pointerId === null || event.pointerId !== pointerId) return;
		pointerId = null;
		scrubPage = null;
		releasePointer(event.currentTarget as HTMLElement, event.pointerId);
	}

	function topKey(event: KeyboardEvent) {
		if (pages.length <= 1) return;
		if (event.key === 'Escape') {
			event.preventDefault();
			event.stopPropagation();
			pointerId = null;
			scrubPage = null;
			(event.currentTarget as HTMLElement).blur();
			return;
		}
		const target = scrubKeyTarget(event.key, scrubPage ?? current, pages.length, turnRtl);
		if (target === null) return;
		event.preventDefault();
		event.stopPropagation();
		pointerId = null;
		scrubPage = null;
		if (target !== current) onjump(target);
	}

	// Native <input type="range"> handles non-rotated dragging directly; in 90°-rotated mode,
	// capture pointer coordinates explicitly along screen Y to stay accurate across WebView engines.
	function barDown(event: PointerEvent) {
		if (!rotated || pages.length <= 1) return;
		if (event.pointerType === 'mouse' && event.button !== 0) return;
		if (pointerId !== null) return;
		event.preventDefault();
		const el = event.currentTarget as HTMLInputElement;
		pointerId = event.pointerId;
		capturePointer(el, event.pointerId);
		const target = pointerTargetPage(event, el);
		scrubPage = target;
		el.value = String(target);
	}

	function barMove(event: PointerEvent) {
		if (pointerId === null || event.pointerId !== pointerId) return;
		event.preventDefault();
		const el = event.currentTarget as HTMLInputElement;
		const target = pointerTargetPage(event, el);
		scrubPage = target;
		el.value = String(target);
	}

	function barUp(event: PointerEvent) {
		const el = event.currentTarget as HTMLInputElement;
		if (pointerId !== null && event.pointerId === pointerId) {
			event.preventDefault();
			const target = scrubPage ?? pointerTargetPage(event, el);
			pointerId = null;
			scrubPage = null;
			releasePointer(el, event.pointerId);
			if (target !== current) onjump(target);
			else el.value = String(current);
			return;
		}
		if (Number(el.value) === current) scrubPage = null;
	}

	function barCancel(event: PointerEvent) {
		const el = event.currentTarget as HTMLInputElement;
		if (pointerId !== null && event.pointerId === pointerId) {
			pointerId = null;
			releasePointer(el, event.pointerId);
		}
		scrubPage = null;
		el.value = String(current);
	}

	function barLostCapture(event: PointerEvent) {
		if (pointerId === null || event.pointerId !== pointerId) return;
		pointerId = null;
		scrubPage = null;
		(event.currentTarget as HTMLInputElement).value = String(current);
	}
</script>

{#snippet scrubPreview(placement: 'above' | 'below')}
	{#if scrubPage !== null}
		<div
			class="scrub-preview"
			class:below={placement === 'below'}
			style:left={placement === 'below'
				? `clamp(56px, ${scrubPercent}%, calc(100% - 56px))`
				: `clamp(46px, ${scrubPercent}%, calc(100% - 46px))`}
			aria-hidden="true"
		>
			{#if scrubThumbPage !== null && pages[scrubThumbPage]}
				{@const thumb = pages[scrubThumbPage]}
				<img
					class="scrub-thumb"
					src={thumb.thumbnail_url}
					width={thumb.width}
					height={thumb.height}
					alt=""
				/>
			{/if}
			<span class="scrub-label tabular">第 {scrubPage + 1} 页</span>
		</div>
	{/if}
{/snippet}

{#if variant === 'top'}
	{#if pages.length > 1}
		<div
			class="top-scrubber"
			class:rtl={turnRtl}
			class:active
			role="slider"
			tabindex="0"
			aria-label="阅读进度"
			aria-valuemin={1}
			aria-valuemax={pages.length}
			aria-valuenow={activePage + 1}
			aria-valuetext={`第 ${scrubPage !== null ? scrubPage + 1 : pageLabel} 页，共 ${pages.length} 页`}
			onpointerdown={topDown}
			onpointermove={topMove}
			onpointerup={topUp}
			onpointercancel={topCancel}
			onlostpointercapture={topCancel}
			onkeydown={topKey}
			onclick={(event) => event.stopPropagation()}
		>
			<span class="top-scrubber-track" aria-hidden="true">
				<span class="top-scrubber-fill" style:width="{scrubberPct}%"></span>
			</span>
			<span class="top-scrubber-thumb" style:--thumb-pct="{thumbPercent}%" aria-hidden="true"></span>
			{@render scrubPreview('below')}
		</div>
	{:else}
		<span class="top-progress" aria-hidden="true"></span>
	{/if}
{:else}
	<div class="scrubber-wrap">
		{@render scrubPreview('above')}
		<input
			type="range"
			min="0"
			max={Math.max(pages.length - 1, 0)}
			value={scrubPage ?? current}
			dir={turnRtl ? 'rtl' : 'ltr'}
			style:--pct="{scrubberPct}%"
			oninput={(event) => (scrubPage = Number(event.currentTarget.value))}
			onchange={(event) => {
				const target = Number(event.currentTarget.value);
				scrubPage = null;
				onjump(target);
			}}
			onpointerdown={barDown}
			onpointermove={barMove}
			onpointerup={barUp}
			onpointercancel={barCancel}
			onlostpointercapture={barLostCapture}
			onblur={(event) => {
				pointerId = null;
				scrubPage = null;
				event.currentTarget.value = String(current);
			}}
			aria-label="跳到页"
		/>
	</div>
{/if}

<style>
	.top-progress {
		position: absolute;
		left: 0;
		right: 0;
		bottom: -1px;
		height: 3px;
		background: var(--accent);
		pointer-events: none;
	}

	/*
	 * Interactive hit-zone stays strictly below `.top` buttons (4px inside `.top`'s 0.3rem bottom
	 * padding, extending 18px over the top seam of `.stage`) so buttons stay unhindered.
	 */
	.top-scrubber {
		position: absolute;
		left: 0;
		right: 0;
		bottom: -18px;
		height: 22px;
		z-index: 3;
		cursor: pointer;
		touch-action: none;
		-webkit-tap-highlight-color: transparent;
	}

	.top-scrubber.active {
		cursor: grabbing;
	}

	.top-scrubber:focus-visible {
		outline: none;
	}

	.top-scrubber-track {
		position: absolute;
		left: 0;
		right: 0;
		top: 3px;
		height: 3px;
		background: color-mix(in srgb, var(--fg) 18%, var(--sunken));
		pointer-events: none;
		transition: background-color 120ms ease;
	}

	.top-scrubber-fill {
		position: absolute;
		top: 0;
		bottom: 0;
		left: 0;
		background: var(--accent);
		pointer-events: none;
	}

	.top-scrubber.rtl .top-scrubber-fill {
		left: auto;
		right: 0;
	}

	.top-scrubber-thumb {
		position: absolute;
		top: 4.5px;
		left: clamp(6px, var(--thumb-pct, 0%), calc(100% - 6px));
		width: 10px;
		height: 10px;
		border: 1.5px solid var(--sunken);
		border-radius: 50%;
		background: var(--accent);
		box-shadow: 0 1px 2px rgb(0 0 0 / 0.28);
		transform: translate(-50%, -50%);
		pointer-events: none;
	}

	.top-scrubber.active .top-scrubber-track,
	.top-scrubber:focus-visible .top-scrubber-track {
		top: 2px;
		height: 5px;
		background: color-mix(in srgb, var(--fg) 26%, var(--sunken));
	}

	.top-scrubber.active .top-scrubber-thumb,
	.top-scrubber:focus-visible .top-scrubber-thumb {
		left: clamp(9px, var(--thumb-pct, 0%), calc(100% - 9px));
		width: 16px;
		height: 16px;
		border: 2px solid #fff;
		box-shadow: 0 1px 4px rgb(0 0 0 / 0.45);
	}

	.top-scrubber:focus-visible .top-scrubber-thumb {
		outline: 2px solid var(--link);
		outline-offset: 2px;
	}

	.scrubber-wrap {
		position: relative;
		flex: 1;
		min-width: 0;
		display: flex;
		align-items: center;
		touch-action: none;
	}

	.scrub-preview {
		position: absolute;
		bottom: calc(100% + 0.65rem);
		transform: translateX(-50%);
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 0.3rem;
		padding: 0.35rem;
		border: 1px solid rgb(255 255 255 / 0.2);
		border-radius: var(--r-md);
		background: rgb(18 18 22 / 0.94);
		color: #fff;
		box-shadow: var(--shadow-pop);
		pointer-events: none;
		z-index: 4;
	}

	.scrub-preview.below {
		top: calc(100% + 0.2rem);
		bottom: auto;
		border-color: var(--chip-border);
		background: var(--raised);
		color: var(--fg);
	}

	.scrub-thumb {
		display: block;
		width: 84px;
		height: auto;
		max-height: 124px;
		object-fit: contain;
		border-radius: var(--r-xs);
		background: rgb(255 255 255 / 0.08);
	}

	.scrub-preview.below .scrub-thumb {
		background: var(--chip);
	}

	.scrub-label {
		font-size: var(--fs-2xs);
		line-height: 1.2;
		white-space: nowrap;
	}

	.scrubber-wrap input[type='range'] {
		flex: 1;
		min-width: 0;
		accent-color: var(--accent);
		appearance: none;
		-webkit-appearance: none;
		width: 100%;
		min-height: 2.25rem;
		margin: 0;
		background: transparent;
		cursor: pointer;
		touch-action: none;
	}

	.scrubber-wrap input[type='range']::-webkit-slider-runnable-track {
		height: 6px;
		border-radius: var(--r-pill);
		background: linear-gradient(
			to right,
			var(--accent) var(--pct, 0%),
			rgb(255 255 255 / 0.24) var(--pct, 0%)
		);
	}

	.scrubber-wrap input[type='range'][dir='rtl']::-webkit-slider-runnable-track {
		background: linear-gradient(
			to left,
			var(--accent) var(--pct, 0%),
			rgb(255 255 255 / 0.24) var(--pct, 0%)
		);
	}

	.scrubber-wrap input[type='range']::-webkit-slider-thumb {
		-webkit-appearance: none;
		appearance: none;
		width: 18px;
		height: 18px;
		margin-top: -6px;
		border: 2px solid #fff;
		border-radius: 50%;
		background: var(--accent);
		box-shadow: 0 1px 4px rgb(0 0 0 / 0.45);
	}

	.scrubber-wrap input[type='range']::-moz-range-track {
		height: 6px;
		border-radius: var(--r-pill);
		background: rgb(255 255 255 / 0.24);
	}

	.scrubber-wrap input[type='range']::-moz-range-progress {
		height: 6px;
		border-radius: var(--r-pill);
		background: var(--accent);
	}

	.scrubber-wrap input[type='range']::-moz-range-thumb {
		width: 18px;
		height: 18px;
		border: 2px solid #fff;
		border-radius: 50%;
		background: var(--accent);
		box-shadow: 0 1px 4px rgb(0 0 0 / 0.45);
	}
</style>
